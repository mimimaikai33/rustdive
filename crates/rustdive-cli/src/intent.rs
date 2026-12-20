//! Words into steps: the router the composer uses to turn one sentence into
//! something this Mac can do — fast, and with the same gate underneath.
//!
//! The split is deliberate. A small set of phrases is recognised locally in
//! microseconds ("new tab", "close the window", "open Safari", "scroll down",
//! "type …", "press return", "open X and new tab"); everything else that looks
//! like an instruction goes through `run`'s ranking and gate unchanged, and a
//! real question goes to the chat model. No model decides anything here: the
//! router only names the keys, `run` and the service still press through the
//! gate, the brake and the journal.

use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

#[derive(Clone, Debug, PartialEq)]
pub enum Step {
    /// Open (or bring to front) an installed app. `goal` is the sentence the
    /// person said, used as a fallback when the app name does not resolve to an
    /// installed application ("open a new tab" -> `run`).
    Launch { app: String, goal: String },
    /// A key or key combination, e.g. `cmd+t`, `return`.
    Key { combo: String },
    /// Type text into whatever has the focus.
    Type { text: String },
    /// A wheel event: positive `dy` scrolls up, negative scrolls down.
    Scroll { dx: i32, dy: i32 },
    /// One goal through `run` in the app in front: rank, gate, press, verify.
    Run { goal: String },
    /// Compose a post in the LinkedIn or X composer and fill it with the text
    /// (dictated or drafted); the human reviews and posts. Nothing is published.
    Post {
        platform: String,
        topic: String,
        body: Option<String>,
    },
    /// Write content the person asked for (a poem, a message, a summary): the
    /// model drafts it and the text is typed into the app in front.
    Draft { prompt: String },
    /// Open a web address in the default browser (a site, or a search query).
    OpenUrl { url: String },
    /// Read the mailbox on screen and recommend which message to answer first
    /// and what to say — text on the card, presses nothing.
    MailCheck,
    /// Draft a reply to the email on screen and put it on the clipboard: the
    /// person pastes it into the reply field or reads it on the card.
    MailReply { instruction: String },
    /// Put the reply draft this process wrote into a focused reply field (when
    /// it is not there yet) and press the window's Send control.
    MailSend,
    /// Bring the one window of the app in front whose title matches to the
    /// front, and confirm it is the focused window before anything is pressed
    /// in it.
    FocusWindow { title: String },
    /// Highlight where an element is on screen: points, presses nothing.
    Show {
        goal: String,
        shape: String,
        color: String,
    },
}

