//! Deterministic fast paths ("instant commands") — frequent, unambiguous
//! standard commands executed without a model round trip.
//!
//! Why this exists: a planner round trip costs ~800–1400 ms warm on this
//! machine (measured, `docs/measurements/llm-roundtrip.md`), and most of that
//! is decode time linear in output tokens. For commands whose meaning is
//! fixed and whose target is unambiguous, asking a model is a pure cost: the
//! answer is known before the question is asked.
//!
//! What a fast path is: a pattern match on the goal text, plus — where the
//! command names an element — a resolution against the accessibility tree
//! that must come back with exactly one match. The result is a [`Proposal`]
//! in the same shape the model would have returned, and it flows through the
//! same ranking, gate, brake and postcondition as any model proposal. The
//! fast path skips the model, never the gate.
//!
//! What a fast path is not: a second policy. Every refusal rule that applies
//! to a model proposal applies here too — `type_is_grounded`, the repeat
//! guard, the risk classification, the brake. The only difference is where
//! the words came from.
//!
//! Fail closed: any uncertainty — an ambiguous element, an unknown command
//! shape, a risk-bearing action (send, delete, password, purchase) — returns
//! `None` and the goal goes to the model, exactly as if this module did not
//! exist. The patterns below are deliberately narrow; a fast path that
//! guesses is worse than a round trip.
//!
//! The fast path is **opt-in**: the `fastpath` setting or
//! `RUSTDIVE_FASTPATH=on` enables it. An explicit setting wins over the
//! environment so the Settings page always controls the behavior it displays.
//! Off by default, because a fast path that changes behavior silently is a
//! safety regression waiting to happen. When enabled, every proposal still
//! flows through the same gate, brake, repeat guard and postcondition as a
//! model proposal — only the round trip is skipped.

use rustdive_core::Node;

use crate::planner::Proposal;

/// Whether this run may use deterministic proposals. The explicit config
/// setting is authoritative; the environment is only a fallback for existing
/// installations that enabled the feature before the Settings control existed.
pub fn enabled() -> bool {
    let config = crate::config::setting("fastpath");
    enabled_with(config.as_deref())
}

/// Resolve with an already-loaded config value, for callers that must not
/// read the config file again just to render or apply this setting.
pub fn enabled_with(config: Option<&str>) -> bool {
    let environment = std::env::var("RUSTDIVE_FASTPATH").ok();
    enabled_from(config, environment.as_deref())
}

fn enabled_from(config: Option<&str>, environment: Option<&str>) -> bool {
    fn on(value: &str) -> bool {
        matches!(value.trim().to_ascii_lowercase().as_str(), "on" | "1" | "true")
    }
    match config.map(str::trim).filter(|v| !v.is_empty()) {
        Some(value) => on(value),
        None => environment.is_some_and(on),
    }
}

/// Words that make an action risk-bearing regardless of how the sentence is
/// phrased. A goal containing any of these never takes a fast path — it goes
/// to the model, and the gate decides. This list is deliberately short and
/// conservative: it covers the irreversible actions, not every verb that
/// could be risky in some context. Inflected forms (plurals, conjugations)
/// are listed explicitly — a substring match would catch "sender" as "send".
const RISK_WORDS: &[&str] = &[
    "send", "senden", "sendet", "gesendet", "delete", " deletes", "deleted", "löschen", "loeschen",
    "gelöscht", "geloescht", "remove", "entfernen", "purchase", "purchased", "kaufen", "kauft",
    "buy", "buying", "pay", "payment", "bezahl", "bezahlen", "password", "passwords", "passwort",
    "passwörter", "passwoerter", "secret", "secrets", "token", "tokens", "api.key", "ssh",
    "format", "drop", "trash", "papierkorb", "empty", "leeren", "permanently", "endgültig",
    "endgultig",
];

