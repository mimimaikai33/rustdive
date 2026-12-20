//! Recorded workflows: a successful goal and its steps, kept on disk.
//!
//! Two jobs: the planner shows a related earlier run as a hint, and a nearly
//! identical goal is replayed without asking the model for every step again.
//! Steps keep every field a proposal can carry (typed text, URL, query), so a
//! replay is the same action, not just its name. The live screen still decides:
//! a replayed step that does not resolve falls back to the model.

use std::path::{Path, PathBuf};
#[cfg(test)]
use std::sync::atomic::Ordering;
#[cfg(test)]
use std::time::Duration;

use serde_json::{Value, json};

#[cfg(test)]
use crate::store::lock_path;
use crate::store::{StoreLock, write_atomically};

/// How many earlier successful workflows are kept on disk.
pub const MAX_WORKFLOWS: usize = 20;

/// One step of an earlier run, with everything needed to propose it again.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct WorkflowStep {
    pub action: String,
    pub goal: String,
    pub why: String,
    pub text: Option<String>,
    pub key: Option<String>,
    pub app: Option<String>,
    pub seconds: Option<f64>,
    pub direction: Option<String>,
    pub amount: Option<u32>,
    pub to: Option<String>,
    pub query: Option<String>,
    pub url: Option<String>,
    /// File or directory path for the file tools.
    pub path: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Workflow {
    pub goal: String,
    pub steps: Vec<WorkflowStep>,
}

/// Small per-workflow skill record: parameter slots and outcome statistics.
///
/// Kept beside the workflow (stored under `"skill"` in `workflows.json`) so the
/// `Workflow` shape stays exactly `{ goal, steps }` for existing callers. Older
/// files without this record load with defaults.
#[derive(Debug, Clone, PartialEq)]
pub struct SkillMeta {
    pub slots: Vec<String>,
    pub successes: u32,
    pub failures: u32,
    pub last_used: Option<u64>,
    pub version: u32,
}

impl Default for SkillMeta {
    fn default() -> Self {
        Self {
            slots: Vec::new(),
            successes: 0,
            failures: 0,
            last_used: None,
            version: 1,
        }
    }
}

impl SkillMeta {
    /// Poor track record: at least two failures and more failures than
    /// successes. Such a skill should not be auto-replayed.
    pub fn is_unreliable(&self) -> bool {
        self.failures >= 2 && self.failures > self.successes
    }

    fn from_json(v: &Value) -> Self {
        let mut meta = Self::default();
        if let Some(slots) = v.get("slots").and_then(Value::as_array) {
            meta.slots = slots
                .iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .collect();
        }
        meta.successes = v
            .get("successes")
            .and_then(Value::as_u64)
            .and_then(|n| u32::try_from(n).ok())
            .unwrap_or(0);
        meta.failures = v
            .get("failures")
            .and_then(Value::as_u64)
            .and_then(|n| u32::try_from(n).ok())
            .unwrap_or(0);
        meta.last_used = v.get("last_used").and_then(Value::as_u64);
        meta.version = v
            .get("version")
            .and_then(Value::as_u64)
            .and_then(|n| u32::try_from(n).ok())
            .unwrap_or(1);
        meta
    }

    fn to_json(&self) -> Value {
        let mut out = json!({
            "slots": self.slots,
            "successes": self.successes,
            "failures": self.failures,
            "version": self.version,
        });
        if let Some(obj) = out.as_object_mut()
            && let Some(last) = self.last_used
        {
            obj.insert("last_used".into(), json!(last));
        }
        out
    }
}

/// Where the workflows live: beside the journal and the brake.
pub fn path() -> PathBuf {
    crate::serve::journal_path().with_file_name("workflows.json")
}

fn words(text: &str) -> Vec<String> {
    let mut out: Vec<String> = text
        .to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| w.chars().count() >= 3)
        .map(str::to_string)
        .collect();
    out.sort();
    out.dedup();
    out
}

