//! `rustdive serve` — the service behind the tool.
//!
//! The reason is measured and was the trigger for this module: a snapshot in the
//! same process costs 5.3 ms (p50), from a freshly started CLI 159.4 ms. The
//! difference is not the tree but the Mach connection to each app — around 34 ms
//! per app and process. A CLI pays that on every call, a service once.
//!
//! The same holds for path 2: the model call with 24 texts costs 291 ms, the
//! same call with a warm cache 0.1 ms.
//!
//! Hence: one Unix socket, one process, one `AppHandle` per PID, one held HTTP
//! connection, one cache in memory.
//!
//! Deliberately not built: concurrency. The service works through requests one
//! after another. An agent reacting to a screen on one machine gains nothing
//! from parallel access — but loses a lot from two simultaneous clicks whose
//! postconditions mix.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use rustdive_core::{Journal, Kind, Node, Platform, SceneSnapshot};
use rustdive_mac::ax::AppHandle;
use serde_json::{Value, json};

use crate::embed::{Embedder, Endpoint};
use crate::plan;

/// Version of the service protocol.
///
/// Bump it when an op disappears, is renamed or changes its type. An extra field
/// does NOT bump it — that is additive and bothers nobody.
///
/// Why this number exists: the error has happened twice. After rebuilding the
/// bundle the old service was still running, the new command line sent an op it
/// did not know, and the reply was "unknown operation" — a message that sounds
/// like a typo and is in truth a service from yesterday.
///
/// 2 is not a typo of 1: 0.0.3 made `--pid` a required field of `type` and added
/// the brake. A service that still answers like 1 ignores the pid and types into
/// the frontmost window while the client reports success — so the difference has
/// to be visible before the first keystroke, not after it.
pub const PROTO: u32 = 2;

/// One walk of one app, kept until it is too old or replaced.
///
/// `Arc`, because a caller only names it: handing out 990 nodes by value costs
/// more than the lookup the cache is meant to save.
struct Snapshot {
    /// The number a caller quotes back so that a later request can mean this
    /// tree. Handed out by `capture` and `resolve`.
    generation: u64,
    at: std::time::Instant,
    nodes: Arc<Vec<Node>>,
    /// Was the walk cut off or did an element die during it? It goes with the
    /// tree, not with the nodes: a snapshot sealed from an incomplete tree has to
    /// carry the same flag afterwards, otherwise half an interface is compared
    /// like a whole one.
    degraded: bool,
}

/// A snapshot as a caller receives it: the number, the tree, and how old it was.
struct Kept {
    generation: u64,
    nodes: Arc<Vec<Node>>,
    age_ms: f64,
    degraded: bool,
}

/// How old a tree may be to be named against, or pressed in, by the caller that
/// quoted it.
///
/// Half a second: long enough that a sentence and the goal it becomes share one
/// walk, short enough that a person who switched windows in between is not served
/// the old one. Bigger numbers are tempting and wrong — the failure they buy is a
/// target named from a screen that is gone.
///
/// One limit for both uses, and that is a decision, not laziness. A press used to
/// walk on its own and therefore always had a tree that was milliseconds old; now
/// it takes the tree the caller's generation names, which is exactly the tree the
/// caller named its target in. Two limits were tried first — 150 ms for pressing,
/// 500 ms for naming — and they fought: the resolve serves out of the same cache,
/// so a press after a warm resolve almost always found its generation *older* than
/// 150 ms and walked anyway. Measured on a 639-node Finder window: with the short
/// limit a press paid 860–939 ms instead of 450 ms, and the cache bought nothing.
///
/// What this costs is visible and bounded: the postcondition's baseline can be up
/// to this old, so a change somebody else made in the last half second could be
/// read as our effect. The press itself is safe regardless — `locate` proves the
/// element against the live app immediately before it acts — and `gen_age_ms` in
/// the reply says how old the baseline was. A caller that wants the strict
/// baseline presses without a generation and pays the walk.
const WARM_TTL: Duration = Duration::from_millis(500);

/// Everything the service answers. One place, so `hello` and the fallback in
/// the match cannot drift apart. Sorted, and a test keeps the sorting fixed.
pub const OPS: &[&str] = &[
    "apps", "capture", "hello", "listen", "ping", "plan", "press", "resolve", "speech", "stop",
    "stopped", "trust", "type",
];

/// Where the socket lives.
///
/// In `TMPDIR`, not in `/tmp`: on macOS that is a directory per user. A fixed
/// path in `/tmp` would be reachable from other accounts, and a socket that can
/// trigger clicks belongs to nobody else.
pub fn socket_path() -> PathBuf {
    // TMPDIR is a per-user directory under /var/folders on macOS. If it is
    // missing, `std::env::temp_dir()` is simply "/tmp" — and there every account
    // can read the socket and, in the window between bind and chmod, write to it
    // too. So in that case rather use our own cache directory, which we create
    // ourselves with 0700.
    if let Some(dir) = std::env::var_os("TMPDIR") {
        let dir = PathBuf::from(dir);
        if !dir.as_os_str().is_empty() {
            return dir.join("rustdive.sock");
        }
    }
    if let Some(home) = std::env::var_os("HOME") {
        let dir = PathBuf::from(home).join("Library/Caches/rustdive");
        let _ = std::fs::create_dir_all(&dir);
        let _ = std::fs::set_permissions(&dir, std::os::unix::fs::PermissionsExt::from_mode(0o700));
        return dir.join("rustdive.sock");
    }
    PathBuf::from("/tmp/rustdive.sock")
}

/// A held grip on an app, with proof of WHICH instance is meant.
///
/// The grip is the expensive part: 85 ms for a tree that the next press would
/// otherwise read again. Holding it is earned. Tying it to a pid is not — macOS
/// reuses numbers, and then the grip points into a foreign program, with our
/// permissions. The process start time turns it into an identity.
struct Griff {
    handle: AppHandle,
    start: (u64, u64),
    /// Counter of when this grip was last needed. Only for the upper bound
    /// below.
    used: u64,
}

/// How many foreign programs the service may hold at the same time.
///
/// Without a limit the map grows with every program that was ever asked and
/// gives nothing back: every grip holds one AX reference per node. Sixteen
/// covers any run a person has in one session (files, editor, browser, mail,
/// terminal) and is small enough that the map does not become a dumping ground.
const MAX_HANDLES: usize = 16;

// A limit of 0 would discard the grip on every call and pull back the 85 ms it
// saves; a very large one would be no limit. As a compile-time assertion, not a
// test: a test run that checks a constant checks yesterday's source.
const _: () = assert!(MAX_HANDLES >= 4 && MAX_HANDLES <= 64);

/// How many bought expansions the service keeps.
///
/// Each entry is a few hundred bytes of text, so size is not the concern; the
/// concern is a cache that no longer describes the session. Sixty-four covers far
/// more goals than a person says in one sitting, and past it the map is emptied
/// rather than grown: a wrong-but-plausible phrase list from an hour ago is worse
/// than a fresh question.
const MAX_EXPANSIONS: usize = 64;

/// How long a menu bar is trusted.
///
/// Two seconds, and the number behind it is measured: reading the bar of Finder
/// costs 28.5 ms for 144 items (see `docs/measurements/latency.md`), against a
/// whole menu press of about 330 ms. Short enough that a menu that appeared in
/// the meantime is not in here; long enough that two presses of the same bar share
/// the read.
const MENU_TTL: std::time::Duration = std::time::Duration::from_millis(2000);

/// The ceiling over the stages one press request owns: the action, the verdict,
/// a click, and the verdict that would judge the click.
///
/// 700 ms, and the two numbers behind it are measured on this machine (see
/// `docs/measurements/latency.md` §5): a green press that needs its click
/// fallback spends 475 to 490 ms of these stages on a 633-node Finder window, so
/// the ceiling has to sit clearly above that or it would turn a working fallback
/// into a red; a red press on a 634-node window spends 470 ms on the verdict
/// alone, and a second full read does not fit into 700 ms — which is exactly the
/// case that turned one press into two long waits (881 ms of press round trip).
///
/// What it can and cannot do: a tree read is one blocking accessibility walk, so
/// the ceiling can stop a read from *starting*, never cut one short. It therefore
/// bounds the wait, not the read — and when the estimate turns out too low, the
/// reply carries both numbers instead of a promise.
const PRESS_CEILING_MS: u64 = 700;

/// Does one more tree read fit under the ceiling?
///
/// `spent_ms` is what the stages so far cost, `estimate_ms` the cheapest tree
/// read the same window answered in this request. A ceiling of zero is not
/// "no ceiling" but "nothing left"; an estimate of zero means nothing has been
/// measured, and then nothing is cut — a cut on a guess would turn a working
/// fallback into a red.
fn fits(spent_ms: f64, estimate_ms: f64, ceiling_ms: u64) -> bool {
    spent_ms + estimate_ms <= ceiling_ms as f64
}

/// Where the fallback click may land, given what the probe saw one round trip
/// before it.
///
/// `Same` — the rectangle the tree knew is still the rectangle that is there.
/// `Moved` — the element is the same, the coordinates are not: the rectangle the
/// element reports *now* is used, never the old one. `Changed`, no answer, or an
/// element that reports no frame — no click at all, with the reason. A click on a
/// rectangle that describes nothing lands on whatever is at those coordinates, and
/// what is at those coordinates after a re-flow is somebody else's button.
///
/// The point is in logical points (`AXPosition`/`AXSize` are pixels), because a
/// click takes points.
fn aim_point(
    drift: Option<rustdive_mac::ax::Drift>,
    known: rustdive_core::Rect,
    live: Option<rustdive_core::Rect>,
    scale: f64,
) -> Result<(f64, f64), &'static str> {
    let rect = match drift {
        Some(rustdive_mac::ax::Drift::Same) => known,
        Some(rustdive_mac::ax::Drift::Moved) => {
            live.ok_or("the element moved but reports no frame — nothing clicked")?
        }
        Some(rustdive_mac::ax::Drift::Changed) => {
            return Err("the element changed while the verdict ran — nothing clicked");
        }
        None => return Err("the element no longer answers — nothing clicked"),
    };
    if rect.area() <= 0.0 {
        return Err("the element reports an empty rectangle — nothing clicked");
    }
    let f = scale.max(0.1);
    Ok(((rect.x + rect.w / 2.0) / f, (rect.y + rect.h / 2.0) / f))
}

/// What the next tree read is likely to cost: the cheapest read this window has
/// already answered in this request.
///
/// The cheapest and not the last, because a tree can shrink under the press — the
/// tab overview, the icon view — and an estimate that took the largest would cut
/// a fallback that would have cost 40 ms. `walk_ms` is the walk that produced the
/// pressed tree, and only counts when it really was a walk: a tree reused from the
/// caller's generation says nothing about what a read costs.
fn read_estimate(walk_ms: Option<f64>, verdict_read_ms: f64) -> f64 {
    let verdict = verdict_read_ms.max(0.0);
    match walk_ms {
        Some(ms) if ms > 0.0 => ms.min(verdict),
        _ => verdict,
    }
}

/// An expansion the service bought once and can hand out again.
///
/// Named rather than a tuple in a map: three anonymous `Option`s in a row are
/// read in the wrong order exactly once, and that once costs a wrong press.
#[derive(Clone)]
struct Bought {
    phrases: Vec<String>,
    label: Option<String>,
    note: Option<String>,
}

/// The state of the service.
struct State {
    handles: HashMap<i32, Griff>,
    /// Counts requests so that "last needed" is measurable without a clock.
    tick: u64,
    embedder: Option<Embedder>,
    scale: rustdive_core::Scale,
    captures: u64,
    /// What the service did, as a verifiable chain.
    journal: Journal,
    journal_path: PathBuf,
    /// "ok" or "rotated" when a broken chain was set aside at startup.
    journal_state: String,
    /// The last tree per app, under the number a caller quotes back.
    ///
    /// Both uses — naming a target and pressing it — share one limit and therefore
    /// one entry: the tree a goal was named in is the tree the press stands on.
    /// Nothing here is believed on its own: a press proves the element
    /// against the live app immediately before it acts, so a wrong cache costs a
    /// walk and never a verdict. That proof is the reason this cache may carry a
    /// tree from a request that has already answered.
    ///
    /// The alternative — a timer that re-walks every app at 3 Hz — costs a third
    /// of a core and buys nothing: 107 ms per walk is spent whether or not
    /// anybody asks a question.
    snapshots: HashMap<i32, Snapshot>,
    /// The number the next walk is filed under.
    ///
    /// Starts at 1, and goes up for the life of the service: `0` must never be a
    /// generation, so that a request without one is a request without a tree
    /// instead of a request for the first one.
    next_gen: u64,
    /// Expansions already bought, by app and goal.
    ///
    /// A model roundtrip is 417–638 ms against 350–700 µs of ranking, and it is
    /// asked the same question for the same goal every time. Asking twice is not
    /// caution, it is the single largest avoidable cost in naming a target.
    ///
    /// Keyed by app as well as goal: the phrases are matched against that app's
    /// vocabulary, so "open settings" learning Finder's "New Folder" must not
    /// follow it into another app. Only real answers are kept — a failed call is not an
    /// answer, and caching it would turn one bad second into ten bad minutes.
    expand: HashMap<(i32, String), Bought>,
    /// The menu bar per app, kept for a moment.
    ///
    /// A menu press used to pay three walks: the window tree, the menu bar, and
    /// the postcondition. The menu bar changes when a menu is opened, but not
    /// between naming a menu item and pressing it, and the press validates the
    /// element itself before it acts. Two seconds is short enough that a menu
    /// that appeared in the meantime is not in here.
    ///
    /// Kept on a measurement and not on the hope: a menu press that has to read
    /// the bar pays 28.5 ms for it, and that is the whole reason this entry
    /// exists. A press that finds the bar here pays nothing for it — and the
    /// element is still proved against the live app before anything is pressed, so
    /// a stale bar can cost a refusal, never a wrong press.
    menus: HashMap<i32, (std::time::Instant, Vec<Node>)>,
    /// Result of the path 2 warm-up. Empty means: it is still running.
    ///
    /// A state of its own and not an `Option<Embedder>`, because the three cases
    /// have to be kept apart: warm, skipped (remote endpoint) and failed (no
    /// model, no connection). Whoever throws them together looks in the wrong
    /// place at the next cold ranking.
    warm_state: String,
    /// The abort a human can reach. Built and tested in `rustdive-core` long
    /// before it was connected to anything; this is the connection.
    kill: rustdive_core::KillSwitch,
}

/// Where the brake leaves its mark.
///
/// The latch lives in the service, and the service can be restarted by a crash,
/// by launchd, by the next command. A brake that forgets is none. So the state
/// is a file beside the journal: still set after a restart, and readable by the
/// direct paths that run without a service at all.
pub fn brake_path() -> PathBuf {
    let dir = journal_path()
        .parent()
        .map(|d| d.to_path_buf())
        .unwrap_or_else(|| std::env::temp_dir().join("rustdive"));
    // 0700: the brake is a decision, not a log file. In a directory other accounts
    // can write to they could remove it — or plant one and lock the owner out.
    if std::fs::create_dir_all(&dir).is_ok() {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700));
    }
    dir.join("stopped")
}

/// Is the brake set at this path?
///
/// The answer has to fail closed: an unreadable marker is a brake, not the absence
/// of one. `exists()` did the opposite — a permission error on the directory read
/// as "free to press" — and it also counted a directory of that name as a stop.
pub fn brake_marker_set_at(path: &std::path::Path) -> bool {
    match std::fs::symlink_metadata(path) {
        Ok(meta) => !meta.is_dir(),
        Err(e) => e.kind() != std::io::ErrorKind::NotFound,
    }
}

pub fn set_brake_marker(path: &std::path::Path) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    // A symlink here would make `stop` truncate whatever it points at. The brake is
    // written by its owner and read by its owner; a link is never part of that.
    if let Ok(meta) = std::fs::symlink_metadata(path)
        && meta.file_type().is_symlink()
    {
        return Err(std::io::Error::other(
            "the brake file is a symlink, refusing to write through it",
        ));
    }
    std::fs::write(path, b"stopped\n")
}

/// Removes the marker. `Ok(true)` means it was there, `Ok(false)` means there was
/// nothing to release, `Err` means it was there and could not be removed — the one
/// answer that must never be reported as a release.
pub fn clear_brake_marker(path: &std::path::Path) -> std::io::Result<bool> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

/// Where the next action will land, written for the overlay to draw.
///
/// A file and not a message: the overlay is a separate program and must be able
/// to draw the ring without having been asked. The timestamp makes a stale file
/// harmless — anything older than a few seconds is ignored there.
pub fn publish_target(node: &rustdive_core::Node, scale: f64) {
    let body = target_json(
        TARGET_RING,
        &node.label,
        node.role_short(),
        node.bounds,
        scale,
        0.0,
    );
    let _ = std::fs::write(target_path(), body.to_string());
}

/// Publishes a highlight for a person to look at, and nothing else.
///
/// A mark is a pointer, not an action: it presses nothing, passes no gate and
/// writes no `Kind::Act` entry. The reason to have one at all is that the
/// interesting moment of a chain is often *before* the press — "here is the field
/// I am about to fill" is worth seeing even when the overlay draws no ring.
///
/// `hold` is how long the highlight stays visible; the overlay fades it out
/// afterwards. A mark with no hold would either be gone before a person looked or
/// stay until the next action repainted it, and both are worse than a duration
/// somebody chose.
pub fn publish_mark(label: &str, rect: rustdive_core::Rect, scale: f64, hold: f64) {
    let body = target_json(TARGET_MARK, label, "", rect, scale, hold.max(0.0));
    let _ = std::fs::write(target_path(), body.to_string());
}

/// `rustdive mark --pid P --label "…" [--seconds S]` — a highlight, no press.
///
/// What gets marked is the element that has the focus, because that is where the
/// next keystroke goes and the highlight then answers the question a person
/// actually has. An app that reports no focused element gets its largest frame
/// marked instead — the window's content area. Less precise and still honest;
/// the alternative, marking nothing, would make the command fail exactly on the
/// windows where a person most wants a pointer.
///
/// Deliberately not here: a gate, a journal entry, a confirmation. A mark changes
/// nothing on the screen of the app; it is drawn by an overlay that lets every
/// click through. So a set brake does not block it either — pointing at something
/// is not pressing it — and no `Kind::Act` entry is written, because nothing
/// happened.
pub fn mark(pid: i32, label: &str, seconds: f64) -> bool {
    let label = label.trim();
    if label.is_empty() {
        eprintln!("A mark needs a label: the highlight says nothing without one.");
        return false;
    }
    // The same display the ring uses, so that both are drawn on the same grid. A
    // display that cannot be read falls back to 1:1 and the overlay draws the
    // rectangle in pixels — wrong by the scale factor, right in relation to the
    // screen it is on.
    let display = rustdive_mac::display_info();
    let scale = display.map(|d| d.scale).unwrap_or_default();
    let handle = match rustdive_mac::ax::AppHandle::attach(pid, scale) {
        Ok(h) => h,
        Err(e) => {
            eprintln!("Connection to app {pid} failed: {e}");
            return false;
        }
    };
    let tree = match handle.capture() {
        Ok(t) => t,
        Err(e) => {
            eprintln!("The window of {pid} could not be read: {e}");
            return false;
        }
    };
    // Focus first, largest frame second. Both only among nodes that have a frame:
    // a menu item stands in no window, and a zero rectangle would draw a mark of
    // nothing.
    let focused = tree
        .nodes
        .iter()
        .find(|n| n.focused && n.bounds.w > 0.0 && n.bounds.h > 0.0);
    let rect = match focused {
        Some(n) => n.bounds,
        None => match tree
            .nodes
            .iter()
            .filter(|n| n.bounds.w > 0.0 && n.bounds.h > 0.0)
            .max_by(|a, b| a.bounds.area().total_cmp(&b.bounds.area()))
        {
            Some(n) => n.bounds,
            None => {
                eprintln!("Nothing with a frame to mark in {pid}.");
                return false;
            }
        },
    };
    let hold = if seconds.is_finite() {
        seconds.clamp(0.2, 60.0)
    } else {
        MARK_HOLD
    };
    let where_ = if focused.is_some() { "focus" } else { "window" };
    publish_mark(label, rect, scale.factor, hold);
    println!(
        "Marked   {label:?} on {where_} · {:.0},{:.0} {:.0}x{:.0} px · shown for {hold:.1} s",
        rect.x, rect.y, rect.w, rect.h
    );
    println!("Nothing pressed. A mark is a pointer for a person; the overlay fades it out.");
    true
}