impl Step {
    pub fn label(&self) -> String {
        match self {
            Step::Launch { app, .. } => format!("open {app}"),
            Step::Key { combo } => combo.clone(),
            Step::Type { text } => format!("type {}", text.chars().take(24).collect::<String>()),
            Step::Scroll { dy, .. } if *dy < 0 => "scroll down".into(),
            Step::Scroll { dy, .. } if *dy > 0 => "scroll up".into(),
            Step::Scroll { .. } => "scroll".into(),
            Step::Run { goal } => goal.clone(),
            Step::Post { platform, .. } => format!("compose {platform} post"),
            Step::Draft { prompt } => {
                format!("write {}", prompt.chars().take(24).collect::<String>())
            }
            Step::OpenUrl { url } => format!("open {}", web_site(url)),
            Step::MailCheck => "check mail".into(),
            Step::MailReply { .. } => "draft reply".into(),
            Step::MailSend => "send reply".into(),
            Step::FocusWindow { title } => format!("window {title}"),
            Step::Show { goal, .. } => {
                format!("show {}", goal.chars().take(24).collect::<String>())
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Plan {
    pub steps: Vec<Step>,
    pub summary: String,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Route {
    Stop,
    Help,
    /// Clear the composer's session memory (last result/context).
    Reset,
    Empty,
    /// A full sentence the rules could not place: neither fast command, nor
    /// imperative, nor question, nor acknowledgement. The caller may ask a
    /// model whether it is an instruction, a question or plain talk.
    Unknown(String),
    Answer(String),
    Act(Plan),
}

/// A step that ran and whether it was accepted.
#[derive(Clone, Debug)]
pub struct Done {
    pub label: String,
    pub ok: bool,
}

/// What the composer shows and speaks after a plan ran.
#[derive(Clone, Debug)]
pub struct Outcome {
    pub ok: bool,
    pub text: String,
    pub note: String,
    pub trace: Vec<Done>,
    pub ms: f64,
}

const STOP_WORDS: &[&str] = &[
    "stop",
    "stop it",
    "stop that",
    "halt",
    "cancel",
    "cancel that",
    "abort",
    "quiet",
    "stopp",
    "stoppe",
    "anhalten",
    "halt an",
    "halt stopp",
    "abbrechen",
    "abbruch",
    "ruhe",
    "sei still",
    "still",
    "sei leise",
    "nicht sprechen",
    "nicht vorlesen",
    "hör auf zu sprechen",
    "hoer auf zu sprechen",
    "aufhören zu sprechen",
    "be quiet",
    "be silent",
    "silence",
    "shut up",
    "stop talking",
    "stop speaking",
];

/// Whole-sentence acknowledgements: words a person says back while working
/// that are not a request. Answering "Okay." with a model and a voice is the
/// assistant talking to itself, so these stay silent.
const ACK_WORDS: &[&str] = &[
    "ok",
    "okay",
    "okey",
    "alright",
    "all right",
    "danke",
    "danke schön",
    "danke schoen",
    "dankeschön",
    "vielen dank",
    "thanks",
    "thank you",
    "genau",
    "stimmt",
    "passt",
    "gut",
    "super",
    "perfekt",
    "perfect",
    "great",
    "nice",
    "cool",
    "alles klar",
    "klar",
    "ja",
    "jep",
    "jup",
    "yes",
    "yep",
    "nein",
    "nope",
    "no",
    "hmm",
    "hm",
    "äh",
    "aeh",
    "uh",
    "ach so",
    "verstehe",
    "sicher",
    "bitte",
];

/// When the composer may read something aloud.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VoiceMode {
    /// Default: the composer only listens. Answers, results and recommendations
    /// stay text on the card; nothing is read into the microphone.
    Never,
    /// Answers to questions are spoken, executed actions are not.
    Asked,
    /// Every result is read aloud.
    Always,
}

/// Whether a recommendation is offered after the user has been silent, and how.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Proactive {
    Off,
    Card,
    Voice,
}

fn option_from_config(key: &str) -> Option<String> {
    let text = std::fs::read_to_string(crate::config::config_path()).ok()?;
    let v: Value = serde_json::from_str(&text).ok()?;
    v.get(key).and_then(|k| k.as_str()).map(str::to_string)
}

/// `RUSTDIVE_SPEAK=asked|always|never`, else `"speak"` in config.json, else
/// `Never` — the composer stays quiet unless told otherwise. An unknown value
/// falls back to the default rather than guessing.
pub fn voice_mode_from(env: Option<&str>, config: Option<&str>) -> VoiceMode {
    let pick = env.or(config).unwrap_or("").trim().to_lowercase();
    match pick.as_str() {
        "always" | "all" | "narrate" => VoiceMode::Always,
        "asked" | "answers" | "auto" => VoiceMode::Asked,
        _ => VoiceMode::Never,
    }
}

pub fn voice_mode() -> VoiceMode {
    let env = std::env::var("RUSTDIVE_SPEAK").ok();
    let cfg = option_from_config("speak");
    voice_mode_from(env.as_deref(), cfg.as_deref())
}

/// An executed action is read aloud only in `Always` mode — never by default.
pub fn speaks_actions(mode: VoiceMode) -> bool {
    mode == VoiceMode::Always
}

/// A question or an explicit request is answered in a voice unless muted.
pub fn speaks_answer(mode: VoiceMode) -> bool {
    mode != VoiceMode::Never
}

/// `RUSTDIVE_PROACTIVE=off|card|voice`, else `"proactive"` in config.json,
/// else `Card`: a recommendation after a silence is a small text popup, never
/// read into the microphone unless asked for.
pub fn proactive_from(env: Option<&str>, config: Option<&str>) -> Proactive {
    let pick = env.or(config).unwrap_or("").trim().to_lowercase();
    match pick.as_str() {
        "off" | "none" | "0" => Proactive::Off,
        "voice" | "speak" | "on" => Proactive::Voice,
        _ => Proactive::Card,
    }
}

pub fn proactive_mode() -> Proactive {
    let env = std::env::var("RUSTDIVE_PROACTIVE").ok();
    let cfg = option_from_config("proactive");
    proactive_from(env.as_deref(), cfg.as_deref())
}

/// "lies das vor", "read it", "sag mir was du gemacht hast": a request to have
/// the last result read back instead of asking a model about it.
pub fn readback_request(text: &str) -> bool {
    let low = plain(text);
    let keys: &[&str] = &[
        "lies vor",
        "lies das vor",
        "lies es vor",
        "lies mir das vor",
        "vorlesen",
        "read it",
        "read that",
        "read it aloud",
        "read that aloud",
        "say it",
        "say it again",
        "sag es",
        "sag es nochmal",
        "sag mir was du gemacht hast",
        "what did you do",
        "what have you done",
    ];
    keys.iter()
        .any(|k| low == *k || low.starts_with(&format!("{k} ")) || low.contains(&format!(" {k}")))
}

/// Does this screen text read like an email someone is looking at? Two distinct
/// header/compose markers — one word alone ("Mail", "to:") is everywhere.
pub fn looks_like_email(text: &str) -> bool {
    let low = text.to_lowercase();
    let markers: &[&str] = &[
        "betreff",
        "subject:",
        "subject ",
        "antworten",
        "reply",
        "weiterleiten",
        "forward",
        "von:",
        "gesendet:",
        "an:",
        "from:",
        "sent:",
        "to:",
        "cc:",
        "inbox",
        "posteingang",
    ];
    markers.iter().filter(|m| low.contains(**m)).count() >= 2
}

const HELP_WORDS: &[&str] = &[
    "help",
    "what can you do",
    "what can i say",
    "what do you do",
    "hilfe",
    "was kannst du",
    "was kann ich sagen",
    "wie funktioniert das",
];

const QUESTION_WORDS: &[&str] = &[
    "wie", "was", "warum", "wann", "wo", "wer", "wieso", "weshalb", "welche", "welcher", "welches",
    "how", "what", "why", "when", "where", "who", "which",
];

const WAKE: &[&str] = &[
    "hey",
    "hallo",
    "hi",
    "ok",
    "okay",
    "bitte",
    "kannst du",
    "könntest du",
    "würdest du",
    "für mich",
    "für dich",
    "mal",
    "einfach",
    "doch",
    "schnell",
];

/// Lowercase, trimmed, final punctuation dropped, inner spaces collapsed.
fn plain(text: &str) -> String {
    let low = text.trim().to_lowercase();
    let trimmed = low.trim_end_matches(['.', '!', '?', '…', ',', ';', ':']);
    trimmed.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Removes greeting/filler words from the ends. Leading fillers are the wake
/// words; trailing ones only "bitte"/"mal"/"doch" — a trailing "hallo" is
/// content ("schreib hallo"), not a greeting.
fn strip_wake(text: &str) -> &str {
    const TAIL: &[&str] = &["bitte", "mal", "doch"];
    let mut s = text.trim();
    s = s.trim_end_matches(['.', '!', '?', '…', ',', ';']);
    loop {
        let low = s.to_lowercase();
        let mut changed = false;
        for w in WAKE {
            let pattern = format!("{w} ");
            if low.starts_with(&pattern) {
                let cut = w.len() + 1;
                if s.is_char_boundary(cut) {
                    s = s[cut..].trim_start();
                    changed = true;
                    break;
                }
            }
        }
        if !changed {
            for w in TAIL {
                let tail = format!(" {w}");
                if low.ends_with(&tail) && low.len() > tail.len() {
                    let cut = low.len() - tail.len();
                    if s.is_char_boundary(cut) {
                        s = s[..cut].trim_end();
                        changed = true;
                        break;
                    }
                }
            }
        }
        if !changed {
            break;
        }
    }
    s
}

/// Drops trailing conjunctions and separators from a sentence that is still
/// growing or was cut mid-clause: "Öffne Safari und" is "Öffne Safari", not an
/// app called "safari und".
fn trim_dangling(text: &str) -> &str {
    const TAILS: &[&str] = &[
        " und",
        " and",
        " oder",
        " or",
        " dann",
        " then",
        " danach",
        " afterwards",
        ",",
        ";",
        ":",
    ];
    let mut current = text.trim();
    loop {
        let low = current.to_lowercase();
        let mut changed = false;
        for tail in TAILS {
            if low.ends_with(tail) && low.len() > tail.len() {
                let cut = current.len() - tail.len();
                if current.is_char_boundary(cut) {
                    current = current[..cut].trim_end();
                    changed = true;
                    break;
                }
            }
        }
        if !changed {
            break;
        }
    }
    current
}

fn is_question(low: &str) -> bool {
    if low.ends_with('?') {
        return true;
    }
    low.split_whitespace()
        .next()
        .is_some_and(|w| QUESTION_WORDS.contains(&w))
}

/// Broader than `chat::wants_action`: an instruction with an imperative verb
/// that the fast table did not name still goes to `run`, never to the chat
/// model's prose.
fn looks_like_command(low: &str) -> bool {
    const IMPERATIVES: &[&str] = &[
        "mach",
        "tue",
        "geh",
        "schreib",
        "schreibe",
        "tippe",
        "drück",
        "druecke",
        "klick",
        "klicke",
        "wähle",
        "waehle",
        "scroll",
        "scrolle",
        "ziehe",
        "kopiere",
        "füge",
        "fuege",
        "prüfe",
        "pruefe",
        "prüf",
        "lies",
        "lese",
        "antworte",
        "beantworte",
        "entwirf",
        "entwerfe",
        "verfasse",
        "sende",
        "schicke",
        "erstelle",
        "erzeuge",
        "fülle",
        "fuelle",
        "trage",
        "spiele",
        "pausiere",
        "mache",
        "erledige",
        "zeige",
        "zeig",
        "öffne",
        "oeffne",
        "suche",
        "finde",
        "gehe",
        "springe",
        "wische",
        "speichere",
        "lösche",
        "loesche",
        "beende",
        "schließe",
        "schliesse",
        "starte",
        "wechsle",
        "minimiere",
        "aktiviere",
        "nimm",
        "setz",
        "schalte",
        "hol",
        "ruf",
        "ändere",
        "aendere",
        "bewege",
        "markiere",
        "ausschneiden",
        "einfügen",
        "kopieren",
        "speichern",
        "suchen",
        "finde",
        "click",
        "type",
        "press",
        "scroll",
        "open",
        "close",
        "save",
        "copy",
        "paste",
        "delete",
        "select",
        "switch",
        "launch",
        "quit",
        "move",
        "drag",
        "fill",
        "goto",
        "go",
        "check",
        "read",
        "reply",
        "answer",
        "draft",
        "compose",
        "send",
        "search",
        "look",
        "play",
        "pause",
        "resume",
        "create",
        "make",
        "fill",
        "book",
        "order",
        "buy",
        "pay",
        "call",
        "download",
        "upload",
        "share",
        "forward",
        "archive",
        "summarize",
        "summarise",
        "translate",
        "find",
        "show",
        "bring",
        "switch",
        "close",
        "print",
        "add",
        "remove",
        "edit",
        "open",
        "start",
    ];
    if crate::chat::wants_action(low) {
        return true;
    }
    let first = low.split_whitespace().next().unwrap_or("");
    IMPERATIVES.contains(&first)
}

/// Splits a sentence at "und dann", "dann", "und", "and then", "and".
/// Only used when every part is a recognised command.
fn split_parts(text: &str) -> Option<Vec<String>> {
    const SEPS: &[&str] = &[
        " und dann ",
        " dann ",
        " danach ",
        " and then ",
        " und ",
        " and ",
        "; ",
    ];
    let low = text.to_lowercase();
    for sep in SEPS {
        if let Some(i) = low.find(sep) {
            let a = text[..i].trim();
            let b = text[i + sep.len()..].trim();
            if a.is_empty() || b.is_empty() {
                continue;
            }
            // Recursively allow three steps ("a, b und c").
            let mut parts = vec![a.to_string()];
            match split_parts(b) {
                Some(rest) => parts.extend(rest),
                None => parts.push(b.to_string()),
            }
            return Some(parts);
        }
    }
    None
}

/// The language the app itself speaks does not matter for a label table: both
/// spellings are listed, and the first that matches wins.
fn shortcut(low: &str) -> Option<(&'static str, &'static str)> {
    // (phrase, combo, human summary)
    const TABLE: &[(&str, &str, &str)] = &[
        ("neuer tab", "cmd+t", "New tab"),
        ("neuen tab", "cmd+t", "New tab"),
        ("neuen tab öffnen", "cmd+t", "New tab"),
        ("öffne einen neuen tab", "cmd+t", "New tab"),
        ("öffne neuen tab", "cmd+t", "New tab"),
        ("mach einen neuen tab", "cmd+t", "New tab"),
        ("mach einen neuen tab auf", "cmd+t", "New tab"),
        ("mach einen tab auf", "cmd+t", "New tab"),
        ("tab öffnen", "cmd+t", "New tab"),
        ("neue registerkarte", "cmd+t", "New tab"),
        ("new tab", "cmd+t", "New tab"),
        ("open a new tab", "cmd+t", "New tab"),
        ("open new tab", "cmd+t", "New tab"),
        ("schließe tab", "cmd+w", "Tab closed"),
        ("tab schließen", "cmd+w", "Tab closed"),
        ("close tab", "cmd+w", "Tab closed"),
        ("neues fenster", "cmd+n", "New window"),
        ("neues fenster öffnen", "cmd+n", "New window"),
        ("öffne ein neues fenster", "cmd+n", "New window"),
        ("new window", "cmd+n", "New window"),
        ("open a new window", "cmd+n", "New window"),
        ("fenster schließen", "cmd+w", "Window closed"),
        ("schließ das fenster", "cmd+w", "Window closed"),
        ("schließe das fenster", "cmd+w", "Window closed"),
        ("schliesse das fenster", "cmd+w", "Window closed"),
        ("mach das fenster zu", "cmd+w", "Window closed"),
        ("mach fenster zu", "cmd+w", "Window closed"),
        ("fenster zumachen", "cmd+w", "Window closed"),
        ("schließ fenster", "cmd+w", "Window closed"),
        ("close the window", "cmd+w", "Window closed"),
        ("close window", "cmd+w", "Window closed"),
        ("minimiere", "cmd+m", "Window minimized"),
        ("minimiere das fenster", "cmd+m", "Window minimized"),
        ("fenster minimieren", "cmd+m", "Window minimized"),
        ("minimize", "cmd+m", "Window minimized"),
        ("minimize window", "cmd+m", "Window minimized"),
        ("vollbild", "ctrl+cmd+f", "Fullscreen"),
        ("vollbild an", "ctrl+cmd+f", "Fullscreen"),
        ("vollbild aus", "ctrl+cmd+f", "Fullscreen"),
        ("fullscreen", "ctrl+cmd+f", "Fullscreen"),
        ("full screen", "ctrl+cmd+f", "Fullscreen"),
        ("neu laden", "cmd+r", "Reloaded"),
        ("seite neu laden", "cmd+r", "Reloaded"),
        ("seite aktualisieren", "cmd+r", "Reloaded"),
        ("aktualisieren", "cmd+r", "Reloaded"),
        ("reload", "cmd+r", "Reloaded"),
        ("refresh", "cmd+r", "Reloaded"),
        ("zurück", "cmd+[", "Back"),
        ("geh zurück", "cmd+[", "Back"),
        ("gehe zurück", "cmd+[", "Back"),
        ("zurück gehen", "cmd+[", "Back"),
        ("seite zurück", "cmd+[", "Back"),
        ("go back", "cmd+[", "Back"),
        ("back", "cmd+[", "Back"),
        ("vorwärts", "cmd+]", "Forward"),
        ("geh vorwärts", "cmd+]", "Forward"),
        ("vorwärts gehen", "cmd+]", "Forward"),
        ("go forward", "cmd+]", "Forward"),
        ("forward", "cmd+]", "Forward"),
        ("speichern", "cmd+s", "Saved"),
        ("speichere", "cmd+s", "Saved"),
        ("save", "cmd+s", "Saved"),
        ("speichern unter", "cmd+shift+s", "Save as"),
        ("save as", "cmd+shift+s", "Save as"),
        ("rückgängig", "cmd+z", "Undo"),
        ("mach das rückgängig", "cmd+z", "Undo"),
        ("undo", "cmd+z", "Undo"),
        ("wiederholen", "cmd+shift+z", "Redo"),
        ("redo", "cmd+shift+z", "Redo"),
        ("kopieren", "cmd+c", "Copied"),
        ("kopiere", "cmd+c", "Copied"),
        ("copy", "cmd+c", "Copied"),
        ("einfügen", "cmd+v", "Pasted"),
        ("füge ein", "cmd+v", "Pasted"),
        ("paste", "cmd+v", "Pasted"),
        ("ausschneiden", "cmd+x", "Cut"),
        ("schneide aus", "cmd+x", "Cut"),
        ("cut", "cmd+x", "Cut"),
        ("alles markieren", "cmd+a", "Selected all"),
        ("markiere alles", "cmd+a", "Selected all"),
        ("select all", "cmd+a", "Selected all"),
        ("suchen", "cmd+f", "Find"),
        ("suche", "cmd+f", "Find"),
        ("finden", "cmd+f", "Find"),
        ("finde", "cmd+f", "Find"),
        ("find", "cmd+f", "Find"),
        ("drucken", "cmd+p", "Print"),
        ("drucke", "cmd+p", "Print"),
        ("print", "cmd+p", "Print"),
        ("ganz nach oben", "cmd+up", "Top of page"),
        ("nach oben", "cmd+up", "Top of page"),
        ("ganz nach unten", "cmd+down", "End of page"),
        ("nach unten", "cmd+down", "End of page"),
    ];
    for (phrase, combo, summary) in TABLE {
        if low == *phrase {
            return Some((combo, summary));
        }
    }
    // "schließ das fenster" with "bitte" is handled by strip_wake already.
    None
}

fn scroll_cmd(low: &str) -> Option<(i32, i32, &'static str)> {
    const DOWN: &[&str] = &[
        "scroll runter",
        "scrolle runter",
        "scroll nach unten",
        "nach unten scrollen",
        "runter scrollen",
        "scroll down",
        "page down",
        "seite runter",
        "blätter runter",
        "blättere runter",
    ];
    const UP: &[&str] = &[
        "scroll hoch",
        "scroll rauf",
        "scrolle hoch",
        "scrolle rauf",
        "scroll nach oben",
        "nach oben scrollen",
        "hoch scrollen",
        "rauf scrollen",
        "scroll up",
        "page up",
        "seite hoch",
        "seite rauf",
        "blätter hoch",
        "blättere hoch",
    ];
    const LEFT: &[&str] = &[
        "scroll links",
        "scrolle links",
        "nach links scrollen",
        "scroll left",
    ];
    const RIGHT: &[&str] = &[
        "scroll rechts",
        "scrolle rechts",
        "nach rechts scrollen",
        "scroll right",
    ];
    if DOWN.contains(&low) {
        return Some((0, -6, "Scrolled down"));
    }
    if UP.contains(&low) {
        return Some((0, 6, "Scrolled up"));
    }
    if LEFT.contains(&low) {
        return Some((-6, 0, "Scrolled left"));
    }
    if RIGHT.contains(&low) {
        return Some((6, 0, "Scrolled right"));
    }
    None
}

fn key_name(word: &str) -> Option<&'static str> {
    match word.trim() {
        "enter" | "return" | "eingabe" => Some("return"),
        "escape" | "esc" => Some("escape"),
        "tab" => Some("tab"),
        "backspace" | "delete" | "löschen" | "loeschen" | "rücktaste" => Some("backspace"),
        "up" | "hoch" | "pfeil hoch" | "pfeil oben" | "arrow up" => Some("up"),
        "down" | "runter" | "pfeil runter" | "pfeil unten" | "arrow down" => Some("down"),
        "left" | "links" | "pfeil links" | "arrow left" => Some("left"),
        "right" | "rechts" | "pfeil rechts" | "arrow right" => Some("right"),
        "space" | "leertaste" => Some("space"),
        _ => None,
    }
}

fn clean_app_name(raw: &str) -> String {
    let mut words: Vec<&str> = raw.split_whitespace().collect();
    while let Some(first) = words.first() {
        let low = first.to_lowercase();
        if [
            "der", "die", "das", "den", "dem", "des", "einen", "eine", "einem", "einer", "ein",
        ]
        .contains(&low.as_str())
        {
            words.remove(0);
        } else {
            break;
        }
    }
    while let Some(last) = words.last() {
        let low = last.to_lowercase();
        if ["app", "applikation", "programm", "application", "anwendung"].contains(&low.as_str()) {
            words.pop();
        } else {
            break;
        }
    }
    words.join(" ")
}

/// Does the rest of "öffne …" / "mach … auf" name an app, or a sentence?
///
/// The fast path turns the words between the verb and the end into a launch.
/// That works for "öffne Safari" and fails for "öffne mir mal aktuelle
/// Fußball Nachrichten in Safari": `open -a` receives a sentence. A plausible
/// app name is short and carries no filler, preposition or verb that belongs
/// to a request; anything else is a sentence and belongs to the planner.
fn plausible_app_name(name: &str) -> bool {
    let cleaned = clean_app_name(name);
    if cleaned.is_empty() || cleaned.chars().count() > 40 {
        return false;
    }
    let words: Vec<String> = cleaned
        .split_whitespace()
        .map(|w| w.to_lowercase())
        .collect();
    if words.is_empty() || words.len() > 3 {
        return false;
    }
    const STOP: &[&str] = &[
        "mir",
        "mich",
        "mal",
        "bitte",
        "doch",
        "schnell",
        "kurz",
        "ne",
        "neue",
        "neuen",
        "neues",
        "neuer",
        "aktuelle",
        "aktuellen",
        "aktueller",
        "fußball",
        "fussball",
        "in",
        "im",
        "ins",
        "nach",
        "über",
        "ueber",
        "für",
        "fuer",
        "auf",
        "von",
        "mit",
        "und",
        "oder",
        "ein",
        "eine",
        "einen",
        "einem",
        "einer",
        "das",
        "der",
        "die",
        "den",
        "dem",
        "des",
        "new",
        "write",
        "schreib",
        "schreibe",
    ];
    !words.iter().any(|w| STOP.contains(&w.as_str()))
}

/// German display names to the canonical names LaunchServices answers to.
/// `open -Ra "Notizen"` fails on this system; `open -Ra "Notes"` works.
pub(crate) fn app_alias(name: &str) -> Option<&'static str> {
    let low = name.to_lowercase();
    let alias = match low.as_str() {
        "notizen" => "Notes",
        "taschenrechner" | "rechner" => "Calculator",
        "kalender" => "Calendar",
        "erinnerungen" => "Reminders",
        "nachrichten" | "imessage" => "Messages",
        "karten" => "Maps",
        "fotos" => "Photos",
        "musik" => "Music",
        "uhr" => "Clock",
        "wetter" => "Weather",
        "kontakte" => "Contacts",
        "systemeinstellungen" | "einstellungen" => "System Settings",
        "vorschau" => "Preview",
        "aktivitätsanzeige" | "aktivitaetsanzeige" => "Activity Monitor",
        "festplattendienstprogramm" => "Disk Utility",
        "terminal" => "Terminal",
        "textedit" => "TextEdit",
        "safari" => "Safari",
        "mail" => "Mail",
        "facetime" => "FaceTime",
        "finder" => "Finder",
        "podcasts" => "Podcasts",
        "home" => "Home",
        "bücher" | "buecher" => "Books",
        "fernsehen" => "TV",
        "app store" | "appstore" => "App Store",
        "schlüsselbundverwaltung" | "schluesselbundverwaltung" => "Keychain Access",
        "schriftartenverwaltung" => "Font Book",
        "farbmesser" => "Digital Color Meter",
        "screenshot" | "bildschirmfoto" => "Screenshot",
        _ => return None,
    };
    Some(alias)
}

/// Resolves a spoken app name to the argument `open -a` accepts. Pure name
/// lookup first, then a bundle scan so third-party apps and localized folder
/// names work too.
pub(crate) fn resolve_app(name: &str) -> Option<String> {
    let cleaned = clean_app_name(name);
    if cleaned.is_empty() {
        return None;
    }
    let key = cleaned.to_lowercase();
    if let Ok(cache) = resolve_cache().lock()
        && let Some(hit) = cache.get(&key)
    {
        return hit.clone();
    }
    let found = resolve_app_uncached(&cleaned);
    if let Ok(mut cache) = resolve_cache().lock() {
        cache.insert(key, found.clone());
    }
    found
}

fn resolve_cache() -> &'static std::sync::Mutex<HashMap<String, Option<String>>> {
    static CACHE: std::sync::OnceLock<std::sync::Mutex<HashMap<String, Option<String>>>> =
        std::sync::OnceLock::new();
    CACHE.get_or_init(|| std::sync::Mutex::new(HashMap::new()))
}

fn resolve_app_uncached(cleaned: &str) -> Option<String> {
    let canonical = app_alias(cleaned).map(str::to_string);
    let mut candidates = vec![canonical.clone().unwrap_or_else(|| cleaned.to_string())];
    if candidates[0] != cleaned {
        candidates.push(cleaned.to_string());
    }
    for c in &candidates {
        let out = std::process::Command::new("/usr/bin/open")
            .arg("-Ra")
            .arg(c)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
        if out.is_ok_and(|s| s.success()) {
            return Some(c.clone());
        }
    }
    // Bundle scan: exact stem, then spaced/case-insensitive.
    let norm = |s: &str| {
        s.to_lowercase()
            .chars()
            .filter(|c| c.is_alphanumeric())
            .collect::<String>()
    };
    let wanted = norm(&candidates[0]);
    let home = std::env::var_os("HOME").map(std::path::PathBuf::from);
    let mut dirs: Vec<std::path::PathBuf> = vec![
        "/Applications".into(),
        "/System/Applications".into(),
        "/System/Applications/Utilities".into(),
    ];
    if let Some(h) = home {
        dirs.push(h.join("Applications"));
    }
    for dir in dirs {
        let Ok(read) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in read.flatten() {
            let fname = entry.file_name().to_string_lossy().to_string();
            let Some(stem) = fname.strip_suffix(".app") else {
                continue;
            };
            if norm(stem) == wanted {
                return Some(entry.path().to_string_lossy().to_string());
            }
        }
    }
    None
}

/// "Schreib einen LinkedIn-Beitrag: …" / "Verfasse einen Post auf X über …" /
/// "write a LinkedIn post about …". The body after a colon or quotes is used
/// verbatim; otherwise the topic is drafted by the chat model at execution.
fn post_cmd(low: &str, original: &str) -> Option<Plan> {
    let has_any = |words: &[&str]| words.iter().any(|w| low.contains(w));
    let platform = if low.contains("linkedin") {
        "LinkedIn"
    } else if low.contains("twitter")
        || low.contains("tweet")
        || low.contains(" auf x ")
        || low.contains(" bei x ")
        || low.starts_with("x post")
        || low.starts_with("post auf x")
        || low.ends_with(" auf x")
    {
        "X"
    } else {
        return None;
    };
    let verb = [
        "schreib",
        "schreibe",
        "verfasse",
        "formuliere",
        "poste",
        "write",
        "draft",
        "compose",
    ]
    .iter()
    .any(|v| low.starts_with(v))
        || low.ends_with(" schreiben")
        || low.ends_with(" verfassen");
    let noun = has_any(&["beitrag", "post", "tweet", "artikel", "update"]);
    if !verb || !noun {
        return None;
    }
    // Dictated body after a colon, or inside quotes.
    let mut body: Option<String> = None;
    if let Some((_, after)) = original.split_once(':') {
        let b = after.trim().trim_matches('"').trim();
        if !b.is_empty() {
            body = Some(b.to_string());
        }
    }
    if body.is_none()
        && let Some(open) = original.find('"')
    {
        let rest = &original[open + 1..];
        if let Some(close) = rest.rfind('"') {
            let b = rest[..close].trim();
            if !b.is_empty() {
                body = Some(b.to_string());
            }
        }
    }
    // Topic after "über ", "zu ", "zum thema ", "about ".
    let mut topic = String::new();
    let low_orig = original.to_lowercase();
    for key in [
        " über ",
        " zum thema ",
        " zum thema:",
        " zu ",
        " about ",
        " on ",
    ] {
        if let Some(i) = low_orig.find(key) {
            let candidate = original[i + key.len()..]
                .trim()
                .trim_end_matches(['.', '?', '!']);
            if !candidate.is_empty() && candidate.len() < original.len() {
                topic = candidate.to_string();
                break;
            }
        }
    }
    Some(Plan {
        steps: vec![Step::Post {
            platform: platform.to_string(),
            topic,
            body,
        }],
        summary: format!("Draft on {platform}"),
    })
}

fn single_step(part: &str) -> Option<Plan> {
    let trimmed = trim_dangling(strip_wake(part.trim()));
    if trimmed.is_empty() {
        return None;
    }
    let low = plain(trimmed);
    if low.is_empty()
        || STOP_WORDS.contains(&low.as_str())
        || HELP_WORDS.contains(&low.as_str())
        || readback_request(trimmed)
        || wants_spoken_answer(&low)
    {
        return None;
    }

    if let Some(title) = window_request(trimmed) {
        return Some(Plan {
            steps: vec![Step::FocusWindow {
                title: title.clone(),
            }],
            summary: format!("Window {title}"),
        });
    }
    if let Some((combo, summary)) = shortcut(&low) {
        return Some(Plan {
            steps: vec![Step::Key {
                combo: combo.to_string(),
            }],
            summary: summary.to_string(),
        });
    }
    if let Some((dx, dy, summary)) = scroll_cmd(&low) {
        return Some(Plan {
            steps: vec![Step::Scroll { dx, dy }],
            summary: summary.to_string(),
        });
    }

    // "drück enter", "press return", "klicke enter"
    for prefix in ["drück ", "drücke ", "druecke ", "press ", "klicke "] {
        if let Some(rest) = low.strip_prefix(prefix) {
            if let Some(key) = key_name(rest) {
                if key == "space" {
                    return Some(Plan {
                        steps: vec![Step::Type { text: " ".into() }],
                        summary: "Space".into(),
                    });
                }
                return Some(Plan {
                    steps: vec![Step::Key {
                        combo: key.to_string(),
                    }],
                    summary: format!("Key {key}"),
                });
            }
            if rustdive_mac::input::chord(rest).is_some() {
                return Some(Plan {
                    steps: vec![Step::Key {
                        combo: rest.to_string(),
                    }],
                    summary: format!("Key {rest}"),
                });
            }
        }
    }

    // Quit an app: "beende Notizen" -> bring to front, then cmd+q.
    if let Some(app) = low
        .strip_prefix("beende ")
        .or_else(|| low.strip_prefix("quit "))
    {
        let name = clean_app_name(app);
        if !name.is_empty() {
            return Some(Plan {
                steps: vec![
                    Step::Launch {
                        app: name.clone(),
                        goal: trimmed.to_string(),
                    },
                    Step::Key {
                        combo: "cmd+q".into(),
                    },
                ],
                summary: format!("Quit {name}"),
            });
        }
    }
    if let Some(app) = low
        .strip_suffix(" beenden")
        .or_else(|| low.strip_suffix(" schließen"))
    {
        let name = clean_app_name(app);
        if !name.is_empty() && !["fenster", "tab", "seite"].contains(&name.to_lowercase().as_str())
        {
            return Some(Plan {
                steps: vec![
                    Step::Launch {
                        app: name.clone(),
                        goal: trimmed.to_string(),
                    },
                    Step::Key {
                        combo: "cmd+q".into(),
                    },
                ],
                summary: format!("Quit {name}"),
            });
        }
    }

    if let Some(plan) = post_cmd(&low, trimmed) {
        return Some(plan);
    }

    // Typing: "schreib hallo", "type hello into …". A trailing "und …" is
    // split before this function is called; a "in das feld X" tail names the
    // target and is not typed.
    let type_prefixes = ["schreib ", "schreibe ", "type ", "tippe ", "write "];
    for prefix in type_prefixes {
        if low.starts_with(prefix) {
            // "tippe auf Speichern" is a click, handled below.
            if prefix == "tippe " && low.starts_with("tippe auf ") {
                break;
            }
            let cut = prefix.len();
            let mut body = trimmed[cut..].trim().to_string();
            if let Some(low_body) = body
                .to_lowercase()
                .find(" in das feld ")
                .or_else(|| body.to_lowercase().find(" in das suchfeld "))
            {
                body = body[..low_body].trim().to_string();
            }
            body = body.trim_matches('"').to_string();
            if !body.is_empty() {
                // "Schreib ein Gedicht über …" asks for content to be written,
                // not for the instruction to be typed literally. "type …" and
                // "tippe …" stay literal dictation.
                let literal = matches!(prefix, "type " | "tippe ");
                if !literal && draft_request(&body) {
                    return Some(Plan {
                        steps: vec![Step::Draft { prompt: body }],
                        summary: "Drafted".into(),
                    });
                }
                return Some(Plan {
                    steps: vec![Step::Type { text: body }],
                    summary: "Typed".into(),
                });
            }
        }
    }

    if let Some(plan) = web_cmd(trimmed, &low) {
        return Some(plan);
    }

    // Click / act in the front app through `run`.
    const RUN_PREFIXES: &[&str] = &[
        "klick",
        "click",
        "tippe auf",
        "drück auf",
        "druecke auf",
        "press ",
        "wähle ",
        "waehle ",
    ];
    if RUN_PREFIXES.iter().any(|p| low.starts_with(p)) {
        return Some(Plan {
            steps: vec![Step::Run {
                goal: trimmed.to_string(),
            }],
            // Named apart from a planner goal: a single-target click that
            // misses is reported, not handed to the multi-step planner.
            summary: "Click".into(),
        });
    }

    // Launch an installed app. The rest after the verb must look like an app
    // name; a full request ("öffne mir mal aktuelle Fußball Nachrichten in
    // Safari") falls through to the planner instead of being passed to `open -a`.
    for prefix in ["öffne ", "oeffne ", "open ", "launch ", "starte ", "start "] {
        if let Some(rest) = low.strip_prefix(prefix) {
            if [
                "das fenster",
                "neuen tab",
                "einen neuen tab",
                "ein neues fenster",
            ]
            .contains(&rest)
            {
                break;
            }
            let name = clean_app_name(rest);
            if !plausible_app_name(&name) {
                break;
            }
            return Some(Plan {
                steps: vec![Step::Launch {
                    app: name.clone(),
                    goal: trimmed.to_string(),
                }],
                summary: format!("Open {name}"),
            });
        }
    }
    if let Some(rest) = low
        .strip_prefix("mach ")
        .and_then(|r| r.strip_suffix(" auf"))
    {
        let name = clean_app_name(rest);
        if plausible_app_name(&name) {
            return Some(Plan {
                steps: vec![Step::Launch {
                    app: name.clone(),
                    goal: trimmed.to_string(),
                }],
                summary: format!("Open {name}"),
            });
        }
    }
    if let Some(app) = low
        .strip_suffix(" öffnen")
        .or_else(|| low.strip_suffix(" starten"))
    {
        let name = clean_app_name(app);
        if plausible_app_name(&name) {
            return Some(Plan {
                steps: vec![Step::Launch {
                    app: name.clone(),
                    goal: trimmed.to_string(),
                }],
                summary: format!("Open {name}"),
            });
        }
    }

    if crate::chat::wants_action(trimmed) || looks_like_command(&low) {
        return Some(Plan {
            steps: vec![Step::Run {
                goal: trimmed.to_string(),
            }],
            summary: "Action".into(),
        });
    }
    None
}

/// The host part of a URL, without `www.` — what the card names.
fn web_site(url: &str) -> String {
    let rest = url.split_once("://").map(|(_, r)| r).unwrap_or(url);
    let host = rest.split('/').next().unwrap_or(rest);
    host.trim_start_matches("www.").to_string()
}

/// Percent-encodes a search query for a URL (`+` for spaces).
/// A Google search URL for a query, for the planner's `search` action.
pub(crate) fn search_url(query: &str) -> String {
    format!(
        "https://www.google.com/search?q={}",
        url_encode(query.trim())
    )
}

fn url_encode(text: &str) -> String {
    let mut out = String::new();
    for byte in text.as_bytes() {
        match *byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(*byte as char);
            }
            b' ' => out.push('+'),
            other => out.push_str(&format!("%{other:02X}")),
        }
    }
    out
}