/// Does the goal text contain a risk word? Case-insensitive, whole-word
/// match so "sender" does not trip "send".
fn has_risk_word(goal: &str) -> bool {
    let low = goal.to_lowercase();
    RISK_WORDS.iter().any(|w| {
        let w = w.trim();
        low.split(|c: char| !c.is_alphanumeric() && c != '\u{00df}' && c != '\u{00e4}' && c != '\u{00f6}' && c != '\u{00fc}')
            .any(|word| word == w)
    })
}

/// Try to resolve a goal to a fast-path proposal without a model round trip.
///
/// Returns `Some(proposal)` only when the goal matches a known, unambiguous,
/// low-risk pattern AND any element it names resolves to exactly one node in
/// the tree. Returns `None` in every other case — the caller then asks the
/// model, exactly as before.
///
/// The returned proposal carries `model_ms: 0.0` semantics: the caller records
/// zero model time for a fast-path step. The proposal's `why` field names the
/// fast path so the journal shows where the words came from.
pub fn try_fast_path(goal: &str, nodes: &[Node]) -> Option<Proposal> {
    let trimmed = goal.trim();
    if trimmed.is_empty() {
        return None;
    }
    // Risk words disqualify the goal from any fast path, regardless of pattern.
    if has_risk_word(trimmed) {
        return None;
    }
    let low = trimmed.to_lowercase();

    // --- scroll down / scroll up -------------------------------------------
    if let Some(direction) = match_scroll(&low) {
        return Some(Proposal {
            source: crate::planner::ProposalSource::FastPath,
            model_called: false,
            goal: String::new(),
            done: false,
            why: format!("fast-path: scroll {direction}"),
            action: "scroll".to_string(),
            text: None,
            key: None,
            app: None,
            seconds: None,
            direction: Some(direction.to_string()),
            amount: Some(300),
            to: None,
            query: None,
            url: None,
            path: None,
            accept: None,
            question: None,
            plan: None,
        });
    }

    // --- next tab / previous tab -------------------------------------------
    if let Some(key) = match_tab(&low) {
        return Some(Proposal {
            source: crate::planner::ProposalSource::FastPath,
            model_called: false,
            goal: String::new(),
            done: false,
            why: format!("fast-path: key {key}"),
            action: "key".to_string(),
            text: None,
            key: Some(key.to_string()),
            app: None,
            seconds: None,
            direction: None,
            amount: None,
            to: None,
            query: None,
            url: None,
            path: None,
            accept: None,
            question: None,
            plan: None,
        });
    }

    // --- open / launch <app> ------------------------------------------------
    if let Some(app) = match_open_app(trimmed, &low) {
        return Some(Proposal {
            source: crate::planner::ProposalSource::FastPath,
            model_called: false,
            goal: String::new(),
            done: false,
            why: format!("fast-path: launch {app}"),
            action: "launch".to_string(),
            text: None,
            key: None,
            app: Some(app),
            seconds: None,
            direction: None,
            amount: None,
            to: None,
            query: None,
            url: None,
            path: None,
            accept: None,
            question: None,
            plan: None,
        });
    }

    // --- press <key chord> --------------------------------------------------
    if let Some(key) = match_press_key(&low) {
        return Some(Proposal {
            source: crate::planner::ProposalSource::FastPath,
            model_called: false,
            goal: String::new(),
            done: false,
            why: format!("fast-path: key {key}"),
            action: "key".to_string(),
            text: None,
            key: Some(key),
            app: None,
            seconds: None,
            direction: None,
            amount: None,
            to: None,
            query: None,
            url: None,
            path: None,
            accept: None,
            question: None,
            plan: None,
        });
    }

    // --- type "<text>" ------------------------------------------------------
    if let Some(text) = match_type(trimmed) {
        return Some(Proposal {
            source: crate::planner::ProposalSource::FastPath,
            model_called: false,
            goal: String::new(),
            done: false,
            why: "fast-path: type".to_string(),
            action: "type".to_string(),
            text: Some(text),
            key: None,
            app: None,
            seconds: None,
            direction: None,
            amount: None,
            to: None,
            query: None,
            url: None,
            path: None,
            accept: None,
            question: None,
            plan: None,
        });
    }

    // --- click / press <element> (must resolve to exactly one node) ---------
    if let Some(element) = match_click_element(trimmed, &low) {
        // Resolve against the tree with EXACT label matching only — not the
        // fuzzy ranking `task::outcome` uses. A fast path that picks a winner
        // from a fuzzy score is a fast path that guesses; the model and the
        // full ranking exist for exactly that case. Only an exact, unique
        // label match proceeds; anything else returns None.
        let target = element.to_lowercase();
        let matches: Vec<&Node> = nodes
            .iter()
            .filter(|n| n.is_target() && n.label.to_lowercase() == target)
            .collect();
        match matches.as_slice() {
            [single] => {
                let label = single.label.clone();
                return Some(Proposal {
                    source: crate::planner::ProposalSource::FastPath,
            model_called: false,
                    goal: label.clone(),
                    done: false,
                    why: format!("fast-path: click {label:?}"),
                    action: "click".to_string(),
                    text: None,
                    key: None,
                    app: None,
                    seconds: None,
                    direction: None,
                    amount: None,
                    to: None,
                    query: None,
                    url: None,
                    path: None,
                    accept: None,
                    question: None,
                    plan: None,
                });
            }
            // Zero matches or more than one: delegate to the model.
            _ => return None,
        }
    }

    None
}