/// How long a mark stays visible unless the caller says otherwise, in seconds.
///
/// Three seconds is the same order as the overlay's own staleness rule for a ring,
/// and it is chosen for the person: long enough to look up from what they were
/// doing and find the highlight, short enough that it is gone before it becomes
/// furniture. It is a default, not a limit — `--seconds` overrides it.
pub const MARK_HOLD: f64 = 3.0;

/// What the overlay draws: a ring around the target of the next press.
pub const TARGET_RING: &str = "ring";

/// What the overlay draws for a mark: a filled highlight with the label under it.
pub const TARGET_MARK: &str = "mark";

fn target_path() -> PathBuf {
    brake_path().with_file_name("target.json")
}

/// The body of `target.json`, in one place because two publishers write it.
///
/// `kind` and `hold` are additions, and the file has to stay readable by an
/// overlay from before them: such a reader takes `x`, `y`, `w`, `h` and `at` and
/// draws a ring — the right rectangle in the right place, only not the new style.
/// Nothing that was there changed meaning, which is why this needed no version
/// number: an old reader is not wrong, it is uninformed.
///
/// The rectangle is divided by the display scale because the tree counts in
/// pixels and the overlay in points; a scale of zero (a display that could not be
/// read) is replaced by one, so that the file carries a rectangle instead of an
/// infinity the overlay would refuse to draw.
fn target_json(
    kind: &str,
    label: &str,
    role: &str,
    rect: rustdive_core::Rect,
    scale: f64,
    hold: f64,
) -> Value {
    let s = if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    };
    json!({
        "kind": kind,
        "label": label,
        "role": role,
        "x": rect.x / s,
        "y": rect.y / s,
        "w": rect.w / s,
        "h": rect.h / s,
        "hold": hold,
        "at": now_s(),
    })
}

/// Is an action blocked right now — the latch on disk, or an interrupt nobody has
/// consumed yet?
///
/// The name keeps saying brake because every caller asks the same question with
/// it: "may this action run?". For that question a fresh one-shot and a latched
/// stop are the same answer, and the press path (which belongs to no single
/// command) therefore needs no second condition.
///
/// They are still not the same state, and nothing here may make them one: the
/// latch has a reason and survives a restart, the interrupt has an age, is used up
/// by whoever stops first, and is gone after
/// [`rustdive_core::kill::BARGE_IN_WINDOW`]. See `stop_once` for the command and
/// `take_barge_in` for consumption.
pub fn brake_is_set() -> bool {
    brake_marker_set_at(&brake_path()) || barge_in_pending()
}

/// Where a one-shot interrupt waits: beside the brake, because it is one.
///
/// A file and not a field of the service, because the chain that has to see it
/// does not have to be the same process, and often is not: `rustdive task` runs on
/// its own, and the menu bar interrupts from outside. The file is also what makes
/// "one-shot" checkable — the first reader removes it.
pub fn barge_in_path() -> PathBuf {
    brake_path().with_file_name("interrupt")
}

/// Is a one-shot pending that nobody has consumed yet?
pub fn barge_in_pending() -> bool {
    rustdive_core::kill::barge_in_pending_at(&barge_in_path(), now_s())
}

/// Consumes the one-shot and says how long it waited: `Some(ms)` for exactly one
/// caller, `None` for every other — and `None` for one that is too old to be meant
/// for anything.
///
/// The age is part of the answer and not a second function: it is the measurement a
/// chain reports when it stops ("the interrupt was 3.1 ms old"), and it is the only
/// place where the moment in the file is compared with a fresh `now_s`, so the two
/// clocks are read once and in one base.
pub fn take_barge_in_age_ms() -> Option<f64> {
    let now = now_s();
    let at = rustdive_core::kill::take_barge_in_at(&barge_in_path(), now)?;
    Some((now - at).max(0.0) * 1000.0)
}

/// `rustdive stop --once`: end the step in flight, release no latch, block
/// nothing afterwards.
///
/// Written as a marker rather than sent to the service, deliberately. A service
/// from before this command answers a `stop` request by latching the brake, and a
/// "one-shot" that latches is precisely the failure this command exists to avoid
/// — so the file is the way in: every running chain looks at it, with or without
/// a service, and the service's own press path sees it through `brake_is_set`.
///
/// The moment is written by the same call, because the age in that file decides
/// whether the interrupt still means anything.
pub fn stop_once() -> Result<(), String> {
    rustdive_core::kill::set_barge_in_at(&barge_in_path(), now_s()).map_err(|e| e.to_string())
}

/// Seconds since the epoch, the time base `KillSwitch` expects.
fn now_s() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

/// Where the journal lives.
///
/// Application Support, not Logs: this is not a log to throw away but the proof
/// of what happened on the desktop.
pub fn journal_path() -> PathBuf {
    if let Some(home) = std::env::var_os("HOME") {
        let dir = PathBuf::from(home).join("Library/Application Support/rustdive");
        let _ = std::fs::create_dir_all(&dir);
        return dir.join("journal.jsonl");
    }
    std::env::temp_dir().join("rustdive-journal.jsonl")
}

/// Appends an entry to the chain in the file — under the writer lock, and from
/// what the file says.
///
/// `state.journal` is a cache of the file's head and never the authority: this
/// service may have been running for days, and a command may have appended in
/// between. Both used to number their own chain, and the file ended up holding
/// two — entry 164 carrying sequence number 116, measured. So the append reads the
/// chain under the lock (`rustdive_core::journal`) and this copy adopts the result.
///
/// Deliberately append only, never rewrite: a file that is completely replaced
/// on every step is half written exactly when the power goes out — and half an
/// entry is a broken proof.
fn record(state: &mut State, kind: Kind, payload: String) -> Result<(), String> {
    state.journal = rustdive_core::journal::append_to(&state.journal_path, kind, payload)?;
    Ok(())
}

impl State {
    /// The tree a caller quoted, when it is still young enough to be that tree.
    ///
    /// `None` — not a walk — is the answer when the generation is unknown, older
    /// than `ttl`, or belongs to another app. The caller then reads the tree and
    /// gets a new number; guessing here would be the cache pretending to know.
    fn named(&self, pid: i32, generation: u64, ttl: Duration) -> Option<Kept> {
        let snapshot = self.snapshots.get(&pid)?;
        if snapshot.generation != generation {
            return None;
        }
        let age = snapshot.at.elapsed();
        if age > ttl {
            return None;
        }
        Some(Kept {
            generation: snapshot.generation,
            nodes: Arc::clone(&snapshot.nodes),
            age_ms: age.as_secs_f64() * 1000.0,
            degraded: snapshot.degraded,
        })
    }

    /// The newest tree of an app, when it is young enough to be used at all.
    fn current(&self, pid: i32, ttl: Duration) -> Option<Kept> {
        let snapshot = self.snapshots.get(&pid)?;
        let age = snapshot.at.elapsed();
        if age > ttl {
            return None;
        }
        Some(Kept {
            generation: snapshot.generation,
            nodes: Arc::clone(&snapshot.nodes),
            age_ms: age.as_secs_f64() * 1000.0,
            degraded: snapshot.degraded,
        })
    }

    /// Reads the tree of an app and files it under a new generation.
    ///
    /// The number is minted even when the tree is thrown away by every caller:
    /// a generation identifies a *walk*, and two walks of the same app that
    /// looked identical are still two walks. Reusing a number would let a press
    /// believe a tree it never saw.
    fn walk(&mut self, pid: i32) -> Result<(u64, rustdive_mac::ax::AxTree), String> {
        let tree = self.handle(pid)?.capture().map_err(|e| e.to_string())?;
        self.captures += 1;
        self.next_gen += 1;
        let generation = self.next_gen;
        self.snapshots.insert(
            pid,
            Snapshot {
                generation,
                at: std::time::Instant::now(),
                nodes: Arc::new(tree.nodes.clone()),
                degraded: tree.degraded || tree.truncated,
            },
        );
        Ok((generation, tree))
    }

    /// The menu bar of an app, from the cache when it is young enough.
    fn menus(&mut self, pid: i32) -> Result<Vec<Node>, String> {
        if let Some((at, nodes)) = self.menus.get(&pid)
            && at.elapsed() < MENU_TTL
        {
            return Ok(nodes.clone());
        }
        let nodes = self
            .handle(pid)
            .and_then(|h| h.menu_nodes().map_err(|e| e.to_string()))?;
        self.menus
            .insert(pid, (std::time::Instant::now(), nodes.clone()));
        Ok(nodes)
    }
    fn handle(&mut self, pid: i32) -> Result<&AppHandle, String> {
        self.tick += 1;
        let tick = self.tick;

        // A grip on a reused pid is worse than no grip: it points at a foreign
        // program and carries our permission.
        let veraltet = self
            .handles
            .get(&pid)
            .is_some_and(|g| !rustdive_mac::proc::is_same_instance(pid, g.start));
        if veraltet {
            self.handles.remove(&pid);
        }

        if !self.handles.contains_key(&pid) {
            // First the instance, then the grip. Whoever takes the grip first and
            // the start time afterwards holds the wrong thing in the error case.
            let start = rustdive_mac::proc::start_time(pid)
                .ok_or_else(|| format!("process {pid} is not running"))?;
            let handle = AppHandle::attach(pid, self.scale).map_err(|e| e.to_string())?;
            self.handles.insert(
                pid,
                Griff {
                    handle,
                    start,
                    used: tick,
                },
            );
            self.evict();
        }

        let g = self.handles.get_mut(&pid).expect("just inserted");
        g.used = tick;
        Ok(&g.handle)
    }

    /// Drop dead grips, keep the upper bound.
    fn evict(&mut self) {
        self.handles
            .retain(|pid, g| rustdive_mac::proc::is_same_instance(*pid, g.start));
        while self.handles.len() > MAX_HANDLES {
            let Some((&alt, _)) = self.handles.iter().min_by_key(|(_, g)| g.used) else {
                break;
            };
            self.handles.remove(&alt);
        }
    }

    fn embedder(&mut self) -> Result<&mut Embedder, String> {
        if self.embedder.is_none() {
            let ep = Endpoint::from_env();
            self.embedder = Some(Embedder::connect(ep).map_err(|e| e.to_string())?);
        }
        Ok(self.embedder.as_mut().expect("just set"))
    }
}

/// Starts the service and does not return while it runs.
pub fn serve() -> bool {
    let path = socket_path();

    // A leftover socket from a crashed service looks like a running one. Hence:
    // connect first. If that works, one is already running and we start no
    // second.
    if UnixStream::connect(&path).is_ok() {
        eprintln!("a service is already running on {}", path.display());
        return false;
    }
    let _ = std::fs::remove_file(&path);

    let listener = match UnixListener::bind(&path) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("socket {} cannot be created: {e}", path.display());
            return false;
        }
    };

    // Only the own user may trigger clicks. If that fails, the service is not
    // started: a socket that accepts requests to press and whose permissions
    // nobody noticed is worse than a service that is not running.
    if let Err(e) =
        std::fs::set_permissions(&path, std::os::unix::fs::PermissionsExt::from_mode(0o600))
    {
        eprintln!("permissions on {} cannot be set: {e}", path.display());
        eprintln!("The service does not start, because otherwise anyone could use the socket.");
        let _ = std::fs::remove_file(&path);
        return false;
    }

    let display = rustdive_mac::display_info();
    let scale = display.map(|d| d.scale).unwrap_or_default();

    println!("rustdive {} is running", env!("CARGO_PKG_VERSION"));
    println!("Socket   {}", path.display());
    println!("Stop     Ctrl-C or: rm {}", path.display());
    println!();

    // The chain must not break silently.
    //
    // Before: if the file was broken it was loaded together with the broken
    // entries, `append` then refused every entry, `record` swallowed the error —
    // and the service kept acting without a single proof. If the file was not
    // readable at all, it started again at seq 0 and appended to the old file,
    // which broke it for good. A proof that simply stops on a fault is none.
    //
    // Under the writer lock, like every other access to this file: a rotation that
    // ran beside an append would move the file out from under it, and the append
    // would land in the chain that was just set aside as evidence. The lock is
    // taken here and released when this block ends.
    let journal_path = journal_path();
    let mut journal = Journal::new();
    let mut journal_state = "ok".to_string();
    let loaded =
        rustdive_core::journal::Locked::open(&journal_path, rustdive_core::journal::LOCK_WAIT);

    match loaded {
        Ok(mut locked) => match locked.read() {
            Ok(j) if j.verify().is_ok() => journal = j,
            other => {
                // Do not reuse it, set it aside. An old chain survives as proof,
                // a new one starts clean.
                let aside = journal_path.with_extension(format!(
                    "broken-{}",
                    std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map(|d| d.as_secs())
                        .unwrap_or(0)
                ));
                let _ = std::fs::rename(&journal_path, &aside);
                let reason = match other {
                    Ok(j) => match j.verify() {
                        Err(b) => b.to_string(),
                        Ok(()) => "unknown".into(),
                    },
                    Err(e) => e,
                };
                eprintln!("WARNING  The journal was not in order: {reason}");
                eprintln!("         Set aside as {}", aside.display());
                eprintln!("         A new chain starts empty. The old one stays readable.");
                journal_state = "rotated".to_string();
            }
        },
        Err(e) => {
            // The service cannot stop acting — it holds the connections, the
            // permissions and the socket — but it must not pretend either. Every
            // append will be refused with this reason until the file is writable
            // again, and the first one that gets through adopts whatever chain is
            // in the file by then.
            eprintln!("WARNING  The journal cannot be opened: {e}");
            eprintln!("         Nothing will be recorded until that is fixed,");
            eprintln!("         and every action is refused an entry.");
            journal_state = "unavailable".to_string();
        }
    }
    // The guard was dropped with the match, before the service takes requests:
    // this is the writer's lock, not the service's.

    let state = Arc::new(Mutex::new(State {
        handles: HashMap::new(),
        tick: 0,
        embedder: None,
        scale,
        captures: 0,
        journal,
        journal_path,
        journal_state,
        snapshots: HashMap::new(),
        next_gen: 0,
        menus: HashMap::new(),
        expand: HashMap::new(),
        warm_state: String::new(),
        kill: rustdive_core::KillSwitch::new(),
    }));

    // Warm path 2, but not on the start path.
    //
    // The service runs anyway, so it is the right place for it. It just must not
    // wait for it: the cold call costs a measured 618.6 ms more than the warm
    // successor, and a service that accepts no connection for half a second is
    // the same to the caller as no service.
    {
        let shared = Arc::clone(&state);
        std::thread::spawn(move || warm_embedder(shared));
    }

    // One connection per thread, the state behind a mutex.
    //
    // Before, the service accepted connections one after another and read up to
    // the end of the line with a 120 s timeout. A client that connects and sends
    // nothing thereby stalled the whole service for two minutes — `rustdive
    // status` would have reported "no answer" although nothing was broken. The
    // work itself stays serialized: two simultaneous clicks whose postconditions
    // mix would be worse than waiting.
    for conn in listener.incoming() {
        match conn {
            Ok(stream) => {
                let shared = Arc::clone(&state);
                std::thread::spawn(move || {
                    if let Err(e) = handle_connection(stream, shared) {
                        eprintln!("request failed: {e}");
                    }
                });
            }
            Err(e) => eprintln!("connection not accepted: {e}"),
        }
    }

    let _ = std::fs::remove_file(&path);
    true
}

/// Warms path 2 in the background and makes the outcome visible.
///
/// Three rules, all three from the acceptance run:
///
/// - do not block: own thread, the service keeps accepting.
/// - no network: only an endpoint on this machine is warmed.
/// - no silent failure: the outcome shows in `status`, an error additionally on
///   stderr. The service keeps running without a warmed path 2 — but nobody has
///   to guess why the first goal costs 800 ms.
///
/// What the warm-up cannot do: Ollama unloads the model again after its own
/// deadline. This covers the start of the service, not an hour of idling.
/// Whoever wants to close that has to set a deadline and thereby hold memory —
/// a decision that is not made here.
fn warm_embedder(state: Arc<Mutex<State>>) {
    let endpoint = Endpoint::from_env();

    let outcome = if !endpoint.is_local() {
        format!("skipped: {} is not on this machine", endpoint.label())
    } else {
        let started = std::time::Instant::now();
        let ms = |t: &std::time::Instant| t.elapsed().as_secs_f64() * 1000.0;
        match Embedder::connect(endpoint) {
            Ok(mut embedder) => match embedder.warm() {
                Ok(dim) => format!("warm · {dim} dimensions · {:.0} ms", ms(&started)),
                Err(e) => format!("failed: {e}"),
            },
            Err(e) => format!("failed: {e}"),
        }
    };

    if outcome.starts_with("failed") {
        eprintln!("WARNING  Path 2 not warmed: {outcome}");
        eprintln!("         The first goal will be ranked cold. The service runs.");
    }

    if let Ok(mut s) = state.lock() {
        s.warm_state = outcome;
    }
}

fn handle_connection(stream: UnixStream, state: Arc<Mutex<State>>) -> Result<(), String> {
    stream
        .set_read_timeout(Some(Duration::from_secs(120)))
        .map_err(|e| e.to_string())?;

    let mut writer = stream.try_clone().map_err(|e| e.to_string())?;
    let reader = BufReader::new(stream);

    for line in reader.lines() {
        let line = line.map_err(|e| e.to_string())?;
        if line.trim().is_empty() {
            continue;
        }

        // A stream is not one answer. `listen` writes one line per partial
        // result and needs the writer while it runs, so it is handled here and
        // not in `dispatch`, which is built for one answer per question.
        if let Ok(req) = serde_json::from_str::<Value>(&line)
            && req.get("op").and_then(|v| v.as_str()) == Some("listen")
        {
            // No lock. `stream_listen` needs no state, and holding the one lock
            // the whole service shares for the length of a recording — up to two
            // minutes — would block every other request, `stop` included. The
            // brake must never be the thing that waits.
            if let Err(e) = stream_listen(&req, &mut writer) {
                let mut text = json!({"ok": false, "final": true, "error": e}).to_string();
                text.push('\n');
                let _ = writer.write_all(text.as_bytes());
                let _ = writer.flush();
            }
            continue;
        }

        let reply = match serde_json::from_str::<Value>(&line) {
            Ok(req) => {
                // A panic in one request must not take the service with it:
                // otherwise cache, AppHandles and socket are gone, and the socket
                // stays behind as a corpse, because the cleanup at the end of
                // `serve()` no longer runs during unwinding.
                let mut guard = match state.lock() {
                    Ok(g) => g,
                    Err(poisoned) => poisoned.into_inner(),
                };
                match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    dispatch(&req, &mut guard)
                })) {
                    Ok(v) => v,
                    Err(_) => json!({
                        "ok": false,
                        "error": "internal error in this request — the service keeps running",
                    }),
                }
            }
            Err(e) => json!({"ok": false, "error": format!("not JSON: {e}")}),
        };

        let mut text = reply.to_string();
        text.push('\n');
        writer
            .write_all(text.as_bytes())
            .map_err(|e| format!("reply not writable: {e}"))?;
        writer.flush().map_err(|e| e.to_string())?;
    }

    Ok(())
}

