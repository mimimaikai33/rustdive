//! Skill library helpers: parameter slots, instantiation, partial replay,
//! negative memory and simple template induction.
//!
//! Self-contained APIs; the planner is not wired to them yet. A recorded step
//! can carry `{slot}` placeholders in its text fields. Instantiation replaces
//! every placeholder from a value map and refuses to leave a literal `{slot}`
//! behind — an unresolved slot is an error or stops a replay prefix, never an
//! action.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use crate::store::{StoreLock, write_atomically};
use crate::workflows::{SkillMeta, Workflow, WorkflowStep};

/// Placeholders are `{name}` where the name is non-empty and made of ASCII
/// alphanumerics, `_` or `-`.
fn token_spans(text: &str) -> Vec<(usize, usize, String)> {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'{'
            && let Some(rel) = text[i + 1..].find('}')
        {
            let end = i + 1 + rel;
            let name = &text[i + 1..end];
            if !name.is_empty()
                && name
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
            {
                out.push((i, end + 1, name.to_string()));
                i = end + 1;
                continue;
            }
        }
        i += 1;
    }
    out
}

fn slots_in_text(text: &str) -> Vec<String> {
    token_spans(text)
        .into_iter()
        .map(|(_, _, name)| name)
        .collect()
}

fn subst_text(text: &str, values: &BTreeMap<String, String>) -> Result<String, String> {
    let spans = token_spans(text);
    if spans.is_empty() {
        return Ok(text.to_string());
    }
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    for (start, end, name) in spans {
        out.push_str(&text[at..start]);
        let Some(value) = values.get(&name) else {
            return Err(format!("unresolved slot {{{name}}}"));
        };
        out.push_str(value);
        at = end;
    }
    out.push_str(&text[at..]);
    Ok(out)
}

fn step_fields(s: &WorkflowStep) -> Vec<(&'static str, Option<&str>)> {
    vec![
        ("goal", Some(s.goal.as_str())),
        ("why", (!s.why.is_empty()).then_some(s.why.as_str())),
        ("text", s.text.as_deref()),
        ("query", s.query.as_deref()),
        ("url", s.url.as_deref()),
        ("path", s.path.as_deref()),
        ("app", s.app.as_deref()),
        ("to", s.to.as_deref()),
        ("key", s.key.as_deref()),
    ]
}

fn map_step_fields(
    s: &WorkflowStep,
    mut f: impl FnMut(&'static str, Option<&str>) -> Result<String, String>,
) -> Result<WorkflowStep, String> {
    let mut out = s.clone();
    out.goal = f("goal", Some(&s.goal))?;
    out.why = if s.why.is_empty() {
        String::new()
    } else {
        f("why", Some(&s.why))?
    };
    out.text = match s.text.as_deref() {
        Some(v) => Some(f("text", Some(v))?),
        None => None,
    };
    out.query = match s.query.as_deref() {
        Some(v) => Some(f("query", Some(v))?),
        None => None,
    };
    out.url = match s.url.as_deref() {
        Some(v) => Some(f("url", Some(v))?),
        None => None,
    };
    out.path = match s.path.as_deref() {
        Some(v) => Some(f("path", Some(v))?),
        None => None,
    };
    out.app = match s.app.as_deref() {
        Some(v) => Some(f("app", Some(v))?),
        None => None,
    };
    out.to = match s.to.as_deref() {
        Some(v) => Some(f("to", Some(v))?),
        None => None,
    };
    out.key = match s.key.as_deref() {
        Some(v) => Some(f("key", Some(v))?),
        None => None,
    };
    Ok(out)
}

/// Placeholder slot names found in one step's text fields, in order.
pub fn step_slots(step: &WorkflowStep) -> Vec<String> {
    let mut out = Vec::new();
    for (_, value) in step_fields(step) {
        if let Some(text) = value {
            for name in slots_in_text(text) {
                if !out.contains(&name) {
                    out.push(name);
                }
            }
        }
    }
    out
}

/// Placeholder slot names across the goal and all steps, in order, unique.
pub fn detect_slots(workflow: &Workflow) -> Vec<String> {
    let mut out = Vec::new();
    let mut push = |names: Vec<String>| {
        for name in names {
            if !out.contains(&name) {
                out.push(name);
            }
        }
    };
    push(slots_in_text(&workflow.goal));
    for step in &workflow.steps {
        push(step_slots(step));
    }
    out
}

/// Instantiates one step: every `{slot}` must have a value or this errors.
pub fn instantiate_step(
    step: &WorkflowStep,
    values: &BTreeMap<String, String>,
) -> Result<WorkflowStep, String> {
    map_step_fields(step, |_, value| match value {
        Some(text) => subst_text(text, values),
        None => Ok(String::new()),
    })
}

impl Workflow {
    /// Placeholder slots in this workflow's goal and steps.
    pub fn slots(&self) -> Vec<String> {
        detect_slots(self)
    }

    /// Returns a copy with every `{slot}` filled from `values`. Errors when
    /// any placeholder has no value; never yields a literal `{slot}` action.
    pub fn instantiate(&self, values: &BTreeMap<String, String>) -> Result<Workflow, String> {
        let goal = subst_text(&self.goal, values)?;
        let steps = self
            .steps
            .iter()
            .map(|s| instantiate_step(s, values))
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Workflow { goal, steps })
    }
}

/// The replayable prefix of a skill.
#[derive(Debug, Clone, PartialEq)]
pub struct ReplayPrefix {
    pub steps: Vec<WorkflowStep>,
    /// Index of the step where replay stopped (absent when the whole skill is
    /// replayable).
    pub stopped_at: Option<usize>,
    pub reason: Option<String>,
}

impl ReplayPrefix {
    pub fn len(&self) -> usize {
        self.steps.len()
    }

    pub fn is_empty(&self) -> bool {
        self.steps.is_empty()
    }

    pub fn complete(&self) -> bool {
        self.stopped_at.is_none()
    }
}

