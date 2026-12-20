//! Durable tasks: goal, checkpoints, open/confirmed steps, decisions, result.
//!
//! A plan that was interrupted by a person, a brake or an outage has to survive
//! the process that ran it: the next "continue" after an app restart picks the
//! same job up instead of asking the person to explain the goal again. The file
//! lives beside the journal and is written atomically, so a crash cannot leave
//! a half task behind.

use std::fs::{File, OpenOptions, TryLockError};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};

/// How many jobs are kept on disk; oldest finished ones drop first.
pub const MAX_JOBS: usize = 50;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Running,
    Paused,
    Blocked,
    Done,
}

impl Status {
    pub fn tag(self) -> &'static str {
        match self {
            Status::Running => "running",
            Status::Paused => "paused",
            Status::Blocked => "blocked",
            Status::Done => "done",
        }
    }

    pub fn from_tag(tag: &str) -> Option<Status> {
        match tag.trim().to_ascii_lowercase().as_str() {
            "running" => Some(Status::Running),
            "paused" => Some(Status::Paused),
            "blocked" => Some(Status::Blocked),
            "done" => Some(Status::Done),
            _ => None,
        }
    }

    pub fn is_resumable(self) -> bool {
        // A running job has a live execution owner. It becomes resumable only
        // after that owner pauses it or `pause_stale_running_at` proves it dead.
        matches!(self, Status::Paused | Status::Blocked)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct JobStep {
    pub index: usize,
    pub action: String,
    pub goal: String,
    pub result: String,
    pub note: String,
    /// The step ran on an untrusted/tainted observation; survives resume.
    pub tainted: bool,
    /// The browser DOM confirmed an editable-field focus; old jobs default false.
    pub page_focused: bool,
    /// Complete proposal payload for workflow recording. `None` is a legacy
    /// identity-only checkpoint; it must never be treated as a full replay.
    pub recorded: Option<crate::workflows::WorkflowStep>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Job {
    pub id: String,
    pub goal: String,
    pub status: Status,
    /// Short sentence of what is happening (or what blocked the task).
    pub phase: String,
    /// Goal broken into clauses ("open Notes then create a note").
    pub subgoals: Vec<String>,
    /// Checkpoints: every step attempt with its verdict.
    pub steps: Vec<JobStep>,
    /// Refusals, rejected done claims, resume marks.
    pub decisions: Vec<String>,
    /// Explicit assumptions carried with the task.
    pub assumptions: Vec<String>,
    /// Files/URLs proven by acceptance criteria.
    pub artifacts: Vec<String>,
    pub result: String,
    pub created_at: u64,
    pub updated_at: u64,
    /// Process that started or last resumed this job, for stale-running
    /// detection. `None` for legacy job files (treated as stale).
    pub owner_pid: Option<u32>,
}

impl Job {
    /// Steps with a confirmed or accepted effect, for "continue".
    ///
    /// `"sent"` is deliberately excluded: it means executed but unconfirmed,
    /// so it is not a completion and its goal stays open across resume.
    pub fn completed_steps(&self) -> Vec<&JobStep> {
        self.steps
            .iter()
            .filter(|s| matches!(s.result.as_str(), "green" | "read" | "waited"))
            .collect()
    }

    pub fn open_goals(&self) -> Vec<String> {
        let done: Vec<String> = self
            .completed_steps()
            .iter()
            .map(|s| s.goal.trim().to_lowercase())
            .filter(|g| !g.is_empty())
            .collect();
        self.subgoals
            .iter()
            .filter(|g| {
                let low = g.trim().to_lowercase();
                !done
                    .iter()
                    .any(|d| low == *d || low.contains(d.as_str()) || d.contains(&low))
            })
            .cloned()
            .collect()
    }
}

pub fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Where the jobs live: beside the journal and the brake.
pub fn path() -> PathBuf {
    crate::serve::journal_path().with_file_name("jobs.json")
}

/// Splits a goal into its clauses, so a job carries explicit subgoals.
pub fn subgoals(goal: &str) -> Vec<String> {
    let mut parts = vec![goal.trim().to_string()];
    for sep in [
        " and then ",
        ", and then ",
        " und dann ",
        " followed by ",
        " anschließend ",
        " anschliessend ",
        ", then ",
        " then ",
        " danach ",
        "; ",
    ] {
        let mut next = Vec::new();
        for part in parts {
            let low = part.to_lowercase();
            let mut start = 0usize;
            for (pos, _) in low.match_indices(sep) {
                next.push(part[start..pos].trim().to_string());
                start = pos + sep.len();
            }
            next.push(part[start..].trim().to_string());
        }
        parts = next;
    }
    let mut out: Vec<String> = parts.into_iter().filter(|p| !p.is_empty()).collect();
    if out.is_empty() && !goal.trim().is_empty() {
        out.push(goal.trim().to_string());
    }
    out
}

fn id_hash(goal: &str) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in goal.trim().to_lowercase().as_bytes() {
        h ^= u64::from(*b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

fn new_id(goal: &str, all: &[Job]) -> String {
    let base = format!("job-{:016x}", id_hash(goal));
    if !all.iter().any(|j| j.id == base) {
        return base;
    }
    let mut n = 1u32;
    loop {
        let candidate = format!("{base}-{n}");
        if !all.iter().any(|j| j.id == candidate) {
            return candidate;
        }
        n += 1;
    }
}

fn step_from_json(v: &Value) -> Option<JobStep> {
    let goal = v.get("goal")?.as_str()?.trim().to_string();
    if goal.is_empty() {
        return None;
    }
    Some(JobStep {
        index: v.get("index").and_then(Value::as_u64).unwrap_or(0) as usize,
        action: v
            .get("action")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        goal,
        result: v
            .get("result")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        note: v
            .get("note")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        tainted: v.get("tainted").and_then(Value::as_bool).unwrap_or(false),
        page_focused: v
            .get("page_focused")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        recorded: v.get("recorded").and_then(crate::workflows::step_from_json),
    })
}

fn step_to_json(s: &JobStep) -> Value {
    let mut out = json!({
        "index": s.index,
        "action": s.action,
        "goal": s.goal,
        "result": s.result,
        "note": s.note,
        "tainted": s.tainted,
        "page_focused": s.page_focused,
    });
    if let Some(recorded) = &s.recorded
        && let Some(obj) = out.as_object_mut()
    {
        obj.insert("recorded".into(), crate::workflows::step_to_json(recorded));
    }
    out
}

fn strings(v: &Value, key: &str) -> Vec<String> {
    v.get(key)
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_string)
        .filter(|s| !s.trim().is_empty())
        .collect()
}

fn job_from_json(v: &Value) -> Option<Job> {
    let id = v.get("id")?.as_str()?.trim().to_string();
    let goal = v.get("goal")?.as_str()?.trim().to_string();
    if id.is_empty() || goal.is_empty() {
        return None;
    }
    let status = v
        .get("status")
        .and_then(Value::as_str)
        .and_then(Status::from_tag)
        .unwrap_or(Status::Paused);
    let steps = v
        .get("steps")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(step_from_json)
        .collect();
    Some(Job {
        id,
        goal,
        status,
        phase: v
            .get("phase")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        subgoals: strings(v, "subgoals"),
        steps,
        decisions: strings(v, "decisions"),
        assumptions: strings(v, "assumptions"),
        artifacts: strings(v, "artifacts"),
        result: v
            .get("result")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        created_at: v.get("created_at").and_then(Value::as_u64).unwrap_or(0),
        updated_at: v.get("updated_at").and_then(Value::as_u64).unwrap_or(0),
        owner_pid: v
            .get("owner_pid")
            .and_then(Value::as_u64)
            .and_then(|p| u32::try_from(p).ok()),
    })
}

fn job_to_json(j: &Job) -> Value {
    json!({
        "id": j.id,
        "goal": j.goal,
        "status": j.status.tag(),
        "phase": j.phase,
        "subgoals": j.subgoals,
        "steps": j.steps.iter().map(step_to_json).collect::<Vec<_>>(),
        "decisions": j.decisions,
        "assumptions": j.assumptions,
        "artifacts": j.artifacts,
        "result": j.result,
        "created_at": j.created_at,
        "updated_at": j.updated_at,
        "owner_pid": j.owner_pid,
    })
}

/// Reads jobs from a file. Unreadable or malformed entries are skipped.
pub fn load_from(path: &Path) -> Vec<Job> {
    let Ok(raw) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    let Ok(v) = serde_json::from_str::<Value>(&raw) else {
        return Vec::new();
    };
    v["jobs"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(job_from_json)
        .collect()
}

pub fn load() -> Vec<Job> {
    load_from(&path())
}

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

fn temp_path(path: &Path) -> PathBuf {
    let sequence = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    path.with_extension(format!("tmp.{}.{sequence}", std::process::id()))
}

/// Writes the list atomically and durably: a crash cannot leave half a job
/// behind or acknowledge a rename that never reached the disk.
fn store(path: &Path, all: &[Job]) -> Result<(), String> {
    let encoded: Vec<Value> = all.iter().map(job_to_json).collect();
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    let tmp = temp_path(path);
    let result = (|| -> Result<(), String> {
        let mut file = crate::store::open_replacement(&tmp, path)?;
        file.write_all(json!({"jobs": encoded}).to_string().as_bytes())
            .map_err(|e| format!("{}: {e}", tmp.display()))?;
        file.sync_all()
            .map_err(|e| format!("{}: {e}", tmp.display()))?;
        drop(file);
        std::fs::rename(&tmp, path).map_err(|e| format!("{}: {e}", path.display()))?;
        #[cfg(unix)]
        if let Some(dir) = path.parent() {
            File::open(dir)
                .and_then(|dir| dir.sync_all())
                .map_err(|e| format!("{}: {e}", dir.display()))?;
        }
        Ok(())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

fn trim(all: &mut Vec<Job>) -> Result<(), String> {
    while all.len() > MAX_JOBS {
        if let Some(pos) = all.iter().position(|j| j.status == Status::Done) {
            all.remove(pos);
        } else if let Some(pos) = all
            .iter()
            .position(|j| matches!(j.status, Status::Paused | Status::Blocked))
        {
            all.remove(pos);
        } else if let Some(pos) = all
            .iter()
            .position(|j| j.status == Status::Running && !j.owner_pid.is_some_and(owner_alive))
        {
            all.remove(pos);
        } else {
            return Err("job store is full of live running jobs; nothing evicted".into());
        }
    }
    Ok(())
}

const LOCK_RETRY: Duration = Duration::from_millis(5);
const LOCK_TIMEOUT: Duration = Duration::from_secs(5);

/// Cross-process exclusive lock beside `jobs.json`, held across each
/// read-modify-write mutation. The sidecar is stable and never deleted: the OS
/// releases `try_lock` when the process dies, so a leftover file after a crash
/// is inert instead of permanently blocking the store.
struct StoreLock {
    _file: File,
}

impl StoreLock {
    fn acquire(target: &Path) -> Result<StoreLock, String> {
        Self::acquire_wait(target, LOCK_TIMEOUT)
    }

    fn acquire_wait(target: &Path, wait: Duration) -> Result<StoreLock, String> {
        let path = target.with_extension("lock");
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        }
        let mut file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(&path)
            .map_err(|e| format!("{}: {e}", path.display()))?;
        let deadline = Instant::now() + wait;
        loop {
            match file.try_lock() {
                Ok(()) => break,
                Err(TryLockError::WouldBlock) => {
                    if Instant::now() >= deadline {
                        return Err(format!(
                            "{}: job store is busy (lock held elsewhere)",
                            path.display()
                        ));
                    }
                    std::thread::sleep(LOCK_RETRY);
                }
                Err(TryLockError::Error(e)) => {
                    return Err(format!("{}: {e}", path.display()));
                }
            }
        }
        file.set_len(0)
            .and_then(|()| write!(file, "{}", std::process::id()))
            .and_then(|()| file.sync_all())
            .map_err(|e| format!("{}: {e}", path.display()))?;
        Ok(StoreLock { _file: file })
    }
}

/// Starts a fresh job for a goal (a new id even when an earlier job had the
/// same goal; resuming uses [`resume_at`]).
pub fn start_new_at(path: &Path, goal: &str) -> Result<Job, String> {
    let goal = goal.trim();
    if goal.is_empty() {
        return Err("a job needs a goal".into());
    }
    let _lock = StoreLock::acquire(path)?;
    let mut all = load_from(path);
    let now = now_secs();
    let job = Job {
        id: new_id(goal, &all),
        goal: goal.to_string(),
        status: Status::Running,
        phase: "planning".into(),
        subgoals: subgoals(goal),
        steps: Vec::new(),
        decisions: Vec::new(),
        assumptions: Vec::new(),
        artifacts: Vec::new(),
        result: String::new(),
        created_at: now,
        updated_at: now,
        owner_pid: Some(std::process::id()),
    };
    all.push(job.clone());
    trim(&mut all)?;
    store(path, &all)?;
    Ok(job)
}

/// Resumes a paused/blocked job by id (or the most recent one, optionally
/// matching `goal`). A done job stays done, a live owner is never stolen, and
/// only a proven stale running job can be taken over.
pub fn resume_at(path: &Path, id: Option<&str>, goal: Option<&str>) -> Result<Job, String> {
    let _lock = StoreLock::acquire(path)?;
    let mut all = load_from(path);
    let pos = match id {
        Some(id) => all.iter().position(|j| j.id == id.trim()),
        None => {
            let want = goal.map(|g| g.trim().to_lowercase());
            all.iter()
                .enumerate()
                .filter(|(_, j)| j.status.is_resumable())
                .filter(|(_, j)| {
                    want.as_ref()
                        .is_none_or(|w| j.goal.trim().to_lowercase() == *w)
                })
                .max_by_key(|(_, j)| j.updated_at)
                .map(|(i, _)| i)
        }
    };
    let Some(pos) = pos else {
        return Err(match id {
            Some(id) => format!("no job {id:?}"),
            None => "no resumable job".into(),
        });
    };
    let current_pid = std::process::id();
    let job_id = all[pos].id.clone();
    {
        let job = &mut all[pos];
        match job.status {
            Status::Done => return Err(format!("job {job_id:?} is done; start a new job")),
            Status::Running => match job.owner_pid {
                Some(pid) if pid == current_pid => return Ok(job.clone()),
                Some(pid) if owner_alive(pid) => {
                    return Err(format!("job {job_id:?} is running in pid {pid}"));
                }
                previous => {
                    let decision = match previous {
                        Some(pid) => format!("took over stale running owner pid {pid}"),
                        None => "took over legacy running job without an owner".into(),
                    };
                    job.decisions.push(decision);
                }
            },
            Status::Paused | Status::Blocked => {}
        }
    }
    let now = now_secs().max(
        all.iter()
            .map(|j| j.updated_at)
            .max()
            .unwrap_or(0)
            .saturating_add(1),
    );
    {
        let job = &mut all[pos];
        job.status = Status::Running;
        job.phase = "resuming".into();
        job.updated_at = now;
        job.owner_pid = Some(current_pid);
        job.decisions.push(format!(
            "resumed at step {}",
            job.steps.iter().map(|s| s.index).max().unwrap_or(0)
        ));
    }
    let job = all[pos].clone();
    store(path, &all)?;
    Ok(job)
}

/// Applies a mutation to one job and persists it. The lock is taken here, so
/// helpers built on it never nest locks.
pub fn update_at<F: FnOnce(&mut Job)>(path: &Path, id: &str, f: F) -> Result<Job, String> {
    let _lock = StoreLock::acquire(path)?;
    let mut all = load_from(path);
    let next = now_secs().max(
        all.iter()
            .map(|j| j.updated_at)
            .max()
            .unwrap_or(0)
            .saturating_add(1),
    );
    let Some(job) = all.iter_mut().find(|j| j.id == id) else {
        return Err(format!("no job {id:?}"));
    };
    let current_pid = std::process::id();
    let previous_status = job.status;
    let previous_owner = job.owner_pid;
    if previous_status == Status::Running {
        match previous_owner {
            Some(pid) if pid == current_pid => {}
            Some(pid) if owner_alive(pid) => {
                return Err(format!("job {:?} is running in pid {pid}", job.id));
            }
            _ => job.owner_pid = Some(current_pid),
        }
    }
    f(job);
    if job.status == Status::Running && previous_status != Status::Running {
        if previous_status == Status::Done {
            return Err(format!("job {:?} is done; start a new job", job.id));
        }
        if let Some(pid) = previous_owner
            && pid != current_pid
            && owner_alive(pid)
        {
            return Err(format!("job {:?} is owned by live pid {pid}", job.id));
        }
        job.owner_pid = Some(current_pid);
    }
    job.updated_at = next;
    let out = job.clone();
    store(path, &all)?;
    Ok(out)
}

pub fn record_step_at(path: &Path, id: &str, step: JobStep) -> Result<Job, String> {
    update_at(path, id, |job| {
        if let Some(existing) = job.steps.iter_mut().find(|s| s.index == step.index) {
            *existing = step;
        } else {
            job.steps.push(step);
        }
        job.steps.sort_by_key(|s| s.index);
    })
}

pub fn set_status_at(
    path: &Path,
    id: &str,
    status: Status,
    phase: &str,
    result: Option<&str>,
) -> Result<Job, String> {
    let phase = phase.to_string();
    let result = result.map(str::to_string);
    update_at(path, id, |job| {
        job.status = status;
        job.phase = phase;
        if let Some(r) = result {
            job.result = r;
        }
    })
}

pub fn add_decision_at(path: &Path, id: &str, decision: &str) -> Result<Job, String> {
    let decision = decision.trim().to_string();
    update_at(path, id, |job| {
        if !decision.is_empty() && !job.decisions.iter().any(|d| d == &decision) {
            job.decisions.push(decision);
        }
    })
}

pub fn add_artifacts_at(path: &Path, id: &str, artifacts: &[String]) -> Result<Job, String> {
    update_at(path, id, |job| {
        for a in artifacts {
            if !a.trim().is_empty() && !job.artifacts.contains(a) {
                job.artifacts.push(a.clone());
            }
        }
    })
}

/// The most recent paused/blocked job, for a restart. Running jobs are
/// excluded until their owner pauses them or they are proven stale.
pub fn latest_resumable_at(path: &Path) -> Option<Job> {
    load_from(path)
        .into_iter()
        .filter(|j| j.status.is_resumable())
        .max_by_key(|j| j.updated_at)
}

pub fn latest_resumable() -> Option<Job> {
    latest_resumable_at(&path())
}

/// Liveness probe via `kill -0 <pid>` (POSIX, works on macOS and Linux).
/// Legacy jobs without `owner_pid` cannot prove a live owner and count as
/// stale. PID reuse may keep a dead owner looking alive (errs toward keeping
/// the job running rather than pausing a live one).
fn owner_alive(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    std::process::Command::new("/bin/kill")
        .arg("-0")
        .arg(pid.to_string())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

/// Marks jobs left `running` by a dead process as paused (called on HUD start).
/// A running job whose owner process is still alive is left alone.
pub fn pause_stale_running_at(path: &Path) -> Result<usize, String> {
    let _lock = StoreLock::acquire(path)?;
    let mut all = load_from(path);
    let mut changed = 0usize;
    for job in &mut all {
        if job.status == Status::Running && !job.owner_pid.is_some_and(owner_alive) {
            job.status = Status::Paused;
            job.phase = "paused after restart".into();
            job.updated_at = now_secs();
            changed += 1;
        }
    }
    if changed > 0 {
        store(path, &all)?;
    }
    Ok(changed)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let p =
            std::env::temp_dir().join(format!("rustdive-jobs-{}-{name}.json", std::process::id()));
        let _ = std::fs::remove_file(&p);
        p
    }

    #[test]
    fn subgoals_split_connectors() {
        assert_eq!(
            subgoals("open Notes then create a note and then save it"),
            vec![
                "open Notes".to_string(),
                "create a note".to_string(),
                "save it".to_string()
            ]
        );
        assert_eq!(
            subgoals("erst Notiz öffnen; dann schreiben"),
            vec![
                "erst Notiz öffnen".to_string(),
                "dann schreiben".to_string()
            ]
        );
        assert_eq!(subgoals("single goal"), vec!["single goal".to_string()]);
    }

    #[test]
    fn a_job_round_trips_through_disk_with_checkpoints() {
        let path = tmp("roundtrip");
        let job = start_new_at(&path, "open Notes then write a sentence").expect("start");
        assert_eq!(job.status, Status::Running);
        assert_eq!(
            job.subgoals,
            vec!["open Notes".to_string(), "write a sentence".to_string()]
        );
        let updated = record_step_at(
            &path,
            &job.id,
            JobStep {
                index: 1,
                action: "launch".into(),
                goal: "Notes".into(),
                result: "green".into(),
                note: String::new(),
                tainted: false,
                page_focused: false,
                recorded: None,
            },
        )
        .expect("step");
        assert_eq!(updated.steps.len(), 1);
        add_decision_at(&path, &job.id, "done rejected: unconfirmed effect").expect("decision");
        add_artifacts_at(&path, &job.id, &["/tmp/note.txt".to_string()]).expect("artifact");
        set_status_at(&path, &job.id, Status::Paused, "interrupted", None).expect("status");

        let loaded = load_from(&path);
        assert_eq!(loaded.len(), 1);
        let j = &loaded[0];
        assert_eq!(j.status, Status::Paused);
        assert_eq!(j.steps[0].goal, "Notes");
        assert_eq!(j.decisions, vec!["done rejected: unconfirmed effect"]);
        assert_eq!(j.artifacts, vec!["/tmp/note.txt"]);
        assert_eq!(j.open_goals(), vec!["write a sentence".to_string()]);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn recorded_payload_round_trips_without_changing_legacy_fields() {
        let path = tmp("recorded-payload");
        let job = start_new_at(&path, "write a note").expect("start");
        let recorded = crate::workflows::WorkflowStep {
            action: "write_file".into(),
            goal: "note".into(),
            why: "save the text".into(),
            text: Some("hello".into()),
            url: Some("https://example.com/note".into()),
            path: Some("/tmp/note.txt".into()),
            ..Default::default()
        };
        record_step_at(
            &path,
            &job.id,
            JobStep {
                index: 1,
                action: recorded.action.clone(),
                goal: recorded.goal.clone(),
                result: "green".into(),
                note: "saved".into(),
                tainted: true,
                page_focused: false,
                recorded: Some(recorded.clone()),
            },
        )
        .expect("step");
        let loaded = load_from(&path);
        let step = &loaded[0].steps[0];
        assert_eq!(step.action, "write_file");
        assert_eq!(step.result, "green");
        assert!(step.tainted);
        assert_eq!(step.recorded, Some(recorded));
        let raw = std::fs::read_to_string(&path).expect("raw job store");
        assert!(raw.contains("\"recorded\""));
        assert!(raw.contains("\"path\""));
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("lock"));
    }

    #[test]
    fn resume_picks_the_latest_resumable_job_and_marks_it_running() {
        let path = tmp("resume");
        let a = start_new_at(&path, "first goal").expect("start a");
        let b = start_new_at(&path, "second goal").expect("start b");
        set_status_at(&path, &a.id, Status::Paused, "paused", None).expect("pause a");
        set_status_at(&path, &b.id, Status::Blocked, "blocked", None).expect("block b");
        let resumed = resume_at(&path, None, Some("first goal")).expect("resume a");
        assert_eq!(resumed.id, a.id);
        assert_eq!(resumed.status, Status::Running);
        assert!(resumed.decisions.iter().any(|d| d.contains("resumed")));
        assert_eq!(latest_resumable_at(&path).map(|j| j.id), Some(b.id));
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn starting_the_same_goal_again_gets_a_new_id() {
        let path = tmp("newid");
        let a = start_new_at(&path, "same goal").expect("a");
        set_status_at(&path, &a.id, Status::Done, "done", Some("finished")).expect("done");
        let b = start_new_at(&path, "same goal").expect("b");
        assert_ne!(a.id, b.id);
        assert_eq!(load_from(&path).len(), 2);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn a_running_job_owned_by_a_live_process_stays_running() {
        let path = tmp("live-owner");
        let job = start_new_at(&path, "goal").expect("start");
        assert_eq!(job.owner_pid, Some(std::process::id()));
        assert_eq!(pause_stale_running_at(&path).expect("pause"), 0);
        assert_eq!(load_from(&path)[0].status, Status::Running);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn a_stale_running_job_of_a_dead_owner_is_paused() {
        let path = tmp("stale");
        let job = start_new_at(&path, "goal").expect("start");
        let mut all = load_from(&path);
        all[0].owner_pid = Some(u32::MAX);
        store(&path, &all).expect("store");
        assert_eq!(pause_stale_running_at(&path).expect("pause"), 1);
        let loaded = load_from(&path);
        assert_eq!(loaded[0].status, Status::Paused);
        assert_eq!(loaded[0].id, job.id);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn a_legacy_running_job_without_owner_pid_is_treated_as_stale() {
        let path = tmp("legacy-owner");
        let raw = json!({"jobs": [{
            "id": "job-legacy",
            "goal": "goal",
            "status": "running",
            "phase": "planning",
            "created_at": 1,
            "updated_at": 1
        }]});
        std::fs::write(&path, raw.to_string()).expect("write");
        assert_eq!(load_from(&path)[0].owner_pid, None);
        assert_eq!(pause_stale_running_at(&path).expect("pause"), 1);
        let loaded = load_from(&path);
        assert_eq!(loaded[0].status, Status::Paused);
        assert_eq!(loaded[0].owner_pid, None);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn a_sent_step_is_unconfirmed_and_stays_open() {
        let path = tmp("sent");
        let job = start_new_at(&path, "send mail then close").expect("start");
        record_step_at(
            &path,
            &job.id,
            JobStep {
                index: 1,
                action: "mail_send".into(),
                goal: "send mail".into(),
                result: "sent".into(),
                note: String::new(),
                tainted: true,
                page_focused: false,
                recorded: None,
            },
        )
        .expect("step");
        let loaded = load_from(&path);
        assert!(loaded[0].completed_steps().is_empty());
        assert_eq!(
            loaded[0].open_goals(),
            vec!["send mail".to_string(), "close".to_string()]
        );
        assert!(loaded[0].steps[0].tainted);
        assert_eq!(loaded[0].status, Status::Running);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn taint_round_trips_and_old_steps_default_to_untainted() {
        let path = tmp("taint");
        let job = start_new_at(&path, "goal").expect("start");
        record_step_at(
            &path,
            &job.id,
            JobStep {
                index: 1,
                action: "launch".into(),
                goal: "goal".into(),
                result: "read".into(),
                note: String::new(),
                tainted: true,
                page_focused: true,
                recorded: None,
            },
        )
        .expect("step");
        assert!(load_from(&path)[0].steps[0].tainted);
        assert!(load_from(&path)[0].steps[0].page_focused);

        let legacy = tmp("legacy-taint");
        let raw = json!({"jobs": [{
            "id": "job-old",
            "goal": "goal",
            "status": "paused",
            "steps": [{"index": 1, "action": "launch", "goal": "goal", "result": "green"}]
        }]});
        std::fs::write(&legacy, raw.to_string()).expect("write");
        let old = load_from(&legacy);
        assert!(!old[0].steps[0].tainted);
        assert!(!old[0].steps[0].page_focused);
        assert!(old[0].steps[0].recorded.is_none());
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(&legacy);
    }

    #[test]
    fn owner_pid_follows_stale_takeover_resume_and_restart() {
        let path = tmp("owner-update");
        let job = start_new_at(&path, "goal").expect("start");
        let mut all = load_from(&path);
        all[0].owner_pid = Some(999_999);
        store(&path, &all).expect("store");
        add_decision_at(&path, &job.id, "kept").expect("decision");
        assert_eq!(load_from(&path)[0].owner_pid, Some(std::process::id()));

        set_status_at(&path, &job.id, Status::Paused, "paused", None).expect("pause");
        assert_eq!(load_from(&path)[0].owner_pid, Some(std::process::id()));

        let resumed = resume_at(&path, Some(&job.id), None).expect("resume");
        assert_eq!(resumed.owner_pid, Some(std::process::id()));

        set_status_at(&path, &job.id, Status::Paused, "paused again", None).expect("pause");
        let mut all = load_from(&path);
        all[0].owner_pid = Some(999_999);
        store(&path, &all).expect("store");
        set_status_at(&path, &job.id, Status::Running, "restarted", None).expect("restart");
        assert_eq!(load_from(&path)[0].owner_pid, Some(std::process::id()));
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("lock"));
    }

    #[test]
    fn a_done_job_cannot_be_resumed_or_restarted() {
        let path = tmp("done-resume");
        let job = start_new_at(&path, "goal").expect("start");
        set_status_at(&path, &job.id, Status::Done, "done", None).expect("done");
        let error = resume_at(&path, Some(&job.id), None).expect_err("done resume");
        assert!(error.contains("done"), "{error}");
        let error = set_status_at(&path, &job.id, Status::Running, "restart", None)
            .expect_err("done restart");
        assert!(error.contains("done"), "{error}");
        assert_eq!(load_from(&path)[0].status, Status::Done);
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("lock"));
    }

    #[test]
    fn same_owner_resume_is_idempotent() {
        let path = tmp("same-owner");
        let job = start_new_at(&path, "goal").expect("start");
        let before = load_from(&path);
        let resumed = resume_at(&path, Some(&job.id), None).expect("same owner");
        assert_eq!(resumed.owner_pid, Some(std::process::id()));
        assert_eq!(resumed.updated_at, before[0].updated_at);
        assert_eq!(resumed.decisions, before[0].decisions);
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("lock"));
    }

    #[test]
    fn a_stale_running_job_can_be_taken_over() {
        let path = tmp("stale-takeover");
        let job = start_new_at(&path, "goal").expect("start");
        let mut all = load_from(&path);
        all[0].owner_pid = Some(u32::MAX);
        store(&path, &all).expect("store");
        let resumed = resume_at(&path, Some(&job.id), None).expect("stale takeover");
        assert_eq!(resumed.owner_pid, Some(std::process::id()));
        assert!(resumed.decisions.iter().any(|d| d.contains("stale")));
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("lock"));
    }

    #[cfg(unix)]
    fn live_other_process() -> std::process::Child {
        std::process::Command::new("/bin/sleep")
            .arg("30")
            .spawn()
            .expect("sleep child")
    }

    #[cfg(unix)]
    #[test]
    fn a_live_other_owner_cannot_be_stolen_or_mutated() {
        let path = tmp("live-other");
        let job = start_new_at(&path, "goal").expect("start");
        let mut child = live_other_process();
        let mut all = load_from(&path);
        all[0].owner_pid = Some(child.id());
        store(&path, &all).expect("store");

        let resume = resume_at(&path, Some(&job.id), None);
        let mutation = add_decision_at(&path, &job.id, "must not land");
        child.kill().expect("kill child");
        child.wait().expect("wait child");

        assert!(resume.expect_err("live resume").contains("running in pid"));
        assert!(
            mutation
                .expect_err("live mutation")
                .contains("running in pid")
        );
        assert!(
            !load_from(&path)[0]
                .decisions
                .iter()
                .any(|d| d == "must not land")
        );
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("lock"));
    }

    #[test]
    fn trim_never_evicts_a_live_running_job() {
        let path = tmp("trim-live");
        let job = start_new_at(&path, "goal").expect("start");
        let mut all = vec![job; MAX_JOBS + 1];
        let error = trim(&mut all).expect_err("live jobs are not evictable");
        assert!(error.contains("live running"), "{error}");
        assert_eq!(all.len(), MAX_JOBS + 1);
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(path.with_extension("lock"));
    }

    #[cfg(unix)]
    #[test]
    #[ignore]
    fn lock_child() {
        let path =
            PathBuf::from(std::env::var("RUSTDIVE_TEST_LOCK_PATH").expect("lock path for child"));
        let ready =
            PathBuf::from(std::env::var("RUSTDIVE_TEST_LOCK_READY").expect("ready path for child"));
        let _lock = StoreLock::acquire(&path).expect("child lock");
        std::fs::write(ready, "locked").expect("ready file");
        std::thread::sleep(Duration::from_secs(30));
    }

    #[cfg(unix)]
    #[test]
    fn a_crash_releases_the_store_lock_without_deleting_the_file() {
        use std::process::Stdio;

        let path = tmp("lock-crash");
        let lock_path = path.with_extension("lock");
        let ready_path = path.with_extension("ready");
        let exe = std::env::current_exe().expect("test executable");
        let mut child = std::process::Command::new(exe)
            .args(["--ignored", "--exact", "jobs::tests::lock_child"])
            .env("RUSTDIVE_TEST_LOCK_PATH", &path)
            .env("RUSTDIVE_TEST_LOCK_READY", &ready_path)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("lock child");
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if ready_path.exists() {
                break;
            }
            if let Some(status) = child.try_wait().expect("child status") {
                panic!("lock child exited before ready: {status}");
            }
            if Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                panic!("lock child did not become ready");
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(
            StoreLock::acquire_wait(&path, Duration::ZERO).is_err(),
            "a live child excludes the parent"
        );

        child.kill().expect("kill lock child");
        child.wait().expect("wait lock child");
        let lock = StoreLock::acquire_wait(&path, Duration::from_secs(1))
            .expect("crash releases the OS lock");
        assert!(lock_path.exists());
        drop(lock);
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(lock_path);
        let _ = std::fs::remove_file(ready_path);
    }

    #[test]
    fn concurrent_mutations_do_not_lose_each_others_updates() {
        let path = tmp("concurrent");
        let job = start_new_at(&path, "goal").expect("start");
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(2));
        let mut handles = Vec::new();
        for worker in 0..2 {
            let path = path.clone();
            let id = job.id.clone();
            let barrier = barrier.clone();
            handles.push(std::thread::spawn(move || {
                barrier.wait();
                for n in 0..10 {
                    add_decision_at(&path, &id, &format!("worker {worker} decision {n}"))
                        .expect("decision");
                }
            }));
        }
        for h in handles {
            h.join().expect("join");
        }
        let loaded = load_from(&path);
        assert_eq!(loaded[0].decisions.len(), 20);
        for worker in 0..2 {
            for n in 0..10 {
                let want = format!("worker {worker} decision {n}");
                assert!(loaded[0].decisions.contains(&want), "missing {want}");
            }
        }
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn the_lock_file_survives_but_is_unlocked_after_each_mutation() {
        let path = tmp("lock-cleanup");
        let lock = path.with_extension("lock");
        let job = start_new_at(&path, "goal").expect("start");
        assert!(lock.exists());
        // Drop each probe guard before the next mutation; this test measures
        // the store's lock, not a guard retained by the probe itself.
        drop(StoreLock::acquire_wait(&path, Duration::ZERO).expect("lock after start"));
        record_step_at(
            &path,
            &job.id,
            JobStep {
                index: 1,
                action: "launch".into(),
                goal: "goal".into(),
                result: "green".into(),
                note: String::new(),
                tainted: false,
                page_focused: false,
                recorded: None,
            },
        )
        .expect("step");
        drop(StoreLock::acquire_wait(&path, Duration::ZERO).expect("lock after step"));
        add_decision_at(&path, &job.id, "d").expect("decision");
        drop(StoreLock::acquire_wait(&path, Duration::ZERO).expect("lock after decision"));
        pause_stale_running_at(&path).expect("pause");
        drop(StoreLock::acquire_wait(&path, Duration::ZERO).expect("lock after pause"));
        assert!(lock.exists(), "the stable sidecar is never deleted");
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_file(lock);
    }
}