/// Risk of a node in the context of its tree.
fn fastdive_risk(nodes: &[rustdive_core::Node], n: &rustdive_core::Node) -> &'static str {
    let context = rustdive_core::tree_context(nodes);
    rustdive_core::classify(&rustdive_core::risk_input(n, context)).tag()
}

/// The surrounding app bundle, if there is one.
///
/// The distinction is not cosmetic. A process inside a bundle has an identity
/// the system knows: it shows up in System Settings, it can hold permissions,
/// and the usage descriptions from its Info.plist apply. A loose program has
/// none of that — it inherits whatever the terminal has and loses it as soon as
/// it is started differently.
pub fn bundle_root(exe: &std::path::Path) -> Option<std::path::PathBuf> {
    exe.ancestors()
        .find(|a| a.extension().and_then(|e| e.to_str()) == Some("app"))
        .map(|a| a.to_path_buf())
}

/// The locale to speak, and where it came from.
///
/// Order: `RUSTDIVE_LOCALE`, then the system default, then "en-US". German is
/// not a fallback: a tool meant to be used anywhere speaks the language of the
/// machine it runs on, and a hard "de-DE" turns a French dictation into a
/// silently wrong transcript.
pub fn locale_choice() -> (String, &'static str) {
    if let Some(l) = std::env::var("RUSTDIVE_LOCALE")
        .ok()
        .and_then(|v| normalize_locale(&v))
    {
        return (l, "RUSTDIVE_LOCALE");
    }
    if let Some(l) = system_locale() {
        return (l, "system");
    }
    ("en-US".to_string(), "fallback")
}

/// The system default as a locale, or `None` if it cannot be read.
///
/// `AppleLocale` first, because it carries the region; `AppleLanguages` is the
/// fallback for machines where only the list is set. Both are the same source
/// the system itself uses, and neither needs a crate of its own.
fn system_locale() -> Option<String> {
    if let Some(l) = read_default("AppleLocale").and_then(|v| normalize_locale(&v)) {
        return Some(l);
    }
    read_default("AppleLanguages")
        .and_then(|raw| first_quoted(&raw))
        .and_then(|v| normalize_locale(&v))
}