/// Instantiates steps from the start of `workflow` while they resolve and pass
/// `failed`. Stops before the first step whose slot is unresolved (when
/// `values` is `None` or missing a key) or for which `failed` is true, so the
/// planner can replay the confirmed prefix and plan the rest live.
pub fn replay_prefix<F>(
    workflow: &Workflow,
    values: Option<&BTreeMap<String, String>>,
    failed: F,
) -> ReplayPrefix
where
    F: Fn(&WorkflowStep) -> bool,
{
    let empty = BTreeMap::new();
    let values = values.unwrap_or(&empty);
    let mut steps = Vec::new();
    for (i, step) in workflow.steps.iter().enumerate() {
        match instantiate_step(step, values) {
            Err(reason) => {
                return ReplayPrefix {
                    steps,
                    stopped_at: Some(i),
                    reason: Some(reason),
                };
            }
            Ok(inst) => {
                if failed(&inst) {
                    return ReplayPrefix {
                        steps,
                        stopped_at: Some(i),
                        reason: Some("step failed".into()),
                    };
                }
                steps.push(inst);
            }
        }
    }
    ReplayPrefix {
        steps,
        stopped_at: None,
        reason: None,
    }
}

fn char_eq_ci(a: char, b: char) -> bool {
    a == b || a.to_lowercase().eq(b.to_lowercase())
}

fn match_literal(lit: &[char], text: &[char], at: usize) -> bool {
    lit.len() <= text.len().saturating_sub(at)
        && lit
            .iter()
            .zip(&text[at..at + lit.len()])
            .all(|(a, b)| char_eq_ci(*a, *b))
}

fn match_template(
    lits: &[Vec<char>],
    text: &[char],
    slot: usize,
    pos: usize,
    out: &mut Vec<String>,
) -> bool {
    let slots = lits.len() - 1;
    if slot == slots {
        return pos == text.len();
    }
    let next = &lits[slot + 1];
    let remaining_chars = lits[slot + 1..].iter().map(Vec::len).sum::<usize>() + (slots - slot - 1);
    let max_end = text.len().saturating_sub(remaining_chars);
    for end in (pos + 1)..=max_end {
        if match_literal(next, text, end) {
            out.push(text[pos..end].iter().collect());
            if match_template(lits, text, slot + 1, end + next.len(), out) {
                return true;
            }
            out.pop();
        }
    }
    false
}

/// Captures slot values from `new_goal` for a goal template containing
/// `{slot}` placeholders. Literal text around the placeholders is compared
/// case-insensitively and anchored at both ends; each slot captures a
/// non-empty span and keeps the new goal's original case. Returns `None` when
/// the template has no slots, literals do not match, a capture would be empty,
/// or placeholders are adjacent or repeat a name (ambiguous).
pub fn goal_template_values(
    template_goal: &str,
    new_goal: &str,
) -> Option<BTreeMap<String, String>> {
    let spans = token_spans(template_goal);
    if spans.is_empty() {
        return None;
    }
    let mut names: Vec<String> = Vec::new();
    let mut lits: Vec<String> = Vec::with_capacity(spans.len() + 1);
    let mut at = 0;
    let mut prev_end: Option<usize> = None;
    for (start, end, name) in &spans {
        if prev_end.is_some_and(|p| p == *start) {
            return None;
        }
        if names.contains(name) {
            return None;
        }
        names.push(name.clone());
        lits.push(template_goal[at..*start].to_string());
        at = *end;
        prev_end = Some(*end);
    }
    lits.push(template_goal[at..].to_string());

    let t_lits: Vec<Vec<char>> = lits.iter().map(|s| s.chars().collect()).collect();
    let n_chars: Vec<char> = new_goal.chars().collect();
    if !match_literal(&t_lits[0], &n_chars, 0) {
        return None;
    }
    let mut captures: Vec<String> = Vec::new();
    let start = t_lits[0].len();
    if !match_template(&t_lits, &n_chars, 0, start, &mut captures) || captures.len() != names.len()
    {
        return None;
    }
    Some(names.into_iter().zip(captures).collect())
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum ValueKind {
    Quoted,
    Url,
    Email,
    Path,
    Number,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ValueToken {
    kind: ValueKind,
    text: String,
}

fn is_email_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '%' | '+' | '-')
}

/// Length in chars of an email address starting at `chars[i]`, if any.
fn email_len(chars: &[char], i: usize) -> Option<usize> {
    let mut j = i;
    while j < chars.len() && is_email_char(chars[j]) {
        j += 1;
    }
    if j == i || j >= chars.len() || chars[j] != '@' {
        return None;
    }
    let local = j - i;
    if local == 0 {
        return None;
    }
    j += 1;
    let domain_start = j;
    let mut dots = 0usize;
    while j < chars.len() {
        let c = chars[j];
        if c.is_ascii_alphanumeric() || c == '-' {
            j += 1;
        } else if c == '.' {
            if j == domain_start || j + 1 >= chars.len() || !chars[j + 1].is_ascii_alphanumeric() {
                break;
            }
            dots += 1;
            j += 1;
        } else {
            break;
        }
    }
    if dots == 0 || j <= domain_start + 1 {
        return None;
    }
    Some(j - i)
}

fn ends_token(c: char) -> bool {
    c.is_whitespace() || matches!(c, ',' | ';' | ')' | ']' | '}' | '"' | '\'' | '?')
}

fn scan_value_tokens(goal: &str) -> (Vec<String>, Vec<ValueToken>) {
    let chars: Vec<char> = goal.chars().collect();
    let mut lits: Vec<String> = Vec::new();
    let mut tokens: Vec<ValueToken> = Vec::new();
    let mut lit_start = 0usize;
    let mut i = 0usize;
    while i < chars.len() {
        let c = chars[i];
        let prev_alnum = i > 0 && chars[i - 1].is_alphanumeric();
        let mut consumed: Option<(usize, ValueKind)> = None;

        if c == '"' || c == '\'' {
            let quote = c;
            let mut j = i + 1;
            let mut escaped = false;
            while j < chars.len() {
                let d = chars[j];
                if escaped {
                    escaped = false;
                } else if d == '\\' {
                    escaped = true;
                } else if d == quote {
                    break;
                }
                j += 1;
            }
            if j < chars.len() && j > i + 1 {
                consumed = Some((j + 1 - i, ValueKind::Quoted));
            }
        }

        if consumed.is_none() {
            let rest: String = chars[i..chars.len().min(i + 8)].iter().collect();
            let lowered = rest.to_lowercase();
            if lowered.starts_with("https://") || lowered.starts_with("http://") {
                let mut j = i;
                while j < chars.len() && !ends_token(chars[j]) {
                    j += 1;
                }
                if j > i {
                    consumed = Some((j - i, ValueKind::Url));
                }
            }
        }

        if consumed.is_none()
            && !prev_alnum
            && let Some(len) = email_len(&chars, i)
        {
            consumed = Some((len, ValueKind::Email));
        }

        if consumed.is_none() && c == '/' && !prev_alnum && !(i > 0 && chars[i - 1] == '/') {
            let mut j = i + 1;
            while j < chars.len() && !ends_token(chars[j]) {
                j += 1;
            }
            if j > i + 1 {
                consumed = Some((j - i, ValueKind::Path));
            }
        }

        if consumed.is_none() && c.is_ascii_digit() && !prev_alnum {
            let mut j = i;
            while j < chars.len() && chars[j].is_ascii_digit() {
                j += 1;
            }
            if j + 1 < chars.len() && chars[j] == '.' && chars[j + 1].is_ascii_digit() {
                j += 1;
                while j < chars.len() && chars[j].is_ascii_digit() {
                    j += 1;
                }
            }
            let next_alnum = j < chars.len() && chars[j].is_alphanumeric();
            if !next_alnum {
                consumed = Some((j - i, ValueKind::Number));
            }
        }

        if let Some((len, kind)) = consumed {
            lits.push(chars[lit_start..i].iter().collect());
            tokens.push(ValueToken {
                kind,
                text: chars[i..i + len].iter().collect(),
            });
            i += len;
            lit_start = i;
        } else {
            i += 1;
        }
    }
    lits.push(chars[lit_start..].iter().collect());
    (lits, tokens)
}