/// Up to two earlier workflows whose goal shares at least two content words.
pub fn related_workflows(goal: &str, all: &[Workflow]) -> Vec<Workflow> {
    let now = words(goal);
    let mut scored: Vec<(usize, &Workflow)> = all
        .iter()
        .map(|w| {
            let was = words(&w.goal);
            let shared = now.iter().filter(|word| was.contains(word)).count();
            (shared, w)
        })
        .filter(|(shared, _)| *shared >= 2)
        .collect();
    scored.sort_by_key(|a| std::cmp::Reverse(a.0));
    scored.into_iter().take(2).map(|(_, w)| w.clone()).collect()
}

/// Words that carry the task, not the phrasing around it.
fn content_words(text: &str) -> Vec<String> {
    const STOP: &[&str] = &[
        "der", "die", "das", "den", "dem", "des", "ein", "eine", "einen", "einem", "einer",
        "eines", "und", "oder", "aber", "mit", "ohne", "für", "von", "vom", "zum", "zur", "auf",
        "aus", "bei", "nach", "über", "unter", "vor", "hinter", "ist", "sind", "war", "waren",
        "wird", "werden", "hat", "haben", "hatte", "bitte", "mal", "mir", "mich", "dir", "dich",
        "sich", "ich", "du", "er", "sie", "es", "wir", "ihr", "man", "ne", "nen", "so", "wie",
        "als", "auch", "noch", "schon", "nur", "the", "and", "or", "but", "with", "without", "for",
        "of", "to", "in", "on", "at", "from", "by", "is", "are", "was", "were", "be", "been",
        "will", "would", "can", "could", "should", "has", "have", "had", "please", "me", "my",
        "you", "your", "we", "our", "they", "them", "it", "this", "that", "these", "those", "as",
        "also", "just", "then",
    ];
    let mut out: Vec<String> = text
        .to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| w.chars().count() >= 2 && !STOP.contains(w))
        .map(str::to_string)
        .collect();
    out.sort();
    out.dedup();
    out
}

fn same_word(a: &str, b: &str) -> bool {
    a == b || (a.len() >= 4 && b.len() >= 4 && (a.starts_with(b) || b.starts_with(a)))
}

/// The recorded workflow that may be replayed for this goal, if any.
///
/// Strong overlap only: the same words after dropping filler, or a goal whose
/// content words are almost all in the recorded one. A looser match stays a
/// prompt hint; replaying the wrong workflow would act without planning.
pub fn replay_match(goal: &str, all: &[Workflow]) -> Option<Workflow> {
    let norm = |s: &str| {
        s.to_lowercase()
            .split(|c: char| !c.is_alphanumeric())
            .filter(|w| !w.is_empty())
            .collect::<Vec<_>>()
            .join(" ")
    };
    let now_norm = norm(goal);
    let now = content_words(goal);
    if now.is_empty() {
        return None;
    }
    let mut best: Option<(f64, &Workflow)> = None;
    for w in all {
        if w.steps.is_empty() {
            continue;
        }
        let was = content_words(&w.goal);
        if was.is_empty() {
            continue;
        }
        let shared = now
            .iter()
            .filter(|word| was.iter().any(|other| same_word(word, other)))
            .count();
        let score = if norm(&w.goal) == now_norm {
            1.0
        } else {
            let max = now.len().max(was.len()) as f64;
            let coverage = shared as f64 / max;
            if shared >= 2 && coverage >= 0.8 {
                coverage
            } else {
                continue;
            }
        };
        if best.is_none_or(|(top, _)| score >= top) {
            best = Some((score, w));
        }
    }
    best.map(|(_, w)| w.clone())
}