/// One global default via `defaults read -g`, trimmed. `None` if the key is
/// missing — a machine without the key is not an error, just a fallback.
fn read_default(key: &str) -> Option<String> {
    let out = std::process::Command::new("defaults")
        .args(["read", "-g", key])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// The first quoted string of `defaults read -g AppleLanguages`, which prints a
/// list like `("de-DE", "en-US")`.
fn first_quoted(raw: &str) -> Option<String> {
    let start = raw.find('"')? + 1;
    let rest = &raw[start..];
    let end = rest.find('"')?;
    Some(rest[..end].to_string())
}

/// `de_DE` becomes `de-DE`; anything that is not a locale becomes `None`.
///
/// The check lives here so that a bad `--locale` falls back to the system
/// instead of being handed to the helper, where it would fail without a word.
fn normalize_locale(raw: &str) -> Option<String> {
    let cut = raw.split(['@', '.']).next().unwrap_or("").trim();
    let cut = cut.trim_matches(|c: char| c == '"' || c == ',' || c == ';' || c == '\'');
    if cut.is_empty() {
        return None;
    }
    let s = cut.replace('_', "-");
    if has_locale_shape(&s) { Some(s) } else { None }
}

/// `xx` or `xx-YY`, nothing else.
fn has_locale_shape(s: &str) -> bool {
    let mut parts = s.split('-');
    let lang = parts.next().unwrap_or("");
    if lang.len() < 2 || lang.len() > 3 || !lang.chars().all(|c| c.is_ascii_alphabetic()) {
        return false;
    }
    match parts.next() {
        None => true,
        Some(region) => {
            region.len() == 2
                && region.chars().all(|c| c.is_ascii_alphanumeric())
                && parts.next().is_none()
        }
    }
}

/// The pid a request names, or nothing.
///
/// Not `as i32`: a value above `i32::MAX` truncates to some other, real process,
/// and the frontmost check would then pass for the wrong app.
fn req_pid(req: &Value) -> Option<i32> {
    req.get("pid")
        .and_then(Value::as_i64)
        .and_then(|v| i32::try_from(v).ok())
        .filter(|v| *v > 0)
}

fn dispatch(req: &Value, state: &mut State) -> Value {
    let op = req.get("op").and_then(|v| v.as_str()).unwrap_or("");

    match op {
        "hello" => {
            // The only op that does nothing but explain itself. It serves the
            // question "which service is actually answering me here", and it is
            // cheap enough to be called from `doctor`.
            json!({
                "ok": true,
                "proto": PROTO,
                "ops": OPS,
                "version": env!("CARGO_PKG_VERSION"),
                "pid": std::process::id(),
                "socket": socket_path().display().to_string(),
            })
        }

        "ping" => {
            let (hits, misses) = state
                .embedder
                .as_ref()
                .map(|e| e.cache_stats())
                .unwrap_or((0, 0));
            json!({
                "ok": true,
                "version": env!("CARGO_PKG_VERSION"),
                "captures": state.captures,
                "apps": state.handles.len(),
                "cache": {"hits": hits, "misses": misses},
                "model": state.embedder.as_ref().map(|e| e.endpoint.label()),
                "warm": &state.warm_state,
            })
        }

        // The permission state *this* process has — not the caller's.
        //
        // That is the whole reason for this branch. `rustdive doctor` from the
        // terminal reports the terminal's permission, because it hangs on the
        // signature of the calling program. For the service that does not hold:
        // it is a program of its own with its own signature and its own
        // permission. Whoever wants to know about the user must ask it, not
        // itself.
        "trust" => {
            let prompt = req.get("prompt").and_then(|v| v.as_bool()).unwrap_or(false);
            let status = rustdive_mac::tcc_status();
            let accessibility = if prompt {
                rustdive_mac::request_accessibility()
            } else {
                status.accessibility
            };
            // Both dialogs, not just one. The user should click once and not be
            // asked three times in a row.
            let screen_recording = if prompt && !status.screen_recording {
                rustdive_mac::request_screen_capture()
            } else {
                status.screen_recording
            };
            let exe = std::env::current_exe().ok();
            json!({
                "ok": true,
                "accessibility": accessibility,
                "screen_recording": screen_recording,
                // Voice is the one right a person may never be asked for and
                // still use the program. Reported as three states, because "not
                // asked yet" and "denied" send someone to two different places.
                "microphone": status.microphone.tag(),
                "speech": status.speech.tag(),
                "pid": std::process::id(),
                "path": exe.as_ref().map(|p| p.display().to_string()),
                "bundle": exe.as_deref().and_then(bundle_root).map(|b| b.display().to_string()),
            })
        }

        // Speech runs through the service and not through the caller.
        //
        // Not out of tidiness: a program started from a shell is liable under the
        // terminal. TCC then asks the terminal for a speech recognition
        // permission, and the terminal has no usage description for it — so macOS
        // terminates the process, with signal 6 and no dialog. The service, by
        // contrast, was started via LaunchServices, is RustDive.app, and its
        // Info.plist names both reasons. Only from here does it work.
        "speech" => {
            let file = req.get("file").and_then(|v| v.as_str()).unwrap_or("");
            // An empty or unusable locale means: ask the system. Assuming
            // German here would make every other language a silent error.
            let (locale, locale_source) =
                match normalize_locale(req.get("locale").and_then(|v| v.as_str()).unwrap_or("")) {
                    Some(l) => (l, "given"),
                    None => locale_choice(),
                };

            let Some(helper) = std::env::current_exe()
                .ok()
                .and_then(|p| p.parent().map(|d| d.join("rustdive-speech")))
            else {
                return json!({"ok": false, "error": "own path cannot be determined"});
            };
            if !helper.exists() {
                return json!({
                    "ok": false,
                    "error": "rustdive-speech is missing from the bundle",
                    "path": helper.display().to_string()
                });
            }

            let started = std::time::Instant::now();
            match std::process::Command::new(&helper)
                .arg("--file")
                .arg(file)
                .arg("--locale")
                .arg(&locale)
                .output()
            {
                Ok(out) => {
                    let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
                    json!({
                        "ok": out.status.success(),
                        "code": out.status.code(),
                        "locale": locale,
                        "locale_source": locale_source,
                        "raw": text,
                        "elapsed_ms": started.elapsed().as_secs_f64() * 1000.0,
                        "stderr": String::from_utf8_lossy(&out.stderr).trim().to_string(),
                    })
                }
                Err(e) => json!({"ok": false, "error": e.to_string()}),
            }
        }

        // Typing runs through the service, for the same reason as speech.
        //
        // A CGEvent is an input to the system, and the system asks for the
        // Accessibility permission for it — that of the *posting* program. A
        // rustdive started from a shell posts the event and never hears about
        // it: `CGEventPost` returns nothing, the event lands nowhere, and the
        // call reports success. That is exactly what happened on the first
        // attempt. The service is RustDive.app with its own signature and its own
        // permission; from there the event arrives.
        "type" => {
            // Typing goes wherever the focus is, so without a target it writes
            // into whatever the user happened to be in. Measured on this
            // machine: `type --text` wrote into an open document. A keystroke
            // nobody aimed is a data loss, so the pid is required here and the
            // caller is refused when another program is in front — the service
            // cannot raise the window for it without stealing the focus the
            // user is using.
            // The brake covers typing first: a keystroke is the one action
            // with no undo, so it is the worst one to let past a stop.
            if state.kill.is_stopped() || brake_is_set() {
                return json!({
                    "ok": false,
                    "stopped": true,
                    "error": "stopped — clear it with `rustdive stop --clear`",
                });
            }
            let Some(pid) = req_pid(req) else {
                return json!({
                    "ok": false,
                    "error": "pid missing — typing without a target writes into whatever holds focus",
                });
            };
            let front = rustdive_mac::ax::frontmost_pid();
            if front != Some(pid) {
                return json!({
                    "ok": false,
                    // No `Some(967)`: a debug rendering is not a message. The pid
                    // and the next step are what the user can act on.
                    "error": format!(
                        "The app in front is {}, not {pid} — nothing typed. Bring {pid} to the front and try again.",
                        match front {
                            Some(p) => format!("pid {p}"),
                            None => "no app".to_string(),
                        }
                    ),
                    "front": front,
                    "pid": pid,
                });
            }

            if let Some(text) = req.get("text").and_then(|v| v.as_str()) {
                let t0 = std::time::Instant::now();
                let ok = rustdive_mac::input::type_text(text);
                // The one action without an undo left no trace. A typed text is in
                // no tree afterwards, so the journal is the only place it can be
                // found at all. The text itself is not written: a journal is a
                // file on disk, and passwords go through this path too.
                let _ = record(
                    state,
                    Kind::Act,
                    format!(
                        "pid={pid} action=type chars={} posted={ok}",
                        text.chars().count()
                    ),
                );
                return json!({
                    "ok": ok,
                    "chars": text.chars().count(),
                    "ms": t0.elapsed().as_secs_f64() * 1000.0,
                });
            }
            if let Some(name) = req.get("key").and_then(|v| v.as_str()) {
                let Some(key) = rustdive_mac::input::Key::from_name(name) else {
                    return json!({"ok": false, "error": format!("unknown key: {name}")});
                };
                let t0 = std::time::Instant::now();
                let ok = rustdive_mac::input::press_key(key);
                let _ = record(
                    state,
                    Kind::Act,
                    format!("pid={pid} action=key name={name} posted={ok}"),
                );
                return json!({
                    "ok": ok,
                    "key": name,
                    "ms": t0.elapsed().as_secs_f64() * 1000.0,
                });
            }
            json!({"ok": false, "error": "neither text nor key"})
        }

        // The brake. It latches: nothing clears it but a human, because a brake
        // that releases itself is none.
        "stop" => {
            if req.get("clear").and_then(|v| v.as_bool()) == Some(true) {
                let was = state.kill.is_stopped() || brake_is_set();
                // File first, latch second: a release that could not remove the
                // marker must not free the latch either, or the two halves of the
                // brake disagree and every action is refused by the half that
                // still remembers.
                return match clear_brake_marker(&brake_path()) {
                    Ok(_) => {
                        state.kill.reset_by_human();
                        // A human release releases the interrupt as well. Both
                        // answers to "may this action run?" live behind the same
                        // gesture, and a one-shot left behind would keep the
                        // door shut for the rest of its window without anything
                        // in the reply saying why.
                        let pending = take_barge_in_age_ms().is_some();
                        // A stop that nobody can find afterwards is a rumour. The
                        // journal is where "a human stopped it at step n" belongs.
                        let _ = record(state, Kind::Decide, format!("brake=off was={was}"));
                        json!({
                            "ok": true,
                            "cleared": was,
                            "interrupt": pending,
                            "stopped": false,
                        })
                    }
                    Err(e) => json!({
                        "ok": false,
                        "stopped": true,
                        "error": format!("the brake file could not be removed: {e}"),
                    }),
                };
            }
            let reason = req
                .get("reason")
                .and_then(|v| v.as_str())
                .and_then(rustdive_core::StopReason::from_tag)
                .unwrap_or(rustdive_core::StopReason::Explicit);
            state.kill.stop(reason, now_s());
            // Also to disk: the latch has to outlive this process, and a path
            // without a service has to be able to see it. If that write fails,
            // the stop is real but forgetful — the one difference the file was
            // introduced for. It is reported instead of hidden behind a plain
            // `ok`: a brake that dies with the next restart is not a brake.
            let mut reply = json!({
                "ok": true,
                "stopped": true,
                "reason": reason.tag(),
            });
            let _ = record(
                state,
                Kind::Decide,
                format!("brake=on reason={}", reason.tag()),
            );
            match set_brake_marker(&brake_path()) {
                Ok(()) => reply["durable"] = json!(true),
                Err(e) => {
                    reply["durable"] = json!(false);
                    reply["error"] = json!(format!(
                        "stopped in this service, but the brake file could not be written: {e}"
                    ));
                }
            }
            reply
        }

        "stopped" => {
            let stopped = state.kill.is_stopped() || brake_is_set();
            json!({
                "ok": true,
                "stopped": stopped,
                // Only a stop has a reason. Answering "marker" while nothing was
                // stopped made a status query read like a state it did not have.
                "reason": if stopped {
                    state.kill.reason().map(|r| r.tag()).or(Some("marker"))
                } else {
                    None
                },
                "at": state.kill.stopped_at(),
            })
        }

        "apps" => {
            // Which app a goal would go to, and which others are there. The order
            // is the window list's, front to back, so the first entry is the app
            // the user is looking at — the same anchor `run` uses when it is given
            // no pid.
            let apps = rustdive_mac::ax::apps();
            json!({
                "ok": true,
                "apps": apps
                    .iter()
                    .map(|(pid, name)| json!({"pid": pid, "name": name}))
                    .collect::<Vec<_>>(),
            })
        }

        "capture" => {
            let Some(pid) = req_pid(req) else {
                return json!({"ok": false, "error": "pid missing"});
            };

            let t0 = std::time::Instant::now();
            // Always a walk: `capture` means "read it now". What it adds is the
            // generation, so the `press` that follows does not pay for the same
            // tree twice.
            let read = state.walk(pid);
            let ms = t0.elapsed().as_secs_f64() * 1000.0;

            match read {
                Ok((generation, t)) => {
                    let snap = SceneSnapshot::seal_with(
                        Platform::MacOs,
                        rustdive_mac::display_info(),
                        t.nodes.clone(),
                        t.degraded || t.truncated,
                    );
                    json!({
                        "ok": true,
                        // The number that names this tree. A caller that presses
                        // inside it quotes it back and the service skips the walk
                        // — after proving the element against the live app.
                        "gen": generation,
                        "nodes": t.nodes.len(),
                        // How many windows this tree came from. Without it, "1 node,
                        // ok" is indistinguishable from "the app has no window" —
                        // and an agent that acts on a one-node tree presses nothing
                        // while reporting success. Measured: an Electron app whose
                        // window was closed answered 1 node in 1.9 ms and looked
                        // like a healthy read.
                        "windows": t.windows,
                        "windows_read": t.windows_read,
                        "targets": t.nodes.iter().filter(|n| n.is_target()).count(),
                        "app": t.app_id,
                        "hash": snap.hash_hex(),
                        "intent": snap.intent_hex(),
                        "degraded": t.degraded || t.truncated,
                        "ms": ms,
                        "walk_ms": t.timings.walk_ms,
                        "windows_ms": t.timings.windows_ms,
                    })
                }
                Err(e) => json!({"ok": false, "error": e.to_string()}),
            }
        }

        "plan" => {
            let Some(pid) = req_pid(req) else {
                return json!({"ok": false, "error": "pid missing"});
            };
            let goal = req.get("goal").and_then(|v| v.as_str()).unwrap_or("");
            let top = req.get("top").and_then(|v| v.as_u64()).unwrap_or(3) as usize;
            // Two ways to want path 2:
            //   semantic             = always (for the display in `ask`)
            //   semantic_if_needed   = only when path 1 finds nothing
            // The difference is not cosmetic: path 2 costs 290 ms cold, and
            // `run` used to always ask for it first, even when path 1 had long
            // found the node.
            let semantic_always = req
                .get("semantic")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let semantic_if_needed = req
                .get("semantic_if_needed")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);

            let t0 = std::time::Instant::now();
            let mut nodes = match state
                .handle(pid)
                .and_then(|h| h.capture().map_err(|e| e.to_string()))
            {
                Ok(t) => t.nodes,
                Err(e) => return json!({"ok": false, "error": e}),
            };
            let capture_ms = t0.elapsed().as_secs_f64() * 1000.0;
            state.captures += 1;

            let t1 = std::time::Instant::now();
            // `candidates` is the one place that decides where a goal may live.
            // The exact title is still checked by hand: `rank` never surfaces a
            // menu item, because those nodes carry no area on screen and the
            // scorer ranks what it can point at.
            let mut menu_hit = None;
            if let Ok(handle) = state.handle(pid) {
                let (with_menus, _) = crate::task::candidates(handle, &nodes, goal);
                nodes = with_menus;
            }
            let ranked = plan::rank(&nodes, goal);
            if ranked.is_empty() {
                menu_hit = crate::task::exact_menu(&nodes, goal);
            }
            let rank_us = t1.elapsed().as_secs_f64() * 1_000_000.0;
            let path1_empty = ranked.is_empty() && menu_hit.is_none();

            let mut out = json!({
                "ok": true,
                "capture_ms": capture_ms,
                "rank_us": rank_us,
                "path1": match menu_hit {
                    Some(n) => vec![json!({
                        "id": n.id.0,
                        "role": n.role,
                        "label": n.label,
                        "score": 100,
                        "risk": rustdive_core::classify(&rustdive_core::risk_input(
                            n,
                            rustdive_core::tree_context(&nodes),
                        ))
                        .tag(),
                        "reasons": ["menu bar", "title exact"],
                    })],
                    None => ranked.iter().take(top).map(|c| json!({
                        "id": c.node.id.0,
                        "role": c.node.role,
                        "label": c.node.label,
                        "score": c.score,
                        "risk": c.risk.tag(),
                        "reasons": c.reasons,
                    })).collect::<Vec<_>>(),
                },
            });

            let semantic = semantic_always || (semantic_if_needed && path1_empty);

            if semantic {
                let t2 = std::time::Instant::now();
                match state.embedder() {
                    Ok(emb) => {
                        let pool = plan::semantic_pool(&nodes, 48);
                        let texts: Vec<String> = pool.iter().map(|p| p.text.clone()).collect();
                        if texts.is_empty() {
                            out["path2"] = json!({"ok": false, "error": "no candidate with text"});
                        } else {
                            let pool_len = texts.len();
                            match emb.rank_against(goal, &texts, Default::default()) {
                                Ok(r) => {
                                    let hits: Vec<Value> = r
                                        .ranked
                                        .iter()
                                        .take(top)
                                        .map(|s| {
                                            let n = &nodes[pool[s.index].node_index];
                                            json!({
                                                "id": n.id.0,
                                                "role": n.role,
                                                "label": n.label,
                                                "text": pool[s.index].text,
                                                "score": s.score,
                                                // Without the risk the client would have to guess,
                                                // and the dry run of an irreversible target would
                                                // look like that of a harmless one.
                                                "risk": fastdive_risk(&nodes, n),
                                            })
                                        })
                                        .collect();
                                    out["path2"] = json!({
                                        "ok": true,
                                        "hits": hits,
                                        "best": r.confidence.best,
                                        "margin": r.confidence.margin,
                                        "confident": r.confidence.confident,
                                        "dim": r.dim,
                                        "pool": pool_len,
                                        "call_ms": r.call_ms,
                                    });
                                }
                                Err(e) => {
                                    out["path2"] = json!({"ok": false, "error": e.to_string()})
                                }
                            }
                        }
                    }
                    Err(e) => out["path2"] = json!({"ok": false, "error": e}),
                }
                out["semantic_total_ms"] = json!(t2.elapsed().as_secs_f64() * 1000.0);
            }

            out
        }

        // One goal in, one node out — the same function that `run` and the chain
        // use. The caller gets the result and not the ranking: otherwise it would
        // decide a second time who wins, and exactly that used to sit in
        // `run_via_daemon`.
        "resolve" => {
            let Some(pid) = req_pid(req) else {
                return json!({"ok": false, "error": "pid missing"});
            };
            let goal = req.get("goal").and_then(|v| v.as_str()).unwrap_or("");

            let t0 = std::time::Instant::now();
            // One place decides where a goal may live: `candidates`. The tree it
            // ranks over is either the one that is still young enough — naming a
            // target tolerates half a second, because a button's label does not
            // change because a toast appeared — or a fresh walk.
            let mut capture_ms = 0.0;
            let kept = state.current(pid, WARM_TTL);
            let reused = kept.is_some();
            let kept = match kept {
                Some(k) => k,
                None => match state.walk(pid) {
                    Ok(_) => {
                        capture_ms = t0.elapsed().as_secs_f64() * 1000.0;
                        // Read back out of the cache instead of keeping a second
                        // copy of 990 nodes: the walk filed exactly this tree.
                        match state.current(pid, WARM_TTL) {
                            Some(k) => k,
                            None => {
                                return json!({"ok": false, "error": "tree vanished from the cache"});
                            }
                        }
                    }
                    Err(e) => return json!({"ok": false, "error": e}),
                },
            };
            let generation = kept.generation;
            let warm_age_ms = kept.age_ms;
            // The menu bar is read on a miss and appended to a *copy*: the cache
            // keeps the walk itself, so a list nobody confirmed never becomes the
            // basis of the next answer.
            let (nodes, menus_read) = match state.handle(pid) {
                Ok(handle) => crate::task::candidates(handle, &kept.nodes, goal),
                Err(e) => return json!({"ok": false, "error": e}),
            };

            let t1 = std::time::Instant::now();
            // The same function the direct path uses, expansion included. Two
            // paths that resolve differently are two products: `run` behaved
            // differently depending on whether the service happened to run.
            let key = (pid, goal.to_string());
            let (deep, expand_cached) = match state.expand.get(&key).cloned() {
                Some(Bought {
                    phrases,
                    label,
                    note,
                }) => {
                    // The model answered once, and the milliseconds beside its name
                    // belong to that answer. Reported as-is next to an 11 ms call
                    // they would claim a roundtrip that did not happen — in the one
                    // field a caller reads aloud to the person who is waiting.
                    let label = label.map(|l| match l.rsplit_once(" · ") {
                        Some((model, _)) => format!("{model} · remembered"),
                        None => format!("{l} · remembered"),
                    });
                    (
                        crate::task::resolve_deep_with(
                            &nodes, goal, true, phrases, label, note, None,
                        ),
                        true,
                    )
                }
                None => {
                    let deep = crate::task::resolve_deep(&nodes, goal, true);
                    // A model that answered is worth keeping; one that failed is
                    // a reason to ask again, not a result.
                    if deep.expand_ms.is_some() && deep.label.is_some() {
                        if state.expand.len() >= MAX_EXPANSIONS {
                            state.expand.clear();
                        }
                        state.expand.insert(
                            key,
                            Bought {
                                phrases: deep.phrases.clone(),
                                label: deep.label.clone(),
                                note: deep.note.clone(),
                            },
                        );
                    }
                    (deep, false)
                }
            };
            let expanded = deep.phrases.clone();
            let expand_label = deep.label.clone();
            let resolved = deep.choice;
            // The ranking, without the model. A caller reading "ranking 374 ms"
            // would think the tree was slow when the network was.
            let total_us = t1.elapsed().as_secs_f64() * 1_000_000.0;
            let rank_us = (total_us - deep.expand_ms.unwrap_or(0.0) * 1000.0).max(0.0);

            if let Ok(c) = &resolved {
                publish_target(c.node, state.scale.factor);
            }

            match resolved {
                Ok(c) => json!({
                    "ok": true,
                    // The tree this target was named in. A press that quotes it
                    // back does not walk again — it proves the one element and
                    // then presses.
                    "gen": generation,
                    "capture_ms": capture_ms,
                    // Whether the target was named from the tree that was already
                    // there, and how old it was. A caller that shows a latency
                    // should be able to tell a fast walk from no walk.
                    "warm": reused,
                    "warm_age_ms": (warm_age_ms * 10.0_f64).round() / 10.0,
                    "rank_us": rank_us,
                    "menus_read": menus_read,
                    // Whether the phrasing came from an earlier answer. A caller
                    // showing a latency has to be able to tell a fresh model round
                    // trip from a remembered one: same result, 400 ms apart.
                    "expand_cached": expand_cached,
                    // The rectangle in points, so the overlay can draw a ring
                    // around the thing that is about to be pressed. The tree
                    // carries pixels; a screen that draws in points needs this.
                    "rect": {
                        "x": c.node.bounds.x / state.scale.factor,
                        "y": c.node.bounds.y / state.scale.factor,
                        "w": c.node.bounds.w / state.scale.factor,
                        "h": c.node.bounds.h / state.scale.factor,
                    },
                    // What the chat model named, so the caller can say it out
                    // loud. An answer that came from a 35B model and a lucky hit
                    // look identical otherwise.
                    "expanded": expanded,
                    "expand_label": expand_label,
                    "target": {
                        "id": c.node.id.0,
                        "role": c.node.role_short(),
                        "label": c.node.label,
                        "source": c.source(),
                        "risk": c.risk.tag(),
                        "decision": c.decision.tag(),
                        // Data, not text: the client used to guess "disabled"
                        // out of the source string, which is exactly the
                        // text-matching this file warns about elsewhere.
                        "enabled": c.node.enabled,
                    },
                }),
                Err(miss) => json!({
                    "ok": true,
                    "gen": generation,
                    "capture_ms": capture_ms,
                    "warm": reused,
                    "warm_age_ms": (warm_age_ms * 10.0_f64).round() / 10.0,
                    "rank_us": rank_us,
                    "menus_read": menus_read,
                    "expand_cached": expand_cached,
                    "expanded": expanded,
                    "expand_label": expand_label,
                    "target": null,
                    "miss": miss_json(&miss),
                }),
            }
        }

        "press" => {
            let Some(pid) = req_pid(req) else {
                return json!({"ok": false, "error": "pid missing"});
            };
            let Some(id) = req.get("id").and_then(|v| v.as_u64()) else {
                return json!({"ok": false, "error": "id missing"});
            };

            // A latched stop outranks everything, including `confirm`: the
            // whole point of a brake is that no later message drives past it.
            if state.kill.is_stopped() || brake_is_set() {
                return json!({
                    "ok": false,
                    "stopped": true,
                    "error": format!(
                        "stopped ({}) — clear it with `rustdive stop --clear`",
                        state.kill.reason().map(|r| r.tag()).unwrap_or("stop")
                    ),
                });
            }

            // The gate belongs in the service, not only in the client.
            //
            // This check was missing at first, and that was a real hole:
            // `rustdive press` refuses without --confirm and asks the gate, but
            // the socket knew neither. Whoever reached the socket could press any
            // node — including "Delete all". A safety decision that only lives in
            // the caller is none.
            if req.get("confirm").and_then(|v| v.as_bool()) != Some(true) {
                return json!({
                    "ok": false,
                    "error": "press needs \"confirm\": true — nothing is pressed without confirmation",
                });
            }

            // The tree this press stands on, and the proof that the element still
            // means what the tree said. Both come from `locate`: the caller's
            // generation when it is young enough and still holds the node, a fresh
            // walk otherwise — and in both cases one probe of that one element
            // immediately before anything is pressed. A stale cache may cost a
            // walk here; it may never cost a press on the wrong element.
            let locate_t0 = std::time::Instant::now();
            let located = match locate(state, pid, id, req.get("gen").and_then(Value::as_u64)) {
                Ok(l) => l,
                Err(e) => {
                    // A refusal is not an attempt, and the journal says which of
                    // the two it was: `refused=` is a decision, `posted=false` is
                    // an action that did not get through.
                    let _ = record(state, Kind::Act, format!("pid={pid} id={id} refused={e}"));
                    return json!({"ok": false, "error": e});
                }
            };
            // What the walk cost, for the ceiling below: only a real walk is a
            // price for a read. A tree reused from the caller's generation says
            // nothing about how long a read on this window takes.
            let walk_ms = (!located.reused)
                .then(|| locate_t0.elapsed().as_secs_f64() * 1000.0)
                .filter(|ms| *ms > 0.0);
            // The tree as the walk produced it: that is what the postcondition
            // compares. Menu items are not in it, and must not be: a menu item is
            // absent before and after, so its absence would say nothing about
            // whether the press worked.
            let tree: &[Node] = located.tree.as_slice();
            // What the ID was looked up in. With a menu item that is the tree plus
            // the bar, because a menu item's context — "undo is possible" — is only
            // visible there.
            let nodes: &[Node] = match &located.lookup {
                Some(extended) => extended.as_slice(),
                None => tree,
            };
            let node = &located.node;

            // One classification for all: whoever wants to press a node asks
            // `task::assess`. Before, the same line stood here, in `run` and in
            // the chain — three places that had to agree.
            let (risk, decision) = crate::task::assess(node, nodes);
            if !node.enabled {
                return json!({
                    "ok": false,
                    "performed": false,
                    "error": "node is disabled — AXPress would be a silent no-op",
                });
            }

            // Two windows of the same app with the same title yield the same node
            // IDs. `find` would then take the first occurrence, not necessarily
            // the one the ranker saw.
            let matches = nodes.iter().filter(|n| n.id.0 == id).count();
            if matches > 1 {
                return json!({
                    "ok": false,
                    "performed": false,
                    "matches": matches,
                    "error": format!(
                        "{matches} nodes carry this ID (windows with the same name) — \
                         I press none of them"
                    ),
                });
            }

            // The mark before anything happens, for every path that leads to a
            // press — the ranked goal and the node ID alike. It stood only in the
            // resolver before, so `press` and every step of a chain pressed
            // without ever marking the target: the overlay showed nothing for
            // exactly the commands a person types by hand.
            //
            // A menu item carries no frame until its menu is open, so it is
            // published with an empty rectangle and the overlay stays dark. That
            // is the honest drawing: a ring somewhere else would name the wrong
            // thing.
            publish_target(node, state.scale.factor);

            // `Preview` and `Ask` both stop. `Ask` is the question to the human
            // when the heuristic does not understand the node; answering it via
            // `"confirm": true` would be the same blank cheque as `--confirm` on
            // the command line.
            if decision == rustdive_core::Decision::Preview
                || decision == rustdive_core::Decision::Ask
            {
                let asks = decision == rustdive_core::Decision::Ask;
                return json!({
                    "ok": false,
                    "risk": risk.tag(),
                    "asked": asks,
                    "error": if asks {
                        format!(
                            "gate: {} is unknown — I ask instead of guessing",
                            risk.tag()
                        )
                    } else {
                        format!(
                            "gate: {} is not speculative — nothing pressed",
                            risk.tag()
                        )
                    },
                });
            }
            let snap_before = SceneSnapshot::seal_with(
                Platform::MacOs,
                rustdive_mac::display_info(),
                tree.to_vec(),
                // The flag travels with the walk, not with the nodes. A tree that
                // was cut off as the baseline would call half an interface
                // unchanged.
                located.degraded,
            );

            let front_before = rustdive_mac::ax::frontmost_pid();

            // The same grip as in `run`: the tree was read for this request, the
            // element lies in it. Searching for it again here would be the second
            // walk — and `element` checks role and label once more, which is the
            // last door before the action.
            let Some(element) = state
                .handle(pid)
                .ok()
                .and_then(|h| h.element(rustdive_core::NodeId(id)))
            else {
                return json!({"ok": false, "error": "element no longer in the tree — nothing pressed"});
            };

            let t0 = std::time::Instant::now();
            let outcome = match state.handle(pid).and_then(|h| {
                h.press_resolved(nodes, node, &element)
                    .map_err(|e| e.to_string())
            }) {
                Ok(o) => o,
                Err(e) => {
                    // An attempt that failed was still an attempt. Finder
                    // answers AXOpen with -25205 and opens the folder anyway —
                    // measured, windows 0 to 1 — and a journal that keeps only
                    // successes cannot tell "did nothing" from "nobody tried".
                    // The failure is written here and not through the `merke`
                    // closure below: that one is defined after this point, and
                    // moving the record down would lose the case where nothing
                    // is pressed at all.
                    let _ = record(
                        state,
                        Kind::Act,
                        format!("pid={pid} id={id} posted=false error={e}"),
                    );
                    return json!({"ok": false, "error": e});
                }
            };
            let act_ms = t0.elapsed().as_secs_f64() * 1000.0;

            let settle = req
                .get("settle_ms")
                .and_then(|v| v.as_u64())
                .unwrap_or(180)
                .min(3000);

            // The same postcondition as on the direct path — one definition, two
            // callers. Before, it stood here a second time, and the comment below
            // already warned that the same click can turn out differently on the
            // two paths. A postcondition that depends on the call path is none.
            //
            // `check_probed` and not `check`: the verdict is the same one, and the
            // price beside it is wanted here — a caller that publishes a latency
            // has to be able to say how many trees the verdict cost.
            let verdict_t0 = std::time::Instant::now();
            let crate::postcondition::Checked {
                mut verdict,
                mut probe,
                after,
            } = {
                let handle = match state.handle(pid) {
                    Ok(h) => h,
                    Err(e) => {
                        return json!({
                            "ok": false, "error": e, "performed": outcome.performed
                        });
                    }
                };
                // Without an expectation: the service gets a free target ID and
                // no target state. Which state would have had to occur is known
                // only to a plan — and there is none here.
                //
                // `check_probed_after` and not `check_probed`: the tree this
                // verdict ends on is the state the press left, and the click
                // fallback below is judged against it. Before, the fallback was
                // handed the tree from *before* the press, so it answered "did the
                // press and the click together change anything" — a click that
                // repeats an effect the press already had read as its own.
                match crate::postcondition::check_probed_after(
                    handle,
                    &snap_before,
                    rustdive_core::NodeId(id),
                    front_before,
                    settle,
                    None,
                ) {
                    Ok(checked) => checked,
                    Err(e) => {
                        return json!({
                            "ok": false, "error": e, "performed": outcome.performed
                        });
                    }
                }
            };
            let verdict_ms = verdict_t0.elapsed().as_secs_f64() * 1000.0;

            // A successful AXPress with a red verdict is the web case, measured on
            // a WebKit sidebar row: the element is an `AXLink`, `AXPress` reports
            // success, and nothing moves. What a person does there is click, so a
            // click at the element's centre is tried once — but only while the
            // target app is in front, because a click lands where the coordinates
            // are and a covered window would receive it. The same postcondition
            // then decides whether it worked; the journal keeps both attempts.
            //
            // Two things bound that retry, and both are about honesty rather than
            // speed. A tree read is one blocking accessibility walk, so the ceiling
            // can only stop a read from starting; and a read on a 634-node Finder
            // window costs 340 to 470 ms, so a verdict that is red *and* clicked
            // used to cost two of them — 881 ms of press around a 0.6 ms action.
            // The ceiling is asked before the click, with the cheapest read this
            // request has already paid as the estimate.
            let ceiling_ms = req
                .get("ceiling_ms")
                .and_then(Value::as_u64)
                .unwrap_or(PRESS_CEILING_MS)
                .clamp(100, 5000);
            let mut clicked: Option<(f64, f64)> = None;
            let mut click_ms = 0.0f64;
            let mut probe_ms = 0.0f64;
            let mut retry_ms = 0.0f64;
            let mut cut: Option<&'static str> = None;
            let mut cut_reason: Option<String> = None;
            let mut no_click: Option<String> = None;
            if !verdict.ok() && node.bounds.area() > 0.0 {
                let estimate = read_estimate(walk_ms, verdict.read_ms);
                let spent = act_ms + verdict_ms;
                if !fits(spent, estimate, ceiling_ms) {
                    cut = Some("fallback");
                    cut_reason = Some(format!(
                        "the click fallback needs about one more tree read of {estimate:.0} ms and only {:.0} ms of the {ceiling_ms} ms are left",
                        (ceiling_ms as f64 - spent).max(0.0)
                    ));
                } else if rustdive_mac::ax::frontmost_pid() != Some(pid) {
                    // A click lands where the coordinates are, so a covered
                    // window would receive it. Named rather than silent: this is
                    // the one branch where nothing at all was tried.
                    no_click = Some(
                        "the target app is not in front — a click would land on whatever is".into(),
                    );
                } else {
                    // The rectangle this click would use was fixed when the tree
                    // was located, and a verdict has run since — 340 to 470 ms on
                    // a 634-node window (`verdict_ms` above). A list that scrolled
                    // or a page that re-flowed in that time would hand the click to
                    // a neighbour. So the element is probed again, the same single
                    // round trip `locate` pays, and only a rectangle it just
                    // reported is clicked.
                    let probe_t0 = std::time::Instant::now();
                    let live = state
                        .handle(pid)
                        .ok()
                        .and_then(|h| h.revalidate(rustdive_core::NodeId(id)));
                    probe_ms = probe_t0.elapsed().as_secs_f64() * 1000.0;
                    let drift = live.as_ref().map(|s| s.drift_from(node));
                    let live_rect = live.as_ref().filter(|s| s.has_frame).map(|s| s.bounds);
                    let aim = aim_point(drift, node.bounds, live_rect, state.scale.factor.max(0.1));
                    let landed = match aim {
                        Ok((x, y)) => {
                            let click_t0 = std::time::Instant::now();
                            let landed = rustdive_mac::input::click_at(x, y);
                            click_ms = click_t0.elapsed().as_secs_f64() * 1000.0;
                            if landed {
                                clicked = Some((x, y));
                            }
                            landed
                        }
                        Err(reason) => {
                            no_click = Some(reason.to_string());
                            false
                        }
                    };
                    if landed {
                        let retry_t0 = std::time::Instant::now();
                        if let Ok(handle) = state.handle(pid)
                            && let Ok(again) = crate::postcondition::check_probed_after(
                                handle,
                                // The state the click started from: the tree the
                                // first verdict read, which cost nothing more.
                                &after,
                                rustdive_core::NodeId(id),
                                // What was in front when the click landed — the
                                // target app, or the click would not have gone out.
                                Some(pid),
                                settle,
                                None,
                            )
                        {
                            retry_ms = retry_t0.elapsed().as_secs_f64() * 1000.0;
                            verdict = again.verdict;
                            probe.probes += again.probe.probes;
                            probe.probe_ms += again.probe.probe_ms;
                            probe.walks += again.probe.walks;
                        } else {
                            retry_ms = retry_t0.elapsed().as_secs_f64() * 1000.0;
                        }
                    }
                }
            }
            // What the stages of this request cost together: the price the ceiling
            // is about, reported whether it cut anything or not. The probe before
            // the click is one of those stages — it is the price of clicking the
            // element that is there now instead of the one the tree saw.
            let spent_ms = act_ms + verdict_ms + probe_ms + click_ms + retry_ms;

            let intent_changed = verdict.intent_changed;
            let exact_changed = verdict.exact_changed;
            let node_gone = verdict.node_gone;
            let focus_changed = verdict.focus_changed;
            let changed = verdict.ok();

            // The proof: what was seen, what was pressed, what was measured
            // afterwards. Three entries, because three different statements — a
            // summarized line could no longer be taken apart.
            let mut journal_problem: Option<String> = None;
            // An error is remembered, a success is not.
            //
            // Before, this stood here as `Some(r.err().unwrap_or_default())`: on
            // success `err()` is None, `unwrap_or_default()` turns that into the
            // empty string, and the first successful entry therefore reported
            // "journal: missing:" with an empty reason. The proof was there and
            // was shown as missing — the worst case for a journal, because
            // nobody believes it afterwards.
            let mut merke = |r: Result<(), String>| {
                if journal_problem.is_none()
                    && let Err(e) = r
                {
                    journal_problem = Some(e);
                }
            };
            merke(record(
                state,
                Kind::Capture,
                format!(
                    "pid={pid} nodes={} hash={} intent={}",
                    tree.len(),
                    snap_before.hash_hex(),
                    snap_before.intent_hex()
                ),
            ));
            merke(record(
                state,
                Kind::Act,
                format!(
                    "pid={pid} id={id} action={} posted={}",
                    outcome.action, outcome.performed
                ),
            ));
            if let Some((x, y)) = clicked {
                merke(record(
                    state,
                    Kind::Act,
                    format!("pid={pid} id={id} action=click at={x:.0},{y:.0}"),
                ));
            }
            merke(record(
                state,
                Kind::Verify,
                format!(
                    "pid={pid} intent={intent_changed} exact={exact_changed} gone={node_gone} green={changed} attempts={} read={:.1}ms",
                    verdict.attempts, verdict.read_ms
                ),
            ));
            let head = state.journal.head();
            json!({
                "ok": outcome.performed && changed,
                "performed": outcome.performed,
                "action": outcome.action,
                "act_ms": act_ms,
                // The stages of one press, in the order they were paid, and the
                // ceiling they were paid under. "red" alone does not say whether
                // the app refused or the budget ran out; `cut` does.
                "verdict_ms": verdict_ms,
                // The round trip that re-probes the element immediately before the
                // click, and the reason when it refused to click at all.
                "click_probe_ms": probe_ms,
                "no_click": no_click,
                "click_ms": click_ms,
                "retry_verdict_ms": retry_ms,
                "spent_ms": spent_ms,
                "ceiling_ms": ceiling_ms,
                "cut": cut,
                "cut_reason": cut_reason,
                "intent_changed": intent_changed,
                "exact_changed": exact_changed,
                "node_gone": node_gone,
                "focus_changed": focus_changed,
                "verify_attempts": verdict.attempts,
                "verify_read_ms": verdict.read_ms,
                "verify_waited_ms": verdict.waited_ms,
                // What the verdict cost beside the trees it read. A probe is 2 to
                // 4 round trips against a walk of 34 to 990 nodes, so the two
                // numbers together say whether the probe earned its lines.
                "verify_probes": probe.probes,
                "verify_probe_ms": probe.probe_ms,
                "verify_walks": probe.walks,
                // Which tree this press stood on. `reused: false` means the
                // generation did not apply and the press paid a walk.
                "gen": located.generation,
                "reused": located.reused,
                "gen_age_ms": (located.age_ms * 10.0_f64).round() / 10.0,
                "menus_ms": located.menus_ms,
                "green": outcome.performed && changed,
                // Which second attempt decided it, so a caller can say so instead
                // of reporting a plain press that did nothing.
                "fallback": clicked.map(|(x, y)| json!({"click": {"x": x, "y": y}})),
                "journal_head": head,
                "journal": match &journal_problem {
                    None => state.journal_state.clone(),
                    Some(e) => format!("missing: {e}"),
                },
            })
        }

        other => json!({
            "ok": false,
            "error": format!("unknown operation: {other}"),
            // The error carries the answer to the question one asks afterwards:
            // which service runs here, and what can it do? Before, only the name
            // of the op stood here — that sounds like a typo and was in truth a
            // service from yesterday.
            "err": "unknown_op",
            "op": other,
            "proto": PROTO,
            "ops": OPS,
            "pid": std::process::id(),
        }),
    }
}

