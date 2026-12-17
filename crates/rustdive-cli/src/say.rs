//! Spoken replies: the system voice, on this machine.
//!
//! The window can only show text; a person whose hands are busy hears nothing.
//! `rustdive say` speaks a line through the system's own voice — no model, no
//! network, no account. It only talks: it never presses, and a brake on the
//! screen does not silence it, because speech changes nothing.

/// Is a way to speak available on this machine?
pub fn available() -> bool {
    std::path::Path::new("/usr/bin/say").exists()
}

/// The command for one sentence, or `None` when there is nothing to say.
///
/// The text goes as a single argument, so a sentence with quotes or flags is
/// read, not parsed. A leading `-` would be taken for an option by `say`;
/// `--` ends the options first.
pub fn command(text: &str) -> Option<std::process::Command> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    let mut cmd = std::process::Command::new("/usr/bin/say");
    cmd.arg("--").arg(trimmed);
    Some(cmd)
}

/// Speaks the text and waits for it to finish. Returns what went wrong, if so.
pub fn run(text: &str) -> Result<(), String> {
    let Some(mut cmd) = command(text) else {
        return Err("nothing to say".into());
    };
    let status = cmd
        .status()
        .map_err(|e| format!("say did not start: {e}"))?;
    if status.success() {
        Ok(())
    } else {
        Err("the system voice refused".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_is_not_said() {
        assert!(command("").is_none());
        assert!(command("   \n ").is_none());
    }

    #[test]
    fn text_goes_after_a_double_dash() {
        let cmd = command("-v ist kein Flag).").expect("a command");
        let args: Vec<_> = cmd
            .get_args()
            .map(|a| a.to_string_lossy().to_string())
            .collect();
        assert_eq!(args, vec!["--", "-v ist kein Flag)."]);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn the_system_has_a_voice() {
        assert!(available(), "/usr/bin/say exists on macOS");
    }
}