pub(crate) fn step_from_json(v: &Value) -> Option<WorkflowStep> {
    let action = v.get("action")?.as_str()?.trim().to_string();
    let goal = v.get("goal")?.as_str()?.trim().to_string();
    if action.is_empty() || goal.is_empty() {
        return None;
    }
    let string = |key: &str| {
        v.get(key)
            .and_then(Value::as_str)
            .map(str::to_string)
            .filter(|s| !s.is_empty())
    };
    Some(WorkflowStep {
        action,
        goal,
        why: string("why").unwrap_or_default(),
        text: string("text"),
        key: string("key"),
        app: string("app"),
        seconds: v.get("seconds").and_then(Value::as_f64),
        direction: string("direction"),
        amount: v
            .get("amount")
            .and_then(Value::as_u64)
            .and_then(|n| u32::try_from(n).ok()),
        to: string("to"),
        query: string("query"),
        url: string("url"),
        path: string("path"),
    })
}

pub(crate) fn step_to_json(s: &WorkflowStep) -> Value {
    let mut out = json!({"action": s.action, "goal": s.goal});
    if let Some(obj) = out.as_object_mut() {
        let mut put = |key: &str, value: Value| {
            if !value.is_null() {
                obj.insert(key.to_string(), value);
            }
        };
        if !s.why.is_empty() {
            put("why", json!(s.why));
        }
        put("text", json!(s.text));
        put("key", json!(s.key));
        put("app", json!(s.app));
        put("seconds", json!(s.seconds));
        put("direction", json!(s.direction));
        put("amount", json!(s.amount));
        put("to", json!(s.to));
        put("query", json!(s.query));
        put("url", json!(s.url));
        put("path", json!(s.path));
    }
    out
}

