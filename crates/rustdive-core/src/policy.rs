//! A declarative policy over the gate: rules a person writes down once, compiled
//! into matchers that adjust the risk table on every decision.
//!
//! The policy can only make the gate stricter, with one deliberate exception:
//! an `allow` rule lifts a benign control the table did not know (`unknown` or
//! `compensable`) to `reversible`. It can never lift a danger word the table
//! rated `irreversible` — "Senden" stays a question even if a rule says allow.
//!
//! File shape (`policy.json` beside `config.json`, or `RUSTDIVE_POLICY`):
//!
//! ```json
//! {
//!   "allow": [{"role": "AXButton", "label": "7|8|9"}],
//!   "ask":   [{"label": "Senden|Send"}],
//!   "deny":  [{"label": "alles löschen"}]
//! }
//! ```
//!
//! `label` is a `|` list of case-insensitive patterns; `*` is a wildcard. `role`
//! is an optional exact AX role.
//!
//! Loading fails closed. An explicitly configured `RUSTDIVE_POLICY` that is
//! missing or unreadable, any existing path that cannot be read, and a file
//! that does not parse all yield a broken policy: every action becomes a
//! question (`Risk::Unknown`) and `forbids` returns true. Only the default
//! `policy.json` that simply does not exist is treated as an empty policy.
//! `Policy::active()` caches the initial load; `Policy::reload()` re-reads the
//! configured file.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use serde_json::Value;

use crate::gate::{Risk, RiskInput};

/// What a rule does to the table's answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Effect {
    Allow,
    Ask,
    Deny,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Rule {
    effect: Effect,
    role: Option<String>,
    patterns: Vec<String>,
    value_patterns: Vec<String>,
}

/// The compiled policy.
#[derive(Clone, Debug, Default)]
pub struct Policy {
    rules: Vec<Rule>,
    /// Set when a policy file could not be read or compiled.
    broken: Option<String>,
}

impl Policy {
    /// Compiles a policy document.
    pub fn from_json(raw: &str) -> Result<Policy, String> {
        let value: Value =
            serde_json::from_str(raw).map_err(|e| format!("policy is not JSON: {e}"))?;
        let object = value
            .as_object()
            .ok_or("policy must be a JSON object with allow/ask/deny")?;
        let mut rules = Vec::new();
        for key in object.keys() {
            if !matches!(key.as_str(), "allow" | "ask" | "deny" | "version") {
                return Err(format!("unknown policy key: {key}"));
            }
        }
        for (key, effect) in [
            ("allow", Effect::Allow),
            ("ask", Effect::Ask),
            ("deny", Effect::Deny),
        ] {
            let Some(list) = object.get(key) else {
                continue;
            };
            let list = list
                .as_array()
                .ok_or_else(|| format!("{key} must be an array of rules"))?;
            for (i, item) in list.iter().enumerate() {
                let rule = compile_rule(effect, item, &format!("{key}[{i}]"))?;
                rules.push(rule);
            }
        }
        Ok(Policy {
            rules,
            broken: None,
        })
    }

    /// Loads a policy from `path`. `explicit` is true when the operator named
    /// the path (`RUSTDIVE_POLICY`): a missing explicit file fails closed. A
    /// missing default file is an empty policy; any other read failure or a
    /// document that does not compile fails closed.
    pub fn load_from_path(path: &Path, explicit: bool) -> Policy {
        match std::fs::read_to_string(path) {
            Ok(text) => Policy::from_json(&text).unwrap_or_else(|e| Policy::broken_at(path, e)),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound && !explicit && absent(path) => {
                Policy::default()
            }
            Err(err) => Policy::broken_at(path, err),
        }
    }

    fn broken_at(path: &Path, reason: impl std::fmt::Display) -> Policy {
        Policy {
            rules: Vec::new(),
            broken: Some(format!("{}: {reason}", path.display())),
        }
    }

    fn load_configured() -> Policy {
        match policy_path() {
            Some((path, explicit)) => Policy::load_from_path(&path, explicit),
            None => Policy::default(),
        }
    }

