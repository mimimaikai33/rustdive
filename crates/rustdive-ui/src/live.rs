//! The change stream of the app the picker points at.
//!
//! The producer is `rustdive stream --json`: capture the window, OCR its text,
//! compare a 16×16 luminance grid for pure visual changes, and emit an optional
//! `scene` sentence when a caption role is configured. This module carries
//! that stream into the workspace: the producer runs as a child process, one
//! thread per pipe reads it line by line, and the last lines sit in a ring.
//!
//! Why a child process and not a second capture loop in this process: the
//! window must never wait on screen capture or OCR. Measured on this machine,
//! one frame costs ~60–120 ms capture plus ~230 ms OCR, so the producer owns
//! the pacing and its statistics; the window only reads a pipe.
//!
//! Termination is one-way on purpose: whoever wants a producer gone sends the
//! signal and keeps walking. The supervisor thread may be blocked in a pipe read
//! on that very child, so a stop that waited for it would be the freeze this
//! module exists to avoid.

use std::collections::VecDeque;
use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::{ChildStderr, ChildStdout, Command, Stdio};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// Entries kept in memory. More than the twelve rows the panel shows at once, so
/// scrolling back after a burst still finds it; less than enough to grow without
/// bound in a window left open all day.
pub const CAP: usize = 40;

/// The producer's own ceiling: `stream` clamps `--seconds` to 3600. Asking for
/// more would be a number silently clamped, so the window asks for the hour and
/// shows the stop when the hour is over.
pub const SECONDS: &str = "3600";

/// What the pixel stream can hold in practice: OCR paces a frame at roughly
/// 2–4 Hz on this machine. Asking for more would claim a rate nothing can keep.
pub const HZ: &str = "2";

/// How long a producer must have lived for its clean exit to mean "the hour is
/// over, start the next one" rather than "it exits at once, something is wrong".
/// The producer cannot leave before `SECONDS`, so anything shorter came from a
/// different program on that path.
const CONTINUES_AFTER: Duration = Duration::from_secs(60);

/// One stream line, parsed.
#[derive(Clone, Debug, PartialEq)]
pub struct Parsed {
    pub added: Vec<String>,
    pub removed: Vec<String>,
    pub nodes: u64,
    pub capture_ms: f64,
    /// True for a visual-only change with no OCR text difference.
    pub visual: bool,
    /// The one-sentence caption when the producer emitted a `scene` event.
    pub scene: Option<String>,
}

/// One stream line as the panel needs it, or nothing.
///
/// Nothing means: not JSON, no `added`/`removed` pair, or a frame that carries no
/// change on either side. A `scene` event is accepted on its own. The producer
/// prints changed frames only, so anything else is version skew or someone
/// else's output on the pipe — worth dropping rather than drawing as an empty
/// row.
pub fn parse(line: &str) -> Option<Parsed> {
    let value: serde_json::Value = serde_json::from_str(line.trim()).ok()?;
    let object = value.as_object()?;
    if object.get("event").and_then(|v| v.as_str()) == Some("scene") {
        let scene = object.get("scene").and_then(|v| v.as_str())?.trim();
        if scene.is_empty() {
            return None;
        }
        return Some(Parsed {
            added: Vec::new(),
            removed: Vec::new(),
            nodes: 0,
            capture_ms: 0.0,
            visual: false,
            scene: Some(scene.to_string()),
        });
    }
    let labels = |key: &str| -> Option<Vec<String>> {
        Some(
            object
                .get(key)?
                .as_array()?
                .iter()
                .filter_map(|s| s.as_str().map(str::to_string))
                .collect(),
        )
    };
    let added = labels("added")?;
    let removed = labels("removed")?;
    let visual = object
        .get("visual")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    if added.is_empty() && removed.is_empty() && !visual {
        return None;
    }
    Some(Parsed {
        added,
        removed,
        nodes: object.get("nodes").and_then(|n| n.as_u64()).unwrap_or(0),
        capture_ms: object
            .get("capture_ms")
            .and_then(|n| n.as_f64())
            .unwrap_or(0.0),
        visual,
        scene: None,
    })
}