/// Workflows plus their skill metadata, as stored on disk.
fn load_entries_from(path: &Path) -> Vec<(Workflow, SkillMeta)> {
    let Ok(raw) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    let Ok(v) = serde_json::from_str::<Value>(&raw) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in v["workflows"].as_array().into_iter().flatten() {
        let goal = entry["goal"].as_str().unwrap_or("").trim().to_string();
        let steps: Vec<WorkflowStep> = entry["steps"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(step_from_json)
            .collect();
        if !goal.is_empty() && !steps.is_empty() {
            let meta = entry
                .get("skill")
                .map(SkillMeta::from_json)
                .unwrap_or_default();
            out.push((Workflow { goal, steps }, meta));
        }
    }
    out
}

/// Reads the workflows from a file. Unreadable or older entries are skipped,
/// never invented.
pub fn load_from(path: &Path) -> Vec<Workflow> {
    load_entries_from(path)
        .into_iter()
        .map(|(w, _)| w)
        .collect()
}

pub fn load() -> Vec<Workflow> {
    load_from(&path())
}

/// Workflows whose stored skill record is not unreliable, in file order.
/// Auto-replay and prompt hints use this so a skill with a poor track record
/// is skipped; entries without a skill record load as reliable.
pub fn reliable_from(path: &Path) -> Vec<Workflow> {
    load_entries_from(path)
        .into_iter()
        .filter(|(_, meta)| !meta.is_unreliable())
        .map(|(w, _)| w)
        .collect()
}

/// Like [`load`], but skips workflows whose skill record is unreliable.
pub fn reliable() -> Vec<Workflow> {
    reliable_from(&path())
}

/// Reads workflows together with their skill metadata.
pub fn load_with_meta_from(path: &Path) -> Vec<(Workflow, SkillMeta)> {
    load_entries_from(path)
}

/// Skill metadata for one recorded workflow goal (case-insensitive).
pub fn meta_for(path: &Path, goal: &str) -> Option<SkillMeta> {
    let wanted = goal.trim().to_lowercase();
    load_entries_from(path)
        .into_iter()
        .find(|(w, _)| w.goal.to_lowercase() == wanted)
        .map(|(_, m)| m)
}

/// Writes the entries atomically: a crash cannot leave half a workflow behind.
/// When this write is the second half of a mutation, the caller holds the
/// store lock across the preceding read as well.
fn store_entries(path: &Path, entries: &[(Workflow, SkillMeta)]) -> Result<(), String> {
    let encoded: Vec<Value> = entries
        .iter()
        .map(|(w, meta)| {
            json!({
                "goal": w.goal,
                "steps": w.steps.iter().map(step_to_json).collect::<Vec<_>>(),
                "skill": meta.to_json(),
            })
        })
        .collect();
    write_atomically(path, &json!({"workflows": encoded}).to_string())
}

/// Merges a plain workflow list with the metadata already on disk and writes
/// the result. The caller holds the store lock.
fn store_under_lock(path: &Path, all: &[Workflow]) -> Result<(), String> {
    let existing = load_entries_from(path);
    let entries: Vec<(Workflow, SkillMeta)> = all
        .iter()
        .map(|w| {
            let meta = existing
                .iter()
                .find(|(old, _)| old.goal.to_lowercase() == w.goal.to_lowercase())
                .map(|(_, m)| m.clone())
                .unwrap_or_default();
            (w.clone(), meta)
        })
        .collect();
    store_entries(path, &entries)
}

/// Writes a plain workflow list, preserving existing metadata for kept goals.
/// The lock is held across the whole read-modify-write, not just the write.
///
/// The mutating entry points (`save_to`, `delete_from`, `clear_from`,
/// `record_outcome_at`, `set_slots_at`) take the lock themselves and write
/// through `store_under_lock`; this wrapper is the locked whole-list write
/// for full-list replacement in tests.
#[cfg(test)]
fn store(path: &Path, all: &[Workflow]) -> Result<(), String> {
    let _lock = StoreLock::acquire(path)?;
    store_under_lock(path, all)
}

/// Appends or replaces a workflow with the same goal (case-insensitive) and
/// keeps at most `MAX_WORKFLOWS` entries, oldest dropped first. Existing skill
/// metadata for a replaced goal is kept.
pub fn save_to(path: &Path, workflow: &Workflow) -> Result<(), String> {
    if workflow.goal.trim().is_empty() || workflow.steps.is_empty() {
        return Err("a workflow needs a goal and at least one step".into());
    }
    // The lock covers the read below and the write after it, so concurrent
    // savers merge instead of losing each other's workflows.
    let _lock = StoreLock::acquire(path)?;
    let mut entries = load_entries_from(path);
    let key = workflow.goal.to_lowercase();
    let meta = entries
        .iter()
        .find(|(w, _)| w.goal.to_lowercase() == key)
        .map(|(_, m)| m.clone())
        .unwrap_or_default();
    entries.retain(|(w, _)| w.goal.to_lowercase() != key);
    entries.push((workflow.clone(), meta));
    if entries.len() > MAX_WORKFLOWS {
        let drop = entries.len() - MAX_WORKFLOWS;
        entries.drain(0..drop);
    }
    store_entries(path, &entries)
}

pub fn save(workflow: &Workflow) -> Result<(), String> {
    save_to(&path(), workflow)
}

/// Records one outcome for the workflow with this goal: success or failure
/// increments, `last_used` is set to now (Unix seconds).
pub fn record_outcome_at(path: &Path, goal: &str, success: bool) -> Result<SkillMeta, String> {
    let _lock = StoreLock::acquire(path)?;
    let key = goal.trim().to_lowercase();
    let mut entries = load_entries_from(path);
    let Some((_, meta)) = entries
        .iter_mut()
        .find(|(w, _)| w.goal.to_lowercase() == key)
    else {
        return Err(format!("no recorded workflow for goal: {goal}"));
    };
    if success {
        meta.successes = meta.successes.saturating_add(1);
    } else {
        meta.failures = meta.failures.saturating_add(1);
    }
    meta.last_used = Some(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0),
    );
    let updated = meta.clone();
    store_entries(path, &entries)?;
    Ok(updated)
}

/// Stores parameter slot names for a recorded workflow.
pub fn set_slots_at(path: &Path, goal: &str, slots: Vec<String>) -> Result<SkillMeta, String> {
    let _lock = StoreLock::acquire(path)?;
    let key = goal.trim().to_lowercase();
    let mut entries = load_entries_from(path);
    let Some((_, meta)) = entries
        .iter_mut()
        .find(|(w, _)| w.goal.to_lowercase() == key)
    else {
        return Err(format!("no recorded workflow for goal: {goal}"));
    };
    meta.slots = slots;
    let updated = meta.clone();
    store_entries(path, &entries)?;
    Ok(updated)
}