/// The node a press names, with the tree it lives in and how it got there.
struct Located {
    /// The generation of the tree below, so a caller can chain on it.
    generation: u64,
    /// The tree as the walk produced it — the baseline the postcondition
    /// compares, without menu items.
    tree: Arc<Vec<Node>>,
    /// What the ID was looked up in, when that is not the tree: the bar plus the
    /// tree, for a menu item. `None` in the ordinary case, because a copy of 990
    /// nodes to hold what is already there is exactly the cost this file is about.
    lookup: Option<Vec<Node>>,
    /// The node, with the frame the live element reports when the cached one had
    /// moved.
    node: Node,
    /// The walk was cut off or an element died in it.
    degraded: bool,
    /// The tree came from the caller's generation instead of a walk.
    reused: bool,
    /// How old the tree already was when the press started.
    age_ms: f64,
    /// Time the menu bar cost, when it had to be read for this ID.
    menus_ms: f64,
}

/// Finds the pressed node and proves it is still the element it was.
///
/// Two ways in, one rule: the caller's generation when it is young enough and
/// still holds the node, a fresh walk otherwise — and in *both* cases one probe
/// of that single element right before the answer. A cache that turns out stale
/// costs this walk; it must never cost a press on the wrong element. When even
/// the fresh tree does not agree with the live element, nothing is pressed.
fn locate(
    state: &mut State,
    pid: i32,
    id: u64,
    generation: Option<u64>,
) -> Result<Located, String> {
    let wanted = rustdive_core::NodeId(id);

    // 1. The tree the caller quoted.
    if let Some(kept) = generation.and_then(|g| state.named(pid, g, WARM_TTL))
        && let Some(cached) = kept.nodes.iter().find(|n| n.id.0 == id).cloned()
    {
        let node = &cached;
        let proof = state.handle(pid).ok().and_then(|h| h.revalidate(wanted));
        match proof.as_ref().map(|s| s.drift_from(node)) {
            Some(rustdive_mac::ax::Drift::Same) => {
                return Ok(Located {
                    generation: kept.generation,
                    tree: kept.nodes,
                    lookup: None,
                    node: node.clone(),
                    degraded: kept.degraded,
                    reused: true,
                    age_ms: kept.age_ms,
                    menus_ms: 0.0,
                });
            }
            Some(rustdive_mac::ax::Drift::Moved) => {
                // The same element somewhere else: the identity holds, the
                // coordinates do not. `Moved` means both sides had a frame, so the
                // live one is the one a ring or a click has to use.
                let mut moved = node.clone();
                if let Some(live) = &proof {
                    moved.bounds = live.bounds;
                }
                return Ok(Located {
                    generation: kept.generation,
                    tree: kept.nodes,
                    lookup: None,
                    node: moved,
                    degraded: kept.degraded,
                    reused: true,
                    age_ms: kept.age_ms,
                    menus_ms: 0.0,
                });
            }
            // Another element, or no answer at all: the tree this ID came from is
            // not worth believing any more.
            Some(rustdive_mac::ax::Drift::Changed) | None => {}
        }
    }

    // 2. One walk, and the same proof against the tree it just produced.
    let (generation, tree) = state.walk(pid)?;
    let mut lookup: Option<Vec<Node>> = None;
    let mut menus_ms = 0.0;
    if !tree.nodes.iter().any(|n| n.id.0 == id) {
        // A menu item stands in no window, so the tree never holds it. The bar is
        // read once and kept for two seconds; the element is proved again below,
        // so a stale list cannot press something that is no longer there.
        let t0 = std::time::Instant::now();
        let menus = state.menus(pid)?;
        menus_ms = t0.elapsed().as_secs_f64() * 1000.0;
        let mut extended = tree.nodes.clone();
        extended.extend(menus);
        lookup = Some(extended);
    }

    let found = match &lookup {
        Some(nodes) => nodes.iter().find(|n| n.id.0 == id),
        None => tree.nodes.iter().find(|n| n.id.0 == id),
    };
    let Some(node) = found.cloned() else {
        return Err("node not in the current tree — nothing pressed".to_string());
    };

    let proof = state.handle(pid).ok().and_then(|h| h.revalidate(wanted));
    let node = match proof.as_ref().map(|s| s.drift_from(&node)) {
        Some(rustdive_mac::ax::Drift::Same) => node,
        Some(rustdive_mac::ax::Drift::Moved) => {
            // Read a moment ago and already somewhere else: the tree is right, the
            // rectangle is not.
            let mut moved = node;
            if let Some(live) = proof.as_ref() {
                moved.bounds = live.bounds;
            }
            moved
        }
        Some(rustdive_mac::ax::Drift::Changed) | None => {
            return Err(
                "the element at this ID is no longer the node the tree named — nothing pressed"
                    .to_string(),
            );
        }
    };

    // The walk filed the tree, so it comes back out of the cache instead of being
    // kept a second time: 990 nodes are 990 nodes.
    let kept = match state.named(pid, generation, WARM_TTL) {
        Some(k) => k,
        None => return Err("the tree just read is not in the cache".to_string()),
    };
    Ok(Located {
        generation,
        tree: kept.nodes,
        lookup,
        node,
        degraded: kept.degraded,
        reused: false,
        age_ms: 0.0,
        menus_ms,
    })
}

/// Why no node was chosen, as data.
///
/// Not as a finished sentence: the caller builds the sentence, and `run` says
/// the same thing differently than `run_via_daemon`. What is shared is the
/// decision.
fn miss_json(miss: &crate::task::Miss) -> Value {
    use crate::task::Miss;

    match miss {
        Miss::NotAsked => json!({"kind": "not_asked"}),
        Miss::Nothing => json!({"kind": "nothing"}),
        Miss::Unavailable(e) => json!({"kind": "unavailable", "error": e}),
        Miss::Insecure {
            best,
            score,
            margin,
            hits,
        } => json!({
            "kind": "insecure",
            "best": best,
            "score": score,
            "margin": margin,
            "hits": hits
                .iter()
                .map(|(label, score)| json!({"label": label, "score": score}))
                .collect::<Vec<_>>(),
        }),
    }
}

/// The reason in the wording that `run` shows over the service.
fn miss_note(miss: &Value) -> String {
    match miss.get("kind").and_then(|v| v.as_str()).unwrap_or("") {
        "insecure" => {
            let namen: Vec<String> = miss["hits"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .map(|h| {
                            format!(
                                "{}={:.3}",
                                h["label"].as_str().unwrap_or(""),
                                h["score"].as_f64().unwrap_or(0.0)
                            )
                        })
                        .collect()
                })
                .unwrap_or_default();
            format!(
                "path 2 was unsure: margin {:.3} — I do not act. Candidates: {}",
                miss["margin"].as_f64().unwrap_or(0.0),
                namen.join(", ")
            )
        }
        "unavailable" => format!(
            "path 2 not available: {}",
            miss["error"].as_str().unwrap_or("unknown")
        ),
        "nothing" => "path 2 returned no candidate.".to_string(),
        _ => "path 2 was not asked.".to_string(),
    }
}

// ------------------------------------------------------------------ Client

/// A request to the service, or `None` if none is running.
pub fn request(req: &Value) -> Option<Value> {
    let path = socket_path();
    let mut stream = UnixStream::connect(&path).ok()?;
    stream
        .set_read_timeout(Some(Duration::from_secs(120)))
        .ok()?;

    let mut text = req.to_string();
    text.push('\n');
    stream.write_all(text.as_bytes()).ok()?;
    stream.flush().ok()?;

    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    reader.read_line(&mut line).ok()?;
    serde_json::from_str(&line).ok()
}

/// A request whose answer decides whether an action may be repeated.
///
/// `request` folds two different facts into `None`: nobody is listening, and the
/// answer was lost. For a read that is a footnote. For a keystroke it is the whole
/// difference — an unanswered `type` that falls back to the direct path types the
/// same text twice, and the second one goes into whichever app is in front by
/// then. So this separates them: `Ok(None)` means no service (the direct path may
/// run), `Err` means an answer was lost and nothing may be repeated.
pub fn request_guarded(req: &Value) -> Result<Option<Value>, String> {
    use std::io::ErrorKind;
    let mut stream = match UnixStream::connect(socket_path()) {
        Ok(s) => s,
        Err(e) if e.kind() == ErrorKind::NotFound || e.kind() == ErrorKind::ConnectionRefused => {
            return Ok(None);
        }
        Err(e) => return Err(format!("service not reachable: {e}")),
    };
    let _ = stream.set_read_timeout(Some(Duration::from_secs(120)));

    let mut text = req.to_string();
    text.push('\n');
    stream
        .write_all(text.as_bytes())
        .map_err(|e| format!("request not sent: {e}"))?;
    stream
        .flush()
        .map_err(|e| format!("request not sent: {e}"))?;

    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    reader
        .read_line(&mut line)
        .map_err(|e| format!("no answer from the service: {e}"))?;
    if line.trim().is_empty() {
        return Err("the service closed the connection without an answer".to_string());
    }
    let value =
        serde_json::from_str(&line).map_err(|e| format!("the answer was not readable: {e}"))?;
    Ok(Some(value))
}

/// The brake, from the command line.
pub fn stop_cmd(clear: bool) -> bool {
    let reply = request(&json!({"op": "stop", "clear": clear}));
    let Some(v) = reply else {
        // The service is not the only place the brake lives — that is the whole
        // point of the marker. Saying "the brake lives in it" here left the user
        // who had stopped the tool and then lost the service with no way back in.
        return stop_without_service(clear);
    };
    if v.get("ok").and_then(|b| b.as_bool()) != Some(true) {
        if v.get("err").and_then(|e| e.as_str()) == Some("unknown_op") {
            // A service from before 0.0.3 knows neither the brake nor `--pid`, and
            // it would type into the frontmost window whatever this command says.
            eprintln!("The running service is older than this command: it knows neither");
            eprintln!("the brake nor --pid, and would act on the frontmost window.");
            eprintln!("Restart it: open -a RustDive.app");
            if clear {
                // Nothing older than 0.0.3 can be latched, so only the file is left.
                return stop_without_service_at(&brake_path(), true);
            }
            // Setting the file protects the next start. Reporting a stop here would
            // be the one message that is certainly false: this service keeps going.
            let _ = set_brake_marker(&brake_path());
            eprintln!("The brake file is set for the next start — this service is not stopped.");
            return false;
        }
        eprintln!(
            "The service refused: {}",
            v.get("error").and_then(|e| e.as_str()).unwrap_or("unknown")
        );
        return false;
    }
    if clear {
        let was = v.get("cleared").and_then(|b| b.as_bool()).unwrap_or(false);
        println!(
            "{}",
            if was {
                "Released. The next action may run."
            } else {
                "The brake was not set."
            }
        );
        return true;
    }
    println!("Stopped. Nothing is pressed until `rustdive stop --clear`.");
    if v.get("durable").and_then(|d| d.as_bool()) == Some(false) {
        // Stopped in this process only: after a restart it would be as if nothing
        // had happened. That is worth a non-zero exit, not a footnote.
        eprintln!(
            "  Warning: {}",
            v.get("error")
                .and_then(|e| e.as_str())
                .unwrap_or("the brake could not be written to disk")
        );
        return false;
    }
    true
}

/// The brake without a service.
///
/// The marker is the half of the brake that does not depend on a process: it
/// outlives the service, and the direct paths read it. So the command that sets
/// it has to work when nothing is running — otherwise a user who stopped the
/// tool and then lost the service is locked out by the very file that was meant
/// to be reachable.
fn stop_without_service(clear: bool) -> bool {
    stop_without_service_at(&brake_path(), clear)
}

fn stop_without_service_at(path: &std::path::Path, clear: bool) -> bool {
    if clear {
        // "Nothing to release" and "could not release" are different facts, and
        // only the first one means the user may act again.
        return match clear_brake_marker(path) {
            Ok(was) => {
                println!(
                    "{}",
                    if was {
                        "Released. The next action may run."
                    } else {
                        "The brake was not set."
                    }
                );
                true
            }
            Err(e) => {
                eprintln!("The brake is still set ({}): {e}", path.display());
                eprintln!("Remove that file by hand, or start the service: open -a RustDive.app");
                false
            }
        };
    }
    match set_brake_marker(path) {
        Ok(()) => {
            println!(
                "Stopped. No service is running, so the brake sits on disk ({}) and blocks the next action until `rustdive stop --clear`.",
                path.display()
            );
            true
        }
        Err(e) => {
            eprintln!("The brake could not be set ({}): {e}", path.display());
            eprintln!(
                "No service runs either, so nothing can press. Start one: open -a RustDive.app"
            );
            false
        }
    }
}

/// Is the brake set?
pub fn stopped() -> Option<Value> {
    request(&json!({"op": "stopped"}))
}

/// Is a service running?
pub fn status() -> Option<Value> {
    request(&json!({"op": "ping"}))
}

/// Typing via the service.
pub fn type_text(text: &str, pid: i32) -> Result<Option<Value>, String> {
    request_guarded(&json!({"op": "type", "text": text, "pid": pid}))
}

/// One key via the service.
pub fn press_key(name: &str, pid: i32) -> Result<Option<Value>, String> {
    request_guarded(&json!({"op": "type", "key": name, "pid": pid}))
}

/// Speech recognition via the service.
pub fn speech(file: &str, locale: &str) -> Option<Value> {
    request(&json!({"op": "speech", "file": file, "locale": locale}))
}

