//! The chat model — a large model, asked for words, never for a decision.
//!
//! Why it exists at all: `task::candidates` matches a goal against the labels an
//! app shows. That works when the words are close, and fails when they are not —
//! "mach das Fenster zu" against "Schließen". An embedding ranks similarity; it
//! cannot invent the word it has never seen. A 35B chat model can: asked for the
//! labels a goal could have, it returns words that are then matched literally.
//!
//! What it deliberately does not do: choose. `expand` returns phrasings, and the
//! same ranking and the same gate run over them as over the goal itself. A model
//! that could name the node directly would be a model that presses things.
//!
//! Cost: one round trip, on the network when the endpoint is in a tailnet. That
//! is why it runs only where path 1 found nothing — a miss is cheap, and a
//! needless 350 ms on every command is not.

use std::time::Duration;

use serde_json::{Value, json};

use crate::config::Model;
use crate::net::Conn;

/// A connected chat endpoint.
pub struct Llm {
    conn: Conn,
    pub model: Model,
}

impl Llm {
    pub fn connect(model: Model) -> Result<Llm, String> {
        model.check()?;
        let (host, port) = model.host_port();
        let mut conn = Conn::connect(&host, port, Duration::from_secs(30))?;
        if let Some(key) = &model.api_key {
            conn.authorize(key);
        }
        Ok(Llm { conn, model })
    }

    /// One answer, as text.
    ///
    /// Two protocols, because two services exist: `/v1/chat/completions` is the
    /// chat-completions shape that nearly every server speaks, `/completion` is llama.cpp's
    /// own. Whichever answers is the one used.
    pub fn chat(&mut self, system: &str, user: &str) -> Result<String, String> {
        let body = json!({
            "model": self.model.model,
            "messages": [
                {"role": "system", "content": system},
                {"role": "user", "content": user},
            ],
            "temperature": 0.2,
            // Reasoning is the difference between 5.2 s and 1.2 s on a 35B model,
            // and the answer here is three words long: thinking costs more than
            // the thing it thinks about. Servers that do not know the field ignore
            // it; measured on llama.cpp with Qwen4 it is honoured.
            "chat_template_kwargs": {"enable_thinking": false},
            "max_tokens": 512,
            "stream": false,
        })
        .to_string();

        let first = self.conn.post_json("/v1/chat/completions", &body);
        let raw = match first {
            Ok(raw) => raw,
            Err(e) if e.contains("404") || e.contains("not found") => {
                // The same request as a plain prompt, for a server without the
                // chat-completions surface.
                let prompt = json!({
                    "prompt": format!("{system}\n\n{user}"),
                    "temperature": 0.2,
                    "n_predict": 512,
                    "stream": false,
                })
                .to_string();
                self.conn.post_json("/completion", &prompt)?
            }
            Err(e) => return Err(e),
        };

        let v: Value =
            serde_json::from_str(&raw).map_err(|e| format!("reply not readable: {e}"))?;
        if let Some(text) = v["choices"][0]["message"]["content"].as_str() {
            return Ok(text.to_string());
        }
        if let Some(text) = v["content"].as_str() {
            return Ok(text.to_string());
        }
        Err(format!("no text in the reply: {}", first_line(&raw)))
    }
}

fn first_line(s: &str) -> String {
    s.lines().next().unwrap_or("").chars().take(160).collect()
}

/// Other phrasings a goal could have.
///
/// Up to three, each short. Everything about the answer is untrusted: a model
/// that returns prose, a list in words, or six sentences gets an `Err` or is cut
/// down here, not downstream.
pub fn expand(llm: &mut Llm, goal: &str) -> Result<Vec<String>, String> {
    let system = "You turn a goal into the labels a desktop application shows. \
                  Answer with a JSON array of three short strings and nothing else.";
    let user = format!(
        "Goal: {goal}\n\n\
         Give three alternative menu or button labels that would achieve this goal. \
         One in the language of the goal, one in English, one as the noun a menu uses. \
         Each at most five words. JSON array only."
    );
    let raw = llm.chat(system, &user)?;
    parse_phrases(&raw)
}