/// For recorded goals without placeholders: when `recorded_goal` and
/// `new_goal` differ only in deterministic value tokens (double- or
/// single-quoted strings including their quotes, URLs, email addresses,
/// absolute paths, numbers), returns the `old -> new` map in order.
///
/// The map keys and values are the token text exactly as written, quotes
/// included: `Add "Milk", then Save` vs `Add "Bread", then Save` yields
/// `{"\"Milk\"": "\"Bread\""}`, so whole-occurrence substitution round-trips.
/// Returns `None` when the remaining structure differs, token categories or
/// counts do not line up, one old token would map to two different new tokens,
/// or there is no differing token.
pub fn derive_goal_replacements(
    recorded_goal: &str,
    new_goal: &str,
) -> Option<BTreeMap<String, String>> {
    let (old_lits, old_tokens) = scan_value_tokens(recorded_goal);
    let (new_lits, new_tokens) = scan_value_tokens(new_goal);
    if old_tokens.len() != new_tokens.len() || old_lits != new_lits {
        return None;
    }
    let mut seen: BTreeMap<String, String> = BTreeMap::new();
    let mut replacements: BTreeMap<String, String> = BTreeMap::new();
    let mut differs = false;
    for (old, new) in old_tokens.iter().zip(new_tokens.iter()) {
        if old.kind != new.kind {
            return None;
        }
        // Check every occurrence, including an unchanged one. Otherwise
        // `old -> old` followed by `old -> new` would look consistent while
        // global replacement silently rewrites the first occurrence too.
        if seen
            .get(&old.text)
            .is_some_and(|existing| existing != &new.text)
        {
            return None;
        }
        seen.insert(old.text.clone(), new.text.clone());
        if old.text != new.text {
            differs = true;
            replacements.insert(old.text.clone(), new.text.clone());
        }
    }
    differs.then_some(replacements)
}

fn replace_whole(text: &str, keys: &[&String], replacements: &BTreeMap<String, String>) -> String {
    let mut out = String::with_capacity(text.len());
    let mut i = 0usize;
    while i < text.len() {
        let rest = &text[i..];
        let hit = keys.iter().find(|k| rest.starts_with(k.as_str()));
        match hit {
            Some(key) => {
                out.push_str(&replacements[*key]);
                i += key.len();
            }
            None => {
                let ch = rest.chars().next().expect("non-empty rest");
                out.push(ch);
                i += ch.len_utf8();
            }
        }
    }
    out
}

/// Replaces whole occurrences of every old value in the workflow goal and step
/// fields (goal, why, text, query, url, path, app, to, key). Errors on an empty
/// key or value and when a replacement would leave a literal `{slot}` placeholder.
pub fn apply_replacements(
    workflow: &Workflow,
    replacements: &BTreeMap<String, String>,
) -> Result<Workflow, String> {
    for (old, new) in replacements {
        if old.is_empty() {
            return Err("replacement key is empty".into());
        }
        if new.is_empty() {
            return Err("replacement value is empty".into());
        }
    }
    let mut keys: Vec<&String> = replacements.keys().collect();
    keys.sort_by(|a, b| b.len().cmp(&a.len()).then(a.cmp(b)));
    let replace = |text: &str| -> Result<String, String> {
        let out = replace_whole(text, &keys, replacements);
        if !slots_in_text(&out).is_empty() {
            return Err(format!("replacement produced a literal slot in {out:?}"));
        }
        Ok(out)
    };
    let goal = replace(&workflow.goal)?;
    let steps = workflow
        .steps
        .iter()
        .map(|step| {
            map_step_fields(step, |_, value| match value {
                Some(text) => replace(text),
                None => Ok(String::new()),
            })
        })
        .collect::<Result<Vec<_>, _>>()?;
    Ok(Workflow { goal, steps })
}

/// Final guard for every instantiated replay: no placeholder may survive and
/// the prefix walker must be able to instantiate every step, not just the
/// first few. This keeps direct callers as safe as the planner.
fn verified_instantiation(inst: Workflow) -> Option<Workflow> {
    if !detect_slots(&inst).is_empty() {
        return None;
    }
    let prefix = replay_prefix(&inst, None, |_| false);
    if !prefix.complete() {
        return None;
    }
    Some(inst)
}

/// Instantiates a recorded workflow for a new goal. A workflow whose goal has
/// `{slot}` placeholders is matched only by its template (a non-matching goal
/// never falls back to replaying literal placeholders); a workflow without
/// placeholder slots is replayed when the two goals differ only in
/// deterministic value tokens. The resulting goal and every action field are
/// checked before any step is returned.
pub fn replay_for_goal(workflow: &Workflow, new_goal: &str) -> Option<Workflow> {
    if !slots_in_text(&workflow.goal).is_empty() {
        let values = goal_template_values(&workflow.goal, new_goal)?;
        let inst = workflow.instantiate(&values).ok()?;
        // Template literals are intentionally case-insensitive. Verify the
        // captured values by matching the instantiated goal back against the
        // same template instead of imposing byte equality on its literals.
        let recaptured = goal_template_values(&workflow.goal, &inst.goal)?;
        if recaptured != values {
            return None;
        }
        return verified_instantiation(inst);
    }
    let replacements = derive_goal_replacements(&workflow.goal, new_goal)?;
    let inst = apply_replacements(workflow, &replacements).ok()?;
    // Literal structure already matched during derivation; exact equality
    // catches an incorrect global substitution in any goal token.
    if inst.goal != new_goal {
        return None;
    }
    verified_instantiation(inst)
}