/// `rustdive speech` — an audio file to text locally, with timing.
pub fn speech_cmd(file: &str, locale: &str) -> bool {
    match speech(file, locale) {
        Some(v) => {
            let ok = v.get("ok").and_then(Value::as_bool).unwrap_or(false);
            // The language belongs in the output: without it a transcript that
            // came back wrong looks like a broken model and not like the wrong
            // locale.
            if let Some(loc) = v.get("locale").and_then(Value::as_str) {
                let src = v.get("locale_source").and_then(Value::as_str).unwrap_or("");
                println!("Language {loc} ({src})");
            }
            if let Some(raw) = v.get("raw").and_then(Value::as_str) {
                println!("{raw}");
            }
            if let Some(err) = v.get("stderr").and_then(Value::as_str)
                && !err.is_empty()
            {
                eprintln!("{err}");
            }
            // The service reports why it could not (helper missing, file
            // unreadable, recognizer refused). That field was never read, so
            // `speech --file` exited 1 with zero bytes on both streams — a
            // failure a user cannot see is worse than one that is loud.
            if let Some(err) = v.get("error").and_then(Value::as_str) {
                eprintln!("{err}");
            }
            if !ok
                && v.get("error").is_none()
                && v.get("raw")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .is_empty()
            {
                eprintln!("Speech failed and the service gave no reason. Reply: {v}");
            }
            ok
        }
        None => {
            eprintln!("No service reachable.");
            eprintln!("Speech only works via the service — it is the program with");
            eprintln!("the identity macOS asks for microphone and recognition.");
            eprintln!("    open -a RustDive.app");
            false
        }
    }
}

/// Runs the speech helper in streaming mode and relays it line by line.
///
/// The helper is the only program with the speech permission: it sits in the
/// bundle and is signed with it. So even a file stream goes through the service,
/// not around it.
/// One session or many: the difference is a loop, not a second code path.
///
/// `follow` keeps the stream open across utterances, which is what a live
/// session needs: the caller reads one stream and gets a segment per sentence,
/// instead of reconnecting (and re-opening the microphone) between them. Each
/// segment still runs its own helper, because the helper ends on silence by
/// design — measured gap between two segments is the helper's start-up, roughly
/// a tenth of a second, and it is named in the changelog rather than hidden.
fn stream_listen(req: &Value, writer: &mut UnixStream) -> Result<(), String> {
    let follow = req.get("follow").and_then(Value::as_bool) == Some(true);
    if !follow {
        stream_listen_once(req, writer, true)?;
        return Ok(());
    }

    let total_s = req
        .get("total_s")
        .and_then(Value::as_u64)
        .unwrap_or(600)
        .clamp(5, 7200);
    let until = std::time::Instant::now() + Duration::from_secs(total_s);
    loop {
        // A silent segment in a running session is a person thinking, not a
        // failure: it is not reported as an error, and the next segment starts
        // without the caller noticing anything but time passing.
        stream_listen_once(req, writer, false)?;
        if std::time::Instant::now() >= until {
            return Ok(());
        }
    }
}

/// One utterance: start the recognizer, relay until it decides, stop it.
///
/// `Ok(true)` means a final line went out, `Ok(false)` means the deadline won.
fn stream_listen_once(
    req: &Value,
    writer: &mut UnixStream,
    report_silence: bool,
) -> Result<bool, String> {
    let file = req.get("file").and_then(|v| v.as_str()).unwrap_or("");
    let (locale, _) =
        match normalize_locale(req.get("locale").and_then(|v| v.as_str()).unwrap_or("")) {
            Some(l) => (l, "given"),
            None => locale_choice(),
        };

    let helper = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.join("rustdive-speech")))
        .ok_or("own path cannot be determined")?;
    if !helper.exists() {
        return Err(format!(
            "rustdive-speech is missing from the bundle ({})",
            helper.display()
        ));
    }

    let mut cmd = std::process::Command::new(&helper);
    if !file.is_empty() {
        cmd.arg("--file").arg(file);
    }
    // The locale goes as a flag. As a bare positional it was read as the file
    // name by the helper, and the microphone path — the one without a file — died
    // on "File not found: de-DE" before it ever reached the engine.
    cmd.arg("--locale").arg(&locale).arg("--stream");
    if req.get("fast").and_then(|v| v.as_bool()) == Some(true) {
        cmd.arg("--fast");
    }
    cmd.stdout(std::process::Stdio::piped());
    // The helper's own messages are diagnostics, not data. Piped and unread they
    // fill the pipe and block the helper that is being listened to — a deadlock in
    // the middle of a recording. Inherited, they land in the service log.
    cmd.stderr(std::process::Stdio::inherit());

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("helper cannot start: {e}"))?;
    let stdout = child.stdout.take().ok_or("helper stdout not readable")?;

    // A deadline, because a recognizer with no input never ends by itself. The
    // helper stops on silence *after* it heard something; a key pressed by
    // accident opens the microphone and sits there. Measured: five minutes after
    // a ⌃⌥Space with nobody speaking, `rustdive-speech --stream` was still
    // running and the panel still said "Listening …".
    //
    // The callers ask for their own: the HUD wants seconds, a file wants long
    // enough for the whole file.
    let max_s = req
        .get("max_s")
        .and_then(Value::as_u64)
        .unwrap_or(30)
        .clamp(1, 600);
    let deadline = std::time::Instant::now() + Duration::from_secs(max_s);

    // Read on a thread, wait with a deadline here. Blocking on `lines()` means
    // waiting for an event that may never come: a reader that cannot be
    // interrupted is not a timeout.
    let (lines_tx, lines_rx) = std::sync::mpsc::channel::<Option<Result<String, String>>>();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines() {
            let item = line.map_err(|e| format!("stream read failed: {e}"));
            if lines_tx.send(Some(item)).is_err() {
                return; // the writer side gave up, nobody reads this any more
            }
        }
        let _ = lines_tx.send(None);
    });

    let mut saw_final = false;
    let mut timed_out = false;
    let mut failure: Option<String> = None;
    loop {
        let left = deadline.saturating_duration_since(std::time::Instant::now());
        if left.is_zero() {
            timed_out = true;
            break;
        }
        match lines_rx.recv_timeout(left) {
            Ok(Some(Ok(line))) => {
                if line.trim().is_empty() {
                    continue;
                }
                // The field, not a substring of the serialization: a different
                // key order would otherwise turn a good result into "no result" —
                // and then the next line blames the permission.
                if serde_json::from_str::<Value>(&line)
                    .map(|v| v.get("final").and_then(Value::as_bool) == Some(true))
                    .unwrap_or(false)
                {
                    saw_final = true;
                }
                let mut text = line;
                text.push('\n');
                if let Err(e) = writer
                    .write_all(text.as_bytes())
                    .and_then(|()| writer.flush())
                {
                    // The caller closed the socket. The helper must not keep
                    // recording for nobody.
                    failure = Some(format!("stream not writable: {e}"));
                    break;
                }
            }
            Ok(Some(Err(e))) => {
                failure = Some(e);
                break;
            }
            Ok(None) => break, // the helper ended on its own
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                timed_out = true;
                break;
            }
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }

    if let Some(e) = failure {
        let _ = child.kill();
        let _ = child.wait();
        return Err(e);
    }

    if timed_out {
        let _ = child.kill();
        let _ = child.wait();
        let reason = format!("no result within {max_s} s — the microphone heard nothing");
        // Said to the caller as an event, so a HUD can show why the panel went
        // quiet instead of looking broken. Returned as `Ok` because the error is
        // already on the wire: returning `Err` as well put the same sentence in
        // the socket twice, once as an event and once as the dispatcher's reply.
        //
        // In a follow session this is silence, not an error, and saying it every
        // time would fill the stream with a complaint about nothing.
        if report_silence {
            let line = json!({"ok": false, "final": true, "error": &reason}).to_string() + "\n";
            let _ = writer
                .write_all(line.as_bytes())
                .and_then(|()| writer.flush());
        }
        eprintln!("listen: {reason}");
        return Ok(false);
    }

    let status = child.wait().map_err(|e| e.to_string())?;
    if !saw_final {
        // No final line means the caller would wait forever. Its absence is the
        // finding, not something to paper over.
        return Err(format!("helper ended without a result (status {status})"));
    }
    Ok(true)
}

/// `rustdive listen` — speech while it happens.
///
/// The difference to `speech` is not the output but the time: partial results
/// arrive while the sentence is still being spoken, so a caller can act on what
/// it has instead of waiting for the full stop.
///
/// `interrupt` is the one mode in which a sentence does not become a goal. In a
/// live session a chain is usually running while somebody speaks, and a goal said
/// into that would act on a screen the chain has already changed. "Stop" is the
/// one instruction that is valid at any moment of any chain, so an utterance
/// there does exactly that — and nothing else. Without the flag this function
/// behaves as before, word for word.
pub fn listen(
    file: Option<&str>,
    locale: &str,
    act: Option<i32>,
    confirm: bool,
    json: bool,
    follow: bool,
    interrupt: bool,
) -> bool {
    let path = socket_path();
    let Ok(mut stream) = UnixStream::connect(&path) else {
        eprintln!("No service. Start: open -a RustDive.app");
        eprintln!("Speech only works through the service: it is the program with");
        eprintln!("the identity macOS asks for the microphone.");
        return false;
    };
    let _ = stream.set_read_timeout(Some(Duration::from_secs(300)));

    // `RUSTDIVE_FAST` fills a file at once instead of at the speed of speech.
    // It exists to answer one question with a measurement: whether the
    // recognizer loses the first word because it is still attaching, or because
    // the streaming API drops the onset.
    let fast = std::env::var("RUSTDIVE_FAST").is_ok();
    // The service enforces the deadline; the caller names it. A file needs room
    // for the whole file, a microphone needs a bound: a key pressed by accident
    // must not hold the microphone until someone notices.
    let max_s = if file.is_some() { 180 } else { 30 };
    let req = json!({
        "op": "listen",
        "file": file.unwrap_or(""),
        "locale": locale,
        "fast": fast,
        "max_s": max_s,
        // A live session: the service keeps the stream open and starts a new
        // segment after every utterance instead of closing the connection.
        "follow": follow,
        "total_s": if follow { 600 } else { max_s }
    });
    let mut text = req.to_string();
    text.push('\n');
    if stream.write_all(text.as_bytes()).is_err() || stream.flush().is_err() {
        eprintln!("Request not writable.");
        return false;
    }

    let started = std::time::Instant::now();
    let mut final_text = String::new();
    let mut got_final = false;
    let mut partials = 0usize;
    let mut segments = 0usize;
    let mut interrupts = 0usize;
    let mut last_error: Option<String> = None;

    for line in BufReader::new(stream).lines() {
        let Ok(line) = line else {
            // A read error is not an empty recognizer. Saying nothing about it
            // sends the user to the permission dialog for a closed socket.
            eprintln!("The stream could not be read: the service closed it.");
            break;
        };
        let Ok(v) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        // A service from before this command existed answers this way and then
        // goes quiet: without this the caller waits for the whole read timeout.
        if v.get("err").and_then(|e| e.as_str()) == Some("unknown_op") {
            eprintln!(
                "The running service does not know `listen` — it is older than this command."
            );
            eprintln!("Restart it: open -a RustDive.app");
            return false;
        }
        let is_final = v.get("final").and_then(Value::as_bool) == Some(true);
        let heard = v.get("text").and_then(|v| v.as_str()).unwrap_or("");

        if v.get("ok").and_then(Value::as_bool) == Some(false) {
            let message = v
                .get("error")
                .and_then(|v| v.as_str())
                .unwrap_or("speech failed without a reason")
                .to_string();
            if json {
                println!("{}", json!({"event": "error", "error": message}));
            } else {
                eprintln!("{message}");
            }
            last_error = Some(message);
            if is_final {
                break;
            }
            continue;
        }

        if is_final {
            final_text = heard.to_string();
            got_final = true;
            segments += 1;
            if follow {
                // One line per sentence, and the stream stays open. The
                // alternative — reconnect per sentence — is what a caller would
                // have to write by hand, and it would show the microphone being
                // re-opened between two words.
                let at_ms = started.elapsed().as_secs_f64() * 1000.0;
                // An empty final is silence, not a sentence: there is nothing to
                // interrupt with, and writing a marker for it would end a step
                // nobody spoke about.
                if interrupt && !final_text.trim().is_empty() {
                    interrupts += 1;
                    let done = stop_once();
                    if json {
                        // One line that says both things: what was heard and what
                        // it did. A caller that reads only `event` loses nothing,
                        // and a caller that reads the text keeps the transcript.
                        println!(
                            "{}",
                            json!({
                                "event": "interrupt",
                                "text": final_text,
                                "did": if done.is_ok() { "stop --once" } else { "nothing" },
                                "ok": done.is_ok(),
                                "error": done.err(),
                                "segment": segments,
                                "ms": (at_ms * 10.0).round() / 10.0
                            })
                        );
                    } else {
                        println!("{final_text}");
                        match &done {
                            Ok(()) => println!(
                                "  Interrupt: the step in flight ends at its next look — no brake was set"
                            ),
                            Err(e) => eprintln!("  Interrupt not written: {e}"),
                        }
                    }
                    // The stream stays open on purpose: the second "stop" a person
                    // says must land as well, and a chain that is already stopping
                    // is exactly when somebody says it again.
                    continue;
                }
                if json {
                    println!(
                        "{}",
                        json!({
                            "event": "final",
                            "text": final_text,
                            "segment": segments,
                            "ms": (at_ms * 10.0).round() / 10.0
                        })
                    );
                } else if !final_text.trim().is_empty() {
                    println!("{final_text}");
                }
                if act.is_some() {
                    // Refused in `main` before the socket; kept here as a second
                    // door: acting on every segment of a live session is a
                    // different product, not a flag.
                    break;
                }
                continue;
            }
            break;
        }

        partials += 1;
        if json {
            // One event per line and nothing else: a caller that reads this
            // stream cannot separate prose from events. `Listening` is the
            // empty partial, which the recognizer sends before it hears a word.
            println!("{}", json!({"event": "partial", "text": heard}));
        } else if heard.is_empty() {
            println!("Listening …");
        } else {
            println!("  {heard}");
        }
    }

    let total_ms = started.elapsed().as_secs_f64() * 1000.0;
    if !got_final {
        let reason = last_error.unwrap_or_else(|| {
            "the stream ended without a result — the recognizer gave nothing back".to_string()
        });
        if json {
            println!("{}", json!({"event": "error", "error": reason}));
        } else if reason.starts_with("the stream ended") {
            eprintln!("The stream ended without a result — the recognizer gave nothing back.");
            eprintln!("If nothing was heard: System Settings → Privacy & Security →");
            eprintln!("Microphone and Speech Recognition, then `rustdive listen` again.");
        } else {
            // The helper said why. Repeating it is more useful than guessing at a
            // permission that is probably fine.
            eprintln!("No result: {reason}");
        }
        return false;
    }

    if json {
        println!(
            "{}",
            json!({
                "event": "final",
                "text": final_text,
                "partials": partials,
                // Only a live session with `--interrupt` reaches 1 or more: the
                // number is what tells a caller that a step was ended from here
                // and not by its own chain.
                "interrupts": interrupts,
                "ms": total_ms
            })
        );
    } else {
        println!("Hearing  {partials} partial result(s) · {total_ms:.0} ms");
        println!("Text     {final_text:?}");
        if interrupts > 0 {
            println!("Interrupts {interrupts}");
        }
    }

    let Some(pid) = act else {
        return true;
    };
    if final_text.trim().is_empty() {
        eprintln!("Nothing was recognized — nothing acts.");
        return false;
    }
    println!();
    crate::run::run(pid, final_text.trim(), confirm, 180)
}

/// The permission state of the service, not the own one.
pub fn trust(prompt: bool) -> Option<Value> {
    request(&json!({"op": "trust", "prompt": prompt}))
}

/// `rustdive trust` — what the service may do, and what it lacks.
///
/// The command is called `trust` and not `permissions`, because the question is
/// not which rights exist but whether one trusts this program. The answer is in
/// the system, not here — this command only reads it and says what to do when
/// it is missing.
pub fn trust_cmd(prompt: bool) -> bool {
    let Some(v) = trust(prompt) else {
        eprintln!("No service reachable.");
        eprintln!("Start:     open -a RustDive.app");
        eprintln!("Without bundle: rustdive serve &");
        return false;
    };

    let ax = v
        .get("accessibility")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let screen = v
        .get("screen_recording")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let path = v.get("path").and_then(Value::as_str).unwrap_or("?");
    let pid = v.get("pid").and_then(Value::as_i64).unwrap_or(0);
    let bundle = v.get("bundle").and_then(Value::as_str);

    match bundle {
        Some(b) => println!("Service  {b}  (pid {pid})"),
        None => println!("Service  {path}  (pid {pid}, no bundle)"),
    }
    println!();
    println!(
        "Accessibility      {}",
        if ax { "granted" } else { "missing" }
    );
    println!(
        "Screen recording   {}",
        if screen { "granted" } else { "missing" }
    );
    let mic = v.get("microphone").and_then(Value::as_str).unwrap_or("?");
    let speech = v.get("speech").and_then(Value::as_str).unwrap_or("?");
    println!("Microphone         {mic}");
    println!("Speech recognition {speech}");

    // Voice is reported before anything can return: a report that stops early on
    // the two rights it needs stayed silent about the one a person is about to
    // rely on. "Not asked" and "denied" also lead to different places, so the
    // state is named instead of being folded into a yes or no.
    if mic != "granted" || speech != "granted" {
        println!();
        println!("Voice  {mic} microphone, {speech} speech. Talking to the machine needs");
        println!("       both, and only the first sentence asks for them:");
        println!("           rustdive listen");
    }

    // Screen recording is needed only by the pixel path, which is the fallback for
    // what the tree cannot see, and voice is optional entirely. Neither makes the
    // program untrustworthy, so neither fails this report.
    if ax && screen {
        return true;
    }

    println!();
    if bundle.is_some() && !prompt {
        println!("The service runs in a bundle. So it asks itself:");
        println!("    rustdive trust --ask");
        println!("That shows the system dialog. Without it the program waits for a");
        println!("permission that was never requested.");
    } else if bundle.is_none() {
        println!("The service runs without a bundle. Then its permission hangs on the");
        println!("program that started it — from a terminal, that means the terminal,");
        println!("not RustDive. A permission of its own needs the bundle:");
        println!("    scripts/package.sh");
        println!("    open -a RustDive.app");
    } else {
        println!("The dialog was shown. If the permission is still missing, it is");
        println!("now to be granted in System Settings:");
        println!("    Privacy & Security > Accessibility > RustDive");
        println!();
        println!("Then restart the service — a running process does not notice the");
        println!("permission by itself:");
        println!("    pkill -f 'RustDive.app/Contents/MacOS/RustDive' && open -a RustDive.app");
    }

    false
}