/// Match "scroll down", "scroll up", "runter scrollen", "hochscrollen" etc.
///
/// Returns the direction string the scroll action expects. Only matches when
/// the goal is exclusively a scroll command — a goal that also names an
/// element ("scroll the document down") goes to the model, because which
/// element to scroll is a decision the fast path does not make.
fn match_scroll(low: &str) -> Option<&'static str> {
    // Exact-match shapes only. The goal must be nothing but the scroll command.
    let down = [
        "scroll down",
        "scroll downwards",
        "scroll down a bit",
        "scroll down a little",
        "runter scrollen",
        "scroll runter",
        "nach unten scrollen",
        "scroll nach unten",
        "runter",
        "scroll down please",
    ];
    let up = [
        "scroll up",
        "scroll upwards",
        "scroll up a bit",
        "scroll up a little",
        "hoch scrollen",
        "scroll hoch",
        "nach oben scrollen",
        "scroll nach oben",
        "hoch",
        "scroll up please",
    ];
    let cleaned = low.trim().trim_end_matches(['.', '!', '?', ',']);
    if down.contains(&cleaned) {
        return Some("down");
    }
    if up.contains(&cleaned) {
        return Some("up");
    }
    None
}

/// Match "next tab", "previous tab", "nächster Tab", "vorheriger Tab" etc.
///
/// Returns the key chord. Tab switching is reversible (Risk::Reversible) and
/// the chord is standard across browsers and most tabbed apps.
fn match_tab(low: &str) -> Option<&'static str> {
    let cleaned = low.trim().trim_end_matches(['.', '!', '?', ',']);
    let next = [
        "next tab",
        "nächster tab",
        "naechster tab",
        "next tab please",
        "nächsten tab",
        "naechsten tab",
        "tab weiter",
        "weiter zum nächsten tab",
    ];
    let prev = [
        "previous tab",
        "vorheriger tab",
        "last tab",
        "previous tab please",
        "vorherigen tab",
        "tab zurück",
        "tab zuruck",
        "zurück zum vorherigen tab",
        "zuruck zum vorherigen tab",
    ];
    if next.contains(&cleaned) {
        // cmd+shift+] is the standard "next tab" chord in Safari, Chrome,
        // Firefox and most Electron apps. ctrl+tab is the fallback.
        return Some("cmd+shift+]");
    }
    if prev.contains(&cleaned) {
        return Some("cmd+shift+[");
    }
    None
}