/// Well-known sites a person names without a dot, lower-case.
fn known_site(name: &str) -> Option<&'static str> {
    Some(match name {
        "google" => "https://www.google.com",
        "google maps" | "maps" => "https://www.google.com/maps",
        "youtube" => "https://www.youtube.com",
        "gmail" => "https://mail.google.com",
        "wikipedia" => "https://de.wikipedia.org",
        "amazon" => "https://www.amazon.de",
        "github" => "https://github.com",
        "bing" => "https://www.bing.com",
        "duckduckgo" => "https://duckduckgo.com",
        "spiegel" | "spiegel online" => "https://www.spiegel.de",
        "tagesschau" => "https://www.tagesschau.de",
        "wetter" | "wetter.de" => "https://www.wetter.de",
        "heise" => "https://www.heise.de",
        "x" | "twitter" => "https://x.com",
        "linkedin" => "https://www.linkedin.com",
        "instagram" => "https://www.instagram.com",
        "facebook" => "https://www.facebook.com",
        "reddit" => "https://www.reddit.com",
        "netflix" => "https://www.netflix.com",
        "ebay" => "https://www.ebay.de",
        "kleinanzeigen" => "https://www.kleinanzeigen.de",
        "chatgpt" => "https://chatgpt.com",
        _ => return None,
    })
}

/// Turns "google", "example.com" or "https://…" into a URL; `None` when it is
/// not a site or address at all (an app name stays an app name).
fn site_url(rest: &str) -> Option<String> {
    let rest = rest.trim().trim_matches(|c: char| matches!(c, '"' | '\''));
    if rest.is_empty() || rest.contains(' ') {
        return None;
    }
    let low = rest.to_lowercase();
    if low.starts_with("http://") || low.starts_with("https://") {
        return Some(rest.to_string());
    }
    if let Some(url) = known_site(&low) {
        return Some(url.to_string());
    }
    let host = low.trim_end_matches('/');
    if host.contains('.')
        && !host.starts_with('.')
        && !host.ends_with('.')
        && host
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | ':' | '/'))
    {
        return Some(format!("https://{rest}"));
    }
    None
}

fn google_search(query: &str) -> Plan {
    let mut query = query.trim().trim_matches(|c: char| matches!(c, '"' | '\''));
    for tail in [
        " in google",
        " on google",
        " bei google",
        " auf google",
        " im internet",
        " on the internet",
        " im web",
        " on the web",
    ] {
        if let Some(stripped) = query.strip_suffix(tail) {
            query = stripped.trim();
        }
    }
    query = query
        .strip_prefix("dem ")
        .or_else(|| query.strip_prefix("der "))
        .or_else(|| query.strip_prefix("den "))
        .or_else(|| query.strip_prefix("die "))
        .or_else(|| query.strip_prefix("das "))
        .or_else(|| query.strip_prefix("einem "))
        .or_else(|| query.strip_prefix("einer "))
        .or_else(|| query.strip_prefix("the "))
        .unwrap_or(query);
    let url = format!(
        "https://www.google.com/search?q={}",
        url_encode(query.trim())
    );
    Plan {
        steps: vec![Step::OpenUrl { url }],
        summary: format!("Search: {}", query.trim()),
    }
}

