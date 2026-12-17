//! Spoken replies: the system voice, on this machine.
//!
//! The window can only show text; a person whose hands are busy hears nothing.
//! `rustdive say` speaks a line through the system's own voice — no model, no
//! network, no account. It only talks: it never presses, and a brake on the
//! screen does not silence it, because speech changes nothing.

use std::process::Command;
use std::sync::OnceLock;

const SAY: &str = "/usr/bin/say";

/// The two languages the spoken replies are tuned for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lang {
    De,
    En,
}

/// One installed voice as listed by `say -v '?'`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Voice {
    pub name: String,
    pub locale: String,
}

/// Curated natural voices per language, best first. Names are base names,
/// matched against the part before " (" in the voice list.
const CURATED_DE: &[&str] = &["Anna", "Flo", "Reed", "Eddy", "Rocko"];
const CURATED_EN: &[&str] = &["Samantha", "Daniel", "Ava", "Zoe", "Alex"];

/// German function words, enough to tell a German sentence without umlauts
/// from an English one.
const GERMAN_WORDS: &[&str] = &[
    "der", "die", "das", "den", "dem", "des", "ein", "eine", "einen", "und", "ist", "nicht", "ich",
    "du", "kann", "kannst", "wird", "mit", "für", "auf", "zu", "im", "am", "vom", "zum", "zur",
    "bitte", "danke",
];

/// Is a way to speak available on this machine?
pub fn available() -> bool {
    std::path::Path::new(SAY).exists()
}

/// German if the text has umlauts/ß or German function words, else English.
pub fn detect_language(text: &str) -> Lang {
    if text
        .chars()
        .any(|c| matches!(c, 'ä' | 'ö' | 'ü' | 'Ä' | 'Ö' | 'Ü' | 'ß'))
    {
        return Lang::De;
    }
    // Split on non-letters so tokens must match whole words, not substrings.
    for word in text
        .split(|c: char| !c.is_alphabetic())
        .filter(|w| !w.is_empty())
    {
        let lower = word.to_lowercase();
        if GERMAN_WORDS.contains(&lower.as_str()) {
            return Lang::De;
        }
    }
    Lang::En
}

/// A locale token looks like `de_DE`, `en-US` or `ar_001`.
fn is_locale(token: &str) -> bool {
    let b = token.as_bytes();
    if b.len() != 5 && b.len() != 6 {
        return false;
    }
    b[..2].iter().all(|c| c.is_ascii_alphabetic())
        && (b[2] == b'_' || b[2] == b'-')
        && b[3..].iter().all(|c| c.is_ascii_alphanumeric())
}

/// Parse `say -v '?'` output. Format: `Name ...  de_DE    # sample text`.
/// Duplicate entries occur and are dropped.
pub fn parse_voices(table: &str) -> Vec<Voice> {
    let mut voices: Vec<Voice> = Vec::new();
    for line in table.lines() {
        let head = line.split('#').next().unwrap_or("").trim();
        if head.is_empty() {
            continue;
        }
        let Some((name_part, locale)) = head.rsplit_once(char::is_whitespace) else {
            continue;
        };
        let name = name_part.trim();
        let locale = locale.trim();
        if name.is_empty() || !is_locale(locale) {
            continue;
        }
        let voice = Voice {
            name: name.to_string(),
            locale: locale.to_string(),
        };
        if !voices.contains(&voice) {
            voices.push(voice);
        }
    }
    voices
}

fn base_name(name: &str) -> &str {
    name.split(" (").next().unwrap_or(name).trim()
}

/// Lower is better: 0 = Premium/Enhanced/Siri, 1.. = curated order, 100 = any.
fn voice_tier(voice: &Voice, lang: Lang) -> usize {
    let lower = voice.name.to_lowercase();
    if lower.contains("(premium)") || lower.contains("enhanced") || lower.contains("siri") {
        return 0;
    }
    let curated = match lang {
        Lang::De => CURATED_DE,
        Lang::En => CURATED_EN,
    };
    let base = base_name(&voice.name);
    if let Some(pos) = curated.iter().position(|n| n.eq_ignore_ascii_case(base)) {
        return 1 + pos;
    }
    100
}

fn lang_prefix(lang: Lang) -> &'static str {
    match lang {
        Lang::De => "de",
        Lang::En => "en",
    }
}

/// Preferred region for a language, used only to break ties deterministically.
fn primary_locale(lang: Lang) -> &'static str {
    match lang {
        Lang::De => "de_DE",
        Lang::En => "en_US",
    }
}

fn locale_matches(locale: &str, lang: Lang) -> bool {
    locale.len() >= 2 && locale[..2].eq_ignore_ascii_case(lang_prefix(lang))
}