/// Match "open <app>", "öffne <app>", "launch <app>", "start <app>".
///
/// The app name is taken verbatim from the goal — the launch action resolves
/// it against installed applications, the same as a model-proposed launch.
/// Returns `None` when no app name follows the verb.
///
/// The app name must be a single capitalized word (the convention for macOS
/// app names: "Safari", "Mail", "Finder"). A multi-word remainder ("open the
/// folder", "open and save") is not an app name — it goes to the model.
fn match_open_app(trimmed: &str, low: &str) -> Option<String> {
    let prefixes = [
        ("open ", 5),
        ("öffne ", 6),
        ("offne ", 6),
        ("launch ", 7),
        ("start ", 6),
        ("starte ", 7),
    ];
    for (prefix, byte_len) in prefixes {
        if low.starts_with(prefix) {
            let app = trimmed[byte_len..].trim();
            // Single word only — no spaces, no chained instructions.
            if app.is_empty() || app.contains(' ') {
                return None;
            }
            // Must start with a capital letter (app name convention) and be
            // at least 2 characters ("OK" is not an app).
            let first = app.chars().next()?;
            if !first.is_uppercase() || app.chars().count() < 2 {
                return None;
            }
            // No sentence punctuation inside the name.
            if app.contains(['.', ',', '!', '?', ';', ':']) {
                return None;
            }
            if app.chars().count() <= 40 {
                return Some(app.to_string());
            }
            return None;
        }
    }
    None
}

/// Match "press cmd+t", "drücke cmd+t", "press return", "drück escape" etc.
///
/// Returns the key chord in the shape the key action expects. Only matches
/// when the goal is exclusively a key press — a goal that also names an
/// element goes to the model.
fn match_press_key(low: &str) -> Option<String> {
    let cleaned = low.trim().trim_end_matches(['.', '!', '?', ',']);
    let prefixes = ["press ", "drücke ", "drucke ", "drück ", "druck ", "taste "];
    for prefix in prefixes {
        if let Some(rest) = cleaned.strip_prefix(prefix) {
            let key = rest.trim();
            // Validate the key name: a single key or a modifier chord.
            // Allowed: return, tab, escape, backspace, delete, left, right,
            // up, down, space, and chords like cmd+t, cmd+shift+n, ctrl+tab.
            if is_valid_key(key) {
                return Some(key.to_string());
            }
            return None;
        }
    }
    None
}

/// Is this a valid key name or modifier chord for the key action?
fn is_valid_key(key: &str) -> bool {
    const SINGLE: &[&str] = &[
        "return", "enter", "tab", "escape", "esc", "backspace", "delete", "left", "right",
        "up", "down", "space", "home", "end", "pageup", "pagedown", "f1", "f2", "f3", "f4",
        "f5", "f6", "f7", "f8", "f9", "f10", "f11", "f12",
    ];
    if SINGLE.contains(&key) {
        return true;
    }
    // Modifier chord: cmd+X, cmd+shift+X, ctrl+X, alt+X, cmd+alt+X, etc.
    // Each part must be a known modifier or a single letter/digit.
    let parts: Vec<&str> = key.split('+').collect();
    if parts.len() < 2 || parts.len() > 4 {
        return false;
    }
    const MODIFIERS: &[&str] = &["cmd", "command", "ctrl", "control", "alt", "option", "shift"];
    for (i, part) in parts.iter().enumerate() {
        let is_last = i == parts.len() - 1;
        if is_last {
            // The last part is the key: a single char or a named key.
            if part.chars().count() == 1 && part.chars().next().unwrap().is_alphanumeric() {
                continue;
            }
            if SINGLE.contains(part) {
                continue;
            }
            // Bracket keys for tab switching.
            if *part == "]" || *part == "[" {
                continue;
            }
            return false;
        } else if !MODIFIERS.contains(part) {
            return false;
        }
    }
    true
}