    /// The policy a process uses: the file named by `RUSTDIVE_POLICY`, else
    /// `policy.json` beside the journal, else an empty policy. Loaded once.
    pub fn active() -> &'static Policy {
        static ACTIVE: OnceLock<Policy> = OnceLock::new();
        ACTIVE.get_or_init(Policy::load_configured)
    }

    /// Re-reads the policy from `RUSTDIVE_POLICY` or the default location.
    pub fn reload() -> Policy {
        Policy::load_configured()
    }

    /// The table's risk after this policy: deny first, then allow, then ask.
    pub fn adjust(&self, input: &RiskInput<'_>, base: Risk) -> Risk {
        if self.broken.is_some() {
            // Fail closed: a policy that cannot be read asks about everything.
            return Risk::Unknown;
        }
        let role = input.role;
        let label = input.label.to_lowercase();
        let value = input.value.to_lowercase();
        let mut risk = base;
        for rule in &self.rules {
            if rule.effect != Effect::Deny || !rule.matches(role, &label, &value) {
                continue;
            }
            return Risk::Irreversible;
        }
        for rule in &self.rules {
            if rule.effect != Effect::Allow || !rule.matches(role, &label, &value) {
                continue;
            }
            // Never lift what the table calls irreversible.
            if matches!(risk, Risk::Unknown | Risk::Compensable) {
                risk = Risk::Reversible;
            }
        }
        for rule in &self.rules {
            if rule.effect != Effect::Ask || !rule.matches(role, &label, &value) {
                continue;
            }
            if matches!(risk, Risk::Reversible | Risk::Compensable) {
                risk = Risk::Unknown;
            }
        }
        risk
    }

    /// Does the policy refuse this element outright? A deny rule, or a policy
    /// file that could not be read.
    pub fn forbids(&self, input: &RiskInput<'_>) -> bool {
        if self.broken.is_some() {
            return true;
        }
        let label = input.label.to_lowercase();
        let value = input.value.to_lowercase();
        self.rules
            .iter()
            .any(|r| r.effect == Effect::Deny && r.matches(input.role, &label, &value))
    }

    /// Why the process refuses normal decisions, if the policy is broken.
    pub fn broken(&self) -> Option<&str> {
        self.broken.as_deref()
    }

    /// Number of compiled rules.
    pub fn len(&self) -> usize {
        self.rules.len()
    }

    pub fn is_empty(&self) -> bool {
        self.rules.is_empty()
    }
}

impl Rule {
    fn matches(&self, role: &str, label: &str, value: &str) -> bool {
        if let Some(want) = &self.role
            && !want.eq_ignore_ascii_case(role)
        {
            return false;
        }
        if self.patterns.is_empty() && self.value_patterns.is_empty() {
            return false;
        }
        let label_hit =
            !self.patterns.is_empty() && self.patterns.iter().any(|p| glob_match(p, label));
        let value_hit = !self.value_patterns.is_empty()
            && self.value_patterns.iter().any(|p| glob_match(p, value));
        // All given fields must fit: a rule with role + label requires both;
        // label and value are two ways to name the same control.
        label_hit || value_hit
    }
}

fn compile_rule(effect: Effect, item: &Value, where_: &str) -> Result<Rule, String> {
    let object = item
        .as_object()
        .ok_or_else(|| format!("{where_} must be an object"))?;
    for key in object.keys() {
        if !matches!(key.as_str(), "role" | "label" | "value") {
            return Err(format!("unknown field {key} in {where_}"));
        }
    }
    let role = object
        .get("role")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|r| !r.is_empty())
        .map(str::to_string);
    let split = |key: &str| -> Result<Vec<String>, String> {
        let Some(v) = object.get(key) else {
            return Ok(Vec::new());
        };
        let s = v
            .as_str()
            .ok_or_else(|| format!("{where_}.{key} must be a string"))?;
        let parts: Vec<String> = s
            .split('|')
            .map(|p| p.trim().to_lowercase())
            .filter(|p| !p.is_empty())
            .collect();
        if parts.is_empty() {
            return Err(format!("{where_}.{key} is empty"));
        }
        Ok(parts)
    };
    let patterns = split("label")?;
    let value_patterns = split("value")?;
    if patterns.is_empty() && value_patterns.is_empty() {
        return Err(format!("{where_} needs a label or value"));
    }
    Ok(Rule {
        effect,
        role,
        patterns,
        value_patterns,
    })
}