/// `rustdive ask` — a request to the service, with a measured round trip.
///
/// This command is the proof that the service is worth something: it does
/// exactly what `plan` can do, but without a process start and without a new
/// connection. The time shown here is the one that counts in operation.
pub fn ask(pid: i32, goal: &str, semantic: bool, top: usize) -> bool {
    if status().is_none() {
        eprintln!("No service. Start: rustdive serve");
        eprintln!("(Without a service this also works: rustdive plan --pid {pid} {goal:?})");
        return false;
    }

    let t0 = std::time::Instant::now();
    let reply = request(&json!({
        "op": "plan", "pid": pid, "goal": goal, "semantic": semantic, "top": top
    }));
    let round_ms = t0.elapsed().as_secs_f64() * 1000.0;

    let Some(reply) = reply else {
        eprintln!("The service did not answer.");
        return false;
    };
    if reply.get("ok").and_then(|v| v.as_bool()) != Some(true) {
        eprintln!(
            "Service reports: {}",
            reply
                .get("error")
                .and_then(|v| v.as_str())
                .unwrap_or("unknown")
        );
        return false;
    }

    println!(
        "Round trip {round_ms:.1} ms · of that seeing {:.1} ms · ranking {:.0} µs",
        reply["capture_ms"].as_f64().unwrap_or(0.0),
        reply["rank_us"].as_f64().unwrap_or(0.0)
    );
    println!();

    if let Some(p1) = reply.get("path1").and_then(|v| v.as_array()) {
        if p1.is_empty() {
            println!("Path 1   no literal match");
        } else {
            println!("Path 1   heuristic");
            for (i, c) in p1.iter().enumerate() {
                println!(
                    "{}. [{:>3}] {} {:?} · {}",
                    i + 1,
                    c["score"].as_i64().unwrap_or(0),
                    c["role"].as_str().unwrap_or("").trim_start_matches("AX"),
                    c["label"].as_str().unwrap_or(""),
                    c["risk"].as_str().unwrap_or("")
                );
                println!("        id {}", c["id"].as_u64().unwrap_or(0));
            }
        }
    }

    if let Some(p2) = reply.get("path2") {
        println!();
        if p2["ok"].as_bool() == Some(true) {
            println!(
                "Path 2   {} candidates · {:.1} ms · dimension {}",
                p2["pool"].as_u64().unwrap_or(0),
                p2["call_ms"].as_f64().unwrap_or(0.0),
                p2["dim"].as_u64().unwrap_or(0)
            );
            for (i, h) in p2["hits"].as_array().into_iter().flatten().enumerate() {
                println!(
                    "{}. [{:.3}] {} {:?}",
                    i + 1,
                    h["score"].as_f64().unwrap_or(0.0),
                    h["role"].as_str().unwrap_or("").trim_start_matches("AX"),
                    h["label"].as_str().unwrap_or("")
                );
                println!("        id {}", h["id"].as_u64().unwrap_or(0));
            }
            println!(
                "Confidence margin {:.3} · {}",
                p2["margin"].as_f64().unwrap_or(0.0),
                if p2["confident"].as_bool() == Some(true) {
                    "confident"
                } else {
                    "too close — I do not act"
                }
            );
        } else {
            println!(
                "Path 2   not available: {}",
                p2["error"].as_str().unwrap_or("unknown")
            );
        }
    }

    true
}

/// `rustdive status` — is the service running, and what does it know.
pub fn status_cmd() -> bool {
    match status() {
        Some(v) => {
            println!(
                "Service  running · version {}",
                v["version"].as_str().unwrap_or("?")
            );
            println!("Socket   {}", socket_path().display());
            println!("Apps     {} attached", v["apps"].as_u64().unwrap_or(0));
            println!(
                "Captures {} since start",
                v["captures"].as_u64().unwrap_or(0)
            );
            match v.get("model").and_then(|m| m.as_str()) {
                Some(m) => println!("Model    {m}"),
                None => println!("Model    none loaded yet"),
            }
            // The warm-up is a state, not a success message. "still warming" is
            // something else than "warm", and both are something else than
            // "skipped".
            let warm = v.get("warm").and_then(|w| w.as_str()).unwrap_or("");
            println!(
                "Path 2   {}",
                if warm.is_empty() {
                    "still warming"
                } else {
                    warm
                }
            );
            if let Some(c) = v.get("cache") {
                println!(
                    "Cache    {} hits · {} misses",
                    c["hits"].as_u64().unwrap_or(0),
                    c["misses"].as_u64().unwrap_or(0)
                );
            }
            true
        }
        None => {
            println!("Service  not running ({})", socket_path().display());
            println!();
            println!("Start: rustdive serve");
            println!("Without a service, dump, plan, press and run keep working,");
            println!("only with one connection setup per call instead of once.");
            false
        }
    }
}

/// Pressing via the service, with the gate.
///
/// Separate from `ask`, because one asks and the other acts. Whoever calls
/// `ask` instead of `press` by mistake has broken nothing.
///
/// `generation` is the tree the caller last saw: `capture` and `resolve` hand
/// one out with every snapshot they return. Quoted back here, the press stands
/// on that tree instead of reading the window a second time. Measured on a
/// 633-node Finder window, the press round trip on the leg where the list is on
/// screen falls from 472–506 ms to 161–169 ms, and the command end to end from
/// 661.9 to 529.2 ms p50 (docs/measurements/latency.md §5.1). Without a
/// generation the service walks exactly as before — the field is optional on the
/// wire, so an older client keeps working. The service still revalidates the one
/// node it is about to press before it presses, so a stale generation can cost
/// time, never correctness.
pub fn press(pid: i32, id: u64, confirm: bool, generation: Option<u64>) -> Option<Value> {
    request(&press_request(pid, id, confirm, generation, None))
}

/// The press request as it goes on the wire — the generation only when there
/// is one, the settle budget only when the caller has an opinion about it.
///
/// Split out of `press` so the wire shape can be tested without a socket: that
/// an absent generation produces the old request field for field, and a present
/// one adds exactly one field.
fn press_request(
    pid: i32,
    id: u64,
    confirm: bool,
    generation: Option<u64>,
    settle_ms: Option<u64>,
) -> Value {
    let mut req = json!({
        "op": "press", "pid": pid, "id": id, "confirm": confirm
    });
    if let Some(ms) = settle_ms {
        req["settle_ms"] = json!(ms);
    }
    // `RUSTDIVE_COLD` is the control for the measurement: the same binary on
    // the old wire, a press that has to walk again. Precedent is `RUSTDIVE_FAST`
    // in `probe`. Only this request builder reads it, so nothing else moves.
    if let Some(g) = generation.filter(|_| !cold()) {
        req["gen"] = json!(g);
    }
    if let Some(ms) = ceiling_override() {
        req["ceiling_ms"] = json!(ms);
    }
    req
}

/// The ceiling a caller insists on, or `None` for the service's own.
///
/// `RUSTDIVE_CEILING` exists for the same reason as `RUSTDIVE_COLD`: one binary
/// has to be able to take both columns of a before/after. Before there was a
/// ceiling, the retry always ran; a ceiling high enough to always fit reproduces
/// that exactly, without a second build.
fn ceiling_override() -> Option<u64> {
    std::env::var("RUSTDIVE_CEILING")
        .ok()
        .and_then(|v| v.trim().parse().ok())
}

/// True when the caller asked for the shape without a tree handle.
///
/// Exists so the before/after columns in the latency sheet can be taken with
/// one binary and one fixture instead of two builds.
fn cold() -> bool {
    std::env::var_os("RUSTDIVE_COLD").is_some_and(|v| !v.is_empty())
}

// ------------------------------------------------- run via the service