/// Pick the most natural installed voice for a language, or `None` when no
/// installed voice speaks that language (caller falls back to system default).
pub fn pick_voice(voices: &[Voice], lang: Lang) -> Option<&str> {
    voices
        .iter()
        .filter(|v| locale_matches(&v.locale, lang))
        .min_by_key(|v| {
            let primary = !v.locale.eq_ignore_ascii_case(primary_locale(lang));
            (
                voice_tier(v, lang),
                primary,
                base_name(&v.name).to_lowercase(),
            )
        })
        .map(|v| v.name.as_str())
}

/// `RUSTDIVE_VOICE` (exact name) wins over automatic choice; blank is ignored.
pub fn resolve_voice(env_override: Option<&str>, voices: &[Voice], lang: Lang) -> Option<String> {
    if let Some(name) = env_override {
        let trimmed = name.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_string());
        }
    }
    pick_voice(voices, lang).map(str::to_string)
}

/// The installed voice list, read once per process.
fn installed_voices() -> &'static [Voice] {
    static VOICES: OnceLock<Vec<Voice>> = OnceLock::new();
    VOICES.get_or_init(|| {
        Command::new(SAY)
            .args(["-v", "?"])
            .output()
            .map(|out| parse_voices(&String::from_utf8_lossy(&out.stdout)))
            .unwrap_or_default()
    })
}

fn build_command(text: &str, voice: Option<&str>) -> Option<Command> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    let mut cmd = Command::new(SAY);
    if let Some(v) = voice {
        cmd.arg("-v").arg(v);
    }
    // The text goes as a single argument, so a sentence with quotes or flags is
    // read, not parsed. A leading `-` would be taken for an option by `say`;
    // `--` ends the options first.
    cmd.arg("--").arg(trimmed);
    Some(cmd)
}

/// The command for one sentence, or `None` when there is nothing to say.
pub fn command(text: &str) -> Option<Command> {
    if text.trim().is_empty() {
        return None;
    }
    let env = std::env::var("RUSTDIVE_VOICE").ok();
    let lang = detect_language(text);
    let voice = resolve_voice(env.as_deref(), installed_voices(), lang);
    build_command(text, voice.as_deref())
}

/// Speaks the text and waits for it to finish. Returns what went wrong, if so.
/// If a chosen voice fails, one retry uses the system default voice.
pub fn run(text: &str) -> Result<(), String> {
    run_watched(text, &|_| {}, &|| false)
}