/// "+Tooltip -Spinner": what a person reads at a glance.
///
/// Also the row's hover text, because a long label is clipped by the panel's
/// single-line layout and the whole name must still be reachable.
pub fn summary(parsed: &Parsed) -> String {
    if let Some(scene) = &parsed.scene {
        return format!("scene: {scene}");
    }
    let mut out = String::new();
    for label in &parsed.added {
        push_tag(&mut out, '+', label);
    }
    for label in &parsed.removed {
        push_tag(&mut out, '-', label);
    }
    if out.is_empty() {
        out.push_str(if parsed.visual {
            "visual change"
        } else {
            "changed"
        });
    }
    out
}

fn push_tag(out: &mut String, sign: char, label: &str) {
    if !out.is_empty() {
        out.push(' ');
    }
    out.push(sign);
    // A label is whatever the app calls itself and may carry a line break; one
    // break turns the row into two and the list into a jumble.
    for c in label.chars() {
        out.push(if c == '\n' || c == '\r' { ' ' } else { c });
    }
}

/// One change, ready for the page.
#[derive(Clone, Debug, PartialEq)]
pub struct Change {
    pub at: String,
    pub text: String,
    pub added: Vec<String>,
    pub removed: Vec<String>,
    pub nodes: u64,
    pub capture_ms: f64,
}

/// The last [`CAP`] changes, newest first.
#[derive(Default)]
pub struct Ring {
    items: VecDeque<Change>,
}

impl Ring {
    pub fn push(&mut self, change: Change) {
        self.items.push_front(change);
        // The oldest goes first: a person reading the panel looks at the top.
        self.items.truncate(CAP);
    }

    pub fn clear(&mut self) {
        self.items.clear();
    }

    pub fn items(&self) -> impl Iterator<Item = &Change> {
        self.items.iter()
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    /// No app chosen yet, or the window is closing.
    Off,
    /// A pid is chosen and the producer has not started yet.
    Starting,
    /// The producer is running and its pipe is being read.
    Running,
    /// The producer is gone. `note` says why, in its own words where possible.
    Stopped,
}

impl State {
    fn tag(self) -> &'static str {
        match self {
            State::Off => "off",
            State::Starting => "starting",
            State::Running => "running",
            State::Stopped => "stopped",
        }
    }
}

struct Inner {
    pid: Option<i32>,
    state: State,
    /// Bumped by every decision. A reader thread and the supervisor both compare
    /// it before acting, which is what keeps a killed producer's last lines out
    /// of the next app's panel.
    generation: u64,
    child: Option<i32>,
    /// The producer's own words: its last stderr line, or why it stopped.
    note: String,
    changes: u64,
    last: Option<Instant>,
    since: Instant,
    ring: Ring,
}

/// The stream as the rest of the program sees it: shared, never blocking.
#[derive(Clone)]
pub struct Stream(Arc<Mutex<Inner>>);

