//! API keys in the macOS Keychain, never in the config file.
//!
//! Why the Keychain and not the file: `config.json` is read by every command,
//! backed up by every sync, and one `cat` away from a terminal scrollback. The
//! Keychain is the one store macOS gives us that is encrypted at rest, tied to
//! the user's login, and asks before an unfamiliar binary reads it. A key that
//! lives in the file has already leaked; a key that lives in the Keychain has
//! not.
//!
//! Why the `security` CLI and not the Security framework through FFI: the
//! workspace has no foreign crates and intends to keep it that way. Every Mac
//! ships `/usr/bin/security`; the project already shells out to `/usr/bin/fm`
//! for Apple Intelligence rather than linking the framework. The first access
//! from a new binary asks the user once — that prompt is the point, not a bug.
//!
//! One item per role and provider: the account name is `<role>:<provider>`
//! (`llm:openai`, `planner:anthropic`), the service is always `rustdive`. A
//! role without an explicit provider (local Ollama, llama.cpp) stores under
//! the provider name `default`. A role that falls back to another role reads
//! the fallback's item, because the resolve functions hand over the
//! already-resolved model.
//!
//! The key never appears in an error message, a log line or the config file.
//! `security find-generic-password -w` prints it to stdout, which
//! `Command::output` captures — it does not pass through the terminal.

use std::process::Command;

/// The Keychain service name every RustDive item lives under.
const SERVICE: &str = "rustdive";

/// The `security` binary. Every macOS has it at this path.
const SECURITY: &str = "/usr/bin/security";

/// The provider name used when a role names none: local endpoints share one
/// item under `default`.
pub const DEFAULT_PROVIDER: &str = "default";

/// The account name for one role and provider: `llm:openai`, `vision:default`.
///
/// Role and provider are validated by the caller against fixed allowlists
/// before they reach this function; the account name is built here so the
/// shape lives in exactly one place. An empty provider normalises to
/// `default`, so a key stored for a local endpoint is found regardless of
/// which local server answers.
fn account(role: &str, provider: &str) -> String {
    let p = provider.trim().to_ascii_lowercase();
    let p = if p.is_empty() { DEFAULT_PROVIDER } else { &p };
    format!("{role}:{p}")
}

/// Is the Keychain available on this system?
///
/// False off macOS, where there is no `security` binary. Callers treat that
/// as "no key stored" rather than an error: a local Ollama needs no key, and
/// a build on Linux must not fail because the Keychain is absent.
pub fn available() -> bool {
    std::path::Path::new(SECURITY).exists()
}

/// Stores a key for one role and provider, replacing any previous one.
///
/// The key travels as the `-w` argument, not through stdin: `security` reads
/// `-w` directly. The argument is visible in the process list for the few
/// milliseconds the call runs — the same exposure any Keychain CLI has. What
/// must not happen is the key in the config file, and that is what this
/// function exists to prevent.
pub fn store(role: &str, provider: &str, key: &str) -> Result<(), String> {
    if !available() {
        return Err("the macOS Keychain is not available on this system".into());
    }
    let key = key.trim();
    if key.is_empty() {
        return Err("an empty key is not stored".into());
    }
    if key.chars().any(|c| c.is_control()) {
        return Err("the key must not contain control characters".into());
    }
    // Delete first so a changed key replaces the old item instead of failing
    // with "duplicate item": add-generic-password refuses a second item with
    // the same service and account. Delete-then-add is unambiguous.
    let _ = delete(role, provider);
    let account = account(role, provider);
    let out = Command::new(SECURITY)
        .args(["add-generic-password", "-s", SERVICE, "-a", &account, "-w", key])
        .output()
        .map_err(|e| format!("security did not start: {e}"))?;
    if out.status.success() {
        Ok(())
    } else {
        // stderr from `security` names the service and account, never the key.
        let err = String::from_utf8_lossy(&out.stderr);
        Err(format!(
            "Keychain write failed: {}",
            err.trim().chars().take(200).collect::<String>()
        ))
    }
}