/// Pulls the phrases out of whatever the model said.
///
/// The bracket search is not laziness: models wrap a JSON array in prose, in a
/// code fence, or in both, and a `serde_json::from_str` on the whole answer then
/// fails on a usable result.
pub fn parse_phrases(raw: &str) -> Result<Vec<String>, String> {
    let start = raw.find('[').ok_or("no array in the answer")?;
    let body = &raw[start..];
    let slice = match body.rfind(']') {
        Some(end) => &body[..=end],
        // Truncated by a token limit. Take what is there instead of throwing the
        // whole answer away: the ranking runs over these words anyway, and a
        // half-read list of labels beats no list.
        None => body,
    };

    let mut texts: Vec<String> = Vec::new();
    match serde_json::from_str::<Vec<Value>>(slice) {
        Ok(list) => {
            for item in &list {
                collect(item, &mut texts);
            }
        }
        Err(_) => texts = quoted(slice),
    }

    let mut out: Vec<String> = Vec::new();
    for text in texts {
        let text = text.trim().trim_matches('"').trim();
        if text.is_empty() || text.chars().count() > 60 {
            continue;
        }
        // Case-insensitive dedupe: "Close window" and "close window" are one
        // phrasing for the ranker, and two would double a candidate's score.
        if out
            .iter()
            .any(|seen| seen.to_lowercase() == text.to_lowercase())
        {
            continue;
        }
        out.push(text.to_string());
        if out.len() == 3 {
            break;
        }
    }
    if out.is_empty() {
        return Err("the answer held no usable phrase".into());
    }
    Ok(out)
}

/// Every string inside one item.
///
/// Models answer with `["Schließen"]` as readily as with
/// `[{"de": "Schließen", "en": "Close"}]`. Both are a list of labels; refusing the
/// second one would reject a correct answer for its shape.
fn collect(item: &Value, out: &mut Vec<String>) {
    match item {
        Value::String(s) => out.push(s.clone()),
        Value::Object(map) => {
            for value in map.values() {
                if let Value::String(s) = value {
                    out.push(s.clone());
                }
            }
        }
        Value::Array(items) => {
            for inner in items {
                collect(inner, out);
            }
        }
        _ => {}
    }
}

/// The quoted strings in a broken array, keys skipped.
fn quoted(slice: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = slice;
    while let Some(open) = rest.find('"') {
        let after = &rest[open + 1..];
        let Some(close) = after.find('"') else { break };
        let text = &after[..close];
        let tail = after[close + 1..].trim_start();
        // `"de": "Schließen"` — a key is a quoted string followed by a colon.
        if !tail.starts_with(':') {
            out.push(text.to_string());
        }
        rest = &after[close + 1..];
    }
    out
}

/// The configured chat model, if there is one.
pub fn configured() -> (Option<Model>, &'static str) {
    let (model, source, _) = crate::config::resolve_llm();
    (model, source)
}

/// Longest answer a question may get in the workspace.
pub const MAX_ANSWER_CHARS: usize = 800;

/// One answer, trimmed and cut, so a chat bubble never carries a transcript.
pub fn clean_answer(raw: &str) -> String {
    let trimmed = raw.trim();
    trimmed.chars().take(MAX_ANSWER_CHARS).collect()
}

/// Apple's on-device model through the system `fm` tool, when this Mac has it.
///
/// The same Mac has run this since macOS 26: no endpoint, no key, no network.
/// It is the fallback when no chat role is configured, so a question in the
/// window is answered even with nothing set up.
pub fn apple_fm() -> Option<std::path::PathBuf> {
    let path = std::path::PathBuf::from("/usr/bin/fm");
    path.exists().then_some(path)
}

/// Answers a plain question. The configured chat role first; otherwise Apple's
/// on-device model. Never used for an action — the gate is not involved here.
pub fn answer(question: &str) -> Result<(String, &'static str), String> {
    let (model, _) = configured();
    answer_with(question, model, apple_fm())
}