/// Runs `run` via the service.
///
/// `None` means: no service reachable, the caller should take the direct path.
/// `Some(result)` means: done, green or red.
///
/// Why this is necessary: `run` is the only command that completes a task, and
/// it was the only one that went past the service. Measured, a snapshot costs
/// 3 to 8 ms in the service and 37 ms from the CLI — the difference is the
/// connection setup to each app, which the service pays once. A proof that only
/// holds for `ask` does not hold for the tool.
pub fn run_via_daemon(pid: i32, goal: &str, confirm: bool, settle_ms: u64) -> Option<bool> {
    // Transport, no ranking of its own: the service resolves, the caller
    // displays. Before, a second selection stood here (first path 1 hit,
    // otherwise path 2 on confidence) — the same rule as in `run`, only written
    // a second time and over JSON instead of over nodes.
    let t0 = std::time::Instant::now();
    let antwort = request(&json!({
        "op": "resolve",
        "pid": pid,
        "goal": goal,
    }))?;
    let round_ms = t0.elapsed().as_secs_f64() * 1000.0;

    if antwort.get("ok").and_then(|v| v.as_bool()) != Some(true) {
        eprintln!(
            "Service reports: {}",
            antwort
                .get("error")
                .and_then(|v| v.as_str())
                .unwrap_or("unknown")
        );
        return Some(false);
    }

    println!(
        "Seeing  {:.1} ms (service) · ranking {:.0} µs · round trip {round_ms:.1} ms",
        antwort["capture_ms"].as_f64().unwrap_or(0.0),
        antwort["rank_us"].as_f64().unwrap_or(0.0),
    );
    if let Some(phrases) = antwort.get("expanded").and_then(|v| v.as_array())
        && !phrases.is_empty()
    {
        let list: Vec<String> = phrases
            .iter()
            .filter_map(|p| p.as_str().map(str::to_string))
            .collect();
        let label = antwort
            .get("expand_label")
            .and_then(|v| v.as_str())
            .unwrap_or("model");
        println!(
            "Expand   {} phrasing(s) from {label} · {}",
            list.len(),
            list.join(" / ")
        );
    }

    let ziel = antwort.get("target").filter(|t| !t.is_null());

    let Some(target) = ziel else {
        println!("Target not found: {goal:?}");
        match antwort.get("miss") {
            Some(miss) => println!("{}", miss_note(miss)),
            None => println!("path 2 was not asked."),
        }
        return Some(false);
    };

    let id = target["id"].as_u64().unwrap_or(0);
    let risk = target["risk"].as_str().unwrap_or("unknown");
    let decision = target["decision"].as_str().unwrap_or("ask");
    // The tree the resolve ranked this target on. Sent along, the press stands
    // on it instead of reading the window again — the second walk was the
    // whole price of a press through the service.
    let generation = antwort.get("gen").and_then(Value::as_u64);

    println!(
        "Target   {} {:?}",
        target["role"].as_str().unwrap_or(""),
        target["label"].as_str().unwrap_or("")
    );
    println!("Source   {}", target["source"].as_str().unwrap_or(""));
    println!("Risk     {risk}");

    // The gate stands before the dry run, not behind it. Before, the same
    // command ended with exit 1 directly and with exit 0 via the service — an
    // automation watching the exit code would never have noticed the difference.
    //
    // The decision is made on the verdict, not on the text: here stood
    // `risk == "irreversible"` against a tag that used to be called "irreversibel" —
    // the condition was never true for irreversible targets, and only the
    // service one level deeper stopped them. The verdict now comes finished
    // from `task::resolve` and is the same on both paths.
    if decision == "preview" || decision == "ask" {
        // Three different reasons used to share one sentence, so "Drucken …"
        // read as "not speculative" although it was simply greyed out.
        if target["enabled"].as_bool() == Some(false) {
            eprintln!("Gate: the item is disabled — pressing it would do nothing.");
        } else if decision == "ask" {
            eprintln!("Gate: {risk} is unknown — I ask instead of guessing.");
        } else {
            eprintln!("Gate: preview — {risk} is not reversible.");
        }
        if confirm {
            eprintln!("--confirm does not lift this.");
        } else {
            eprintln!("Without --confirm nothing happens.");
        }
        return Some(false);
    }

    if !confirm {
        println!();
        println!("Dry run. With --confirm it presses.");
        return Some(true);
    }

    // ---- Acting, with the postcondition in the service
    let t1 = std::time::Instant::now();
    let reply = request(&press_request(pid, id, true, generation, Some(settle_ms)));
    let total_ms = t1.elapsed().as_secs_f64() * 1000.0;

    // If the reply is lost, the outcome is unknown — and then it must NOT fall
    // back to the direct path. The service has already pressed at this point; a
    // second attempt would be a second message, sent twice. Better an honest
    // "do not know" than a double effect.
    let Some(done) = reply else {
        eprintln!("The service received the order and then did not answer.");
        eprintln!("Whether it pressed is unknown. I do not repeat it,");
        eprintln!("because a second press would be a second effect.");
        eprintln!("Check with: rustdive replay");
        return Some(false);
    };

    // `ok` means "it worked". An action that was sent and changed nothing is
    // not the same as one that never went out — and both are not the same as
    // one the gate refused. Whoever summarizes the three as "error" has lost
    // the interesting case.
    if let Some(err) = done.get("error").and_then(|v| v.as_str()) {
        eprintln!("Nothing pressed: {err}");
        return Some(false);
    }

    println!(
        "Action   {} in {:.1} ms · posted {}",
        done["action"].as_str().unwrap_or(""),
        done["act_ms"].as_f64().unwrap_or(0.0),
        done["performed"].as_bool().unwrap_or(false),
    );
    // What the press stood on. The generation is only worth its field if the
    // answer to "did the press walk again" is in the output and not in a claim
    // — so the service's own verdict on its cache goes on screen, both ways.
    if done["reused"].as_bool() == Some(true) {
        println!(
            "  Tree   generation {} · {:.1} ms old · no second walk",
            done["gen"].as_u64().unwrap_or(0),
            done["gen_age_ms"].as_f64().unwrap_or(0.0),
        );
    } else {
        println!("  Tree   read again · the generation did not apply");
    }
    println!(
        "  Verify {:.1} ms reading · {} tree(s) · {} probe(s) · {:.0} ms waiting",
        done["verify_read_ms"].as_f64().unwrap_or(0.0),
        done["verify_walks"].as_u64().unwrap_or(0),
        done["verify_probes"].as_u64().unwrap_or(0),
        done["verify_waited_ms"].as_f64().unwrap_or(0.0),
    );
    // A red verdict on a clickable element is retried once as a click at the
    // element's centre, and that second attempt runs its own verdict. The reply
    // counts the earlier attempts in its walk total but reports only the last
    // one's read time, so without this line the stages look cheaper than the
    // round trip they sit in. Say it, do not let the arithmetic lie.
    // `fallback` is a key of every reply, `null` when no click went out — so the
    // question is whether there is a value, not whether there is a field. It read
    // `is_some()` and claimed a retry on presses that never clicked.
    if done.get("fallback").is_some_and(|v| !v.is_null()) {
        println!("  Retry  clicked the centre and verified again — two verdicts in this press");
    }
    // The stages, in the order they were paid, against the ceiling they were paid
    // under. A red that a ceiling produced is not the same red as an app that
    // refused, and only this line tells them apart.
    println!(
        "  Stages act {:.1} · verdict {:.1} · probe {:.1} · click {:.1} · retry {:.1} · spent {:.1} of {} ms",
        done["act_ms"].as_f64().unwrap_or(0.0),
        done["verdict_ms"].as_f64().unwrap_or(0.0),
        done["click_probe_ms"].as_f64().unwrap_or(0.0),
        done["click_ms"].as_f64().unwrap_or(0.0),
        done["retry_verdict_ms"].as_f64().unwrap_or(0.0),
        done["spent_ms"].as_f64().unwrap_or(0.0),
        done["ceiling_ms"].as_u64().unwrap_or(0),
    );
    if let Some(reason) = done.get("cut_reason").and_then(Value::as_str) {
        println!("  Ceiling {reason}");
    }
    // A click that was not sent has a reason of its own, and it is not the
    // ceiling: the element moved, stopped answering, or the app was not in front.
    if let Some(reason) = done.get("no_click").and_then(Value::as_str) {
        println!("  No click  {reason}");
    }
    println!(
        "  Intent {} · exact {} · target node {} · focus {}",
        if done["intent_changed"].as_bool() == Some(true) {
            "changed"
        } else {
            "equal"
        },
        if done["exact_changed"].as_bool() == Some(true) {
            "changed"
        } else {
            "equal"
        },
        if done["node_gone"].as_bool() == Some(true) {
            "gone"
        } else {
            "still there"
        },
        if done["focus_changed"].as_bool() == Some(true) {
            "changed"
        } else {
            "equal"
        },
    );
    if let Some(j) = done.get("journal").and_then(|v| v.as_str())
        && j != "ok"
    {
        eprintln!("Journal: {j} — this step is not proven.");
    }

    // Two numbers, both honest: the press alone, and what the service spent
    // from the resolve to the verdict. Neither includes process start — the
    // end-to-end figure in docs/measurements/latency.md is taken from outside.
    let seen_ms = round_ms + total_ms;
    if done["green"].as_bool() == Some(true) {
        println!(
            "Result green — the action took effect. ({total_ms:.1} ms press · {seen_ms:.1} ms resolve to verdict)"
        );
        Some(true)
    } else if done.get("cut").and_then(Value::as_str).is_some()
        || done.get("no_click").and_then(Value::as_str).is_some()
    {
        // The retry never went out — the ceiling had no room for it, or the probe
        // refused to aim. Either way the app was never given the click a person
        // would have tried, so this is a red without a proof of failure.
        println!(
            "Result red — unproven: the click was never tried, so nothing here \
             proves the app refused. ({total_ms:.1} ms press · {seen_ms:.1} ms resolve to verdict)"
        );
        Some(false)
    } else {
        println!(
            "Result red — silent no-op. That is the case a click without a \
             postcondition does not notice. ({total_ms:.1} ms press · {seen_ms:.1} ms resolve to verdict)"
        );
        Some(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The ceiling decides one question and only one: does another blocking
    /// read fit? Everything else — the action, the verdict — has already been
    /// paid or cannot be skipped.
    #[test]
    fn the_ceiling_takes_a_read_only_when_it_fits() {
        // A green press on the fixture window: 445 ms spent, 40 ms read left.
        assert!(fits(445.0, 40.0, PRESS_CEILING_MS));
        // A red press on the same window: 470 ms spent, and the read is the
        // cheapest this request has seen.
        assert!(!fits(470.0, 371.0, PRESS_CEILING_MS));
        // Exactly at the ceiling still fits: the ceiling is a bound, not a hint.
        assert!(fits(300.0, 400.0, PRESS_CEILING_MS));
        assert!(!fits(300.0, 401.0, PRESS_CEILING_MS));
        // Nothing measured, nothing cut: a cut on an unknown price would turn a
        // working fallback into a red.
        assert!(fits(600.0, 0.0, PRESS_CEILING_MS));
    }

    /// The click lands on the rectangle the probe just reported, or it does not
    /// land. The one thing it may never do is click a frame that a verdict's worth
    /// of time has aged.
    #[test]
    fn the_click_aims_at_the_rectangle_the_probe_reported() {
        use rustdive_mac::ax::Drift;
        let known = rustdive_core::Rect::new(100.0, 200.0, 80.0, 40.0);
        let moved = rustdive_core::Rect::new(100.0, 400.0, 80.0, 40.0);

        // Unchanged: the middle of the rectangle the tree knew, in points.
        assert_eq!(
            aim_point(Some(Drift::Same), known, Some(moved), 2.0),
            Ok((70.0, 110.0))
        );
        // Moved: the live rectangle, never the aged one.
        assert_eq!(
            aim_point(Some(Drift::Moved), known, Some(moved), 2.0),
            Ok((70.0, 210.0))
        );
        // Moved and frame-less: nothing to aim at.
        assert!(aim_point(Some(Drift::Moved), known, None, 2.0).is_err());
        // Another element, or no answer: no click, and the reason says which.
        assert!(aim_point(Some(Drift::Changed), known, Some(moved), 2.0).is_err());
        assert!(aim_point(None, known, Some(moved), 2.0).is_err());
        // An empty rectangle is not a target.
        assert!(
            aim_point(
                Some(Drift::Same),
                rustdive_core::Rect::new(5.0, 5.0, 0.0, 0.0),
                None,
                1.0
            )
            .is_err()
        );
    }

    /// The estimate is the cheapest read of the request, not the largest: a tree
    /// that shrank under the press would otherwise be priced like the tree it was.
    #[test]
    fn the_estimate_is_the_cheapest_read_not_the_largest() {
        // Finder's view toggle, icon to list: the walk was the small icon view,
        // the verdict read the list.
        assert_eq!(read_estimate(Some(42.0), 340.0), 42.0);
        // The sort column: walk and read are the same 634-node window.
        assert_eq!(read_estimate(Some(371.0), 470.0), 371.0);
        // A reused tree is no price at all, so only the verdict's read counts.
        assert_eq!(read_estimate(None, 470.0), 470.0);
        // Nothing measured stays nothing measured.
        assert_eq!(read_estimate(Some(0.0), 0.0), 0.0);
    }

    /// The old wire has to survive untouched: a caller without a generation
    /// must produce exactly the request the service understood before, or the
    /// fallback is a promise and not a fact.
    #[test]
    fn a_press_without_a_generation_sends_the_old_request() {
        let old = press_request(7, 42, true, None, None);
        let obj = old.as_object().expect("object");
        assert_eq!(obj.len(), 4, "{old}");
        for key in ["op", "pid", "id", "confirm"] {
            assert!(old.get(key).is_some(), "{key} missing in {old}");
        }
        assert!(old.get("gen").is_none(), "{old}");
        assert!(old.get("settle_ms").is_none(), "{old}");
    }

    /// The generation travels as one extra field and nothing is renamed, so a
    /// service from before this change reads the same request it always read.
    #[test]
    fn a_press_with_a_generation_adds_one_field() {
        let old = press_request(7, 42, true, None, Some(120));
        let warm = press_request(7, 42, true, Some(3), Some(120));
        for key in ["op", "pid", "id", "confirm", "settle_ms"] {
            assert_eq!(warm[key], old[key], "{key} changed");
        }
        // `RUSTDIVE_COLD` is the measurement control and may be set in the
        // shell that runs the suite; then dropping the generation is right.
        if cold() {
            assert!(warm.get("gen").is_none(), "{warm}");
        } else {
            assert_eq!(warm["gen"], json!(3), "{warm}");
        }
    }

    #[test]
    fn socket_lives_in_the_user_directory_not_in_tmp() {
        let p = socket_path();
        let s = p.to_string_lossy();
        assert!(s.ends_with("rustdive.sock"), "{s}");
        // A fixed path in /tmp would be reachable for other accounts. The old
        // test let exactly that through, because it accepted "or /tmp" — it
        // claimed the opposite of what it checked.
        assert!(!s.starts_with("/tmp/"), "not in /tmp: {s}");
    }

    #[test]
    fn unknown_operation_is_reported_not_swallowed() {
        let mut state = State {
            handles: HashMap::new(),
            tick: 0,
            embedder: None,
            scale: rustdive_core::Scale::new(2.0),
            captures: 0,
            journal: Journal::new(),
            journal_path: std::env::temp_dir().join("rustdive-test.jsonl"),
            journal_state: "ok".into(),
            snapshots: HashMap::new(),
            next_gen: 0,
            menus: HashMap::new(),
            expand: HashMap::new(),
            warm_state: String::new(),
            kill: rustdive_core::KillSwitch::new(),
        };
        let r = dispatch(&json!({"op": "doesnotexist"}), &mut state);
        assert_eq!(r["ok"], json!(false));
        assert!(r["error"].as_str().unwrap_or("").contains("doesnotexist"));
    }

    /// The branch must exist and answer cleanly without pid — otherwise `run`
    /// via the service fails on an unknown operation.
    #[test]
    fn resolve_without_pid_is_an_error_and_no_crash() {
        let mut state = State {
            handles: HashMap::new(),
            tick: 0,
            embedder: None,
            scale: rustdive_core::Scale::new(2.0),
            captures: 0,
            journal: Journal::new(),
            journal_path: std::env::temp_dir().join("rustdive-test.jsonl"),
            journal_state: "ok".into(),
            snapshots: HashMap::new(),
            next_gen: 0,
            menus: HashMap::new(),
            expand: HashMap::new(),
            warm_state: String::new(),
            kill: rustdive_core::KillSwitch::new(),
        };
        let r = dispatch(&json!({"op": "resolve"}), &mut state);
        assert_eq!(r["ok"], json!(false));
        assert!(r["error"].as_str().unwrap_or("").contains("pid"));
    }

    #[test]
    fn missing_pid_is_an_error_and_no_crash() {
        let mut state = State {
            handles: HashMap::new(),
            tick: 0,
            embedder: None,
            scale: rustdive_core::Scale::new(2.0),
            captures: 0,
            journal: Journal::new(),
            journal_path: std::env::temp_dir().join("rustdive-test.jsonl"),
            journal_state: "ok".into(),
            snapshots: HashMap::new(),
            next_gen: 0,
            menus: HashMap::new(),
            expand: HashMap::new(),
            warm_state: String::new(),
            kill: rustdive_core::KillSwitch::new(),
        };
        let r = dispatch(&json!({"op": "capture"}), &mut state);
        assert_eq!(r["ok"], json!(false));
        assert!(r["error"].as_str().unwrap_or("").contains("pid"));
    }

    fn leerer_zustand() -> State {
        State {
            handles: HashMap::new(),
            tick: 0,
            embedder: None,
            scale: rustdive_core::Scale::new(2.0),
            captures: 0,
            journal: Journal::new(),
            journal_path: std::env::temp_dir().join("rustdive-test.jsonl"),
            journal_state: "ok".into(),
            snapshots: HashMap::new(),
            next_gen: 0,
            menus: HashMap::new(),
            expand: HashMap::new(),
            warm_state: String::new(),
            kill: rustdive_core::KillSwitch::new(),
        }
    }

    /// Files a tree under a generation, exactly as `walk` does after a read.
    ///
    /// The entry is written directly instead of through a capture: what is under
    /// test here is which request may use a tree, not whether a walk works. The
    /// age is backdated so the limits can be tested without waiting.
    fn merke(state: &mut State, pid: i32, generation: u64, age: Duration) {
        state.snapshots.insert(
            pid,
            Snapshot {
                generation,
                at: std::time::Instant::now() - age,
                nodes: Arc::new(Vec::new()),
                degraded: false,
            },
        );
        state.next_gen = state.next_gen.max(generation);
    }

    /// A generation names one walk of one app — and nothing else. Anything looser
    /// would let a press believe a tree it never saw.
    #[test]
    fn a_generation_names_exactly_one_walk() {
        let mut state = leerer_zustand();
        merke(&mut state, 42, 7, Duration::ZERO);

        assert!(state.named(42, 7, WARM_TTL).is_some());
        assert!(
            state.named(42, 8, WARM_TTL).is_none(),
            "another walk is not this one"
        );
        assert!(
            state.named(43, 7, WARM_TTL).is_none(),
            "another app is not this one"
        );
        // The request without a generation is the one that must never match: 0 is
        // not a number the service hands out.
        assert!(
            state.named(42, 0, WARM_TTL).is_none(),
            "0 is not a generation"
        );
    }

    /// A tree older than the limit is no tree, whoever asks and with whatever
    /// generation: the age decides, not the caller's belief.
    #[test]
    fn a_tree_older_than_the_limit_is_no_tree() {
        let mut state = leerer_zustand();
        merke(&mut state, 42, 1, Duration::from_millis(800));

        assert!(
            state.named(42, 1, WARM_TTL).is_none(),
            "too old for a name and for a press alike"
        );
        assert!(
            state.named(42, 1, Duration::from_secs(2)).is_some(),
            "young enough for a longer limit"
        );
        assert!(
            state.current(42, WARM_TTL).is_none(),
            "the limit applies without a generation as well"
        );
    }

    /// A newer walk replaces the older one, and the older number goes out of use
    /// with it. A replaced tree that still answers would be a tree from before the
    /// last read, which is exactly what a cache must not hand out.
    #[test]
    fn the_newest_walk_wins_and_the_old_number_goes_out_of_use() {
        let mut state = leerer_zustand();
        merke(&mut state, 42, 3, Duration::ZERO);
        merke(&mut state, 42, 4, Duration::ZERO);

        assert!(
            state.named(42, 3, WARM_TTL).is_none(),
            "a replaced tree is gone"
        );
        assert_eq!(
            state.current(42, WARM_TTL).map(|k| k.generation),
            Some(4),
            "the newest one is what an unnamed caller gets"
        );
    }

    #[test]
    fn ein_toter_prozess_bekommt_keinen_griff() {
        // The check stands BEFORE the attach. Earlier, it attached first and
        // never checked whether the number still means the same process: a
        // reused pid would have yielded a grip on a foreign program, with our
        // permission.
        let mut state = leerer_zustand();
        let r = state.handle(999_999);
        assert!(r.is_err());
        assert!(r.err().unwrap().contains("is not running"));
        assert!(state.handles.is_empty(), "no grip for a dead process");
    }

    #[test]
    fn hello_reports_version_and_all_ops() {
        let mut state = leerer_zustand();
        let r = dispatch(&json!({"op": "hello"}), &mut state);
        assert_eq!(r["ok"], json!(true));
        assert_eq!(r["proto"], json!(PROTO));
        let ops: Vec<&str> = r["ops"]
            .as_array()
            .expect("ops is a list")
            .iter()
            .map(|v| v.as_str().unwrap_or(""))
            .collect();
        assert_eq!(ops, OPS.to_vec());
        assert_eq!(r["pid"], json!(std::process::id()));
    }

    #[test]
    fn unknown_op_names_version_and_op_list() {
        // The actual purpose: a message from which one can read the state of the
        // service, instead of reading "unknown operation" and believing a typo.
        // The error carries its answer itself.
        let mut state = leerer_zustand();
        let r = dispatch(&json!({"op": "doesnotexist"}), &mut state);
        assert_eq!(r["err"], json!("unknown_op"));
        assert_eq!(r["op"], json!("doesnotexist"));
        assert_eq!(r["proto"], json!(PROTO));
        assert_eq!(r["ops"].as_array().map(|a| a.len()), Some(OPS.len()));
        assert_eq!(r["pid"], json!(std::process::id()));
    }

    #[test]
    fn ops_are_sorted_and_unique() {
        // Sorted, so the list stays readable in a message; unique, so that one
        // entry does not claim two truths.
        let mut sorted = OPS.to_vec();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(sorted, OPS.to_vec());
        assert!(!OPS.is_empty());
        assert!(OPS.contains(&"hello"));
    }

    #[test]
    fn locale_accepts_both_spellings_and_rejects_the_rest() {
        assert_eq!(normalize_locale("de_DE").as_deref(), Some("de-DE"));
        assert_eq!(normalize_locale("  en-US ").as_deref(), Some("en-US"));
        assert_eq!(normalize_locale("fr"), Some("fr".to_string()));
        assert_eq!(normalize_locale(""), None);
        assert_eq!(normalize_locale("deutsch"), None);
        assert_eq!(normalize_locale("de-DE-x"), None);
    }

    #[test]
    fn language_list_is_read_from_the_first_entry() {
        let raw = "(\n    \"fr-FR\",\n    \"en-US\"\n)";
        assert_eq!(first_quoted(raw).as_deref(), Some("fr-FR"));
        assert_eq!(first_quoted("(\n)"), None);
    }

    #[test]
    fn locale_choice_always_answers_with_a_usable_locale() {
        // Reads the real system default on purpose, so the assertion stays
        // weak: what matters is that there is always a usable answer.
        let (locale, source) = locale_choice();
        assert!(has_locale_shape(&locale), "{locale}");
        assert!(matches!(source, "system" | "fallback" | "RUSTDIVE_LOCALE"));
    }

    #[test]
    fn every_op_does_not_hit_the_unknown_branch() {
        // The drift test that a JSON schema does not do better either: an op
        // that is in OPS but missing from the match must stand out.
        //
        // `type` is not called. It types into the frontmost window, and a test
        // that types into a real window is no test any more. `stop` is not called
        // either: it would write the real brake file in the user's home and leave
        // the developer's own tool stopped after a test run. `listen` starts the
        // speech helper with a real microphone. The price is that exactly these
        // three are not covered — better than a test that can do damage.
        let mut state = leerer_zustand();
        let unberuehrt = ["type", "stop", "listen"];
        let geprueft: Vec<&str> = OPS
            .iter()
            .copied()
            .filter(|o| !unberuehrt.contains(o))
            .collect();
        assert_eq!(geprueft.len(), OPS.len() - unberuehrt.len());
        for op in geprueft {
            let r = dispatch(&json!({"op": op}), &mut state);
            assert_ne!(
                r["err"],
                json!("unknown_op"),
                "op missing from the match: {op}"
            );
        }
    }

    /// A brake file per test, so two tests never share one marker.
    fn brake_file(name: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!("rustdive-brake-{}-{name}", std::process::id()));
        let _ = std::fs::remove_file(&p);
        p
    }

    #[test]
    fn a_stop_without_a_service_sets_the_brake_on_disk() {
        let path = brake_file("set");
        assert!(stop_without_service_at(&path, false));
        assert!(
            brake_marker_set_at(&path),
            "no marker at {}",
            path.display()
        );
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn the_brake_outlives_the_process_that_set_it() {
        // Outliving is the only property the file was added for: a reader that
        // never saw the state — a restarted service, a direct path — must see it.
        let path = brake_file("survive");
        set_brake_marker(&path).expect("marker");
        assert!(
            brake_marker_set_at(&path),
            "a fresh reader does not see the brake"
        );
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn clearing_without_a_service_releases_the_brake() {
        let path = brake_file("clear");
        set_brake_marker(&path).expect("marker");
        assert!(stop_without_service_at(&path, true));
        assert!(!brake_marker_set_at(&path), "the marker survived the clear");
    }

    #[test]
    fn a_brake_write_that_fails_is_reported_and_not_swallowed() {
        // /dev/null is a file, so nothing can be created below it. The write has
        // to fail loudly: a stop that silently never reached the disk is exactly
        // the message a user must be able to trust.
        let impossible = std::path::Path::new("/dev/null/stopped");
        assert!(set_brake_marker(impossible).is_err());
        assert!(!stop_without_service_at(impossible, false));
    }

    #[test]
    fn clearing_a_brake_that_was_never_set_says_so_and_leaves_nothing() {
        let path = brake_file("never");
        assert!(stop_without_service_at(&path, true));
        assert!(!brake_marker_set_at(&path));
    }

    #[test]
    fn a_brake_file_that_is_a_symlink_is_refused_not_followed() {
        // A link at the brake path would make `stop` truncate whatever it points
        // at. The brake is written by its owner for its owner; a link is not part
        // of that, however harmless it looks in a test.
        let target = brake_file("symlink-target");
        std::fs::write(&target, b"do not touch\n").expect("target");
        let link = brake_file("symlink");
        std::os::unix::fs::symlink(&target, &link).expect("symlink");
        let refused = set_brake_marker(&link).is_err();
        let untouched = std::fs::read(&link).expect("target readable");
        let _ = std::fs::remove_file(&link);
        let _ = std::fs::remove_file(&target);
        assert!(refused, "the write went through a symlink");
        assert_eq!(untouched, b"do not touch\n", "the target was overwritten");
    }

    #[test]
    fn a_brake_that_cannot_be_read_counts_as_set() {
        // Failing open is the one direction that turns a permission error into a
        // free run. A directory of that name is not a brake the user can clear.
        let dir = brake_file("is-a-dir");
        std::fs::create_dir_all(&dir).expect("dir");
        let counted = brake_marker_set_at(&dir);
        let _ = std::fs::remove_dir(&dir);
        assert!(!counted, "a directory named `stopped` is not a marker");
        // `/dev/null` is a file, so every lookup below it fails with ENOTDIR — an
        // error that is not "not found". Only "not found" may mean "free to press".
        assert!(
            brake_marker_set_at(std::path::Path::new("/dev/null/no-access/stopped")),
            "an unreadable brake path has to fail closed"
        );
    }

    // ------------------------------------------------- target and mark file

    /// The ring stays readable by an overlay from before `kind` and `hold`: the
    /// rectangle and the moment keep their names, and the new fields are additions.
    #[test]
    fn a_ring_keeps_the_fields_an_old_overlay_reads() {
        let node = rustdive_core::Node {
            id: rustdive_core::NodeId::derive("app", "win", "AXButton", "Save", &[0]),
            role: "AXButton".into(),
            subrole: String::new(),
            label: "Save".into(),
            value: String::new(),
            identifier: String::new(),
            bounds: rustdive_core::Rect::new(200.0, 400.0, 80.0, 30.0),
            actions: vec!["AXPress".into()],
            enabled: true,
            focused: false,
        };
        let body = target_json(
            TARGET_RING,
            &node.label,
            node.role_short(),
            node.bounds,
            2.0,
            0.0,
        );

        // What an overlay from before this round reads, unchanged in meaning.
        assert_eq!(body["x"].as_f64(), Some(100.0));
        assert_eq!(body["y"].as_f64(), Some(200.0));
        assert_eq!(body["w"].as_f64(), Some(40.0));
        assert_eq!(body["h"].as_f64(), Some(15.0));
        assert_eq!(body["label"].as_str(), Some("Save"));
        assert!(
            body["at"].as_f64().unwrap_or(0.0) > 1_600_000_000.0,
            "a moment"
        );
        // What is new: what to draw, and for how long.
        assert_eq!(body["kind"].as_str(), Some(TARGET_RING));
        assert_eq!(body["hold"].as_f64(), Some(0.0));
    }

    /// A mark is a different drawing with a hold, and it carries the label that
    /// belongs under it.
    #[test]
    fn a_mark_says_what_it_is_and_how_long_it_stays() {
        let rect = rustdive_core::Rect::new(20.0, 40.0, 400.0, 200.0);
        let body = target_json(TARGET_MARK, "look here", "", rect, 2.0, 3.0);
        assert_eq!(body["kind"].as_str(), Some(TARGET_MARK));
        assert_eq!(body["hold"].as_f64(), Some(3.0));
        assert_eq!(body["label"].as_str(), Some("look here"));
        assert_eq!(body["x"].as_f64(), Some(10.0));
        assert_eq!(body["w"].as_f64(), Some(200.0));
    }

    /// A scale that cannot be read must not turn the rectangle into an infinity the
    /// overlay refuses to draw: the file carries pixels then, and says so by staying
    /// finite.
    #[test]
    fn a_broken_scale_leaves_a_drawable_rectangle() {
        let rect = rustdive_core::Rect::new(10.0, 20.0, 30.0, 40.0);
        for scale in [0.0, -1.0, f64::NAN, f64::INFINITY] {
            let body = target_json(TARGET_MARK, "x", "", rect, scale, 1.0);
            assert_eq!(body["x"].as_f64(), Some(10.0), "scale {scale}");
            assert_eq!(body["h"].as_f64(), Some(40.0), "scale {scale}");
        }
    }

    /// The interrupt is a one-shot on disk: the answer is the same for everyone who
    /// looks, and the removal is what makes it fire once.
    #[test]
    fn an_interrupt_marker_is_read_once_and_then_gone() {
        let path = brake_file("interrupt-mark");
        let _ = std::fs::remove_file(&path);
        assert!(
            !rustdive_core::kill::barge_in_pending_at(&path, 100.0),
            "nothing written yet"
        );

        rustdive_core::kill::set_barge_in_at(&path, 100.0).expect("marker");
        assert!(rustdive_core::kill::barge_in_pending_at(&path, 100.1));
        assert_eq!(
            rustdive_core::kill::take_barge_in_at(&path, 100.1),
            Some(100.0)
        );
        assert!(!path.exists(), "consumed means removed");
        assert!(!rustdive_core::kill::barge_in_pending_at(&path, 100.1));
    }
}