/// Case-insensitive glob with `*` matching any run of characters.
fn glob_match(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.to_lowercase().chars().collect();
    let t: Vec<char> = text.to_lowercase().chars().collect();
    let (mut pi, mut ti) = (0usize, 0usize);
    let mut star: Option<usize> = None;
    let mut mark = 0usize;
    while ti < t.len() {
        if pi < p.len() && (p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star = Some(pi);
            mark = ti;
            pi += 1;
        } else if let Some(s) = star {
            pi = s + 1;
            mark += 1;
            ti = mark;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

/// Nothing exists at `path`, not even a dangling symlink.
fn absent(path: &Path) -> bool {
    path.symlink_metadata()
        .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
}

/// The configured path and whether `RUSTDIVE_POLICY` named it explicitly.
fn policy_path() -> Option<(PathBuf, bool)> {
    if let Ok(p) = std::env::var("RUSTDIVE_POLICY")
        && !p.trim().is_empty()
    {
        return Some((PathBuf::from(p), true));
    }
    let home = std::env::var("HOME").ok()?;
    Some((
        PathBuf::from(home)
            .join("Library")
            .join("Application Support")
            .join("rustdive")
            .join("policy.json"),
        false,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::ffi::OsStr;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicU64, Ordering};

    fn input<'a>(role: &'a str, label: &'a str, value: &'a str) -> RiskInput<'a> {
        RiskInput {
            role,
            subrole: "",
            label,
            value,
            actions: &[],
            dialog_open: false,
            undo_available: false,
        }
    }

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> TempDir {
            static NEXT: AtomicU64 = AtomicU64::new(0);
            let dir = std::env::temp_dir().join(format!(
                "rustdive-policy-{}-{}-{tag}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            std::fs::create_dir_all(&dir).unwrap();
            TempDir(dir)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    static ENV_LOCK: Mutex<()> = Mutex::new(());

    struct EnvRestore(Option<std::ffi::OsString>);

    impl EnvRestore {
        fn set(value: impl AsRef<OsStr>) -> EnvRestore {
            let old = std::env::var_os("RUSTDIVE_POLICY");
            // SAFETY: only this test mutates RUSTDIVE_POLICY, it holds
            // ENV_LOCK, and Policy::active() is initialized before the set.
            unsafe { std::env::set_var("RUSTDIVE_POLICY", value) };
            EnvRestore(old)
        }
    }

    impl Drop for EnvRestore {
        fn drop(&mut self) {
            // SAFETY: same invariants as in `set`.
            unsafe {
                match &self.0 {
                    Some(v) => std::env::set_var("RUSTDIVE_POLICY", v),
                    None => std::env::remove_var("RUSTDIVE_POLICY"),
                }
            }
        }
    }

    #[test]
    fn missing_default_policy_is_empty_but_missing_explicit_is_broken() {
        let dir = TempDir::new("missing");
        let missing = dir.path().join("policy.json");

        let default = Policy::load_from_path(&missing, false);
        assert!(default.broken().is_none());
        assert_eq!(default.len(), 0);
        assert_eq!(
            default.adjust(&input("AXTab", "Reload", ""), Risk::Reversible),
            Risk::Reversible
        );
        assert!(!default.forbids(&input("AXTab", "Reload", "")));

        let explicit = Policy::load_from_path(&missing, true);
        assert!(explicit.broken().is_some());
        assert_eq!(
            explicit.adjust(&input("AXTab", "Reload", ""), Risk::Reversible),
            Risk::Unknown
        );
        assert!(explicit.forbids(&input("AXTab", "Reload", "")));
    }

    #[test]
    fn unreadable_existing_policy_fails_closed() {
        let dir = TempDir::new("unreadable");
        // A directory at the policy path exists but cannot be read as a file.
        let as_dir = dir.path().join("as-dir");
        std::fs::create_dir(&as_dir).unwrap();
        for explicit in [false, true] {
            let p = Policy::load_from_path(&as_dir, explicit);
            assert!(p.broken().is_some(), "explicit={explicit}");
            assert_eq!(
                p.adjust(&input("AXTab", "Reload", ""), Risk::Reversible),
                Risk::Unknown
            );
            assert!(p.forbids(&input("AXTab", "Reload", "")));
        }

        // A dangling symlink exists at the path but has no readable target.
        #[cfg(unix)]
        {
            let dangling = dir.path().join("dangling.json");
            std::os::unix::fs::symlink(dir.path().join("gone.json"), &dangling).unwrap();
            let p = Policy::load_from_path(&dangling, false);
            assert!(p.broken().is_some());
            assert_eq!(
                p.adjust(&input("AXTab", "Reload", ""), Risk::Reversible),
                Risk::Unknown
            );
            assert!(p.forbids(&input("AXTab", "Reload", "")));
        }
    }

    #[test]
    fn invalid_json_policy_fails_closed() {
        let dir = TempDir::new("invalid");
        let file = dir.path().join("policy.json");
        std::fs::write(&file, "{").unwrap();
        for explicit in [false, true] {
            let p = Policy::load_from_path(&file, explicit);
            assert!(p.broken().is_some(), "explicit={explicit}");
            assert_eq!(
                p.adjust(&input("AXTab", "Reload", ""), Risk::Reversible),
                Risk::Unknown
            );
            assert!(p.forbids(&input("AXTab", "Reload", "")));
        }
    }

    #[test]
    fn valid_policy_file_loads_its_rules() {
        let dir = TempDir::new("valid");
        let file = dir.path().join("policy.json");
        std::fs::write(&file, r#"{"deny":[{"label":"alles löschen"}]}"#).unwrap();
        let p = Policy::load_from_path(&file, false);
        assert!(p.broken().is_none());
        assert_eq!(p.len(), 1);
        assert!(p.forbids(&input("AXButton", "Alles löschen", "")));
    }

    #[test]
    fn reload_rereads_the_configured_file() {
        let _lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        // Pin the process-wide cache before the environment changes below.
        let _ = Policy::active();

        let dir = TempDir::new("reload");
        let file = dir.path().join("policy.json");
        std::fs::write(&file, r#"{"deny":[{"label":"alles löschen"}]}"#).unwrap();

        {
            let _env = EnvRestore::set(&file);
            let first = Policy::reload();
            assert!(first.broken().is_none());
            assert_eq!(first.len(), 1);
            assert!(first.forbids(&input("AXButton", "Alles löschen", "")));

            std::fs::write(&file, r#"{"allow":[{"role":"AXButton","label":"7"}]}"#).unwrap();
            let second = Policy::reload();
            assert_eq!(second.len(), 1);
            assert!(!second.forbids(&input("AXButton", "Alles löschen", "")));
            assert_eq!(
                second.adjust(&input("AXButton", "7", ""), Risk::Unknown),
                Risk::Reversible
            );

            std::fs::remove_file(&file).unwrap();
            let missing = Policy::reload();
            assert!(
                missing.broken().is_some(),
                "a missing explicit policy fails closed"
            );
            assert_eq!(
                missing.adjust(&input("AXTab", "Reload", ""), Risk::Reversible),
                Risk::Unknown
            );
            assert!(missing.forbids(&input("AXTab", "Reload", "")));
        }

        // With the env restored, reload falls back to the default location.
        if std::env::var_os("RUSTDIVE_POLICY").is_none() {
            let after = Policy::reload();
            match std::env::var("HOME") {
                Ok(home) => {
                    let path = PathBuf::from(home)
                        .join("Library")
                        .join("Application Support")
                        .join("rustdive")
                        .join("policy.json");
                    let expected = Policy::load_from_path(&path, false);
                    assert_eq!(after.broken().is_some(), expected.broken().is_some());
                    assert_eq!(after.len(), expected.len());
                }
                Err(_) => assert!(after.broken().is_none()),
            }
        }
    }

    #[test]
    fn globs_match_case_insensitively_and_star_crosses_anything() {
        assert!(glob_match("send*", "Senden"));
        assert!(glob_match("*löschen*", "Alles löschen jetzt"));
        assert!(!glob_match("send", "Senden"));
        assert!(glob_match("send", "Send"));
        assert!(glob_match("7", "7"));
    }

    #[test]
    fn allow_lifts_an_unknown_button_but_never_a_danger_word() {
        let p = Policy::from_json(r#"{"allow":[{"role":"AXButton","label":"7|8|9"}]}"#).unwrap();
        assert_eq!(
            p.adjust(&input("AXButton", "7", ""), Risk::Unknown),
            Risk::Reversible
        );
        assert_eq!(
            p.adjust(&input("AXButton", "Senden", ""), Risk::Irreversible),
            Risk::Irreversible,
            "a policy never lifts an irreversible table verdict"
        );
        assert_eq!(
            p.adjust(&input("AXButton", "Weiter", ""), Risk::Unknown),
            Risk::Unknown
        );
        assert_eq!(
            p.adjust(&input("AXTab", "7", ""), Risk::Unknown),
            Risk::Unknown,
            "the role has to match too"
        );
    }

    #[test]
    fn deny_wins_over_everything_and_ask_tightens_free_actions() {
        let p = Policy::from_json(
            r#"{"deny":[{"label":"Papierkorb leeren"}],"ask":[{"label":"Weiter"}],"allow":[{"label":"Weiter"}]}"#,
        )
        .unwrap();
        assert_eq!(
            p.adjust(
                &input("AXButton", "Papierkorb leeren", ""),
                Risk::Reversible
            ),
            Risk::Irreversible
        );
        // Deny checked first: the allow rule cannot rescue a denied label.
        let both =
            Policy::from_json(r#"{"deny":[{"label":"Weiter"}],"allow":[{"label":"Weiter"}]}"#)
                .unwrap();
        assert_eq!(
            both.adjust(&input("AXButton", "Weiter", ""), Risk::Reversible),
            Risk::Irreversible
        );
        // Ask on a free action turns it into a question.
        assert_eq!(
            p.adjust(&input("AXTab", "Weiter", ""), Risk::Reversible),
            Risk::Unknown
        );
    }

    #[test]
    fn a_deny_rule_or_a_broken_file_forbids_an_element() {
        let p = Policy::from_json(r#"{"deny":[{"label":"alles löschen"}]}"#).unwrap();
        assert!(p.forbids(&input("AXButton", "Alles löschen", "")));
        assert!(!p.forbids(&input("AXButton", "Weiter", "")));
        let broken = Policy {
            rules: Vec::new(),
            broken: Some("bad".into()),
        };
        assert!(broken.forbids(&input("AXTab", "Reload", "")));
    }

    #[test]
    fn a_broken_policy_fails_closed_instead_of_being_ignored() {
        let p = Policy {
            rules: Vec::new(),
            broken: Some("bad".into()),
        };
        assert_eq!(
            p.adjust(&input("AXTab", "Reload", ""), Risk::Reversible),
            Risk::Unknown
        );
        assert!(Policy::from_json("{").is_err());
        assert!(Policy::from_json(r#"{"allow":{}}"#).is_err());
        assert!(Policy::from_json(r#"{"allow":[{"label":"x","extra":1}]}"#).is_err());
        assert!(Policy::from_json(r#"{"allow":[{}]}"#).is_err());
        assert!(Policy::from_json(r#"{"bogus":[]}"#).is_err());
    }
}