/// Forgets one workflow by its goal in the store at `path`, holding the lock
/// across the read-modify-write. `Ok(false)` when nothing matched.
fn delete_from(path: &Path, goal: &str) -> Result<bool, String> {
    let _lock = StoreLock::acquire(path)?;
    let mut all = load_from(path);
    let before = all.len();
    all.retain(|w| w.goal.to_lowercase() != goal.trim().to_lowercase());
    if all.len() == before {
        return Ok(false);
    }
    store_under_lock(path, &all)?;
    Ok(true)
}

/// Forgets one workflow by its goal. `Ok(false)` when nothing matched.
pub fn delete(goal: &str) -> Result<bool, String> {
    delete_from(&path(), goal)
}

/// Empties the store at `path` under the lock; returns how many workflows
/// were dropped.
fn clear_from(path: &Path) -> Result<usize, String> {
    let _lock = StoreLock::acquire(path)?;
    let all = load_from(path);
    let count = all.len();
    store_under_lock(path, &[])?;
    Ok(count)
}

pub fn clear() -> Result<usize, String> {
    clear_from(&path())
}

/// Does a speculative plan made while the sentence was still partial still
/// describe the final sentence? The final text either starts with the partial
/// one or contains every content word the partial plan saw.
pub fn seed_extends(seed_goal: &str, final_goal: &str) -> bool {
    let norm = |s: &str| {
        s.to_lowercase()
            .split(|c: char| !c.is_alphanumeric())
            .filter(|w| !w.is_empty())
            .collect::<Vec<_>>()
            .join(" ")
    };
    let seed = norm(seed_goal);
    let done = norm(final_goal);
    if seed.is_empty() || done.is_empty() {
        return false;
    }
    if done == seed || done.starts_with(&seed) {
        return true;
    }
    let seed_words = content_words(seed_goal);
    let final_words = content_words(final_goal);
    !seed_words.is_empty()
        && seed_words
            .iter()
            .all(|w| final_words.iter().any(|other| same_word(w, other)))
}