/// Convenience for slot maps from borrowed pairs.
pub fn slots_map(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}

// ---------------------------------------------------------------------------
// Negative memory
// ---------------------------------------------------------------------------

/// Maximum entries kept in the negative-memory store.
pub const MAX_NEGATIVE_ENTRIES: usize = 64;

#[derive(Debug, Clone, PartialEq)]
pub struct NegativeEntry {
    pub key: String,
    pub reason: String,
    pub count: u32,
    pub last_seen: u64,
}

impl NegativeEntry {
    pub fn hint(&self) -> String {
        format!("do not repeat {}: {}", self.key, self.reason)
    }
}

fn normalize_key(key: &str) -> String {
    key.to_lowercase()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Bounded store of failed steps and reasons, keyed by app/screen/step (free
/// form, e.g. `app:Safari:press:Share`), persisted as JSON.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct NegativeMemory {
    entries: Vec<NegativeEntry>,
}

/// Where negative memory lives: beside the workflows.
pub fn negative_path() -> PathBuf {
    crate::workflows::path().with_file_name("negative.json")
}

impl NegativeMemory {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn load() -> Self {
        Self::load_from(&negative_path())
    }

    pub fn load_from(path: &Path) -> Self {
        let Ok(raw) = std::fs::read_to_string(path) else {
            return Self::default();
        };
        let Ok(v) = serde_json::from_str::<Value>(&raw) else {
            return Self::default();
        };
        let mut entries = Vec::new();
        for e in v["entries"].as_array().into_iter().flatten() {
            let Some(key) = e["key"].as_str().map(normalize_key) else {
                continue;
            };
            if key.is_empty() {
                continue;
            }
            entries.push(NegativeEntry {
                key,
                reason: e["reason"].as_str().unwrap_or("").to_string(),
                count: e["count"].as_u64().unwrap_or(1).max(1) as u32,
                last_seen: e["last_seen"].as_u64().unwrap_or(0),
            });
        }
        if entries.len() > MAX_NEGATIVE_ENTRIES {
            let drop = entries.len() - MAX_NEGATIVE_ENTRIES;
            entries.drain(0..drop);
        }
        Self { entries }
    }

    pub fn save(&self) -> Result<(), String> {
        self.save_to(&negative_path())
    }

    /// Encodes and atomically writes the store. The caller holds the store
    /// lock when this write is the second half of a read-modify-write.
    fn write_to(&self, path: &Path) -> Result<(), String> {
        let encoded: Vec<Value> = self
            .entries
            .iter()
            .map(|e| {
                json!({
                    "key": e.key,
                    "reason": e.reason,
                    "count": e.count,
                    "last_seen": e.last_seen,
                })
            })
            .collect();
        write_atomically(path, &json!({"entries": encoded}).to_string())
    }

    /// Writes this whole memory to `path`, replacing the store. The write is
    /// serialized against other writers by the store lock and is atomic.
    ///
    /// This replaces the on-disk state with `self`: a caller that loaded the
    /// store earlier and edited the copy can clobber entries another process
    /// added meanwhile. Long-running writers should use [`update_negative_at`]
    /// instead, which re-loads under the lock at update time.
    pub fn save_to(&self, path: &Path) -> Result<(), String> {
        let _lock = StoreLock::acquire(path)?;
        self.write_to(path)
    }

    /// Records a failed step. Returns false for an empty key. The store stays
    /// bounded: when full, the least recently seen entry is evicted.
    pub fn record(&mut self, key: &str, reason: &str) -> bool {
        let key = normalize_key(key);
        if key.is_empty() {
            return false;
        }
        let now = now_secs();
        if let Some(e) = self.entries.iter_mut().find(|e| e.key == key) {
            e.count = e.count.saturating_add(1);
            if !reason.trim().is_empty() {
                e.reason = reason.trim().to_string();
            }
            e.last_seen = now;
        } else {
            self.entries.push(NegativeEntry {
                key,
                reason: reason.trim().to_string(),
                count: 1,
                last_seen: now,
            });
            if self.entries.len() > MAX_NEGATIVE_ENTRIES {
                let oldest = self
                    .entries
                    .iter()
                    .enumerate()
                    .min_by_key(|(i, e)| (e.last_seen, *i))
                    .map(|(i, _)| i)
                    .unwrap_or(0);
                self.entries.remove(oldest);
            }
        }
        true
    }

    pub fn query(&self, key: &str) -> Option<&NegativeEntry> {
        let key = normalize_key(key);
        self.entries.iter().find(|e| e.key == key)
    }

    /// Entries whose key equals or starts with `scope` (e.g. `safari` or
    /// `safari:share`), for querying per app or screen.
    pub fn query_scope(&self, scope: &str) -> Vec<&NegativeEntry> {
        let scope = normalize_key(scope);
        if scope.is_empty() {
            return Vec::new();
        }
        self.entries
            .iter()
            .filter(|e| e.key == scope || e.key.starts_with(&format!("{scope}:")))
            .collect()
    }

    /// A "do not repeat this" hint for one key, if recorded.
    pub fn hint_for(&self, key: &str) -> Option<String> {
        self.query(key).map(NegativeEntry::hint)
    }

    /// Hints for every supplied key that has a record.
    pub fn hints(&self, keys: &[&str]) -> Vec<String> {
        keys.iter().filter_map(|k| self.hint_for(k)).collect()
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn entries(&self) -> &[NegativeEntry] {
        &self.entries
    }
}

/// Locked read-modify-write update of the negative-memory store at `path`.
///
/// The store lock is held while the current on-disk state is loaded, while
/// `f` runs against that fresh copy, and while the result is written back
/// atomically — concurrent processes therefore merge their failures instead
/// of clobbering each other with a stale whole copy. The write is skipped
/// when `f` left the memory unchanged. Returns `f`'s result.
///
/// Long-running writers (the planner) should use this instead of loading once
/// with [`NegativeMemory::load_from`] and later calling
/// [`NegativeMemory::save_to`]: the load happens under the lock at update
/// time, never from a stale snapshot.
pub fn update_negative_at<T>(
    path: &Path,
    f: impl FnOnce(&mut NegativeMemory) -> T,
) -> Result<T, String> {
    let _lock = StoreLock::acquire(path)?;
    let mut memory = NegativeMemory::load_from(path);
    let before = memory.clone();
    let out = f(&mut memory);
    if memory != before {
        memory.write_to(path)?;
    }
    Ok(out)
}

/// Persisted convenience: record one failed step in the store at `path`. The
/// load-record-store cycle runs under the store lock, so concurrent recorders
/// merge instead of losing each other's entries.
pub fn record_failure_at(path: &Path, key: &str, reason: &str) -> Result<(), String> {
    update_negative_at(path, |memory| memory.record(key, reason))?;
    Ok(())
}

/// Persisted convenience: hint for one key from the store at `path`.
pub fn hint_at(path: &Path, key: &str) -> Option<String> {
    NegativeMemory::load_from(path).hint_for(key)
}

// ---------------------------------------------------------------------------
// Induction
// ---------------------------------------------------------------------------

fn unique_slot(slots: &mut Vec<String>, base: &str) -> String {
    let mut name = base.to_string();
    let mut n = 2;
    while slots.contains(&name) {
        name = format!("{base}_{n}");
        n += 1;
    }
    slots.push(name.clone());
    name
}

fn template_field(
    a: Option<&str>,
    b: Option<&str>,
    base: &str,
    slots: &mut Vec<String>,
) -> Option<Option<String>> {
    match (a, b) {
        (None, None) => Some(None),
        (Some(x), Some(y)) if x == y => Some(Some(x.to_string())),
        (Some(_), Some(_)) => Some(Some(format!("{{{}}}", unique_slot(slots, base)))),
        // One side has the field, the other does not: not a clean template.
        _ => None,
    }
}

fn template_step(
    a: &WorkflowStep,
    b: &WorkflowStep,
    slots: &mut Vec<String>,
) -> Option<WorkflowStep> {
    if a.action != b.action {
        return None;
    }
    let goal = template_field(Some(&a.goal), Some(&b.goal), "goal", slots)?;
    let why = template_field(
        (!a.why.is_empty()).then_some(a.why.as_str()),
        (!b.why.is_empty()).then_some(b.why.as_str()),
        "why",
        slots,
    )?;
    let text = template_field(a.text.as_deref(), b.text.as_deref(), "text", slots)?;
    let query = template_field(a.query.as_deref(), b.query.as_deref(), "query", slots)?;
    let url = template_field(a.url.as_deref(), b.url.as_deref(), "url", slots)?;
    let path = template_field(a.path.as_deref(), b.path.as_deref(), "path", slots)?;
    let app = template_field(a.app.as_deref(), b.app.as_deref(), "app", slots)?;
    let to = template_field(a.to.as_deref(), b.to.as_deref(), "to", slots)?;
    let key = template_field(a.key.as_deref(), b.key.as_deref(), "key", slots)?;
    Some(WorkflowStep {
        action: a.action.clone(),
        goal: goal.unwrap_or_default(),
        why: why.unwrap_or_default(),
        text,
        key,
        app,
        seconds: if a.seconds == b.seconds {
            a.seconds
        } else {
            None
        },
        direction: if a.direction == b.direction {
            a.direction.clone()
        } else {
            None
        },
        amount: if a.amount == b.amount { a.amount } else { None },
        to,
        query,
        url,
        path,
    })
}

/// Clusters two similar successful workflows into one slot-parameterized
/// template. Requires the same number of steps with the same actions and the
/// same present fields; differing goal/text/query/url/app/to/key/why fields
/// become `{slot}` placeholders. Returns `None` when the workflows differ
/// structurally (different length, actions, or set of fields).
pub fn induce_template(a: &Workflow, b: &Workflow) -> Option<Workflow> {
    if a.steps.len() != b.steps.len() || a.steps.is_empty() {
        return None;
    }
    let mut slots: Vec<String> = Vec::new();
    let goal = template_field(Some(&a.goal), Some(&b.goal), "goal", &mut slots)?;
    let mut steps = Vec::with_capacity(a.steps.len());
    for (sa, sb) in a.steps.iter().zip(b.steps.iter()) {
        steps.push(template_step(sa, sb, &mut slots)?);
    }
    Some(Workflow {
        goal: goal.unwrap_or_default(),
        steps,
    })
}

/// Convenience wrapper that also stores the induced slot names.
pub fn induce_with_meta(a: &Workflow, b: &Workflow) -> Option<(Workflow, SkillMeta)> {
    let template = induce_template(a, b)?;
    let slots = detect_slots(&template);
    let meta = SkillMeta {
        slots,
        ..Default::default()
    };
    Some((template, meta))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static COUNTER: AtomicUsize = AtomicUsize::new(0);

    fn temp(name: &str) -> PathBuf {
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!(
            "rustdive-skills-{}-{}-{}",
            name,
            std::process::id(),
            n
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir.join("negative.json")
    }

    fn skill() -> Workflow {
        Workflow {
            goal: "send a mail to {to} about {topic}".into(),
            steps: vec![
                WorkflowStep {
                    action: "launch".into(),
                    goal: "Mail".into(),
                    app: Some("Mail".into()),
                    ..Default::default()
                },
                WorkflowStep {
                    action: "type".into(),
                    goal: "to field".into(),
                    to: Some("{to}".into()),
                    ..Default::default()
                },
                WorkflowStep {
                    action: "type".into(),
                    goal: "subject".into(),
                    text: Some("About {topic}".into()),
                    ..Default::default()
                },
                WorkflowStep {
                    action: "press".into(),
                    goal: "Send".into(),
                    key: Some("Send".into()),
                    ..Default::default()
                },
            ],
        }
    }

    #[test]
    fn slots_are_detected_in_order_and_unique() {
        assert_eq!(detect_slots(&skill()), vec!["to", "topic"]);
        let s = WorkflowStep {
            action: "type".into(),
            goal: "x".into(),
            text: Some("a {b} c {a} d {b}".into()),
            query: Some("{a-1} {_c}".into()),
            ..Default::default()
        };
        assert_eq!(step_slots(&s), vec!["b", "a", "a-1", "_c"]);
        // Not placeholders: empty braces, spaces, punctuation.
        let s = WorkflowStep {
            action: "press".into(),
            goal: "plain {not a slot} {} {bad!}".into(),
            ..Default::default()
        };
        assert!(step_slots(&s).is_empty());
    }

    #[test]
    fn instantiate_substitutes_every_field_and_refuses_missing_slots() {
        let wf = skill();
        let values = slots_map(&[("to", "anna@example.com"), ("topic", "bicycles")]);
        let inst = wf.instantiate(&values).unwrap();
        assert_eq!(inst.goal, "send a mail to anna@example.com about bicycles");
        assert_eq!(inst.steps[0], wf.steps[0]);
        assert_eq!(inst.steps[1].to.as_deref(), Some("anna@example.com"));
        assert_eq!(inst.steps[2].text.as_deref(), Some("About bicycles"));
        assert_eq!(inst.steps[3], wf.steps[3]);
        // No placeholder survived anywhere.
        assert!(detect_slots(&inst).is_empty());

        let partial = slots_map(&[("to", "anna@example.com")]);
        let err = wf.instantiate(&partial).unwrap_err();
        assert!(err.contains("topic"), "error names the missing slot: {err}");

        // Extra values are harmless.
        let extra = slots_map(&[("to", "x"), ("topic", "y"), ("unused", "z")]);
        assert!(wf.instantiate(&extra).is_ok());
    }

    #[test]
    fn a_workflow_without_slots_instantiates_unchanged() {
        let wf = Workflow {
            goal: "open notes".into(),
            steps: vec![WorkflowStep {
                action: "launch".into(),
                goal: "Notes".into(),
                ..Default::default()
            }],
        };
        assert!(wf.slots().is_empty());
        let inst = wf.instantiate(&slots_map(&[])).unwrap();
        assert_eq!(inst, wf);
    }

    #[test]
    fn replay_prefix_stops_at_unresolved_or_failed_step() {
        let wf = skill();
        let values = slots_map(&[("to", "anna@example.com"), ("topic", "bicycles")]);
        // Whole skill replays when nothing fails.
        let full = replay_prefix(&wf, Some(&values), |_| false);
        assert!(full.complete());
        assert_eq!(full.len(), 4);
        assert_eq!(full.stopped_at, None);

        // Stop at the failed second step: only the first step is replayable.
        let stopped = replay_prefix(&wf, Some(&values), |s| s.action == "type");
        assert_eq!(stopped.len(), 1);
        assert_eq!(stopped.stopped_at, Some(1));
        assert_eq!(stopped.reason.as_deref(), Some("step failed"));
        assert!(!stopped.complete());

        // Missing slot values stop before the first unresolved step.
        let none = replay_prefix(&wf, None, |_| false);
        assert_eq!(none.len(), 1);
        assert_eq!(none.stopped_at, Some(1));
        assert!(none.reason.unwrap().contains("to"));

        // Partial values stop at the step using the missing slot (step 2).
        let partial = slots_map(&[("to", "anna@example.com")]);
        let p = replay_prefix(&wf, Some(&partial), |_| false);
        assert_eq!(p.len(), 2);
        assert_eq!(p.stopped_at, Some(2));
        assert!(p.reason.unwrap().contains("topic"));
    }

    #[test]
    fn negative_memory_appends_queries_bounds_and_persists() {
        let path = temp("negative");
        let mut mem = NegativeMemory::new();
        assert!(mem.is_empty());
        assert!(!mem.record("   ", "empty"));
        assert!(mem.record("Safari: Share", "Share button disabled"));
        assert!(mem.record("safari:  share", "still disabled"));
        let e = mem.query("SAFARI: SHARE").unwrap();
        assert_eq!(e.count, 2);
        assert_eq!(e.reason, "still disabled");
        assert_eq!(mem.len(), 1);
        let hint = mem.hint_for("safari: share").unwrap();
        assert!(hint.starts_with("do not repeat"));
        assert!(hint.contains("still disabled"));
        assert_eq!(mem.hints(&["safari: share", "absent"]).len(), 1);

        mem.record("safari: open tab", "no tab bar");
        mem.record("notes: save", "dialog hidden");
        assert_eq!(mem.query_scope("safari").len(), 2);
        assert_eq!(mem.query_scope("Safari: share").len(), 1);
        assert_eq!(mem.query_scope("notes").len(), 1);
        assert!(mem.query_scope("").is_empty());

        mem.save_to(&path).unwrap();
        let back = NegativeMemory::load_from(&path);
        assert_eq!(back, mem);
        assert_eq!(back.query("notes: save").unwrap().reason, "dialog hidden");

        // Persisted convenience helpers.
        record_failure_at(&path, "mail: send", "offline").unwrap();
        assert!(hint_at(&path, "mail: send").unwrap().contains("offline"));

        // Bounded: MAX entries, oldest evicted first.
        let path = temp("bounded");
        let mut mem = NegativeMemory::new();
        for i in 0..(MAX_NEGATIVE_ENTRIES + 6) {
            mem.record(&format!("app: step {i}"), "failed");
        }
        assert_eq!(mem.len(), MAX_NEGATIVE_ENTRIES);
        assert!(mem.query("app: step 0").is_none(), "oldest evicted");
        assert!(
            mem.query(&format!("app: step {}", MAX_NEGATIVE_ENTRIES + 5))
                .is_some()
        );
        mem.save_to(&path).unwrap();
        assert_eq!(NegativeMemory::load_from(&path).len(), MAX_NEGATIVE_ENTRIES);
        // Missing or corrupt file loads empty.
        assert!(NegativeMemory::load_from(&path.with_file_name("nope.json")).is_empty());
        std::fs::write(&path, "not json").unwrap();
        assert!(NegativeMemory::load_from(&path).is_empty());
    }

    #[test]
    fn goal_template_values_captures_slots_case_insensitively_and_strictly() {
        let values = goal_template_values(
            "send a mail to {to} about {topic}",
            "Send a Mail to Anna@Example.com about Bicycles",
        )
        .unwrap();
        assert_eq!(values["to"], "Anna@Example.com");
        assert_eq!(values["topic"], "Bicycles");
        assert_eq!(values.len(), 2);

        // Anchored at start and end: a trailing slot captures the whole rest.
        assert!(goal_template_values("open {app}", "please open Notes").is_none());
        assert_eq!(
            goal_template_values("open {app}", "Open Notes").unwrap()["app"],
            "Notes"
        );
        assert_eq!(
            goal_template_values("open {app}", "open Notes now").unwrap()["app"],
            "Notes now"
        );
        assert!(goal_template_values("{app} opened", "open Notes").is_none());

        // A slot captures the original case and can sit at either edge.
        let edge = goal_template_values("{name} then save", "Ada then save").unwrap();
        assert_eq!(edge["name"], "Ada");
        let tail = goal_template_values("write {body}", "write Two Words").unwrap();
        assert_eq!(tail["body"], "Two Words");

        // No slots, literal mismatch, empty capture, adjacent or repeated slots.
        assert!(goal_template_values("save the document", "save the document").is_none());
        assert!(goal_template_values("add {x} now", "add later").is_none());
        assert!(goal_template_values("add {x} now", "add  now").is_none());
        assert!(goal_template_values("add {x} now", "add now").is_none());
        assert!(goal_template_values("{a}{b}", "ab").is_none());
        assert!(goal_template_values("open {x} and {x}", "open a and b").is_none());
    }

    #[test]
    fn derive_goal_replacements_handles_value_tokens_and_rejects_structure_drift() {
        let quoted =
            derive_goal_replacements("Add \"Milk\", then Save", "Add \"Bread\", then Save")
                .unwrap();
        assert_eq!(quoted.len(), 1);
        assert_eq!(
            quoted.get("\"Milk\"").map(String::as_str),
            Some("\"Bread\"")
        );
        // Round-trips through whole-occurrence substitution.
        let applied = quoted
            .get("\"Milk\"")
            .map(|v| format!("Add {v}, then Save"))
            .unwrap();
        assert_eq!(applied, "Add \"Bread\", then Save");

        let single = derive_goal_replacements("Open 'old' file", "Open 'new' file").unwrap();
        assert_eq!(single.get("'old'").map(String::as_str), Some("'new'"));

        let url = derive_goal_replacements(
            "open https://example.com/a and read",
            "open https://example.org/b and read",
        )
        .unwrap();
        assert_eq!(
            url.get("https://example.com/a").map(String::as_str),
            Some("https://example.org/b")
        );

        let mail = derive_goal_replacements(
            "send mail to ada@example.com now",
            "send mail to bob@example.net now",
        )
        .unwrap();
        assert_eq!(
            mail.get("ada@example.com").map(String::as_str),
            Some("bob@example.net")
        );

        let path =
            derive_goal_replacements("read /tmp/note.txt now", "read /tmp/other.txt now").unwrap();
        assert_eq!(
            path.get("/tmp/note.txt").map(String::as_str),
            Some("/tmp/other.txt")
        );

        let num = derive_goal_replacements("set volume to 3", "set volume to 12").unwrap();
        assert_eq!(num.get("3").map(String::as_str), Some("12"));

        // Multiple differing tokens in order.
        let both =
            derive_goal_replacements("copy /tmp/a to /tmp/b", "copy /tmp/x to /tmp/y").unwrap();
        assert_eq!(both.len(), 2);
        assert_eq!(both.get("/tmp/a").map(String::as_str), Some("/tmp/x"));
        assert_eq!(both.get("/tmp/b").map(String::as_str), Some("/tmp/y"));

        // Structure drift, category drift, identical goals, no differing token.
        assert!(
            derive_goal_replacements("Add \"Milk\", then Save", "Add \"Bread\", then Close")
                .is_none()
        );
        assert!(derive_goal_replacements("Add \"Milk\" now", "Add 3 now").is_none());
        assert!(derive_goal_replacements("save the document", "save the document").is_none());
        assert!(derive_goal_replacements("press Save", "press Save").is_none());
        assert!(derive_goal_replacements("press Save", "open Notes").is_none());
        // One old token mapping to two different new tokens is ambiguous.
        assert!(
            derive_goal_replacements("Add \"Milk\" and \"Milk\"", "Add \"Bread\" and \"Eggs\"")
                .is_none()
        );
        // An unchanged occurrence must not hide a conflicting later mapping.
        assert!(
            derive_goal_replacements("Add \"Milk\" and \"Milk\"", "Add \"Milk\" and \"Bread\"")
                .is_none()
        );
        assert!(
            derive_goal_replacements("Add \"Milk\" and \"Milk\"", "Add \"Bread\" and \"Milk\"")
                .is_none()
        );
    }

    #[test]
    fn apply_replacements_rewrites_goal_and_step_fields_and_refuses_slots() {
        let wf = Workflow {
            goal: "Add \"Milk\", then Save".into(),
            steps: vec![WorkflowStep {
                action: "type".into(),
                goal: "text field".into(),
                why: "type \"Milk\"".into(),
                text: Some("Buy \"Milk\"".into()),
                query: Some("q \"Milk\"".into()),
                url: Some("https://x.test/\"Milk\"".into()),
                path: Some("/tmp/\"Milk\".txt".into()),
                app: Some("\"Milk\" app".into()),
                to: Some("\"Milk\"".into()),
                key: Some("\"Milk\"".into()),
                ..Default::default()
            }],
        };
        let map = slots_map(&[("\"Milk\"", "\"Bread\"")]);
        let out = apply_replacements(&wf, &map).unwrap();
        assert_eq!(out.goal, "Add \"Bread\", then Save");
        let s = &out.steps[0];
        assert_eq!(s.why, "type \"Bread\"");
        assert_eq!(s.text.as_deref(), Some("Buy \"Bread\""));
        assert_eq!(s.query.as_deref(), Some("q \"Bread\""));
        assert_eq!(s.url.as_deref(), Some("https://x.test/\"Bread\""));
        assert_eq!(s.path.as_deref(), Some("/tmp/\"Bread\".txt"));
        assert_eq!(s.app.as_deref(), Some("\"Bread\" app"));
        assert_eq!(s.to.as_deref(), Some("\"Bread\""));
        assert_eq!(s.key.as_deref(), Some("\"Bread\""));

        assert!(apply_replacements(&wf, &slots_map(&[("", "x")])).is_err());
        assert!(apply_replacements(&wf, &slots_map(&[("x", "")])).is_err());
        let slot_map = slots_map(&[("\"Milk\"", "{name}")]);
        assert!(apply_replacements(&wf, &slot_map).is_err());
    }

    #[test]
    fn replay_for_goal_instantiates_templates_and_never_replays_literal_slots() {
        let slotted = skill();
        let inst =
            replay_for_goal(&slotted, "send a mail to anna@example.com about bikes").unwrap();
        assert_eq!(inst.goal, "send a mail to anna@example.com about bikes");
        assert_eq!(inst.steps[2].text.as_deref(), Some("About bikes"));
        assert!(detect_slots(&inst).is_empty());
        // Explicit placeholders exist but the goal does not match: no raw replay.
        assert!(replay_for_goal(&slotted, "open Notes").is_none());

        // A step slot not supplied by the goal template fails instantiation.
        let partial = Workflow {
            goal: "add {item} to list".into(),
            steps: vec![WorkflowStep {
                action: "type".into(),
                goal: "body".into(),
                text: Some("{item} in {color}".into()),
                ..Default::default()
            }],
        };
        assert!(replay_for_goal(&partial, "add milk to list").is_none());

        // No slots: deterministic value-token replacement.
        let plain = Workflow {
            goal: "Add \"Milk\", then Save".into(),
            steps: vec![WorkflowStep {
                action: "type".into(),
                goal: "field".into(),
                text: Some("Buy \"Milk\"".into()),
                ..Default::default()
            }],
        };
        let replayed = replay_for_goal(&plain, "Add \"Bread\", then Save").unwrap();
        assert_eq!(replayed.goal, "Add \"Bread\", then Save");
        assert_eq!(replayed.steps[0].text.as_deref(), Some("Buy \"Bread\""));
        assert!(replay_for_goal(&plain, "Add \"Milk\", then Save").is_none());
    }

    #[test]
    fn induction_clusters_two_similar_workflows_into_slots() {
        let a = Workflow {
            goal: "write note about cats".into(),
            steps: vec![
                WorkflowStep {
                    action: "launch".into(),
                    goal: "Notes".into(),
                    app: Some("Notes".into()),
                    ..Default::default()
                },
                WorkflowStep {
                    action: "type".into(),
                    goal: "write text".into(),
                    text: Some("cats sleep".into()),
                    ..Default::default()
                },
            ],
        };
        let b = Workflow {
            goal: "write note about dogs".into(),
            steps: vec![
                WorkflowStep {
                    action: "launch".into(),
                    goal: "Notes".into(),
                    app: Some("Notes".into()),
                    ..Default::default()
                },
                WorkflowStep {
                    action: "type".into(),
                    goal: "write text".into(),
                    text: Some("dogs bark".into()),
                    ..Default::default()
                },
            ],
        };
        let template = induce_template(&a, &b).unwrap();
        assert_eq!(template.slots(), vec!["goal", "text"]);
        assert_eq!(template.goal, "{goal}");
        assert_eq!(template.steps[0].app.as_deref(), Some("Notes"));
        assert_eq!(template.steps[1].text.as_deref(), Some("{text}"));
        let inst = template
            .instantiate(&slots_map(&[
                ("goal", "write note about birds"),
                ("text", "birds sing"),
            ]))
            .unwrap();
        assert_eq!(inst.goal, "write note about birds");
        assert_eq!(inst.steps[1].text.as_deref(), Some("birds sing"));

        let (_, meta) = induce_with_meta(&a, &b).unwrap();
        assert_eq!(meta.slots, vec!["goal", "text"]);

        // Identical workflows induce without slots.
        let same = induce_template(&a, &a).unwrap();
        assert!(same.slots().is_empty());
        assert_eq!(same, a);

        // Structurally different workflows are refused.
        let mut longer = b.clone();
        longer.steps.push(WorkflowStep {
            action: "press".into(),
            goal: "Save".into(),
            ..Default::default()
        });
        assert!(induce_template(&a, &longer).is_none());
        let mut other_action = b.clone();
        other_action.steps[1].action = "press".into();
        assert!(induce_template(&a, &other_action).is_none());
        let mut missing_field = b.clone();
        missing_field.steps[0].app = None;
        assert!(induce_template(&a, &missing_field).is_none());
    }

    #[test]
    fn concurrent_record_failure_at_merges_instead_of_clobbering() {
        let path = temp("concurrent-negative");
        std::thread::scope(|scope| {
            for t in 0..8 {
                let path = path.clone();
                scope.spawn(move || {
                    record_failure_at(&path, &format!("app: step {t}"), "failed").unwrap();
                });
            }
        });
        let mem = NegativeMemory::load_from(&path);
        assert_eq!(mem.len(), 8, "no recorded failure may be lost");
        for t in 0..8 {
            assert!(mem.query(&format!("app: step {t}")).is_some());
        }

        // The same key from many threads: every increment survives.
        let path = temp("concurrent-negative-count");
        std::thread::scope(|scope| {
            for _ in 0..8 {
                let path = path.clone();
                scope.spawn(move || {
                    record_failure_at(&path, "app: shared", "failed").unwrap();
                });
            }
        });
        let mem = NegativeMemory::load_from(&path);
        assert_eq!(mem.query("app: shared").unwrap().count, 8);
    }

    #[test]
    fn update_negative_at_reloads_under_the_lock_and_skips_noop_writes() {
        let path = temp("update-negative");
        // A closure that changes nothing neither creates nor rewrites the store.
        let changed = update_negative_at(&path, |m| m.record("   ", "empty")).unwrap();
        assert!(!changed);
        assert!(!path.exists(), "a no-op update writes nothing");

        // The closure sees the fresh on-disk state, not a stale snapshot.
        record_failure_at(&path, "app: one", "first").unwrap();
        let saw_fresh = update_negative_at(&path, |m| {
            let fresh = m.query("app: one").is_some();
            m.record("app: two", "second");
            fresh
        })
        .unwrap();
        assert!(saw_fresh, "closure ran against the freshly loaded store");
        assert_eq!(NegativeMemory::load_from(&path).len(), 2);

        // Concurrent updaters merge instead of clobbering.
        let path = temp("update-negative-concurrent");
        std::thread::scope(|scope| {
            for t in 0..8 {
                let path = path.clone();
                scope.spawn(move || {
                    update_negative_at(&path, |m| m.record(&format!("key {t}"), "r")).unwrap();
                });
            }
        });
        assert_eq!(NegativeMemory::load_from(&path).len(), 8);
    }
}