/// The answer path with its two inputs passed in, so a test can hand it a dead
/// model without touching the configuration. A model that cannot be reached is
/// not an answer: the path falls through to Apple's model instead of failing.
pub fn answer_with(
    question: &str,
    model: Option<Model>,
    fm: Option<std::path::PathBuf>,
) -> Result<(String, &'static str), String> {
    let system = "You answer a short question from a person at their Mac. \
                  Two sentences at most. If you do not know, say so plainly.";
    if let Some(model) = model
        && let Ok(mut chat) = Llm::connect(model)
        && let Ok(raw) = chat.chat(system, question)
    {
        let text = clean_answer(&raw);
        if !text.is_empty() {
            return Ok((text, "chat model"));
        }
    }
    if let Some(fm) = fm {
        let out = std::process::Command::new(fm)
            .arg("respond")
            .arg(question)
            .output()
            .map_err(|e| format!("fm did not start: {e}"))?;
        if out.status.success() {
            let raw = String::from_utf8_lossy(&out.stdout);
            let text = clean_answer(&raw);
            if !text.is_empty() {
                return Ok((text, "Apple Intelligence on-device"));
            }
        }
        return Err("Apple Intelligence gave no answer".into());
    }
    Err("no chat role configured and no Apple Intelligence on this Mac".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_plain_array_is_read() {
        let p = parse_phrases(r#"["Close Window", "Schließen", "quit"]"#).expect("parsed");
        assert_eq!(p.len(), 3);
        assert_eq!(p[0], "Close Window");
    }

    #[test]
    fn prose_and_a_code_fence_around_the_array_are_tolerated() {
        let raw =
            "Here you go:\n```json\n[\"New Window\", \"Neues Fenster\"]\n```\nHope that helps.";
        let p = parse_phrases(raw).expect("parsed");
        assert_eq!(p, vec!["New Window", "Neues Fenster"]);
    }

    #[test]
    fn duplicates_in_different_case_count_once() {
        let p = parse_phrases(r#"["Close", "close", "CLOSE"]"#).expect("parsed");
        assert_eq!(p.len(), 1, "{p:?}");
    }

    #[test]
    fn more_than_three_are_cut_and_endless_ones_dropped() {
        let long = "x".repeat(61);
        let raw = format!(r#"["a", "b", "c", "d", "{long}"]"#);
        let p = parse_phrases(&raw).expect("parsed");
        assert_eq!(p, vec!["a", "b", "c"]);
    }

    #[test]
    fn objects_with_one_label_per_language_are_read() {
        // Measured on Qwen4: asked for three labels, it answers with de/en pairs.
        // That is a correct answer in a different shape, not a wrong one.
        let raw =
            r#"[{"de":"Fenster schließen","en":"Close window"},{"de":"Schließen","en":"Close"}]"#;
        let p = parse_phrases(raw).expect("parsed");
        assert_eq!(p.len(), 3, "{p:?}");
        assert!(p.contains(&"Fenster schließen".to_string()), "{p:?}");
    }

    #[test]
    fn a_truncated_array_still_yields_the_labels_it_holds() {
        // A token limit cuts the answer, not the intent. Reading what is there is
        // better than reporting "no result" for a half-written list.
        let raw = r#"["Fenster schließen", "Close Window""#;
        let p = parse_phrases(raw).expect("parsed");
        assert_eq!(p, vec!["Fenster schließen", "Close Window"]);
    }

    #[test]
    fn an_answer_without_an_array_is_an_error_not_a_phrase() {
        assert!(parse_phrases("I cannot help with that.").is_err());
        assert!(parse_phrases("[]").is_err());
        assert!(parse_phrases("[1, 2, 3]").is_err());
    }

    #[test]
    fn a_models_answer_is_trimmed_and_bounded() {
        assert_eq!(clean_answer("  Hello.\n\n"), "Hello.");
        let long = "x".repeat(2000);
        assert!(clean_answer(&long).chars().count() <= MAX_ANSWER_CHARS);
        assert_eq!(clean_answer("   "), "");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn apple_fm_is_found_on_this_mac() {
        assert!(
            apple_fm().is_some(),
            "/usr/bin/fm should exist on macOS 26+"
        );
    }

    #[test]
    fn with_neither_a_model_nor_apple_there_is_no_answer() {
        let err = answer_with("what is this?", None, None).unwrap_err();
        assert!(err.contains("no chat role"), "{err}");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_dead_model_falls_back_to_apple_instead_of_failing() {
        // Port 1 refuses at once: a configured model that is down must not
        // take the answer down with it when Apple's model is right here.
        let Some(fm) = apple_fm() else { return };
        let dead = Model {
            url: "127.0.0.1:1".into(),
            model: "nothing".into(),
            api_key: None,
            enabled: true,
            kind: String::new(),
        };
        let (text, source) = answer_with("Say the word hello.", Some(dead), Some(fm))
            .expect("Apple answers when the model is unreachable");
        assert_eq!(source, "Apple Intelligence on-device");
        assert!(!text.is_empty());
    }
}
