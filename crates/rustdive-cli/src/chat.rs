//! The local agent workspace: intent detection, plan previews, approval,
//! history and settings state.
//!
//! This module deliberately contains no UI and no socket. Both the CLI and the
//! WKWebView host can use the same functions, and all decisions about safety
//! stay in `serve`/`planner`/`task`. A chat message is classified here as
//! either a normal question or an action request; questions can be answered by
//! the configured local chat model, actions are turned into a dry plan.

use serde_json::{Value, json};

use rustdive_core::Node;

/// A small local heuristic for German and English action requests. It is not a
/// security boundary; it only chooses between a plan and a conversational
/// answer. The gate still checks every planned node.
pub fn wants_action(text: &str) -> bool {
    let low = text.to_lowercase();
    let trimmed = low.trim();
    if trimmed.is_empty() {
        return false;
    }
    // A question about the tool or the current screen is not an action request.
    // "Wie öffne ich ein Fenster?" carries the verb "öffne" and is still a
    // question: the leading word decides, not a verb somewhere inside.
    const QUESTION_WORDS: &[&str] = &[
        "wie", "was", "warum", "wann", "wo", "wer", "wieso", "weshalb", "welche", "welcher",
        "welches", "how", "what", "why", "when", "where", "who", "which",
    ];
    if let Some(first) = trimmed.split_whitespace().next()
        && QUESTION_WORDS.contains(&first)
    {
        return false;
    }
    let action_verbs = [
        "open",
        "öffne",
        "oeffne",
        "open ",
        "click",
        "klick",
        "press",
        "drück",
        "drueck",
        "type",
        "tippe",
        "schreibe",
        "enter",
        "scroll",
        "scrolle",
        "drag",
        "ziehe",
        "save",
        "speichere",
        "sichere",
        "close",
        "schließe",
        "schliesse",
        "start",
        "starte",
        "switch",
        "wechsle",
        "go to",
        "gehe zu",
        "launch",
        "führe aus",
        "fuehre aus",
    ];
    action_verbs.iter().any(|v| {
        trimmed == *v
            || trimmed.starts_with(&format!("{v} "))
            || trimmed.starts_with(&format!("{v}\t"))
            || trimmed.contains(&format!(" {v} "))
    })
}

/// Reduce a goal for matching, keeping Unicode letters/digits.
pub fn keywords(goal: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut word = String::new();
    for ch in goal.to_lowercase().chars() {
        if ch.is_alphanumeric() || ch == '_' {
            word.push(ch);
        } else if !word.is_empty() {
            out.push(std::mem::take(&mut word));
        }
    }
    if !word.is_empty() {
        out.push(word);
    }
    out.retain(|w| w.len() >= 2);
    out.sort();
    out.dedup();
    out
}

/// Build a deterministic dry plan from the current tree. It never presses and
/// never calls the model; it is what the workspace shows as "Plan" before a
/// person confirms.
pub fn preview_plan(pid: i32, goal: &str, nodes: &[Node], menus: &[Node]) -> Value {
    let keys = keywords(goal);
    let mut all: Vec<&Node> = nodes.iter().collect();
    all.extend(menus.iter());
    let mut matches: Vec<Value> = all
        .iter()
        .filter(|n| {
            let hay = format!("{} {} {}", n.label, n.public_value(), n.role).to_lowercase();
            keys.iter().any(|k| hay.contains(k))
        })
        .take(12)
        .map(|n| {
            json!({
                "id": n.id.0,
                "role": n.role_short(),
                "label": n.label,
                "value": n.public_value(),
                "enabled": n.enabled,
                "bounds": {"x": n.bounds.x, "y": n.bounds.y, "w": n.bounds.w, "h": n.bounds.h},
            })
        })
        .collect();
    if matches.is_empty() {
        matches = all
            .iter()
            .filter(|n| !n.label.trim().is_empty())
            .take(12)
            .map(|n| {
                json!({
                    "id": n.id.0,
                    "role": n.role_short(),
                    "label": n.label,
                    "value": n.public_value(),
                    "enabled": n.enabled,
                    "bounds": {"x": n.bounds.x, "y": n.bounds.y, "w": n.bounds.w, "h": n.bounds.h},
                })
            })
            .collect();
    }
    json!({
        "goal": goal,
        "pid": pid,
        "kind": "preview",
        "steps": matches,
        "note": if matches.is_empty() { "No matching element in the current tree." } else { "Dry preview: nothing was pressed." },
    })
}

/// A compact, provider-independent representation of a chat turn.
pub fn message(role: &str, text: &str, kind: &str) -> Value {
    json!({"role": role, "text": text, "kind": kind})
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_action_is_an_action() {
        assert!(wants_action("open the settings window"));
        assert!(wants_action("klick auf Speichern"));
        assert!(wants_action("scrolle nach unten"));
        assert!(wants_action("type hello into the field"));
    }

    #[test]
    fn a_question_about_the_screen_is_not_an_action() {
        assert!(!wants_action("Wie öffne ich ein Fenster?"));
        assert!(!wants_action("What does this button do?"));
        assert!(!wants_action("Was steht auf dem Bildschirm?"));
        assert!(!wants_action("why is the window empty"));
    }

    #[test]
    fn an_empty_message_is_not_an_action() {
        assert!(!wants_action(""));
        assert!(!wants_action("   "));
    }
}