impl Stream {
    pub fn new() -> Stream {
        Stream(Arc::new(Mutex::new(Inner {
            pid: None,
            state: State::Off,
            generation: 0,
            child: None,
            note: String::new(),
            changes: 0,
            last: None,
            since: Instant::now(),
            ring: Ring::default(),
        })))
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        // A panic while holding this lock leaves a consistent value behind; a
        // window that dies of poisoned state would be the worse outcome.
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Points the panel at `pid`, starting a producer for it.
    ///
    /// `true` when this was a change. Choosing the app that is already streaming
    /// does nothing, so a page that re-announces its selection cannot restart the
    /// stream under itself; choosing it again after a stop does retry, because
    /// that is what a person pressing the same entry a second time means.
    pub fn choose(&self, pid: i32) -> bool {
        let old = {
            let mut inner = self.lock();
            if inner.pid == Some(pid) && matches!(inner.state, State::Running | State::Starting) {
                return false;
            }
            inner.pid = Some(pid);
            inner.generation += 1;
            inner.state = State::Starting;
            inner.note.clear();
            inner.ring.clear();
            inner.changes = 0;
            inner.last = None;
            inner.since = Instant::now();
            inner.child.take()
        };
        if let Some(child) = old {
            terminate(child);
        }
        true
    }

    /// The window is closing: nothing of ours may outlive it.
    pub fn shutdown(&self) {
        let old = {
            let mut inner = self.lock();
            inner.generation += 1;
            inner.pid = None;
            inner.state = State::Off;
            inner.note.clear();
            inner.child.take()
        };
        if let Some(child) = old {
            terminate(child);
        }
    }

    fn pending(&self) -> Option<(u64, i32)> {
        let inner = self.lock();
        if inner.state != State::Starting {
            return None;
        }
        inner.pid.map(|pid| (inner.generation, pid))
    }

    fn generation(&self) -> u64 {
        self.lock().generation
    }

    /// The app the panel is pointed at, for the caller that has to name it.
    pub fn pid(&self) -> Option<i32> {
        self.lock().pid
    }

    /// Called by the supervisor once the child exists. `false` when the selection
    /// moved between the spawn and this call: the caller must kill it at once.
    fn running(&self, generation: u64, child: i32) -> bool {
        let mut inner = self.lock();
        if inner.generation != generation {
            return false;
        }
        inner.state = State::Running;
        inner.child = Some(child);
        inner.since = Instant::now();
        true
    }

    /// The producer is gone and will not come back on its own.
    fn stopped(&self, generation: u64, note: String) {
        let mut inner = self.lock();
        if inner.generation != generation {
            return;
        }
        inner.state = State::Stopped;
        inner.child = None;
        inner.note = note;
    }

    /// The producer's last words, kept for the moment it is needed.
    fn say(&self, generation: u64, line: &str) {
        let mut inner = self.lock();
        if inner.generation != generation {
            return;
        }
        inner.note = line.chars().take(180).collect();
    }

    /// The producer's own last words, empty when it never said anything.
    fn note(&self) -> String {
        self.lock().note.clone()
    }

    /// Starts the next producer for the same app, keeping what was already seen.
    ///
    /// Only for a producer that ran its full hour and exited clean: the history in
    /// the panel is still true, and a stream that silently ended after 60 minutes
    /// would look like an app that went quiet.
    fn continues(&self, generation: u64) -> bool {
        let mut inner = self.lock();
        if inner.generation != generation {
            return false;
        }
        inner.state = State::Starting;
        inner.child = None;
        true
    }

    /// Adds one parsed change. `false` when this producer is obsolete, which tells
    /// the reader thread to stop reading a pipe nobody will look at again.
    fn push(&self, generation: u64, at: String, parsed: Parsed) -> bool {
        let mut inner = self.lock();
        if inner.generation != generation {
            return false;
        }
        inner.changes += 1;
        inner.last = Some(Instant::now());
        inner.ring.push(Change {
            at,
            text: summary(&parsed),
            added: parsed.added,
            removed: parsed.removed,
            nodes: parsed.nodes,
            capture_ms: parsed.capture_ms,
        });
        true
    }

    /// The panel's state, as the one JSON object the page draws from.
    ///
    /// `app` is the picker's name for `pid`, or `None` when the window list no
    /// longer carries it — the panel then shows the pid alone rather than a name
    /// that would be a guess.
    pub fn json(&self, app: Option<&str>) -> serde_json::Value {
        let inner = self.lock();
        let age_s = inner.last.unwrap_or(inner.since).elapsed().as_secs_f64();
        let entries: Vec<serde_json::Value> = inner
            .ring
            .items()
            .map(|c| {
                serde_json::json!({
                    "at": c.at,
                    "text": c.text,
                    "add": c.added,
                    "rm": c.removed,
                    "nodes": c.nodes,
                    "ms": (c.capture_ms * 10.0).round() / 10.0,
                })
            })
            .collect();
        serde_json::json!({
            "state": inner.state.tag(),
            "pid": inner.pid,
            "app": app,
            "changes": inner.changes,
            "count": inner.ring.len(),
            "cap": CAP,
            "age_s": (age_s * 10.0).round() / 10.0,
            "note": inner.note,
            "entries": entries,
        })
    }
}

/// Runs producers for whatever the panel is pointed at, until the process ends.
///
/// One thread for all selections rather than one per selection: a thread that
/// owns "which child is current" cannot be outvoted by a slower sibling.
pub fn supervise(stream: Stream) {
    std::thread::spawn(move || {
        loop {
            let Some((generation, pid)) = stream.pending() else {
                std::thread::sleep(Duration::from_millis(100));
                continue;
            };
            let Some(bin) = producer() else {
                stream.stopped(generation, no_producer_note());
                continue;
            };
            let spawned = Command::new(&bin)
                .args([
                    "stream",
                    "--pid",
                    &pid.to_string(),
                    "--seconds",
                    SECONDS,
                    "--hz",
                    HZ,
                    "--json",
                ])
                // A producer with the window's stdin would wait on input that
                // never comes when something goes wrong.
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn();
            let mut child = match spawned {
                Ok(child) => child,
                Err(e) => {
                    stream.stopped(
                        generation,
                        format!("could not start {}: {e}", bin.display()),
                    );
                    continue;
                }
            };
            if !stream.running(generation, child.id() as i32) {
                // The selection moved between spawn and here. Nothing lingers.
                let _ = child.kill();
                let _ = child.wait();
                continue;
            }
            // Measured from the moment the child existed, so a producer that
            // leaves at once cannot talk this loop into restarting it forever.
            let born = Instant::now();
            if let Some(out) = child.stdout.take() {
                read_stdout(stream.clone(), generation, out);
            }
            if let Some(err) = child.stderr.take() {
                read_stderr(stream.clone(), generation, err);
            }
            // Reaping loop. `try_wait` and not `wait`: a blocked wait could not
            // notice that the selection moved and would hold the thread hostage.
            loop {
                if stream.generation() != generation {
                    // Someone asked for a different app or for the window to
                    // close and has already sent the signal. This is the reap.
                    let _ = child.wait();
                    break;
                }
                match child.try_wait() {
                    Ok(Some(status)) => {
                        let lived = born.elapsed();
                        if status.success()
                            && lived >= CONTINUES_AFTER
                            && stream.continues(generation)
                        {
                            // Its hour is up and nothing failed: the next one
                            // takes over with the list already on screen.
                            break;
                        }
                        let note = if status.success() {
                            format!("the producer finished after {:.0} s", lived.as_secs_f64())
                        } else if let Some(code) = status.code() {
                            // The producer's own reason ("Tree not readable: …")
                            // is worth more than the number it left with. The
                            // stderr thread is a separate thread, so give it a
                            // moment to have stored the line before composing:
                            // a tenth of a second on a thread nobody waits on.
                            let mut why = stream.note();
                            for _ in 0..5 {
                                if !why.is_empty() {
                                    break;
                                }
                                std::thread::sleep(Duration::from_millis(20));
                                why = stream.note();
                            }
                            if why.is_empty() {
                                format!("the producer stopped (exit {code})")
                            } else {
                                format!("{why} (exit {code})")
                            }
                        } else {
                            // No code: something sent a signal. Its last words are
                            // then the header it started with, which is not a
                            // reason — the signal is.
                            "the producer was killed".to_string()
                        };
                        stream.stopped(generation, note);
                        break;
                    }
                    Ok(None) => std::thread::sleep(Duration::from_millis(100)),
                    Err(e) => {
                        stream.stopped(generation, format!("could not wait for the producer: {e}"));
                        break;
                    }
                }
            }
        }
    });
}

/// stdout: one line per change, which is the whole point of the producer.
fn read_stdout(stream: Stream, generation: u64, out: ChildStdout) {
    std::thread::spawn(move || {
        for line in BufReader::new(out).lines() {
            let Ok(line) = line else { return };
            let Some(parsed) = parse(&line) else { continue };
            // The stamp is taken here, when the line arrives, and not from the
            // producer's `t_ms`: that is milliseconds since the producer started,
            // which says nothing to somebody reading a clock.
            if !stream.push(generation, crate::objc::clock(), parsed) {
                return;
            }
        }
    });
}

/// stderr: the producer's statistics and, when something is wrong, its reason.
fn read_stderr(stream: Stream, generation: u64, err: ChildStderr) {
    std::thread::spawn(move || {
        for line in BufReader::new(err).lines() {
            let Ok(line) = line else { return };
            let line = line.trim().to_string();
            if line.is_empty() {
                continue;
            }
            stream.say(generation, &line);
        }
    });
}

/// The producer, in the order that matches how this program was started.
///
/// 1. `RUSTDIVE_CLI`, for a build tree or a producer built somewhere else. An
///    explicit path wins even when it is wrong: a typo must say so instead of
///    quietly running a different version.
/// 2. `rustdive-cli` next to this program: inside the bundle, so the window and
///    the stream in it are always the same build.
/// 3. the installed bundle, for a window started from `target/` during
///    development — the path the release notes give for the CLI.
/// 4. `rustdive` next to this program, which is the name cargo gives the same
///    binary. Last, because a stale `target/debug` copy without `live` would
///    otherwise win over the installed one.
pub fn candidates() -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Some(explicit) = std::env::var_os("RUSTDIVE_CLI") {
        out.push(PathBuf::from(explicit));
        return out;
    }
    let next_to = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.to_path_buf()));
    if let Some(dir) = &next_to {
        out.push(dir.join("rustdive-cli"));
    }
    if let Some(home) = std::env::var_os("HOME") {
        out.push(PathBuf::from(home).join("Applications/RustDive.app/Contents/MacOS/rustdive-cli"));
    }
    if let Some(dir) = &next_to {
        out.push(dir.join("rustdive"));
    }
    out
}