/// Web navigation and web search: "geh auf Google", "go on Google",
/// "öffne example.com", "suche nach dem Wetter", "google Wetter", "search for
/// news". `low` is the lower-case normalized sentence, `original` the trimmed
/// one (only its length matters for cutting prefixes — both share the words).
fn web_cmd(original: &str, low: &str) -> Option<Plan> {
    let _ = original;
    // Search first: the longest, more specific prefixes win.
    const SEARCH_PREFIXES: &[&str] = &[
        "suche im internet nach ",
        "suche im web nach ",
        "suche bei google nach ",
        "suche auf google nach ",
        "suche mit google nach ",
        "such im internet nach ",
        "such bei google nach ",
        "search google for ",
        "search the web for ",
        "search on google for ",
        "search google ",
        "google nach ",
        "googel nach ",
        "google for ",
        "google ",
        "googel ",
        "suche nach ",
        "such nach ",
        "search for ",
        "search ",
        "recherchiere nach ",
        "recherchiere zu ",
        "recherchiere ",
        "schlag nach ",
        "look up ",
    ];
    for prefix in SEARCH_PREFIXES {
        if let Some(query) = low.strip_prefix(prefix) {
            let q = query.trim();
            if !q.is_empty() {
                return Some(google_search(q));
            }
        }
    }
    // Direct navigation: "geh auf Google", "go on google.com", "open X".
    const NAV_PREFIXES: &[&str] = &[
        "geh auf ",
        "gehe auf ",
        "geh zu ",
        "gehe zu ",
        "geh nach ",
        "gehe nach ",
        "go on ",
        "go to ",
        "navigate to ",
        "navigiere zu ",
        "ruf ",
        "rufe ",
        "öffne die seite ",
        "oeffne die seite ",
        "öffne die website ",
        "oeffne die website ",
        "zeig mir ",
        "zeige mir ",
        "open the page ",
        "open the website ",
        "open site ",
        "open url ",
        "open ",
        "öffne ",
        "oeffne ",
    ];
    for prefix in NAV_PREFIXES {
        if let Some(rest) = low.strip_prefix(prefix)
            && let Some(url) = site_url(rest)
        {
            return Some(Plan {
                summary: format!("Open {}", web_site(&url)),
                steps: vec![Step::OpenUrl { url }],
            });
        }
    }
    // "mach google auf" / "make google open"?
    if let Some(rest) = low
        .strip_prefix("mach ")
        .and_then(|r| r.strip_suffix(" auf"))
        && let Some(url) = site_url(rest)
    {
        return Some(Plan {
            steps: vec![Step::OpenUrl { url: url.clone() }],
            summary: format!("Open {}", web_site(&url)),
        });
    }
    None
}

/// Does the sentence talk about a mailbox ("Mail", "E-Mail", "Postfach")?
pub fn has_mail_word(low: &str) -> bool {
    ["mail", "postfach", "posteingang", "inbox", "postkorb"]
        .iter()
        .any(|w| low.contains(w))
}

/// "prüfe meine E-Mails", "check my mail", "was steht in meinen E-Mails": read
/// the mailbox and recommend what to answer first.
pub fn mail_check_request(low: &str) -> bool {
    if !has_mail_word(low) {
        return false;
    }
    const VERBS: &[&str] = &[
        "prüf",
        "pruef",
        "check",
        "schau",
        "guck",
        "look",
        "zeig",
        "show",
        "überblick",
        "ueberblick",
        "triage",
        "was steht",
        "was gibt",
        "was ist neu",
        "anything new",
        "any new",
        "neue mails",
        "neue e-mails",
        "neue emails",
    ];
    VERBS.iter().any(|v| low.contains(v))
}

/// "antworte auf die erste E-Mail", "reply to the first email": a reply draft
/// instead of an open-ended planner goal.
pub fn mail_reply_request(low: &str) -> Option<String> {
    if !has_mail_word(low) || low.contains("vorlesen") || low.contains("aloud") {
        return None;
    }
    const PREFIXES: &[&str] = &[
        "antworte auf",
        "antworte der",
        "antworte dem",
        "beantworte",
        "antwort schreiben",
        "antwort verfassen",
        "schreib eine antwort",
        "schreibe eine antwort",
        "reply to",
        "respond to",
        "answer the email",
        "answer the mail",
        "write a reply",
        "draft a reply",
    ];
    if !PREFIXES.iter().any(|p| low.contains(p)) {
        return None;
    }
    // What the person wants to say beyond the command itself: "… und sag, dass
    // ich morgen komme" / "… and tell him I will be late".
    for sep in [" und ", " and ", ", dass ", " sag ", " tell ", " saying "] {
        if let Some((_, tail)) = low.split_once(sep) {
            let tail = tail.trim();
            if tail.chars().count() >= 4 {
                return Some(tail.to_string());
            }
        }
    }
    Some(String::new())
}

/// "sende die Antwort", "send the reply": sentences that only press Send.
const SEND_PHRASES: &[&str] = &[
    "sende sie ab",
    "sende sie",
    "sende ab",
    "sende die antwort",
    "sende die antwort ab",
    "sende die e-mail",
    "sende die e-mail ab",
    "sende die mail",
    "sende die mail ab",
    "sende die email",
    "sende die email ab",
    "schick sie ab",
    "schicke sie ab",
    "schick die antwort ab",
    "schicke die antwort ab",
    "schick die e-mail ab",
    "schicke die e-mail ab",
    "schick die mail ab",
    "schicke die mail ab",
    "abschicken",
    "absenden",
    "antwort abschicken",
    "antwort absenden",
    "antwort senden",
    "mail abschicken",
    "e-mail abschicken",
    "send it",
    "send it off",
    "send the reply",
    "send the answer",
    "send the email",
    "send the e-mail",
    "send the mail",
    "send reply",
    "send",
];

/// Is this whole sentence a send command? Filler at the ends is ignored.
pub fn is_send_command(text: &str) -> bool {
    let mut p = plain(strip_wake(text));
    for tail in [
        " bitte", " mal", " doch", " jetzt", " please", " now", " gleich",
    ] {
        if let Some(stripped) = p.strip_suffix(tail) {
            p = stripped.trim().to_string();
            break;
        }
    }
    SEND_PHRASES.contains(&p.as_str())
}

/// "sende die Antwort", "send the reply": press Send on the reply that is in
/// the app (or on the draft this process wrote, see `send_mail_reply`).
pub fn mail_send_request(text: &str) -> bool {
    is_send_command(text)
}

/// "wechsle zum Fenster Einkaufsliste", "switch to the window Invoices": bring
/// that window of the app in front to the front. The title is the rest of the
/// sentence; whether it names exactly one window is decided when the step runs,
/// against the app's own window list.
pub fn window_request(text: &str) -> Option<String> {
    let low = text.trim().to_lowercase();
    const PREFIXES: &[&str] = &[
        "wechsle zum fenster ",
        "wechsle ins fenster ",
        "wechsle in das fenster ",
        "wechsle zu dem fenster ",
        "geh zum fenster ",
        "gehe zum fenster ",
        "geh in das fenster ",
        "gehe in das fenster ",
        "aktiviere das fenster ",
        "fokussiere das fenster ",
        "switch to the window ",
        "switch to window ",
        "focus the window ",
        "focus window ",
        "raise the window ",
        "bring up the window ",
    ];
    for p in PREFIXES {
        if low.starts_with(p) {
            let rest = &text[p.len()..];
            let mut title = rest
                .trim()
                .trim_end_matches(['.', '!', '?', '…'])
                .trim()
                .trim_matches(['"', '\''])
                .trim();
            let low_t = title.to_lowercase();
            for tail in [" bitte", " please", " mal"] {
                if low_t.ends_with(tail) {
                    title = title[..title.len() - tail.len()].trim();
                    break;
                }
            }
            if !title.is_empty() {
                return Some(title.to_string());
            }
        }
    }
    None
}

/// Shares of the "reply" and "mail" vocabulary, for a Draft step that should
/// read the visible email instead of inventing from the instruction alone.
pub fn mail_draft_request(text: &str) -> bool {
    let low = text.to_lowercase();
    has_mail_word(&low)
        && ["antwort", "reply", "antworten", "beantworten"]
            .iter()
            .any(|w| low.contains(w))
}

/// The last reply draft this process wrote for the mailbox on screen.
///
/// Only a draft that came from here is ever pasted into a reply field on
/// "send the reply": text the person copied from somewhere else is never
/// typed into an app.
static LAST_DRAFT: Mutex<Option<String>> = Mutex::new(None);

/// Where the MailReply draft was put: on the clipboard, or nowhere because
/// the clipboard held something that is not plain text.
static DRAFT_ON_CLIPBOARD: AtomicBool = AtomicBool::new(false);

/// The plain-text clipboard the draft replaced, saved once and put back after
/// the reply was pasted or sent. Outer `None` means nothing is pending.
static CLIPBOARD_BACKUP: Mutex<Option<Option<String>>> = Mutex::new(None);

/// Whether `osascript -e 'clipboard info'` describes plain text only.
///
/// The output is `type, bytes, type, bytes …`. Text clipboards list only the
/// four text spellings; an image or file clipboard lists at least one other
/// type, and putting a draft over it would destroy data `pbcopy` cannot write
/// back.
fn clipboard_info_is_text(info: &str) -> bool {
    let mut parts = info.split(',').map(str::trim);
    while let Some(kind) = parts.next() {
        if parts.next().is_none() {
            break;
        }
        if !matches!(
            kind,
            "«class utf8»" | "«class ut16»" | "string" | "Unicode text" | "«class TEXT»"
        ) {
            return false;
        }
    }
    true
}

fn clipboard_is_plain_text() -> bool {
    std::process::Command::new("/usr/bin/osascript")
        .args(["-e", "clipboard info"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .is_some_and(|o| clipboard_info_is_text(&String::from_utf8_lossy(&o.stdout)))
}

fn read_clipboard_text() -> Option<String> {
    let out = std::process::Command::new("/usr/bin/pbpaste")
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    String::from_utf8(out.stdout).ok()
}

fn write_clipboard_text(text: &str) -> bool {
    use std::io::Write;
    let Ok(mut child) = std::process::Command::new("/usr/bin/pbcopy")
        .stdin(std::process::Stdio::piped())
        .spawn()
    else {
        return false;
    };
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(text.as_bytes());
    }
    child.wait().map(|s| s.success()).unwrap_or(false)
}

#[derive(Debug, PartialEq, Eq)]
enum Copied {
    /// On the clipboard; the previous plain-text clipboard is saved.
    Placed,
    /// The clipboard held non-text data and was left alone.
    ClipboardKept,
    /// Plain-text clipboard, but writing failed.
    Failed,
}

/// Copies the draft to the clipboard when that can be undone.
///
/// Plain text is saved first and restored after the send. A clipboard holding
/// an image or files is never overwritten: `pbcopy` cannot write those back,
/// so the draft stays on the card and `send_mail_reply` types it directly.
fn copy_to_clipboard(draft: &str) -> Copied {
    if !clipboard_is_plain_text() {
        DRAFT_ON_CLIPBOARD.store(false, Ordering::Release);
        return Copied::ClipboardKept;
    }
    if let Ok(mut backup) = CLIPBOARD_BACKUP.lock()
        && backup.is_none()
    {
        *backup = Some(read_clipboard_text());
    }
    if write_clipboard_text(draft) {
        DRAFT_ON_CLIPBOARD.store(true, Ordering::Release);
        Copied::Placed
    } else {
        DRAFT_ON_CLIPBOARD.store(false, Ordering::Release);
        Copied::Failed
    }
}

/// Puts the saved clipboard back, but only while the clipboard still holds
/// the draft this flow placed there: a copy the person made in between wins.
fn restore_clipboard(draft: &str) {
    let placed = DRAFT_ON_CLIPBOARD.swap(false, Ordering::AcqRel);
    let saved = CLIPBOARD_BACKUP.lock().ok().and_then(|mut b| b.take());
    if !placed {
        return;
    }
    if read_clipboard_text().as_deref() != Some(draft) {
        return;
    }
    if let Some(Some(text)) = saved {
        let _ = write_clipboard_text(&text);
    }
}

/// How much time and model the assistant spends: fast (short waits, short
/// plans), balanced (default), accurate (longer model waits, larger step budget).
/// `RUSTDIVE_MODE=fast|balanced|accurate` (also schnell / genau).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Fast,
    Balanced,
    Accurate,
}

pub fn parse_mode(raw: &str) -> Mode {
    match raw.trim().to_ascii_lowercase().as_str() {
        "fast" | "schnell" => Mode::Fast,
        "accurate" | "genau" | "quality" => Mode::Accurate,
        _ => Mode::Balanced,
    }
}

pub fn mode() -> Mode {
    if let Ok(env) = std::env::var("RUSTDIVE_MODE")
        && !env.trim().is_empty()
    {
        return parse_mode(&env);
    }
    let cfg = option_from_config("mode").unwrap_or_default();
    parse_mode(&cfg)
}

/// "vergiss alles", "neue Sitzung", "reset memory": clear what the composer
/// remembers from the last task and start a fresh session. The journal is the
/// proof of what happened and is never touched; this clears the conversation
/// context only.
pub fn reset_request(text: &str) -> bool {
    let low = plain(text);
    const PHRASES: &[&str] = &[
        "vergiss alles",
        "vergiss das",
        "vergiss meine angaben",
        "neue sitzung",
        "neuer chat",
        "neues gespräch",
        "neues gespraech",
        "neu anfangen",
        "frisch starten",
        "reset memory",
        "forget everything",
        "forget that",
        "forget all that",
        "reset session",
        "new session",
        "new conversation",
        "clear memory",
        "clear context",
        "start fresh",
    ];
    PHRASES.iter().any(|p| {
        low == *p || low.starts_with(&format!("{p} ")) || low.starts_with(&format!("{p},"))
    })
}

/// "mach weiter", "continue", "resume": pick up the plan a person interrupted.
/// Whole-sentence only, so "scroll weiter" stays a scroll command.
pub fn resume_request(text: &str) -> bool {
    let low = plain(text);
    const PHRASES: &[&str] = &[
        "mach weiter",
        "mach weiter bitte",
        "weiter",
        "weiter bitte",
        "weiter machen",
        "fortsetzen",
        "setz fort",
        "setze fort",
        "fahre fort",
        "fahr fort",
        "continue",
        "continue please",
        "resume",
        "resume it",
        "go on",
        "keep going",
        "carry on",
    ];
    PHRASES.contains(&low.as_str())
}