/// Is automatic recording on? Off when the user turned it off in config.
pub fn recording_enabled() -> bool {
    crate::config::setting("workflow_recording").as_deref() != Some("off")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "rustdive-workflows-{}-{}",
            name,
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir.join("workflows.json")
    }

    #[test]
    fn a_workflow_round_trips_with_all_proposal_fields() {
        let path = temp("roundtrip");
        let wf = Workflow {
            goal: "neue Notiz mit einem Satz über Katzen".into(),
            steps: vec![
                WorkflowStep {
                    action: "type".into(),
                    goal: "Satz über Katzen".into(),
                    why: "write the sentence".into(),
                    text: Some("Katzen schlafen gern.".into()),
                    ..Default::default()
                },
                WorkflowStep {
                    action: "search".into(),
                    goal: "news".into(),
                    query: Some("heute Nachrichten".into()),
                    app: Some("Safari".into()),
                    ..Default::default()
                },
                WorkflowStep {
                    action: "write_file".into(),
                    goal: "note".into(),
                    path: Some("/tmp/rustdive-note.txt".into()),
                    text: Some("saved".into()),
                    ..Default::default()
                },
            ],
        };
        save_to(&path, &wf).unwrap();
        let back = load_from(&path);
        assert_eq!(back, vec![wf]);
    }

    #[test]
    fn an_older_two_field_step_still_loads() {
        let path = temp("older");
        std::fs::write(
            &path,
            json!({"workflows": [{"goal": "open notes", "steps": [{"action": "launch", "goal": "Notes"}]}]})
                .to_string(),
        )
        .unwrap();
        let back = load_from(&path);
        assert_eq!(back.len(), 1);
        assert_eq!(back[0].steps[0].action, "launch");
        assert_eq!(back[0].steps[0].text, None);
    }

    #[test]
    fn saving_the_same_goal_replaces_it_and_the_list_is_capped() {
        let path = temp("cap");
        for i in 0..(MAX_WORKFLOWS + 4) {
            let wf = Workflow {
                goal: format!("goal number {i}"),
                steps: vec![WorkflowStep {
                    action: "press".into(),
                    goal: "OK".into(),
                    ..Default::default()
                }],
            };
            save_to(&path, &wf).unwrap();
        }
        let all = load_from(&path);
        assert_eq!(all.len(), MAX_WORKFLOWS);
        assert_eq!(all[0].goal, "goal number 4");
        let again = Workflow {
            goal: format!("GOAL NUMBER {}", MAX_WORKFLOWS + 3),
            steps: vec![WorkflowStep {
                action: "press".into(),
                goal: "Yes".into(),
                ..Default::default()
            }],
        };
        save_to(&path, &again).unwrap();
        let all = load_from(&path);
        assert_eq!(all.len(), MAX_WORKFLOWS, "replace, not append");
        assert_eq!(all.last().unwrap().steps[0].goal, "Yes");
    }

    #[test]
    fn replay_matches_a_nearly_identical_goal_only() {
        let wf = Workflow {
            goal: "mach mir ne neue Notiz auf und schreib einen Satz über Katzen".into(),
            steps: vec![WorkflowStep {
                action: "press".into(),
                goal: "Neue Notiz".into(),
                ..Default::default()
            }],
        };
        let all = vec![wf];
        // Same task, slightly different conjugation and filler.
        let hit = replay_match(
            "mach eine neue Notiz auf und schreibe einen Satz über Katzen",
            &all,
        );
        assert!(hit.is_some(), "near-identical goal auto-replays");
        // A wider or different goal stays a hint only.
        assert!(
            replay_match("neue Notiz mit Katzen schreiben", &all).is_none(),
            "too loose for automatic replay"
        );
        assert!(replay_match("öffne Safari", &all).is_none());
    }

    #[test]
    fn a_seed_plan_stays_valid_when_the_sentence_grows() {
        assert!(seed_extends(
            "mach mir eine neue Notiz auf",
            "Mach mir eine neue Notiz auf und schreibe einen Satz über Katzen"
        ));
        assert!(seed_extends(
            "öffne Notizen",
            "öffne Notizen und lege eine neue an"
        ));
        assert!(!seed_extends("öffne Notizen", "öffne Safari"));
        assert!(!seed_extends("", "öffne Safari"));
    }

    #[test]
    fn deleting_and_clearing_are_case_insensitive_and_report_results() {
        let path = temp("delete");
        let wf = Workflow {
            goal: "open notes".into(),
            steps: vec![WorkflowStep {
                action: "launch".into(),
                goal: "Notes".into(),
                ..Default::default()
            }],
        };
        save_to(&path, &wf).unwrap();
        let mut all = load_from(&path);
        assert_eq!(all.len(), 1);
        all.clear();
        store(&path, &all).unwrap();
        assert!(load_from(&path).is_empty());
    }

    fn simple_wf(goal: &str) -> Workflow {
        Workflow {
            goal: goal.into(),
            steps: vec![WorkflowStep {
                action: "press".into(),
                goal: "Save".into(),
                ..Default::default()
            }],
        }
    }

    #[test]
    fn skill_meta_defaults_for_older_files_and_round_trips() {
        let path = temp("meta-old");
        std::fs::write(
            &path,
            json!({"workflows": [{"goal": "old goal", "steps": [{"action": "launch", "goal": "Notes"}]}]})
                .to_string(),
        )
        .unwrap();
        let meta = meta_for(&path, "OLD GOAL").unwrap();
        assert_eq!(meta, SkillMeta::default());
        assert_eq!(meta.version, 1);
        assert!(!meta.is_unreliable());

        let path = temp("meta-roundtrip");
        save_to(&path, &simple_wf("save doc")).unwrap();
        set_slots_at(&path, "save doc", vec!["name".into(), "app".into()]).unwrap();
        let m = record_outcome_at(&path, "save doc", true).unwrap();
        assert_eq!(m.successes, 1);
        assert_eq!(m.failures, 0);
        assert!(m.last_used.is_some());
        let back = meta_for(&path, "Save Doc").unwrap();
        assert_eq!(back.slots, vec!["name".to_string(), "app".to_string()]);
        assert_eq!(back.successes, 1);
        assert_eq!(back, m);
        // Plain load still yields the workflow unchanged.
        assert_eq!(load_from(&path), vec![simple_wf("save doc")]);
    }

    #[test]
    fn recording_outcomes_increments_and_flags_unreliable_skills() {
        let path = temp("meta-outcome");
        save_to(&path, &simple_wf("flaky")).unwrap();
        assert!(record_outcome_at(&path, "missing", true).is_err());
        record_outcome_at(&path, "flaky", false).unwrap();
        let m = record_outcome_at(&path, "flaky", false).unwrap();
        assert_eq!((m.successes, m.failures), (0, 2));
        assert!(m.is_unreliable());
        record_outcome_at(&path, "flaky", true).unwrap();
        let m = record_outcome_at(&path, "flaky", true).unwrap();
        assert_eq!((m.successes, m.failures), (2, 2));
        assert!(!m.is_unreliable(), "equal record is still usable");
        record_outcome_at(&path, "flaky", true).unwrap();
        let m = meta_for(&path, "flaky").unwrap();
        assert_eq!(m.successes, 3);
        assert!(!m.is_unreliable());
    }

    #[test]
    fn unreliable_workflows_are_skipped_by_reliable_listing() {
        let path = temp("reliable");
        save_to(&path, &simple_wf("good")).unwrap();
        save_to(&path, &simple_wf("bad")).unwrap();
        save_to(&path, &simple_wf("fresh")).unwrap();
        record_outcome_at(&path, "good", true).unwrap();
        record_outcome_at(&path, "bad", false).unwrap();
        record_outcome_at(&path, "bad", false).unwrap();
        assert_eq!(load_from(&path).len(), 3, "plain load keeps everything");
        let goals: Vec<String> = reliable_from(&path).into_iter().map(|w| w.goal).collect();
        assert_eq!(goals, vec!["good".to_string(), "fresh".to_string()]);
        assert!(meta_for(&path, "bad").unwrap().is_unreliable());
    }

    #[test]
    fn saving_and_deleting_keep_or_drop_meta_consistently() {
        let path = temp("meta-keep");
        save_to(&path, &simple_wf("one")).unwrap();
        save_to(&path, &simple_wf("two")).unwrap();
        record_outcome_at(&path, "one", true).unwrap();
        record_outcome_at(&path, "two", false).unwrap();
        // Re-saving the same goal keeps its stats.
        save_to(&path, &simple_wf("ONE")).unwrap();
        assert_eq!(meta_for(&path, "one").unwrap().successes, 1);
        // Removing one keeps the other's meta via store.
        let mut all = load_from(&path);
        all.retain(|w| w.goal.to_lowercase() != "one");
        store(&path, &all).unwrap();
        assert!(meta_for(&path, "one").is_none());
        assert_eq!(meta_for(&path, "two").unwrap().failures, 1);
    }

    #[test]
    fn concurrent_saves_keep_every_workflow_and_reads_see_valid_json() {
        let path = temp("concurrent-save");
        let stop = std::sync::atomic::AtomicBool::new(false);
        std::thread::scope(|scope| {
            // A reader parsing the raw file whenever it exists: atomic
            // replacement means it never sees half-written JSON.
            let reader = scope.spawn(|| {
                while !stop.load(Ordering::Relaxed) {
                    if let Ok(raw) = std::fs::read_to_string(&path) {
                        let parsed: Result<Value, _> = serde_json::from_str(&raw);
                        assert!(parsed.is_ok(), "torn write visible to a reader");
                    }
                    std::thread::sleep(Duration::from_millis(1));
                }
            });
            let mut writers = Vec::new();
            for t in 0..8 {
                let path = path.clone();
                writers.push(scope.spawn(move || {
                    for i in 0..2 {
                        save_to(&path, &simple_wf(&format!("concurrent goal {t}-{i}"))).unwrap();
                    }
                }));
            }
            for w in writers {
                w.join().unwrap();
            }
            stop.store(true, Ordering::Relaxed);
            reader.join().unwrap();
        });
        let all = load_from(&path);
        assert_eq!(all.len(), 16, "no save may be lost: {all:?}");
        for t in 0..8 {
            for i in 0..2 {
                assert!(
                    all.iter()
                        .any(|w| w.goal == format!("concurrent goal {t}-{i}")),
                    "missing goal {t}-{i}"
                );
            }
        }
        assert!(
            lock_path(&path).exists(),
            "the stable sidecar remains, but is unlocked after every mutation"
        );
        StoreLock::acquire_within(&path, Duration::ZERO).expect("lock after concurrent saves");
    }

    #[test]
    fn concurrent_outcome_records_do_not_lose_increments() {
        let path = temp("concurrent-outcome");
        save_to(&path, &simple_wf("shared goal")).unwrap();
        std::thread::scope(|scope| {
            for _ in 0..8 {
                let path = path.clone();
                scope.spawn(move || {
                    record_outcome_at(&path, "shared goal", true).unwrap();
                });
            }
        });
        let meta = meta_for(&path, "shared goal").unwrap();
        assert_eq!(meta.successes, 8, "every increment must survive");
    }

    #[test]
    fn store_lock_excludes_other_holders_and_the_wait_is_bounded() {
        let path = temp("lock");
        let guard = StoreLock::acquire(&path).unwrap();
        assert!(lock_path(&path).exists());
        // The same file excludes a second holder even within one process.
        let second = StoreLock::acquire_within(&path, Duration::from_millis(150));
        assert!(second.is_err(), "a held lock excludes other holders");
        drop(guard);
        assert!(lock_path(&path).exists(), "the sidecar is stable");
        let again = StoreLock::acquire_within(&path, Duration::from_millis(150)).unwrap();
        drop(again);
    }

    #[test]
    fn an_old_unlocked_sidecar_does_not_block_the_store() {
        let path = temp("stale-lock");
        let sidecar = lock_path(&path);
        std::fs::write(&sidecar, "pid 999999").unwrap();
        // Age is irrelevant: only the OS lock state matters, never mtime.
        let file = std::fs::OpenOptions::new()
            .write(true)
            .open(&sidecar)
            .unwrap();
        file.set_modified(std::time::SystemTime::now() - Duration::from_secs(120))
            .unwrap();
        drop(file);
        let guard = StoreLock::acquire_within(&path, Duration::from_millis(500)).unwrap();
        drop(guard);
        assert!(sidecar.exists());
        StoreLock::acquire_within(&path, Duration::ZERO).expect("old sidecar is inert");
    }

    #[test]
    fn delete_from_and_clear_from_mutate_under_the_lock() {
        let path = temp("delete-clear");
        save_to(&path, &simple_wf("one")).unwrap();
        save_to(&path, &simple_wf("two")).unwrap();
        record_outcome_at(&path, "two", false).unwrap();
        assert!(delete_from(&path, "ONE").unwrap(), "case-insensitive");
        assert!(!delete_from(&path, "one").unwrap(), "already gone");
        assert!(meta_for(&path, "one").is_none());
        assert_eq!(
            meta_for(&path, "two").unwrap().failures,
            1,
            "kept entries keep their metadata"
        );
        assert_eq!(clear_from(&path).unwrap(), 1);
        assert!(load_from(&path).is_empty());
        assert_eq!(clear_from(&path).unwrap(), 0);
        assert!(lock_path(&path).exists());
    }
}