pub fn producer() -> Option<PathBuf> {
    candidates().into_iter().find(|p| p.is_file())
}

fn no_producer_note() -> String {
    let paths: Vec<String> = candidates()
        .iter()
        .map(|p| p.display().to_string())
        .collect();
    if paths.is_empty() {
        return "no producer: rustdive-cli was not found".to_string();
    }
    format!("no producer: looked at {}", paths.join(", "))
}

/// Ends a producer. `SIGTERM` and not `Child::kill` (that is `SIGKILL`), and not
/// through the `Child` handle, which lives in the supervisor thread: a signal is
/// the one instruction that cannot wait for a lock that thread may hold while
/// blocked in a read. The exit status is collected there.
fn terminate(pid: i32) {
    /// SIGTERM, from libSystem.
    const SIGTERM: i32 = 15;
    unsafe extern "C" {
        fn kill(pid: i32, sig: i32) -> i32;
    }
    // SAFETY: no memory is touched; a pid that is already gone is an error the
    // caller cannot act on — the process is not there, which is the goal.
    unsafe {
        kill(pid, SIGTERM);
    }
}

/// The app a `#rd-live:` fragment names.
///
/// The page writes the picker's value into the fragment because that is the
/// bridge this window already has (see `objc.rs::Fenster::adresse`); a pid and
/// nothing else, so anything else in the fragment is not a selection.
pub fn asked(url: &str) -> Option<i32> {
    let rest = url.split_once("#rd-live:")?.1;
    let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
    let pid = digits.parse::<i32>().ok()?;
    (pid > 0).then_some(pid)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A line the producer actually printed, captured while reading a 3000-node
    /// app on this machine.
    const REAL: &str = r#"{"added":["AXOutline"],"capture_ms":479.7,"changed":true,"nodes":3000,"removed":["AXOutline"],"t_ms":3726}"#;

    #[test]
    fn a_stream_line_becomes_a_change() {
        let parsed = parse(REAL).expect("the producer's own line must parse");
        assert_eq!(parsed.added, vec!["AXOutline".to_string()]);
        assert_eq!(parsed.removed, vec!["AXOutline".to_string()]);
        assert_eq!(parsed.nodes, 3000);
        assert!((parsed.capture_ms - 479.7).abs() < f64::EPSILON);
        assert_eq!(summary(&parsed), "+AXOutline -AXOutline");
    }

    #[test]
    fn what_is_not_a_change_is_dropped() {
        assert_eq!(parse(""), None);
        assert_eq!(parse("Live     pid 661 · up to 3.0 Hz"), None);
        // A frame with no change on either side, which the producer never prints
        // but a future one might.
        assert_eq!(parse(r#"{"changed":false,"added":[],"removed":[]}"#), None);
        // Half a line, as a pipe cut in the middle of a write would give.
        assert_eq!(parse(r#"{"added":["A"],"rem"#), None);
        // No lists at all: nothing a panel could draw.
        assert_eq!(parse(r#"{"t_ms":10,"nodes":4}"#), None);
    }

    #[test]
    fn a_missing_count_is_zero_and_not_a_parse_error() {
        let parsed = parse(r#"{"added":["Tooltip"],"removed":[]}"#).expect("added is enough");
        assert_eq!(parsed.nodes, 0);
        assert_eq!(parsed.capture_ms, 0.0);
        assert_eq!(summary(&parsed), "+Tooltip");
    }

    #[test]
    fn the_line_is_added_then_removed_and_one_row_high() {
        let parsed = Parsed {
            added: vec!["Tooltip".into(), "Badge".into()],
            removed: vec!["Spinner".into()],
            nodes: 12,
            capture_ms: 3.0,
            visual: false,
            scene: None,
        };
        assert_eq!(summary(&parsed), "+Tooltip +Badge -Spinner");
        // A label with a line break in it must not break the row.
        let parsed = Parsed {
            added: vec!["two\nlines".into()],
            removed: Vec::new(),
            nodes: 1,
            capture_ms: 1.0,
            visual: false,
            scene: None,
        };
        assert_eq!(summary(&parsed), "+two lines");
    }

    #[test]
    fn visual_changes_and_scene_sentences_parse_as_rows() {
        let visual = parse(
            r#"{"changed":true,"visual":true,"added":[],"removed":[],"capture_ms":88.0,"lines":[]}"#,
        )
        .expect("visual-only change is a row");
        assert!(visual.visual);
        assert_eq!(summary(&visual), "visual change");

        let scene = parse(
            r#"{"event":"scene","pid":7,"scene":"A blue circle and a red square.","scene_ms":674.9,"t":18223}"#,
        )
        .expect("scene event is a row");
        assert_eq!(
            scene.scene.as_deref(),
            Some("A blue circle and a red square.")
        );
        assert_eq!(summary(&scene), "scene: A blue circle and a red square.");
        assert_eq!(parse(r#"{"event":"scene","scene":"  "}"#), None);
    }

    #[test]
    fn the_ring_keeps_the_newest_and_drops_the_oldest() {
        let mut ring = Ring::default();
        for i in 0..CAP + 5 {
            ring.push(Change {
                at: format!("12:00:{i:02}"),
                text: format!("+#{i}"),
                added: vec![format!("#{i}")],
                removed: Vec::new(),
                nodes: 1,
                capture_ms: 1.0,
            });
        }
        assert_eq!(ring.len(), CAP);
        let newest = ring.items().next().expect("one entry");
        assert_eq!(newest.text, format!("+#{}", CAP + 4));
        let oldest = ring.items().last().expect("one entry");
        // The five oldest fell off the end.
        assert_eq!(oldest.text, "+#5");
        ring.clear();
        assert_eq!(ring.len(), 0);
    }

    #[test]
    fn a_quiet_app_leaves_the_ring_alone() {
        let mut ring = Ring::default();
        ring.push(Change {
            at: "12:00:00".into(),
            text: "+A".into(),
            added: vec!["A".into()],
            removed: Vec::new(),
            nodes: 1,
            capture_ms: 1.0,
        });
        assert_eq!(ring.len(), 1);
        // Parsing silence adds nothing: the producer prints on change only, so the
        // panel must not invent heartbeats.
        assert!(parse("").is_none());
        assert_eq!(ring.len(), 1);
    }

    #[test]
    fn a_live_fragment_names_one_pid() {
        assert_eq!(asked("file:///x/ui.html#rd-live:661"), Some(661));
        assert_eq!(asked("file:///x/ui.html"), None);
        assert_eq!(asked("file:///x/ui.html#rd-live:"), None);
        assert_eq!(asked("file:///x/ui.html#rd-live:0"), None);
        assert_eq!(asked("file:///x/ui.html#rd-live:-4"), None);
        assert_eq!(asked("file:///x/ui.html#rd-live:12abc"), Some(12));
        // The goal channel is not a selection.
        assert_eq!(
            asked("file:///x#rd-run:%7B%22pid%22%3A679%2C%22goal%22%3A%22a%22%7D"),
            None
        );
    }

    #[test]
    fn the_ring_state_reaches_the_page_as_json() {
        let stream = Stream::new();
        assert_eq!(stream.json(None)["state"], "off");
        stream.choose(661);
        assert_eq!(stream.json(Some("Activity Monitor"))["state"], "starting");
        assert!(!stream.choose(661), "same app, same stream");
        assert!(stream.choose(662), "another app, another stream");
        let json = stream.json(None);
        assert_eq!(json["pid"], 662);
        assert_eq!(json["app"], serde_json::Value::Null);
        assert_eq!(json["cap"], CAP);
        assert_eq!(json["entries"].as_array().map(Vec::len), Some(0));
        stream.shutdown();
        assert_eq!(stream.json(None)["state"], "off");
    }
}