/// A change of the composer's colours, asked for in words.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ThemeRequest {
    /// CSS colour for the card background, when asked for.
    pub background: Option<String>,
    /// CSS colour for the text, when asked for.
    pub foreground: Option<String>,
    /// Back to the default palette.
    pub reset: bool,
}

/// Maps a colour word in German or English to a dark-friendly hex colour.
fn named_color(word: &str) -> Option<&'static str> {
    match word.trim().to_lowercase().as_str() {
        "schwarz" | "black" => Some("#111318"),
        "weiß" | "weiss" | "white" => Some("#f5f7fa"),
        "blau" | "blue" => Some("#173a7a"),
        "grün" | "gruen" | "green" => Some("#14532d"),
        "rot" | "red" => Some("#7f1d1d"),
        "gelb" | "yellow" => Some("#713f12"),
        "orange" => Some("#7c2d12"),
        "lila" | "violett" | "purple" => Some("#4c1d95"),
        "pink" | "rosa" => Some("#831843"),
        "grau" | "gray" | "grey" => Some("#374151"),
        "türkis" | "tuerkis" | "teal" | "cyan" => Some("#134e4a"),
        "braun" | "brown" => Some("#44301c"),
        _ => None,
    }
}

/// Extracts colours from a sentence in order: `#rrggbb` values or colour words.
fn colors_in(low: &str) -> Vec<String> {
    let mut out = Vec::new();
    for token in low.split(|c: char| c.is_whitespace() || matches!(c, ',' | '.' | ';' | '?' | '!'))
    {
        let token = token.trim();
        if token.len() == 7
            && token.starts_with('#')
            && token[1..].chars().all(|c| c.is_ascii_hexdigit())
        {
            out.push(token.to_string());
        } else if let Some(hex) = named_color(token) {
            out.push(hex.to_string());
        }
    }
    out
}

/// "mach den Hintergrund blau", "ändere die Textfarbe auf weiß", "reset the
/// card colors": a theme request the composer applies to its card. None when
/// the sentence is not about colours.
pub fn theme_request(text: &str) -> Option<ThemeRequest> {
    let low = plain(text);
    let bg_word = [
        "hintergrund",
        "background",
        "karte",
        "card",
        "kartenfarbe",
        "card color",
    ]
    .iter()
    .any(|w| low.contains(w));
    let fg_word = [
        "textfarbe",
        "schriftfarbe",
        "text color",
        "text colour",
        "font color",
        "schrift",
        "text",
    ]
    .iter()
    .any(|w| low.contains(w));
    let farbe = [
        "farbe",
        "color",
        "colour",
        "färb",
        "faerb",
        "einfärben",
        "theme",
    ]
    .iter()
    .any(|w| low.contains(w));
    if !(bg_word || fg_word || farbe) {
        return None;
    }
    let colors = colors_in(&low);
    if colors.is_empty() {
        let reset_word = [
            "standard",
            "zurück",
            "zurueck",
            "reset",
            "default",
            "normal",
            "ursprünglich",
            "urspruenglich",
        ]
        .iter()
        .any(|w| low.contains(w));
        if reset_word && (bg_word || fg_word || farbe) {
            return Some(ThemeRequest {
                background: None,
                foreground: None,
                reset: true,
            });
        }
        return None;
    }
    let first_bg = ["hintergrund", "background", "karte", "card"]
        .iter()
        .filter_map(|w| low.find(w))
        .min();
    let first_fg = [
        "textfarbe",
        "schriftfarbe",
        "text color",
        "text colour",
        "font color",
        "schrift",
        "text",
    ]
    .iter()
    .filter_map(|w| low.find(w))
    .min();
    let mut theme = ThemeRequest {
        background: None,
        foreground: None,
        reset: false,
    };
    if bg_word && fg_word {
        let bg_first = match (first_bg, first_fg) {
            (Some(a), Some(b)) => a <= b,
            (Some(_), None) => true,
            _ => false,
        };
        if colors.len() >= 2 {
            if bg_first {
                theme.background = Some(colors[0].clone());
                theme.foreground = Some(colors[1].clone());
            } else {
                theme.foreground = Some(colors[0].clone());
                theme.background = Some(colors[1].clone());
            }
        } else if bg_first {
            theme.background = Some(colors[0].clone());
        } else {
            theme.foreground = Some(colors[0].clone());
        }
    } else if fg_word {
        theme.foreground = Some(colors[0].clone());
    } else {
        theme.background = Some(colors[0].clone());
    }
    Some(theme)
}

/// A highlight request: the element to mark, plus the shape and colour asked
/// for.
pub struct ShowSpec {
    pub goal: String,
    pub shape: String,
    pub color: String,
}

/// "zeig mir wo der Speichern-Knopf ist", "umkreise Senden", "show me where
/// Save is": highlight an element without pressing it. A trailing "mit Pfeil"/
/// "mit Linie"/"in blau" picks the shape and colour ("umkreise" defaults to a
/// circle).
pub fn show_spec(text: &str) -> Option<ShowSpec> {
    let low = text.trim().to_lowercase();
    let prefixes: &[(&str, &str)] = &[
        ("zeig mir bitte wo ", "rect"),
        ("zeig mir wo ", "rect"),
        ("zeig mir, wo ", "rect"),
        ("umkreise ", "circle"),
        ("markiere ", "rect"),
        ("highlighte ", "rect"),
        ("highlight ", "rect"),
        ("show me where ", "rect"),
        ("point to ", "rect"),
        ("circle ", "circle"),
    ];
    const SHAPES: &[(&str, &str)] = &[
        (" mit einem pfeil", "arrow"),
        (" als pfeil", "arrow"),
        (" mit pfeil", "arrow"),
        (" arrow", "arrow"),
        (" pfeil", "arrow"),
        (" mit einer linie", "line"),
        (" als linie", "line"),
        (" mit linie", "line"),
        (" line", "line"),
        (" linie", "line"),
        (" mit einem kreis", "circle"),
        (" als kreis", "circle"),
        (" mit kreis", "circle"),
        (" kreis", "circle"),
        (" mit einem rechteck", "rect"),
        (" als rechteck", "rect"),
        (" mit rechteck", "rect"),
        (" rechteck", "rect"),
    ];
    const COLORS: &[(&str, &str)] = &[
        (" in blau", "blue"),
        (" in blue", "blue"),
        (" in rot", "red"),
        (" in red", "red"),
        (" in gelb", "yellow"),
        (" in yellow", "yellow"),
        (" in grün", "green"),
        (" in gruen", "green"),
        (" in green", "green"),
        (" in orange", "orange"),
        (" in lila", "purple"),
        (" in purple", "purple"),
        (" in weiß", "white"),
        (" in weiss", "white"),
        (" in white", "white"),
    ];
    for (prefix, default_shape) in prefixes {
        if low.starts_with(prefix) {
            let start = prefix.len();
            // Use byte index from the lowercased prefix (same length for these ASCII prefixes).
            if !text.is_char_boundary(start) {
                return None;
            }
            let mut goal = text[start..]
                .trim()
                .trim_end_matches(['?', '!', '.'])
                .trim()
                .to_string();
            let mut shape = (*default_shape).to_string();
            let mut color = String::new();
            loop {
                let before = goal.clone();
                for tail in [" ist", " is", " sind", " are", " liegt", " sits"] {
                    if goal.to_lowercase().ends_with(tail) {
                        let cut = goal.len() - tail.len();
                        if goal.is_char_boundary(cut) {
                            goal = goal[..cut].trim_end().to_string();
                        }
                    }
                }
                let lower = goal.to_lowercase();
                let mut stripped = false;
                for (suffix, val) in SHAPES {
                    if lower.ends_with(suffix) {
                        let cut = goal.len() - suffix.len();
                        if cut > 0 && goal.is_char_boundary(cut) {
                            goal = goal[..cut].trim_end().to_string();
                            shape = (*val).to_string();
                            stripped = true;
                            break;
                        }
                    }
                }
                if !stripped {
                    for (suffix, val) in COLORS {
                        if lower.ends_with(suffix) {
                            let cut = goal.len() - suffix.len();
                            if cut > 0 && goal.is_char_boundary(cut) {
                                goal = goal[..cut].trim_end().to_string();
                                color = (*val).to_string();
                                break;
                            }
                        }
                    }
                }
                if goal == before {
                    break;
                }
            }
            if goal.is_empty() {
                return None;
            }
            // "zeig mir die E-Mails" is a mailbox question, not a mark.
            if has_mail_word(&goal.to_lowercase()) {
                return None;
            }
            return Some(ShowSpec { goal, shape, color });
        }
    }
    None
}

/// The goal alone, for callers that do not care about shape and colour.
pub fn show_request(text: &str) -> Option<String> {
    show_spec(text).map(|s| s.goal)
}

/// The whole router: stop/help first, then multi-step, then a single fast
/// command, then the existing action heuristic, and only then a question.
pub fn route(text: &str) -> Route {
    let trimmed = text.trim();
    let low = plain(trimmed);
    if low.is_empty() {
        return Route::Empty;
    }
    // Words a person says back while work is happening are not a request:
    // no model call, no spoken answer.
    if ACK_WORDS.contains(&low.as_str()) {
        return Route::Empty;
    }
    if STOP_WORDS.contains(&low.as_str()) {
        return Route::Stop;
    }
    if HELP_WORDS.contains(&low.as_str())
        || low.starts_with("was kannst du")
        || low.starts_with("what can you do")
        || low.ends_with(" what can you do")
    {
        return Route::Help;
    }
    if reset_request(&low) {
        return Route::Reset;
    }
    if mail_check_request(&low) {
        return Route::Act(Plan {
            steps: vec![Step::MailCheck],
            summary: "Mail triage".into(),
        });
    }
    if let Some(instruction) = mail_reply_request(&low) {
        // "antworte auf die E-Mail und sende sie ab": draft, then send.
        let send = is_send_command(&instruction);
        if send {
            return Route::Act(Plan {
                steps: vec![
                    Step::MailReply {
                        instruction: String::new(),
                    },
                    Step::MailSend,
                ],
                summary: "Reply + send".into(),
            });
        }
        return Route::Act(Plan {
            steps: vec![Step::MailReply { instruction }],
            summary: "Reply draft".into(),
        });
    }
    if mail_send_request(trimmed) {
        return Route::Act(Plan {
            steps: vec![Step::MailSend],
            summary: "Send reply".into(),
        });
    }
    if let Some(spec) = show_spec(trimmed) {
        return Route::Act(Plan {
            steps: vec![Step::Show {
                goal: spec.goal,
                shape: spec.shape,
                color: spec.color,
            }],
            summary: "Highlight".into(),
        });
    }

    // A sentence with "und"/"dann": all parts must be commands, otherwise the
    // whole thing goes down the single path (a question containing "und").
    // When at least two clauses were split and the sentence reads as a command,
    // a failed clause is no longer a reason to guess one step out of the whole
    // sentence: it is a multi-part request that belongs to the planner.
    let mut split_failed = false;
    if let Some(parts) = split_parts(strip_wake(trimmed)) {
        let mut steps = Vec::new();
        let mut summaries = Vec::new();
        let mut all = true;
        for p in &parts {
            match single_step(p) {
                // A plan that already falls back to an open-ended `Run` goal is
                // not a fast command: chaining it would cut the sentence into
                // pieces the planner never sees together. The whole sentence
                // goes to the planner instead.
                Some(plan)
                    if !plan.steps.is_empty()
                        && !plan.steps.iter().any(|s| matches!(s, Step::Run { .. })) =>
                {
                    steps.extend(plan.steps);
                    summaries.push(plan.summary);
                }
                _ => {
                    all = false;
                    break;
                }
            }
        }
        if all && !steps.is_empty() {
            return Route::Act(Plan {
                steps,
                summary: summaries.join(" · "),
            });
        }
        split_failed = parts.len() >= 2;
    }
    if split_failed && looks_like_command(&low) {
        return Route::Act(Plan {
            steps: vec![Step::Run {
                goal: trimmed.to_string(),
            }],
            summary: "Action".into(),
        });
    }

    if let Some(plan) = single_step(trimmed) {
        return Route::Act(plan);
    }
    // A question, a read-back, or an explicit ask ("erzähl mir …") is answered;
    // it is checked before the imperative list so "lies das vor" is a read-back
    // and not a planner goal.
    if is_question(&low)
        || low.ends_with('?')
        || readback_request(trimmed)
        || wants_spoken_answer(&low)
    {
        return Route::Answer(trimmed.to_string());
    }
    if looks_like_command(&low) {
        return Route::Act(Plan {
            steps: vec![Step::Run {
                goal: trimmed.to_string(),
            }],
            summary: "Action".into(),
        });
    }
    // What is left is neither a fast command nor a question. A fragment (one
    // stray word cut from the recognizer) stays silent; a full sentence is
    // handed to the caller's intent classifier, which may still read an
    // unusual instruction out of it or keep plain talk silent.
    if low.split_whitespace().count() < 2 {
        return Route::Empty;
    }
    Route::Unknown(trimmed.to_string())
}

/// Does "schreib …" ask for content to be generated (a poem, a message, a
/// summary) rather than for a literal string to be typed?
fn draft_request(body: &str) -> bool {
    let low = body.to_lowercase();
    const CONTENT: &[&str] = &[
        "gedicht",
        "geschichte",
        "brief",
        "email",
        "e-mail",
        "nachricht",
        "zusammenfassung",
        "artikel",
        "lied",
        "tweet",
        "absatz",
        "satz",
        "sätze",
        "zeile",
        "überschrift",
        "ueberschrift",
        "reim",
        "vers",
        "eintrag",
        "beitrag",
        "text über",
        "text zum",
        "texte über",
        "liste mit",
        "poem",
        "story",
        "letter",
        "message",
        "summary",
        "article",
        "song",
        "essay",
        "list of",
        "text about",
        "sentence",
        "headline",
        "paragraph",
        "verse",
    ];
    CONTENT.iter().any(|c| low.contains(c))
}

/// A sentence that asks to be told something without being a question:
/// "erzähl mir einen Witz", "erkläre mir …", "give me a recipe".
fn wants_spoken_answer(low: &str) -> bool {
    const ASKS: &[&str] = &[
        "erzähl",
        "erzähle",
        "erkläre",
        "erklär",
        "beschreibe",
        "beschreib",
        "fass zusammen",
        "fasse zusammen",
        "gib mir",
        "nenne",
        "nenn",
        "rechne",
        "berechne",
        "berechnen",
        "übersetze",
        "übersetz",
        "empfiehl",
        "empfehle",
        "mach einen vorschlag",
        "schlage vor",
        "tell me",
        "explain",
        "describe",
        "answer",
        "translate",
        "summarize",
        "suggest",
        "recommend",
        "give me",
        "list ",
    ];
    ASKS.iter()
        .any(|a| low == a.trim() || low.starts_with(&format!("{a} ")))
}