/// Match `type "<text>"`, `tippe "<text>"`, `type '<text>'`.
///
/// The text must be in quotes — an unquoted type instruction is ambiguous
/// (what exactly to type?) and goes to the model. The quoted text is taken
/// verbatim; the `type_is_grounded` check downstream still applies.
fn match_type(trimmed: &str) -> Option<String> {
    let low = trimmed.to_lowercase();
    let prefixes = ["type ", "tippe ", "schreib ", "write ", "enter "];
    for prefix in prefixes {
        if low.starts_with(prefix) {
            let rest = trimmed[prefix.len()..].trim();
            // The text must be wrapped in double or single quotes.
            if (rest.starts_with('"') && rest.ends_with('"') && rest.len() >= 2)
                || (rest.starts_with('\'') && rest.ends_with('\'') && rest.len() >= 2)
            {
                let inner = &rest[1..rest.len() - 1];
                if !inner.is_empty() && inner.chars().count() <= 500 {
                    return Some(inner.to_string());
                }
            }
            return None;
        }
    }
    None
}

/// Match "click <element>", "press <element>", "klick <element>",
/// "drücke <element>" where the element is named.
///
/// Returns the element name to resolve. The caller must resolve it against
/// the tree with exact matching and only proceed on exactly one match — this
/// function only extracts the name, it does not decide whether the name is
/// unambiguous.
///
/// Returns `None` for key-press shapes ("press cmd+t" is handled by
/// `match_press_key`, not here), for goals that chain instructions ("click X
/// and then Y"), and for goals that name no element.
fn match_click_element(trimmed: &str, low: &str) -> Option<String> {
    let cleaned = trimmed.trim_end_matches(['.', '!', '?', ',']);
    let low_cleaned = low.trim_end_matches(['.', '!', '?', ',']);
    let prefixes = [
        ("click ", 6),
        ("click on ", 9),
        ("press ", 6),
        ("press the ", 10),
        ("klick ", 6),
        ("klicke ", 7),
        ("klick auf ", 10),
        ("drücke ", 7),
        ("drucke ", 7),
        ("drück ", 6),
        ("tap ", 4),
        ("tap on ", 7),
        ("select ", 7),
        ("wähle ", 6),
        ("waehle ", 7),
        ("choose ", 7),
    ];
    for (prefix, byte_len) in prefixes {
        if low_cleaned.starts_with(prefix) {
            let element = cleaned[byte_len..].trim();
            // Reject if this is actually a key press ("press cmd+t").
            if is_valid_key(&element.to_lowercase()) {
                return None;
            }
            // The element name must be short and must not chain instructions.
            // Any conjunction word means the goal is a compound sentence, not
            // a single command — those go to the model.
            if element.is_empty() || element.chars().count() > 60 {
                return None;
            }
            let el_low = element.to_lowercase();
            for conj in [
                " and ", " und ", " then ", " danach ", " dann ", " but ", " oder ",
                " or ", " before ", " nach ", " after ",
            ] {
                if el_low.contains(conj) {
                    return None;
                }
            }
            // Strip surrounding quotes if present.
            let element = element.trim_matches(['"', '\'']);
            if !element.is_empty() {
                return Some(element.to_string());
            }
            return None;
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustdive_core::scene::{Node, NodeId};
    use rustdive_core::Rect;

    fn node(label: &str, role: &str) -> Node {
        node_with_id(label, role, 1)
    }

    fn node_with_id(label: &str, role: &str, id: u64) -> Node {
        Node {
            id: NodeId(id),
            role: role.to_string(),
            subrole: String::new(),
            label: label.to_string(),
            value: String::new(),
            identifier: String::new(),
            bounds: Rect::new(0.0, 0.0, 100.0, 30.0),
            actions: vec!["AXPress".to_string()],
            enabled: true,
            focused: false,
        }
    }

    #[test]
    fn explicit_setting_wins_over_the_environment() {
        assert!(enabled_from(Some("on"), Some("off")));
        assert!(!enabled_from(Some("off"), Some("on")));
        assert!(enabled_from(None, Some("1")));
        assert!(!enabled_from(None, Some("off")));
        assert!(!enabled_from(None, None));
        assert!(!enabled_from(Some("unexpected"), Some("on")));
    }

    // --- risk words ---------------------------------------------------------

    #[test]
    fn risk_words_disqualify_every_pattern() {
        let nodes = vec![node("Save", "AXButton")];
        assert!(try_fast_path("scroll down", &nodes).is_some());
        assert!(try_fast_path("send the email", &nodes).is_none());
        assert!(try_fast_path("delete the file", &nodes).is_none());
        assert!(try_fast_path("löschen", &nodes).is_none());
        assert!(try_fast_path("open Passwords", &nodes).is_none());
        assert!(try_fast_path("click Send", &nodes).is_none());
        assert!(try_fast_path("press cmd+t", &nodes).is_some());
        assert!(try_fast_path("type \"my password\"", &nodes).is_none());
    }

    #[test]
    fn risk_word_matching_is_whole_word() {
        // "sender" must not trip "send".
        assert!(!has_risk_word("open the sender app"));
        assert!(has_risk_word("send the mail"));
        assert!(has_risk_word("Send"));
    }

    // --- scroll --------------------------------------------------------------

    #[test]
    fn scroll_down_matches_exact_shapes() {
        let nodes = vec![];
        let p = try_fast_path("scroll down", &nodes).expect("scroll down");
        assert_eq!(p.action, "scroll");
        assert_eq!(p.direction.as_deref(), Some("down"));

        let p = try_fast_path("Scroll down.", &nodes).expect("scroll down with period");
        assert_eq!(p.direction.as_deref(), Some("down"));

        let p = try_fast_path("runter scrollen", &nodes).expect("german scroll down");
        assert_eq!(p.direction.as_deref(), Some("down"));

        let p = try_fast_path("scroll up", &nodes).expect("scroll up");
        assert_eq!(p.direction.as_deref(), Some("up"));
    }

    #[test]
    fn scroll_with_element_goes_to_model() {
        let nodes = vec![];
        // Names an element — the fast path does not decide which to scroll.
        assert!(try_fast_path("scroll the document down", &nodes).is_none());
        assert!(try_fast_path("scroll down and then click OK", &nodes).is_none());
    }

    // --- tabs ----------------------------------------------------------------

    #[test]
    fn tab_switching_matches() {
        let nodes = vec![];
        let p = try_fast_path("next tab", &nodes).expect("next tab");
        assert_eq!(p.action, "key");
        assert_eq!(p.key.as_deref(), Some("cmd+shift+]"));

        let p = try_fast_path("previous tab", &nodes).expect("previous tab");
        assert_eq!(p.key.as_deref(), Some("cmd+shift+["));

        let p = try_fast_path("nächster Tab", &nodes).expect("german next tab");
        assert_eq!(p.key.as_deref(), Some("cmd+shift+]"));
    }

    // --- open app ------------------------------------------------------------

    #[test]
    fn open_app_matches() {
        let nodes = vec![];
        let p = try_fast_path("open Safari", &nodes).expect("open Safari");
        assert_eq!(p.action, "launch");
        assert_eq!(p.app.as_deref(), Some("Safari"));

        let p = try_fast_path("öffne Mail", &nodes).expect("öffne Mail");
        assert_eq!(p.app.as_deref(), Some("Mail"));

        let p = try_fast_path("launch Firefox", &nodes).expect("launch Firefox");
        assert_eq!(p.app.as_deref(), Some("Firefox"));
    }

    #[test]
    fn open_app_with_chained_instruction_goes_to_model() {
        let nodes = vec![];
        assert!(try_fast_path("open Safari and search for cats", &nodes).is_none());
        assert!(try_fast_path("öffne Mail und schreib eine Nachricht", &nodes).is_none());
    }

    // --- press key -----------------------------------------------------------

    #[test]
    fn press_key_matches() {
        let nodes = vec![];
        let p = try_fast_path("press cmd+t", &nodes).expect("press cmd+t");
        assert_eq!(p.action, "key");
        assert_eq!(p.key.as_deref(), Some("cmd+t"));

        let p = try_fast_path("press return", &nodes).expect("press return");
        assert_eq!(p.key.as_deref(), Some("return"));

        let p = try_fast_path("drücke escape", &nodes).expect("drücke escape");
        assert_eq!(p.key.as_deref(), Some("escape"));

        let p = try_fast_path("press cmd+shift+n", &nodes).expect("press cmd+shift+n");
        assert_eq!(p.key.as_deref(), Some("cmd+shift+n"));
    }

    #[test]
    fn press_key_rejects_invalid_keys() {
        assert!(!is_valid_key("cmd+"));
        assert!(!is_valid_key("cmd+shift+alt+ctrl+x"));
        assert!(!is_valid_key("some random text"));
        assert!(!is_valid_key(""));
        assert!(is_valid_key("cmd+t"));
        assert!(is_valid_key("return"));
        assert!(is_valid_key("cmd+shift+]"));
    }

    // --- type ----------------------------------------------------------------

    #[test]
    fn type_quoted_text_matches() {
        let nodes = vec![];
        let p = try_fast_path("type \"hello world\"", &nodes).expect("type quoted");
        assert_eq!(p.action, "type");
        assert_eq!(p.text.as_deref(), Some("hello world"));

        let p = try_fast_path("tippe \"Hallo\"", &nodes).expect("tippe quoted");
        assert_eq!(p.text.as_deref(), Some("Hallo"));
    }

    #[test]
    fn type_unquoted_goes_to_model() {
        let nodes = vec![];
        // Unquoted: what exactly to type is ambiguous.
        assert!(try_fast_path("type hello world", &nodes).is_none());
        assert!(try_fast_path("type the address", &nodes).is_none());
    }

    // --- click element -------------------------------------------------------

    #[test]
    fn click_unambiguous_element_matches() {
        let nodes = vec![
            node("Save", "AXButton"),
            node("Cancel", "AXButton"),
        ];
        let p = try_fast_path("click Save", &nodes).expect("click Save");
        assert_eq!(p.action, "click");
        assert_eq!(p.goal, "Save");
    }

    #[test]
    fn click_ambiguous_element_goes_to_model() {
        let nodes = vec![
            node_with_id("OK", "AXButton", 1),
            node_with_id("OK", "AXButton", 2),
        ];
        // Two elements with the same label — the tree does not decide.
        assert!(try_fast_path("click OK", &nodes).is_none());
    }

    #[test]
    fn click_missing_element_goes_to_model() {
        let nodes = vec![node("Save", "AXButton")];
        assert!(try_fast_path("click Nonexistent", &nodes).is_none());
    }

    #[test]
    fn click_key_chord_is_not_an_element() {
        let nodes = vec![node("Save", "AXButton")];
        // "press cmd+t" is a key press, not an element click.
        assert!(try_fast_path("press cmd+t", &nodes).is_none()
            || try_fast_path("press cmd+t", &nodes).unwrap().action == "key");
    }

    // --- fail closed ----------------------------------------------------------

    #[test]
    fn unknown_commands_go_to_model() {
        let nodes = vec![node("Save", "AXButton")];
        assert!(try_fast_path("what is the weather", &nodes).is_none());
        assert!(try_fast_path("write a poem about cats", &nodes).is_none());
        assert!(try_fast_path("", &nodes).is_none());
        assert!(try_fast_path("  ", &nodes).is_none());
    }

    #[test]
    fn empty_goal_returns_none() {
        assert!(try_fast_path("", &[]).is_none());
    }
}
