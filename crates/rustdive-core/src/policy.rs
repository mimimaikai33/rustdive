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
//! is an optional exact AX role. A file that exists but does not parse fails
//! closed: every action becomes a question instead of being silently ignored.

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
    /// Set when a policy file existed but could not be compiled.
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

    /// The policy a process uses: the file named by `RUSTDIVE_POLICY`, else
    /// `policy.json` beside the journal, else an empty policy.
    pub fn active() -> &'static Policy {
        static ACTIVE: OnceLock<Policy> = OnceLock::new();
        ACTIVE.get_or_init(|| {
            let Some(path) = policy_path() else {
                return Policy::default();
            };
            let Ok(text) = std::fs::read_to_string(&path) else {
                return Policy::default();
            };
            Policy::from_json(&text).unwrap_or_else(|e| Policy {
                rules: Vec::new(),
                broken: Some(format!("{}: {e}", path.display())),
            })
        })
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

    /// Why the process refuses normal decisions, if the policy file is broken.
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

fn policy_path() -> Option<std::path::PathBuf> {
    if let Ok(p) = std::env::var("RUSTDIVE_POLICY")
        && !p.trim().is_empty()
    {
        return Some(std::path::PathBuf::from(p));
    }
    let home = std::env::var("HOME").ok()?;
    Some(
        std::path::PathBuf::from(home)
            .join("Library")
            .join("Application Support")
            .join("rustdive")
            .join("policy.json"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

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