/// A complete, immediately executable prefix of a spoken sentence, for acting
/// while the person is still talking. Only steps with no text payload and no
/// slow lookup qualify: shortcuts, scrolls and app launches. A sentence that
/// keeps growing is extended on the final result instead of being repeated.
pub fn early_plan(text: &str) -> Option<Plan> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    match route(trimmed) {
        Route::Act(plan)
            if !plan.steps.is_empty()
                && plan.steps.iter().all(|s| {
                    matches!(
                        s,
                        Step::Key { .. }
                            | Step::Scroll { .. }
                            | Step::Launch { .. }
                            | Step::OpenUrl { .. }
                            | Step::FocusWindow { .. }
                            | Step::Show { .. }
                    )
                }) =>
        {
            Some(plan)
        }
        _ => None,
    }
}

/// A comparable key for one step: two routes that mean the same action match
/// even when the recognizer changed its capitalisation or filler words.
pub fn step_key(step: &Step) -> String {
    match step {
        Step::Launch { app, .. } => format!("launch:{}", clean_app_name(app).to_lowercase()),
        Step::Key { combo } => format!("key:{}", combo.to_lowercase()),
        Step::Type { text } => format!("type:{}", text.trim()),
        Step::Scroll { dx, dy } => format!("scroll:{dx}:{dy}"),
        Step::Run { goal } => format!("run:{}", plain(goal)),
        Step::Post {
            platform,
            topic,
            body,
        } => format!(
            "post:{}:{}:{}",
            platform.to_lowercase(),
            plain(topic),
            body.as_deref().unwrap_or("").trim()
        ),
        Step::Draft { prompt } => format!("draft:{}", plain(prompt)),
        Step::OpenUrl { url } => format!("url:{url}"),
        Step::MailCheck => "mail:check".into(),
        Step::MailReply { instruction } => format!("mail:reply:{}", plain(instruction)),
        Step::MailSend => "mail:send".into(),
        Step::FocusWindow { title } => format!("window:{}", plain(title)),
        Step::Show { goal, shape, color } => {
            format!("show:{}:{}:{}", plain(goal), shape, color)
        }
    }
}

/// How many leading steps of `earlier` the `later` plan repeats (0 when the
/// first action differs). The suffix after this count is what still has to run.
pub fn common_prefix(earlier: &[Step], later: &[Step]) -> usize {
    earlier
        .iter()
        .zip(later.iter())
        .take_while(|(a, b)| step_key(a) == step_key(b))
        .count()
}

// ---------------------------------------------------------------- execution

fn wait_for_composer_page(previous: Option<i32>, platform: &str) {
    let host = if platform == "LinkedIn" {
        "linkedin.com"
    } else {
        "x.com"
    };
    let started = Instant::now();
    let max = Duration::from_millis(1400);
    let mut front_changed = false;
    while started.elapsed() < max {
        if let Ok((state, ready)) = crate::task::safari_navigation_state()
            && ready
            && state.to_lowercase().contains(host)
        {
            return;
        }
        let now = front_pid();
        if !front_changed && now != previous && now.is_some() {
            front_changed = true;
            let non_safari = now.is_some_and(|pid| {
                rustdive_mac::ax::apps()
                    .into_iter()
                    .any(|(q, name)| q == pid && !name.to_lowercase().contains("safari"))
            });
            if non_safari {
                std::thread::sleep(Duration::from_millis(120));
                return;
            }
        }
        std::thread::sleep(Duration::from_millis(25));
    }
}

fn front_pid() -> Option<i32> {
    rustdive_mac::ax::frontmost_pid()
}