/// Reads the key for one role and provider. `None` when none is stored.
///
/// The key is captured from stdout and returned to the caller; it is never
/// printed, logged or written anywhere else. A Keychain prompt on first
/// access appears as a non-zero exit with a user-cancelled stderr, which
/// reads as `None` here — the caller reports "no key stored" and the user
/// retries, which prompts again.
pub fn read(role: &str, provider: &str) -> Option<String> {
    if !available() {
        return None;
    }
    let account = account(role, provider);
    let out = Command::new(SECURITY)
        .args(["find-generic-password", "-s", SERVICE, "-a", &account, "-w"])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let key = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if key.is_empty() {
        None
    } else {
        Some(key)
    }
}

/// Removes the key for one role and provider. Idempotent: a missing item is
/// not an error.
pub fn delete(role: &str, provider: &str) -> Result<(), String> {
    if !available() {
        return Ok(());
    }
    let account = account(role, provider);
    let out = Command::new(SECURITY)
        .args(["delete-generic-password", "-s", SERVICE, "-a", &account])
        .output()
        .map_err(|e| format!("security did not start: {e}"))?;
    // "could not be found" is success: the goal is that no item exists.
    if out.status.success() {
        return Ok(());
    }
    let err = String::from_utf8_lossy(&out.stderr);
    if err.contains("could not be found") || err.contains("not found") {
        return Ok(());
    }
    Err(format!(
        "Keychain delete failed: {}",
        err.trim().chars().take(200).collect::<String>()
    ))
}

/// Does a key exist for this role and provider, without reading it?
///
/// Cheaper than `read` when only the presence matters (the settings page shows
/// "key present" vs "no key"), and it never moves the key through memory.
pub fn exists(role: &str, provider: &str) -> bool {
    if !available() {
        return false;
    }
    let account = account(role, provider);
    Command::new(SECURITY)
        .args(["find-generic-password", "-s", SERVICE, "-a", &account])
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn account_names_are_role_and_provider() {
        assert_eq!(account("llm", "openai"), "llm:openai");
        assert_eq!(account("planner", "anthropic"), "planner:anthropic");
        // Provider case does not matter: the account name normalises it.
        assert_eq!(account("llm", "OpenAI"), "llm:openai");
        // An empty provider is the shared local slot.
        assert_eq!(account("llm", ""), "llm:default");
        assert_eq!(account("llm", "   "), "llm:default");
    }

    #[test]
    fn an_empty_key_is_refused() {
        if available() {
            assert!(store("llm", "openai", "").is_err());
            assert!(store("llm", "openai", "   ").is_err());
        }
    }

    #[test]
    fn a_key_with_control_characters_is_refused() {
        if available() {
            assert!(store("llm", "openai", "sk-abc\u{0}def").is_err());
            assert!(store("llm", "openai", "sk-abc\ndef").is_err());
        }
    }

    #[test]
    fn a_missing_key_reads_as_none() {
        // A role:provider pair that was never stored. The account name is
        // deliberately absurd so a real user key can never collide with it.
        assert_eq!(read("no-such-role-xyz", "no-such-provider-xyz"), None);
        assert!(!exists("no-such-role-xyz", "no-such-provider-xyz"));
    }

    #[test]
    fn store_read_delete_round_trip_with_a_dummy_key() {
        // Only runs where the Keychain exists. Uses a throwaway account name
        // and a dummy value — never a real key.
        if !available() {
            return;
        }
        let role = "rustdive-test-dummy";
        let provider = "dummy";
        let dummy = "sk-dummy-0123456789abcdef";
        store(role, provider, dummy).expect("store dummy");
        assert_eq!(read(role, provider).as_deref(), Some(dummy));
        assert!(exists(role, provider));
        // Replacing works: store deletes first.
        store(role, provider, "sk-dummy-replaced").expect("replace dummy");
        assert_eq!(read(role, provider).as_deref(), Some("sk-dummy-replaced"));
        delete(role, provider).expect("delete dummy");
        assert_eq!(read(role, provider), None);
        assert!(!exists(role, provider));
        // Deleting again is not an error.
        delete(role, provider).expect("delete is idempotent");
    }
}