/// Speaks like `run`, but spawns each voice process so a caller can interrupt
/// it: `publish` receives the pid while it plays (0 when done), and
/// `interrupted` is asked after a non-zero exit to tell a stop by the person
/// from a refused voice. An interrupted sentence is not a failure and is not
/// retried.
pub fn run_watched(
    text: &str,
    publish: &dyn Fn(i32),
    interrupted: &dyn Fn() -> bool,
) -> Result<(), String> {
    let Some(mut cmd) = command(text) else {
        return Err("nothing to say".into());
    };
    let had_voice = cmd.get_args().any(|a| a == "-v");
    let mut child = cmd.spawn().map_err(|e| format!("say did not start: {e}"))?;
    if interrupted() {
        let _ = child.kill();
        let _ = child.wait();
        return Ok(());
    }
    publish(child.id() as i32);
    let status = child
        .wait()
        .map_err(|e| format!("say did not start: {e}"))?;
    publish(0);
    if status.success() || interrupted() {
        return Ok(());
    }
    if !had_voice {
        return Err("the system voice refused".into());
    }
    let Some(mut fallback) = build_command(text, None) else {
        return Err("nothing to say".into());
    };
    let mut child = fallback
        .spawn()
        .map_err(|e| format!("say did not start: {e}"))?;
    if interrupted() {
        let _ = child.kill();
        let _ = child.wait();
        return Ok(());
    }
    publish(child.id() as i32);
    let status = child
        .wait()
        .map_err(|e| format!("say did not start: {e}"))?;
    publish(0);
    if status.success() || interrupted() {
        Ok(())
    } else {
        Err("the system voice refused".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args_of(cmd: &Command) -> Vec<String> {
        cmd.get_args()
            .map(|a| a.to_string_lossy().to_string())
            .collect()
    }

    #[test]
    fn nothing_is_not_said() {
        assert!(command("").is_none());
        assert!(command("   \n ").is_none());
        assert!(build_command("  ", Some("Anna")).is_none());
    }

    #[test]
    fn german_by_umlaut() {
        assert_eq!(detect_language("Schöne Grüße aus der Stadt."), Lang::De);
        assert_eq!(detect_language("Die Straße ist frei."), Lang::De);
    }

    #[test]
    fn german_by_function_words() {
        assert_eq!(
            detect_language("Der Bildschirm ist nicht gesperrt."),
            Lang::De
        );
        assert_eq!(detect_language("Bitte mach das Fenster zu."), Lang::De);
    }

    #[test]
    fn english_by_default() {
        assert_eq!(detect_language("The screen is not locked."), Lang::En);
        assert_eq!(detect_language("Hello, how can I help?"), Lang::En);
    }

    #[test]
    fn mixed_prefers_german() {
        assert_eq!(detect_language("Please öffne die Datei."), Lang::De);
        assert_eq!(detect_language("Open the file und sag Bescheid."), Lang::De);
    }

    #[test]
    fn parse_and_dedupe_a_voice_table() {
        let table = "\
Anna (Deutsch (Deutschland)) de_DE    # Hallo! Ich heiße Anna.
Anna (Deutsch (Deutschland)) de_DE    # Hallo! Ich heiße Anna.
Bad News            en_US    # Hello! My name is Bad News.
Daniel (Englisch (UK)) en_GB    # Hello! My name is Daniel.
Eddy (Chinesisch (China, Festland)) zh_CN    # 你好！我叫Eddy。
Broken line without locale
";
        let voices = parse_voices(table);
        assert_eq!(voices.len(), 4);
        assert_eq!(voices[0].name, "Anna (Deutsch (Deutschland))");
        assert_eq!(voices[0].locale, "de_DE");
        assert_eq!(voices[1].name, "Bad News");
        assert_eq!(voices[1].locale, "en_US");
        assert_eq!(voices[3].locale, "zh_CN");
    }

    #[test]
    fn pick_prefers_curated_and_respects_locale() {
        let table = "\
Bad News            en_US    # Hello!
Samantha (Englisch (USA)) en_US    # Hello!
Samantha (Englisch (USA)) en_US    # Hello!
Daniel (Englisch (UK)) en_GB    # Hello!
Anna (Deutsch (Deutschland)) de_DE    # Hallo!
Flo (Deutsch (Deutschland)) de_DE    # Hallo!
Eddy (Englisch (USA)) en_US    # Hello!
";
        let voices = parse_voices(table);
        assert_eq!(
            pick_voice(&voices, Lang::De),
            Some("Anna (Deutsch (Deutschland))")
        );
        assert_eq!(
            pick_voice(&voices, Lang::En),
            Some("Samantha (Englisch (USA))")
        );
    }

    #[test]
    fn premium_or_enhanced_beats_curated() {
        let table = "\
Anna (Deutsch (Deutschland)) de_DE    # Hallo!
Anna (Premium) de_DE    # Hallo!
Samantha (Englisch (USA)) en_US    # Hello!
Daniel (Enhanced) en_US    # Hello!
";
        let voices = parse_voices(table);
        assert_eq!(pick_voice(&voices, Lang::De), Some("Anna (Premium)"));
        assert_eq!(pick_voice(&voices, Lang::En), Some("Daniel (Enhanced)"));
    }

    #[test]
    fn no_voice_for_language_is_none() {
        let voices = parse_voices("Anna (Deutsch (Deutschland)) de_DE # Hallo!\n");
        assert_eq!(pick_voice(&voices, Lang::En), None);
        assert_eq!(pick_voice(&[], Lang::De), None);
    }

    #[test]
    fn env_override_wins() {
        let voices = parse_voices("Anna (Deutsch (Deutschland)) de_DE # Hallo!\n");
        assert_eq!(
            resolve_voice(Some("Meine Stimme"), &voices, Lang::De).as_deref(),
            Some("Meine Stimme")
        );
        assert_eq!(
            resolve_voice(Some("   "), &voices, Lang::De).as_deref(),
            Some("Anna (Deutsch (Deutschland))")
        );
        assert_eq!(resolve_voice(None, &[], Lang::En), None);
    }

    #[test]
    fn voice_goes_before_double_dash() {
        let cmd = build_command("-v ist kein Flag).", Some("Anna (Deutsch (Deutschland))"))
            .expect("a command");
        assert_eq!(
            args_of(&cmd),
            vec![
                "-v",
                "Anna (Deutsch (Deutschland))",
                "--",
                "-v ist kein Flag)."
            ]
        );
        let cmd = build_command("-v ist kein Flag).", None).expect("a command");
        assert_eq!(args_of(&cmd), vec!["--", "-v ist kein Flag)."]);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn the_system_has_a_voice() {
        assert!(available(), "/usr/bin/say exists on macOS");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn command_resolves_an_installed_voice_when_possible() {
        let text = "Hallo, ich bin da.";
        let cmd = command(text).expect("a command");
        let args = args_of(&cmd);
        assert_eq!(args[args.len() - 2], "--");
        assert_eq!(args[args.len() - 1], text);
        if let Some(expected) = pick_voice(installed_voices(), Lang::De) {
            assert_eq!(args[0], "-v");
            assert_eq!(args[1], expected);
        }
    }
}