fn wait_for_front(previous: Option<i32>, want_name: &str) {
    let started = Instant::now();
    let want = clean_app_name(want_name).to_lowercase();
    while started.elapsed() < Duration::from_millis(1600) {
        let now = front_pid();
        if now != previous && now.is_some() {
            // Avoid racing the app's first window: give it a short beat.
            std::thread::sleep(Duration::from_millis(20));
            return;
        }
        if let Some(p) = now
            && let Some((_, name)) = rustdive_mac::ax::apps().into_iter().find(|(q, _)| *q == p)
            && name.to_lowercase().contains(&want)
        {
            std::thread::sleep(Duration::from_millis(15));
            return;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn launch_step(app: &str, goal: &str, wait: bool) -> (bool, String, Option<String>) {
    let previous = front_pid();
    let Some(resolved) = resolve_app(app) else {
        // Not an installed app: the same goal may still live in the app in
        // front ("open a new tab" is caught by the table above, this is the
        // long tail).
        if let Some(pid) = previous {
            let ok = crate::run::run_with(pid, goal, true, 180, true);
            let shown = crate::chat::keywords(goal).join(" ");
            return (ok, shown, None);
        }
        return (false, format!("no app named {app}"), None);
    };
    let shown = std::path::Path::new(&resolved)
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| resolved.clone());
    let _ = crate::serve::journal_direct(
        rustdive_core::journal::Kind::Decide,
        format!("intent action=launch app={shown}"),
    );
    let opened = std::process::Command::new("/usr/bin/open")
        .arg("-a")
        .arg(&resolved)
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    if opened {
        let _ = crate::serve::journal_direct(
            rustdive_core::journal::Kind::Act,
            format!("action=launch app={shown}"),
        );
        if wait {
            wait_for_front(previous, &shown);
        }
    }
    (opened, shown, Some(resolved))
}

fn service_ok(v: Option<Value>) -> bool {
    v.map(|v| v.get("ok").and_then(Value::as_bool) == Some(true))
        .unwrap_or(false)
}

/// Runs one plan step by step and reports what happened in a sentence a
/// person can hear.
pub fn execute(plan: &Plan) -> Outcome {
    execute_steps(&plan.steps, &plan.summary, Vec::new())
}

/// Runs `steps` with a summary and results already produced by an earlier
/// partial execution (acting while the person was still speaking). Returns
/// only the steps that have not run yet.
pub fn steps_after(early: &[Step], full: &[Step]) -> Option<Vec<Step>> {
    let n = common_prefix(early, full);
    (n == early.len() && n <= full.len()).then(|| full[n..].to_vec())
}

/// Executes an explicit step list; `summary` is the sentence shown on success
/// and `prefix` is the trace of steps that already ran.
pub fn execute_steps(steps: &[Step], summary: &str, prefix: Vec<Done>) -> Outcome {
    let started = Instant::now();
    let mut trace: Vec<Done> = prefix;
    let early_ok = trace.iter().all(|d| d.ok);
    let mut failure: Option<String> = trace.iter().rev().find(|d| !d.ok).map(|d| d.label.clone());
    let mut all_ok = early_ok;

    for (i, step) in steps.iter().enumerate() {
        let last = i + 1 == steps.len();
        let (ok, detail) = match step {
            Step::Launch { app, goal } => {
                let (ok, shown, _resolved) = launch_step(app, goal, !last);
                if ok {
                    (true, format!("Opened {shown}"))
                } else {
                    (false, format!("opening {shown}"))
                }
            }
            Step::Key { combo } => {
                let pid = front_pid();
                let ok = match pid {
                    Some(pid) => match crate::serve::press_key(combo, pid) {
                        Ok(v) => service_ok(v),
                        Err(_) => false,
                    },
                    None => false,
                };
                (ok, format!("Key {combo}"))
            }
            Step::Type { text } => {
                let pid = front_pid();
                let ok = match pid {
                    Some(pid) => match crate::serve::type_text(text, pid) {
                        Ok(v) => service_ok(v),
                        Err(_) => false,
                    },
                    None => false,
                };
                (ok, format!("Typed {} chars", text.chars().count()))
            }
            Step::Scroll { dx, dy } => {
                let pid = front_pid();
                let ok = match pid {
                    Some(pid) => service_ok(crate::serve::request(&json!({
                        "op": "scroll",
                        "pid": pid,
                        "dx": dx,
                        "dy": dy,
                        "confirm": true,
                    }))),
                    None => false,
                };
                (ok, format!("Scrolled {dx},{dy}"))
            }
            Step::Run { goal } => {
                let pid = front_pid();
                // The screen is the second chance: when the tree has no
                // candidate (a canvas, a CAPTCHA, a web surface that reports
                // nothing), OCR and the vision role may still name the target.
                let ok = match pid {
                    Some(pid) => crate::run::run_with(pid, goal, true, 180, true),
                    None => false,
                };
                (ok, format!("Action {goal}"))
            }
            Step::Post {
                platform,
                topic,
                body,
            } => compose_post(platform, topic, body.as_deref()),
            Step::OpenUrl { url } => {
                let opened = std::process::Command::new("/usr/bin/open")
                    .arg(url)
                    .status()
                    .map(|st| st.success())
                    .unwrap_or(false);
                (opened, format!("Opened {}", web_site(url)))
            }
            Step::MailCheck => {
                let pid = front_pid();
                let screen = crate::stream::read_once_text(pid).unwrap_or_default();
                if screen.trim().chars().count() < 20 {
                    (false, "no mailbox visible".into())
                } else {
                    match crate::llm::triage_mail(&screen) {
                        Ok(line) if !line.trim().is_empty() => (true, line),
                        Ok(_) => (false, "empty triage".into()),
                        Err(e) => (false, format!("no triage ({e})")),
                    }
                }
            }
            Step::MailReply { instruction } => {
                let pid = front_pid();
                let screen = crate::stream::read_once_text(pid).unwrap_or_default();
                if screen.trim().chars().count() < 20 {
                    (false, "no email visible".into())
                } else {
                    match crate::llm::draft_reply(&screen, instruction) {
                        Ok(draft) if !draft.trim().is_empty() => {
                            let copied = copy_to_clipboard(&draft);
                            if let Ok(mut slot) = LAST_DRAFT.lock() {
                                *slot = Some(draft.clone());
                            }
                            let note = match copied {
                                Copied::Placed => "",
                                Copied::ClipboardKept => {
                                    " (not on clipboard: it holds non-text content; Send types it)"
                                }
                                Copied::Failed => " (clipboard failed)",
                            };
                            (true, format!("Reply draft{note}:\n{draft}"))
                        }
                        Ok(_) => (false, "empty reply".into()),
                        Err(e) => (false, format!("no reply ({e})")),
                    }
                }
            }
            Step::MailSend => send_mail_reply(),
            Step::FocusWindow { title } => {
                let pid = front_pid();
                match pid {
                    None => (false, "No window: no app in front".into()),
                    Some(pid) => match rustdive_mac::display_scale_checked() {
                        Ok(scale) => {
                            match rustdive_mac::ax::AppHandle::attach(pid, scale)
                                .and_then(|h| h.raise_window(title))
                            {
                                Ok(shown) => (true, format!("Window {shown}")),
                                Err(e) => (false, format!("Window {title}: {e}")),
                            }
                        }
                        Err(error) => (false, format!("Window {title}: {error}")),
                    },
                }
            }
            Step::Show { goal, shape, color } => {
                let pid = front_pid();
                let ok = match pid {
                    Some(pid) => {
                        crate::serve::mark_goal(pid, goal, goal, 5.0, shape, color.as_str())
                    }
                    None => false,
                };
                (ok, format!("Show {goal}"))
            }
            Step::Draft { prompt } => {
                let pid = front_pid();
                let drafted = if mail_draft_request(prompt) {
                    match crate::stream::read_once_text(pid) {
                        Some(screen) if screen.trim().chars().count() >= 40 => {
                            crate::llm::draft_reply(&screen, prompt)
                        }
                        _ => crate::llm::draft_text(prompt),
                    }
                } else {
                    crate::llm::draft_text(prompt)
                };
                match drafted {
                    Ok(drafted) if !drafted.trim().is_empty() => {
                        let mut ok = pid.is_some();
                        if let Some(pid) = pid {
                            // A posted unicode string carries no paragraph
                            // breaks in most apps: each line is typed and the
                            // breaks between them are a real Return key.
                            let lines: Vec<&str> = drafted
                                .lines()
                                .map(str::trim)
                                .filter(|l| !l.is_empty())
                                .collect();
                            let accepted = |r: Result<Option<Value>, String>| -> bool {
                                match r {
                                    Ok(v) => service_ok(v),
                                    Err(_) => false,
                                }
                            };
                            for (i, line) in lines.iter().enumerate() {
                                if i > 0 && !accepted(crate::serve::press_key("return", pid)) {
                                    ok = false;
                                    break;
                                }
                                if !accepted(crate::serve::type_text(line, pid)) {
                                    ok = false;
                                    break;
                                }
                            }
                        }
                        (ok, format!("Wrote {} chars", drafted.chars().count()))
                    }
                    Ok(_) => (false, "draft was empty".into()),
                    Err(e) => (false, format!("no draft ({e})")),
                }
            }
        };
        trace.push(Done {
            label: detail.clone(),
            ok,
        });
        if !ok {
            all_ok = false;
            failure = Some(detail);
            break;
        }
    }
    let ms = started.elapsed().as_secs_f64() * 1000.0;
    let single_launch = steps.len() == 1 && matches!(steps[0], Step::Launch { .. });
    let single_mail = steps.len() == 1
        && matches!(
            steps[0],
            Step::MailCheck | Step::MailReply { .. } | Step::MailSend
        );
    let (text, note) = if all_ok {
        if single_mail {
            let detail = trace
                .last()
                .map(|d| d.label.clone())
                .unwrap_or_else(|| summary.to_string());
            (detail, format!("Done · {ms:.0} ms"))
        } else if single_launch {
            let shown = trace
                .last()
                .map(|d| d.label.trim_start_matches("Opened ").to_string())
                .unwrap_or_default();
            (format!("Opened {shown}."), format!("Done · {ms:.0} ms"))
        } else {
            (
                format!("Done — {summary}."),
                format!("Done · {} step(s) · {ms:.0} ms", steps.len()),
            )
        }
    } else {
        let why = failure.unwrap_or_else(|| "a step was not accepted".into());
        (
            format!("That did not work at {why} — nothing more was pressed."),
            format!("Not done · {ms:.0} ms"),
        )
    };
    Outcome {
        ok: all_ok,
        text,
        note,
        trace,
        ms,
    }
}

/// Is a text field focused in the window? Asked before a paste so the draft
/// cannot land in a search box; answered from the tree, fail-closed when the
/// window cannot be read.
fn focused_text_field(pid: i32) -> bool {
    let scale = match rustdive_mac::display_scale_checked() {
        Ok(scale) => scale,
        Err(error) => {
            eprintln!("{error}");
            return false;
        }
    };
    let Ok(handle) = rustdive_mac::ax::AppHandle::attach(pid, scale) else {
        return false;
    };
    let Ok(tree) = handle.capture() else {
        return false;
    };
    tree.nodes.iter().any(|n| {
        n.focused
            && matches!(
                n.role.as_str(),
                "AXTextArea" | "AXTextField" | "AXSearchField"
            )
    })
}

/// Puts the reply draft into the reply field when it is not there yet, then
/// presses the window's Send control through `run` (rank, gate, press,
/// verify). Without a draft from this process the sentence only presses Send
/// on what the person composed themselves.
fn send_mail_reply() -> (bool, String) {
    let Some(pid) = front_pid() else {
        return (false, "no app in front".into());
    };
    let draft = LAST_DRAFT.lock().ok().and_then(|d| d.clone());
    if let Some(draft) = draft {
        // The first few words are enough to tell whether the draft is in the
        // window; OCR may break lines, so whitespace is normalised on both sides.
        let first: String = draft
            .split_whitespace()
            .take(6)
            .collect::<Vec<_>>()
            .join(" ");
        let norm = |s: &str| {
            s.split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
                .to_lowercase()
        };
        let wanted = norm(&first);
        let visible = |snap: &crate::stream::Snapshot| -> bool {
            !wanted.is_empty() && norm(&snap.lines.join(" ")).contains(&wanted)
        };
        let snap = match crate::stream::snapshot(pid) {
            Ok(s) => s,
            Err(e) => {
                return (
                    false,
                    format!("cannot read the screen to confirm the draft ({e})"),
                );
            }
        };
        if !visible(&snap) {
            if !focused_text_field(pid) {
                return (
                    false,
                    "the reply field is not focused — open the reply and put the cursor in its body"
                        .into(),
                );
            }
            let placed = DRAFT_ON_CLIPBOARD.load(Ordering::Acquire);
            let ok = if placed {
                crate::serve::press_key("cmd+v", pid)
                    .map(service_ok)
                    .unwrap_or(false)
            } else {
                // The clipboard held non-text data and was left alone, so
                // the draft is typed into the focused field instead.
                crate::serve::type_text(&draft, pid)
                    .ok()
                    .flatten()
                    .and_then(|v| v.get("ok").and_then(Value::as_bool))
                    .unwrap_or(false)
            };
            if !ok {
                return (
                    false,
                    if placed {
                        "could not paste the draft".into()
                    } else {
                        "could not type the draft".into()
                    },
                );
            }
            let deadline = Instant::now() + Duration::from_millis(450);
            let after = loop {
                let snap = crate::stream::snapshot(pid).ok();
                if snap.as_ref().is_some_and(visible) || Instant::now() >= deadline {
                    break snap;
                }
                std::thread::sleep(Duration::from_millis(40));
            };
            if !after.as_ref().is_some_and(visible) {
                return (false, "the reply field did not take the draft".into());
            }
        }
        let sent = crate::run::run_with(pid, "send", true, 180, true);
        restore_clipboard(&draft);
        if sent {
            if let Ok(mut slot) = LAST_DRAFT.lock() {
                *slot = None;
            }
            return (true, "Reply sent".into());
        }
        return (false, "no Send control pressed — nothing was sent".into());
    }
    if crate::run::run_with(pid, "send", true, 180, true) {
        (true, "Reply sent".into())
    } else {
        (false, "no Send control pressed — nothing was sent".into())
    }
}

/// Opens the platform's composer in the default browser and types the post
/// text there. The post is not submitted: the person reads it and presses the
/// platform's own button.
fn compose_post(platform: &str, topic: &str, body: Option<&str>) -> (bool, String) {
    let url = match platform {
        "LinkedIn" => "https://www.linkedin.com/feed/?shareActive=true",
        _ => "https://x.com/compose/post",
    };
    let previous = front_pid();
    let opened = std::process::Command::new("/usr/bin/open")
        .arg(url)
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    if !opened {
        return (false, format!("opening {platform} composer"));
    }
    let _ = crate::serve::journal_direct(
        rustdive_core::journal::Kind::Act,
        format!("action=compose platform={platform}"),
    );
    // The browser takes the front and loads the composer; poll until the
    // Safari URL reaches the host and the document is ready, bounded by the
    // old fixed budget for non-Safari browsers.
    wait_for_composer_page(previous, platform);
    let _ = previous;
    let text = match body {
        Some(b) if !b.trim().is_empty() => b.trim().to_string(),
        _ => match crate::llm::draft_post(platform, topic) {
            Ok(t) => t,
            Err(e) => {
                return (true, format!("{platform} composer open — no draft ({e})"));
            }
        },
    };
    let pid = front_pid();
    let ok = match pid {
        Some(pid) => match crate::serve::type_text(&text, pid) {
            Ok(v) => service_ok(v),
            Err(_) => false,
        },
        None => false,
    };
    if ok {
        (
            true,
            format!(
                "{platform} draft composed ({} chars) — review and post",
                text.chars().count()
            ),
        )
    } else {
        (false, format!("typing the {platform} draft"))
    }
}

/// The built-in capability answer, no model involved.
pub fn help_answer() -> String {
    "I open apps, press buttons, type, scroll, send shortcuts like new tab or \
     close window, and answer questions about your screen. I act while you are \
     still speaking, plan open multi-step goals with a model when the fast path \
     cannot, and can draft a LinkedIn or X post into the composer for you to \
     review. Say what you want, for example \"open Safari and new tab\", \
     \"scroll down\", or ask anything. I stop when you say stop, and anything \
     risky asks first."
        .into()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn steps(text: &str) -> Vec<Step> {
        match route(text) {
            Route::Act(p) => p.steps,
            other => panic!("expected an action for {text:?}, got {other:?}"),
        }
    }

    #[test]
    fn clipboard_info_tells_text_from_rich_content() {
        assert!(clipboard_info_is_text(
            "«class utf8», 13, «class ut16», 28, string, 13, Unicode text, 26"
        ));
        assert!(!clipboard_info_is_text(
            "«class PNGf», 53556, «class AVIF», 13887, TIFF picture, 3183080"
        ));
        assert!(clipboard_info_is_text(""));
    }

    #[test]
    #[ignore = "touches the live clipboard; run explicitly"]
    fn draft_copy_saves_and_restores_the_text_clipboard() {
        let original = read_clipboard_text();
        assert!(write_clipboard_text("before-draft"));
        assert_eq!(copy_to_clipboard("the draft"), Copied::Placed);
        assert_eq!(read_clipboard_text().as_deref(), Some("the draft"));
        restore_clipboard("the draft");
        assert_eq!(read_clipboard_text().as_deref(), Some("before-draft"));
        if let Some(original) = original {
            let _ = write_clipboard_text(&original);
        }
    }

    #[test]
    fn stop_and_help_are_recognised() {
        assert_eq!(route("stop"), Route::Stop);
        assert_eq!(route("Anhalten."), Route::Stop);
        assert_eq!(route("help"), Route::Help);
        assert_eq!(route("Was kannst du eigentlich machen"), Route::Help);
        assert_eq!(route("   "), Route::Empty);
    }

    #[test]
    fn questions_are_questions() {
        assert_eq!(
            route("Wie ist das Wetter?"),
            Route::Answer("Wie ist das Wetter?".into())
        );
        assert_eq!(
            route("what is the capital of France"),
            Route::Answer("what is the capital of France".into())
        );
    }

    #[test]
    fn writing_requests_draft_instead_of_typing_the_instruction() {
        match route("Schreibe jetzt ein Gedicht in den Notizen von Shakespeare") {
            Route::Act(p) => {
                assert!(matches!(&p.steps[0], Step::Draft { prompt } if prompt.contains("Gedicht")))
            }
            other => panic!("expected a draft, got {other:?}"),
        }
        match route("schreib eine E-Mail an Max") {
            Route::Act(p) => assert!(matches!(p.steps[0], Step::Draft { .. })),
            other => panic!("expected a draft, got {other:?}"),
        }
        // Literal dictation stays literal.
        assert_eq!(
            steps("schreib Hallo"),
            vec![Step::Type {
                text: "Hallo".into()
            }]
        );
        assert_eq!(
            steps("tippe ein Gedicht"),
            vec![Step::Type {
                text: "ein Gedicht".into()
            }]
        );
        // A draft needs a model round trip: never an early plan.
        assert!(early_plan("schreib ein Gedicht über Paris").is_none());
    }

    #[test]
    fn sentence_with_a_failed_clause_goes_to_the_planner() {
        for phrase in [
            "mach mir ne neue Notiz auf und schreib mir einen Satz oder ein Gedicht über Katzen",
            "Mach mir eine neue Notiz auf und schreibe einen Satz über Katzen",
            "mach mir ne neue Notiz auf",
            "öffne mir mal aktuelle Fußball Nachrichten in Safari",
            "open a new note in Notes and write a poem about cats",
        ] {
            match route(phrase) {
                Route::Act(p) => assert!(
                    matches!(p.steps.as_slice(), [Step::Run { .. }]),
                    "{phrase}: expected planner goal, got {:?}",
                    p.steps
                ),
                other => panic!("{phrase}: expected an action, got {other:?}"),
            }
        }
        // A single sentence that asks for a sentence/poem is drafted, not typed
        // as an instruction, and not sent to the planner.
        match route("schreib mir einen Satz über Katzen") {
            Route::Act(p) => assert!(
                matches!(&p.steps[0], Step::Draft { prompt } if prompt.contains("Satz")),
                "expected a draft, got {:?}",
                p.steps
            ),
            other => panic!("expected a draft, got {other:?}"),
        }
        // A real chain of recognised commands still runs without a model.
        assert_eq!(
            steps("Öffne Safari und mach einen neuen Tab"),
            vec![
                Step::Launch {
                    app: "safari".into(),
                    goal: "Öffne Safari".into()
                },
                Step::Key {
                    combo: "cmd+t".into()
                }
            ]
        );
    }

    #[test]
    fn web_words_open_sites_and_search() {
        let url_of = |text: &str| match route(text) {
            Route::Act(p) if p.steps.len() == 1 => match &p.steps[0] {
                Step::OpenUrl { url } => Some(url.clone()),
                _ => None,
            },
            _ => None,
        };
        assert_eq!(
            url_of("Geh auf Google").as_deref(),
            Some("https://www.google.com")
        );
        assert_eq!(
            url_of("go on google").as_deref(),
            Some("https://www.google.com")
        );
        assert_eq!(
            url_of("Öffne example.com").as_deref(),
            Some("https://example.com")
        );
        assert_eq!(
            url_of("Suche bei Google nach dem Wetter").as_deref(),
            Some("https://www.google.com/search?q=wetter")
        );
        assert_eq!(
            url_of("google nachrichten heute").as_deref(),
            Some("https://www.google.com/search?q=nachrichten+heute")
        );
        assert_eq!(
            url_of("Look up the nice news in Google").as_deref(),
            Some("https://www.google.com/search?q=nice+news")
        );
        // An app stays an app: Notizen is no site and no domain.
        assert!(matches!(
            route("Öffne Notizen"),
            Route::Act(p) if matches!(p.steps.as_slice(), [Step::Launch { .. }])
        ));
        // A partial sentence ending in a conjunction is the launch, not an app
        // called "safari und".
        assert!(matches!(
            route("Öffne Safari und"),
            Route::Act(p) if matches!(p.steps.as_slice(), [Step::Launch { app, .. }] if app == "safari")
        ));
        // Launch then search, in one spoken sentence.
        match route("Öffne Safari und suche nach Wetter") {
            Route::Act(p) => {
                assert_eq!(p.steps.len(), 2, "{:?}", p.steps);
                assert!(matches!(p.steps[0], Step::Launch { .. }));
                assert!(matches!(p.steps[1], Step::OpenUrl { .. }));
            }
            other => panic!("expected a two-step plan, got {other:?}"),
        }
    }

    #[test]
    fn plain_talk_is_not_answered_aloud() {
        // A passing remark and a recognizer fragment are not a request: the
        // fragment stays Empty, a full remark is Unknown for the classifier
        // (which keeps plain talk silent).
        assert!(matches!(
            route("Für mal ob das Sinn machen das funktioniert"),
            Route::Unknown(_)
        ));
        assert_eq!(route("Drücke"), Route::Empty);
        assert!(matches!(route("ja das ist schön"), Route::Unknown(_)));
        // An explicit ask to be told something is answered.
        assert!(matches!(route("Erzähl mir einen Witz"), Route::Answer(_)));
        assert!(matches!(
            route("erkläre mir kurz was ein Tab ist"),
            Route::Answer(_)
        ));
        assert!(matches!(route("tell me a joke"), Route::Answer(_)));
    }

    #[test]
    fn natural_imperatives_go_to_the_planner() {
        for phrase in [
            "lies mir die Nachrichten vor",
            "mach die Seite größer",
            "prüfe den Bildschirm",
        ] {
            match route(phrase) {
                Route::Act(p) => assert!(
                    matches!(p.steps[0], Step::Run { .. }),
                    "{phrase}: expected run step, got {p:?}"
                ),
                other => panic!("{phrase}: expected an action, got {other:?}"),
            }
        }
        // Mailbox commands have their own steps: triage on the card, a reply
        // draft on the clipboard — no open-ended planner goal.
        for phrase in [
            "prüfe meine E-Mails",
            "check my mail",
            "was steht in meinen E-Mails",
        ] {
            match route(phrase) {
                Route::Act(p) => assert!(
                    matches!(p.steps[0], Step::MailCheck),
                    "{phrase}: expected mail triage, got {p:?}"
                ),
                other => panic!("{phrase}: expected an action, got {other:?}"),
            }
        }
        for phrase in ["antworte auf die erste E-Mail", "reply to the first email"] {
            match route(phrase) {
                Route::Act(p) => assert!(
                    matches!(p.steps[0], Step::MailReply { .. }),
                    "{phrase}: expected a reply draft, got {p:?}"
                ),
                other => panic!("{phrase}: expected an action, got {other:?}"),
            }
        }
        // "sende die Antwort" presses Send (on the draft this process wrote, or
        // on what the person composed); a reply sentence with a send tail runs
        // both steps in order.
        for phrase in [
            "sende die Antwort",
            "Sende die Antwort bitte",
            "sende sie ab",
            "send the reply",
            "send it",
            "absenden",
        ] {
            match route(phrase) {
                Route::Act(p) => assert_eq!(
                    p.steps,
                    vec![Step::MailSend],
                    "{phrase}: expected send step, got {p:?}"
                ),
                other => panic!("{phrase}: expected an action, got {other:?}"),
            }
        }
        for phrase in [
            "antworte auf die erste E-Mail und sende sie ab",
            "reply to the first email and send it",
        ] {
            match route(phrase) {
                Route::Act(p) => assert_eq!(
                    p.steps,
                    vec![
                        Step::MailReply {
                            instruction: String::new()
                        },
                        Step::MailSend,
                    ],
                    "{phrase}: expected draft then send, got {p:?}"
                ),
                other => panic!("{phrase}: expected an action, got {other:?}"),
            }
        }
        // "sende eine E-Mail an Max" is a compose goal, not a send command.
        assert!(!mail_send_request("sende eine E-Mail an Max"));
        match route("antworte auf die E-Mail und sag dass ich morgen komme") {
            Route::Act(p) => match &p.steps[0] {
                Step::MailReply { instruction } => assert!(instruction.contains("morgen")),
                other => panic!("expected instruction, got {other:?}"),
            },
            other => panic!("expected reply, got {other:?}"),
        }
        // "lies das vor" stays a read-back, answered without a planner.
        assert!(matches!(route("Lies das vor"), Route::Answer(_)));
    }

    #[test]
    fn switching_windows_is_a_step_of_its_own() {
        for (phrase, title) in [
            ("wechsle zum Fenster Einkaufsliste", "Einkaufsliste"),
            ("Wechsle ins Fenster \"Rechnung Mai\" bitte", "Rechnung Mai"),
            ("switch to the window Invoices", "Invoices"),
            ("focus the window Draft", "Draft"),
        ] {
            assert_eq!(
                steps(phrase),
                vec![Step::FocusWindow {
                    title: title.into()
                }],
                "{phrase}"
            );
        }
        // Chained: raise the window, then a shortcut runs in it.
        match route("wechsle zum Fenster Notizen und drück cmd+s") {
            Route::Act(p) => assert_eq!(
                p.steps,
                vec![
                    Step::FocusWindow {
                        title: "Notizen".into()
                    },
                    Step::Key {
                        combo: "cmd+s".into()
                    },
                ]
            ),
            other => panic!("expected window chain, got {other:?}"),
        }
        // A sentence that only mentions a window is not a switch.
        assert_eq!(window_request("mach das Fenster zu"), None);
        assert_eq!(window_request("wechsle zum fenster "), None);
    }

    #[test]
    fn natural_window_commands_become_shortcuts() {
        assert_eq!(
            steps("Mach das Fenster zu"),
            vec![Step::Key {
                combo: "cmd+w".into()
            }]
        );
        assert_eq!(
            steps("neuer Tab"),
            vec![Step::Key {
                combo: "cmd+t".into()
            }]
        );
        assert_eq!(
            steps("open a new tab"),
            vec![Step::Key {
                combo: "cmd+t".into()
            }]
        );
        assert_eq!(
            steps("vollbild"),
            vec![Step::Key {
                combo: "ctrl+cmd+f".into()
            }]
        );
        assert_eq!(
            steps("rückgängig"),
            vec![Step::Key {
                combo: "cmd+z".into()
            }]
        );
    }

    #[test]
    fn apps_launch_with_articles_stripped() {
        assert_eq!(
            steps("öffne Safari"),
            vec![Step::Launch {
                app: "safari".into(),
                goal: "öffne Safari".into()
            }]
        );
        assert_eq!(
            steps("Starte Notizen"),
            vec![Step::Launch {
                app: "notizen".into(),
                goal: "Starte Notizen".into()
            }]
        );
        assert_eq!(clean_app_name("die Notizen App"), "Notizen");
        assert_eq!(clean_app_name("den Taschenrechner"), "Taschenrechner");
    }

    #[test]
    fn typing_scrolling_and_keys() {
        assert_eq!(
            steps("schreib Hallo"),
            vec![Step::Type {
                text: "Hallo".into()
            }]
        );
        assert_eq!(
            steps("schreib Hallo in das Feld Suche"),
            vec![Step::Type {
                text: "Hallo".into()
            }]
        );
        assert_eq!(steps("scroll runter"), vec![Step::Scroll { dx: 0, dy: -6 }]);
        assert_eq!(
            steps("drück Enter"),
            vec![Step::Key {
                combo: "return".into()
            }]
        );
        assert_eq!(
            steps("click Speichern"),
            vec![Step::Run {
                goal: "click Speichern".into()
            }]
        );
    }

    #[test]
    fn sentences_chain_into_steps() {
        assert_eq!(
            steps("schreib Hallo und drück Enter"),
            vec![
                Step::Type {
                    text: "Hallo".into()
                },
                Step::Key {
                    combo: "return".into()
                }
            ]
        );
        assert_eq!(
            steps("Öffne Safari und mach einen neuen Tab"),
            vec![
                Step::Launch {
                    app: "safari".into(),
                    goal: "Öffne Safari".into()
                },
                Step::Key {
                    combo: "cmd+t".into()
                }
            ]
        );
        assert_eq!(
            steps("beende Notizen"),
            vec![
                Step::Launch {
                    app: "notizen".into(),
                    goal: "beende Notizen".into()
                },
                Step::Key {
                    combo: "cmd+q".into()
                }
            ]
        );
    }

    #[test]
    fn posts_route_to_compose_with_body_or_topic() {
        match route("Schreib einen LinkedIn-Beitrag: Hallo Welt") {
            Route::Act(p) => assert_eq!(
                p.steps,
                vec![Step::Post {
                    platform: "LinkedIn".into(),
                    topic: String::new(),
                    body: Some("Hallo Welt".into())
                }]
            ),
            other => panic!("expected post, got {other:?}"),
        }
        match route("Verfasse einen Post auf X über RustDive") {
            Route::Act(p) => assert_eq!(
                p.steps,
                vec![Step::Post {
                    platform: "X".into(),
                    topic: "RustDive".into(),
                    body: None
                }]
            ),
            other => panic!("expected post, got {other:?}"),
        }
        match route("write a LinkedIn post about local AI") {
            Route::Act(p) => assert!(matches!(p.steps[0], Step::Post { .. })),
            other => panic!("expected post, got {other:?}"),
        }
        // Plain typing mentioning an app is still typing.
        assert_eq!(
            steps("schreib Hallo"),
            vec![Step::Type {
                text: "Hallo".into()
            }]
        );
    }

    #[test]
    fn early_plans_are_only_fast_steps_and_extend_cleanly() {
        let early = early_plan("Öffne Safari").expect("launch acts early");
        let full = match route("Öffne Safari und mach einen neuen Tab") {
            Route::Act(p) => p,
            other => panic!("expected chain, got {other:?}"),
        };
        let rest = steps_after(&early.steps, &full.steps).expect("prefix matches");
        assert_eq!(
            rest,
            vec![Step::Key {
                combo: "cmd+t".into()
            }]
        );
        assert!(matches!(
            early_plan("öffne example.com").map(|p| p.steps),
            Some(steps) if matches!(steps.as_slice(), [Step::OpenUrl { .. }])
        ));
        assert!(early_plan("schreib Hallo").is_none());
        assert!(early_plan("klick Speichern").is_none());
        assert!(early_plan("Wie geht es dir?").is_none());
        assert_eq!(
            step_key(&Step::Key {
                combo: "CMD+T".into()
            }),
            "key:cmd+t"
        );
    }

    #[test]
    fn german_app_names_map_to_installed_names() {
        assert_eq!(app_alias("Notizen"), Some("Notes"));
        assert_eq!(app_alias("Taschenrechner"), Some("Calculator"));
        assert_eq!(app_alias("Safari"), Some("Safari"));
        assert_eq!(app_alias("etwas ganz anderes"), None);
    }

    #[test]
    fn acknowledgements_stay_silent() {
        assert_eq!(route("Okay."), Route::Empty);
        assert_eq!(route("Danke"), Route::Empty);
        assert_eq!(route("alles klar"), Route::Empty);
        assert_eq!(route("thank you"), Route::Empty);
        // A filler plus a real command is still a command.
        assert!(matches!(route("Okay öffne Safari"), Route::Act(_)));
    }

    #[test]
    fn asking_for_silence_stops_the_voice() {
        assert_eq!(route("Sei still"), Route::Stop);
        assert_eq!(route("be quiet"), Route::Stop);
        assert_eq!(route("stop talking"), Route::Stop);
        assert_eq!(route("nicht vorlesen"), Route::Stop);
    }

    #[test]
    fn speech_policy_defaults_to_silence() {
        // Default: the composer only listens. Nothing is read into the mic.
        assert_eq!(voice_mode_from(None, None), VoiceMode::Never);
        assert_eq!(voice_mode_from(Some("asked"), None), VoiceMode::Asked);
        assert_eq!(voice_mode_from(Some("always"), None), VoiceMode::Always);
        assert_eq!(voice_mode_from(None, Some("asked")), VoiceMode::Asked);
        assert_eq!(voice_mode_from(Some("bogus"), None), VoiceMode::Never);
        assert!(!speaks_actions(VoiceMode::Asked));
        assert!(speaks_answer(VoiceMode::Asked));
        assert!(!speaks_answer(VoiceMode::Never));
        assert!(!speaks_actions(VoiceMode::Never));
        assert!(speaks_actions(VoiceMode::Always));
        assert_eq!(proactive_from(None, None), Proactive::Card);
        assert_eq!(proactive_from(Some("off"), None), Proactive::Off);
        assert_eq!(proactive_from(Some("voice"), None), Proactive::Voice);
        assert_eq!(proactive_from(Some("x"), None), Proactive::Card);
    }

    #[test]
    fn readback_requests_are_understood_de_en() {
        assert!(readback_request("Lies das vor"));
        assert!(readback_request("lies es vor"));
        assert!(readback_request("read it aloud"));
        assert!(readback_request("What did you do?"));
        assert!(!readback_request("Öffne Safari"));
        assert!(!readback_request("wie ist das Wetter"));
    }

    #[test]
    fn email_context_is_recognised() {
        assert!(looks_like_email(
            "Posteingang\nBetreff: Angebot\nVon: Chef\nAn: mich"
        ));
        assert!(looks_like_email(
            "Subject: Hello\nFrom: Alex\nTo: me\nReply"
        ));
        assert!(!looks_like_email("Safari Startseite Favoriten Verlauf"));
    }

    #[test]
    fn modes_parse_and_default_to_balanced() {
        assert_eq!(parse_mode("fast"), Mode::Fast);
        assert_eq!(parse_mode(" Genau "), Mode::Accurate);
        assert_eq!(parse_mode("quality"), Mode::Accurate);
        assert_eq!(parse_mode(""), Mode::Balanced);
        assert_eq!(parse_mode("whatever"), Mode::Balanced);
    }

    #[test]
    fn reset_phrases_clear_the_session() {
        for phrase in [
            "vergiss alles",
            "Vergiss das.",
            "neue Sitzung",
            "reset memory",
            "forget everything",
            "clear context",
        ] {
            assert_eq!(route(phrase), Route::Reset, "{phrase}");
            assert!(reset_request(phrase), "{phrase}");
        }
        assert!(!reset_request("vergiss den Mülleimer nicht"));
        assert!(!reset_request("öffne Safari"));
    }

    #[test]
    fn colour_requests_name_background_or_text() {
        let bg = theme_request("Mach den Hintergrund blau").expect("background");
        assert_eq!(bg.background.as_deref(), Some("#173a7a"));
        assert!(bg.foreground.is_none());
        assert!(!bg.reset);

        let fg = theme_request("change the text color to white").expect("text");
        assert_eq!(fg.foreground.as_deref(), Some("#f5f7fa"));
        assert!(fg.background.is_none());

        let hex = theme_request("background #112233").expect("hex");
        assert_eq!(hex.background.as_deref(), Some("#112233"));

        let both = theme_request("Hintergrund blau und Text weiß").expect("both");
        assert_eq!(both.background.as_deref(), Some("#173a7a"));
        assert_eq!(both.foreground.as_deref(), Some("#f5f7fa"));

        let reset = theme_request("Setz die Farben zurück").expect("reset");
        assert!(reset.reset);
        assert!(reset.background.is_none());

        assert!(theme_request("Wie ist das Wetter?").is_none());
        assert!(theme_request("Erzähl mir etwas über Farben").is_none());
    }

    #[test]
    fn show_requests_highlight_without_pressing() {
        assert_eq!(
            show_request("zeig mir wo der Speichern Knopf ist").as_deref(),
            Some("der Speichern Knopf")
        );
        assert_eq!(
            show_request("Zeig mir, wo Senden ist?").as_deref(),
            Some("Senden")
        );
        assert_eq!(show_request("umkreise Senden").as_deref(), Some("Senden"));
        assert_eq!(show_request("highlight Save").as_deref(), Some("Save"));
        assert_eq!(
            show_request("show me where Save is").as_deref(),
            Some("Save")
        );
        assert!(show_request("zeig mir die E-Mails").is_none());
        match route("umkreise den Senden Knopf") {
            Route::Act(p) => assert!(
                matches!(p.steps.as_slice(), [Step::Show { goal, .. }] if goal == "den Senden Knopf")
            ),
            other => panic!("expected a show plan, got {other:?}"),
        }
        match route("zeig mir wo der Speichern Knopf ist") {
            Route::Act(p) => assert!(matches!(p.steps.as_slice(), [Step::Show { .. }])),
            other => panic!("expected a show plan, got {other:?}"),
        }
        let spec = show_spec("umkreise Senden in blau").unwrap();
        assert_eq!(
            (spec.goal.as_str(), spec.shape.as_str(), spec.color.as_str()),
            ("Senden", "circle", "blue")
        );
        let spec = show_spec("zeig mir wo Speichern ist mit Pfeil").unwrap();
        assert_eq!(
            (spec.goal.as_str(), spec.shape.as_str(), spec.color.as_str()),
            ("Speichern", "arrow", "")
        );
        let spec = show_spec("show me where Save is mit Linie in rot").unwrap();
        assert_eq!(
            (spec.goal.as_str(), spec.shape.as_str(), spec.color.as_str()),
            ("Save", "line", "red")
        );
        match route("umkreise Senden in blau") {
            Route::Act(p) => assert!(matches!(
                p.steps.as_slice(),
                [Step::Show { goal, shape, color }]
                    if goal == "Senden" && shape == "circle" && color == "blue"
            )),
            other => panic!("expected a styled show plan, got {other:?}"),
        }
    }

    #[test]
    fn resume_is_a_whole_sentence_request() {
        for phrase in ["mach weiter", "Weiter!", "continue", "resume", "fortsetzen"] {
            assert!(resume_request(phrase), "{phrase}");
        }
        assert!(!resume_request("scroll weiter"));
        assert!(!resume_request("mach das Fenster weiter"));
        assert!(!resume_request("öffne Safari"));
    }
}
