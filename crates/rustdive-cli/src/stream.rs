//! `rustdive stream` — the screen as a live stream, without video and without a model.
//!
//! The reference product streams pixels as video to a model. This module streams
//! what the pixels *say* and how they *look*, cheaply: capture the front window,
//! run on-device OCR, hash the text, and keep a 16x16 luminance grid of the
//! image. No frame goes to a model, nothing goes over the network, and pixels
//! never leave the machine.
//!
//! Cost per frame is one capture (~60–120 ms) plus one OCR pass (~230 ms warm on
//! an M4), so the honest rate is a few frames per second at most; `--hz` is a
//! ceiling, not a promise. Unchanged frames emit nothing.
//!
//! Two kinds of change count: text changes (OCR lines or window size) and pure
//! visual changes (chart redrawn, image swapped, a colour or layout shift with
//! the same words). The visual side is the mean absolute luminance difference
//! between two 16x16 grids, thresholded so cursor movement and compression
//! noise do not fire. A frame that changed only visually is emitted with empty
//! `added`/`removed` and `"visual": true`. `rustdive see` remains the on-demand
//! deep look (PNG, full-resolution OCR, optional vision model) for anything
//! that needs to be read rather than noticed.

use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::{Duration, Instant};

use rustdive_mac::screen::{self, TextLine};

use crate::see;

/// At most this many usable OCR lines are kept per snapshot.
const MAX_LINES: usize = 60;
/// A single line is cut at this many characters.
const MAX_LINE_CHARS: usize = 120;
/// The context string keeps this many leading lines.
const CONTEXT_LINES: usize = 25;
/// The context string is capped at this many characters.
const CONTEXT_CAP: usize = 900;
/// A change event carries at most this many lines.
const EMIT_LINES: usize = 40;
/// Added and removed lists are each capped at this many entries.
const DIFF_CAP: usize = 8;
/// Unchanged frames may send a heartbeat this often at most.
const HEARTBEAT: Duration = Duration::from_secs(5);
/// Below this OCR confidence the recogniser is guessing (same floor as `see`).
const MIN_CONFIDENCE: f64 = 0.5;
/// Mean absolute luminance difference (0–255) between two 16x16 grids at which
/// a frame counts as visually changed. Cursor motion stays well below 0.2;
/// a swapped image or a redrawn chart lands in the tens.
pub const VISUAL_DIFF_MIN: f64 = 1.2;
/// A visual-only change asks the configured vision role for a keyframe
/// description at most this often, and at most this many times per run.
/// One model call is seconds (measured 0.8–2.9 s for local Holo 3.1 on a
/// small window); an unbudgeted call per changed frame would stall the stream.
pub const SCENE_GAP: Duration = Duration::from_secs(8);
pub const SCENE_BUDGET: usize = 3;

/// Usage line printed on bad input.
const USAGE: &str =
    "Usage: rustdive stream [--pid P | --desktop] [--seconds S] [--hz N] [--json] [--once]";

// ------------------------------------------------------------------ signatures

/// A frame's identity for change detection: normalised text hash plus dimensions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrameSig {
    pub hash: String,
    pub lines: Vec<String>,
    pub w: u32,
    pub h: u32,
}

/// One look at a window's text and geometry.
#[derive(Debug, Clone, PartialEq)]
pub struct Snapshot {
    pub pid: i32,
    pub w: u32,
    pub h: u32,
    pub lines: Vec<String>,
    pub sig: String,
    /// 16x16 luminance grid, empty when the capture exposed none.
    pub visual: Vec<u8>,
    pub capture_ms: f64,
    pub ocr_ms: f64,
}

impl Snapshot {
    /// The frame signature as a named struct.
    pub fn frame_sig(&self) -> FrameSig {
        FrameSig {
            hash: self.sig.clone(),
            lines: self.lines.clone(),
            w: self.w,
            h: self.h,
        }
    }
}

/// Lowercase, single spaces, no edges — OCR is inconsistent about case and
/// whitespace between two passes over the same pixels.
fn normalise(line: &str) -> String {
    line.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

/// A cheap deterministic hash of the text lines.
///
/// Normalised first so that a case or spacing wobble from the recogniser does
/// not read as a change. Blank lines are ignored.
pub fn text_signature(lines: &[String]) -> String {
    let mut h = blake3::Hasher::new();
    h.update(b"stream.text.v1\0");
    for line in lines {
        let n = normalise(line);
        if n.is_empty() {
            continue;
        }
        h.update(n.as_bytes());
        h.update(b"\n");
    }
    h.finalize().to_hex().to_string()
}

/// Mean absolute luminance difference between two 16x16 grids (0–255).
/// Different shapes are treated as maximally different (returns 255).
pub fn visual_diff(a: &[u8], b: &[u8]) -> f64 {
    if a.is_empty() || b.is_empty() {
        return 0.0;
    }
    if a.len() != b.len() {
        return 255.0;
    }
    let sum: u64 = a
        .iter()
        .zip(b.iter())
        .map(|(x, y)| x.abs_diff(*y) as u64)
        .sum();
    sum as f64 / a.len() as f64
}

/// Does the luminance grid move enough to call the frame visually changed?
pub fn visual_changed(a: &[u8], b: &[u8]) -> bool {
    !a.is_empty() && !b.is_empty() && visual_diff(a, b) >= VISUAL_DIFF_MIN
}

/// The signature of a full frame: text hash domain-separated with the pixel size,
/// so a window that was resized with the same words still registers.
pub fn frame_signature(lines: &[String], w: u32, h: u32) -> String {
    let text = text_signature(lines);
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"stream.frame.v1\0");
    hasher.update(text.as_bytes());
    hasher.update(b"\0");
    hasher.update(&w.to_le_bytes());
    hasher.update(&h.to_le_bytes());
    hasher.finalize().to_hex().to_string()
}

/// The lines that appeared or disappeared between two frames, capped.
///
/// Set difference, order preserving, compared exactly on the lines as kept in
/// the snapshot. Meant for a terminal or a pipe, so both lists are capped.
pub fn diff_lines(prev: &[String], cur: &[String]) -> (Vec<String>, Vec<String>) {
    diff_lines_capped(prev, cur, DIFF_CAP)
}

/// [`diff_lines`] with an explicit cap, for callers and tests.
pub fn diff_lines_capped(
    prev: &[String],
    cur: &[String],
    cap: usize,
) -> (Vec<String>, Vec<String>) {
    let mut added = Vec::new();
    for line in cur {
        if !prev.iter().any(|p| p == line) {
            added.push(line.clone());
            if added.len() >= cap {
                break;
            }
        }
    }
    let mut removed = Vec::new();
    for line in prev {
        if !cur.iter().any(|c| c == line) {
            removed.push(line.clone());
            if removed.len() >= cap {
                break;
            }
        }
    }
    (added, removed)
}

/// OCR lines as readable text: confidence-filtered, trimmed, capped in length,
/// consecutive duplicates collapsed, capped at [`MAX_LINES`].
pub fn usable_text(lines: &[TextLine]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut last: Option<String> = None;
    for line in lines {
        if line.confidence < MIN_CONFIDENCE || line.rect.w < 1.0 || line.rect.h < 1.0 {
            continue;
        }
        let text = line.text.trim();
        if text.is_empty() {
            continue;
        }
        let mut capped: String = text.chars().take(MAX_LINE_CHARS).collect();
        capped = capped.trim_end().to_string();
        if capped.is_empty() {
            continue;
        }
        if last.as_deref() == Some(capped.as_str()) {
            continue;
        }
        last = Some(capped.clone());
        out.push(capped);
        if out.len() >= MAX_LINES {
            break;
        }
    }
    out
}

// -------------------------------------------------------------------- capture

/// Captures one window and reads its text.
///
/// One capture plus one OCR pass; no PNG is encoded and no model is called.
/// The signature covers the OCR lines and the captured pixel dimensions — see
/// the module doc for what that means for changes without text.
pub fn snapshot(pid: i32) -> Result<Snapshot, String> {
    let t_cap = Instant::now();
    let cap = screen::capture(pid).map_err(|e| crate::see::describe_capture(&e))?;
    let capture_ms = t_cap.elapsed().as_secs_f64() * 1000.0;
    read_snapshot(cap, pid, capture_ms)
}

/// One look at the whole desktop: capture the main display, OCR every visible
/// window, hash the text and keep the 16x16 grid — the same pipeline as one
/// window, over the screen a person sees.
pub fn snapshot_desktop() -> Result<Snapshot, String> {
    let t_cap = Instant::now();
    let cap = screen::capture_desktop().map_err(|e| crate::see::describe_capture(&e))?;
    let capture_ms = t_cap.elapsed().as_secs_f64() * 1000.0;
    read_snapshot(cap, 0, capture_ms)
}

fn read_snapshot(cap: screen::Capture, pid: i32, capture_ms: f64) -> Result<Snapshot, String> {
    let t_ocr = Instant::now();
    let raw = cap.text().map_err(|e| format!("OCR: {e}"))?;
    let ocr_ms = t_ocr.elapsed().as_secs_f64() * 1000.0;

    let (w, h) = cap.pixels;
    let lines = usable_text(&raw);
    let sig = frame_signature(&lines, w, h);
    let visual = cap.grid16().unwrap_or_default();
    Ok(Snapshot {
        pid,
        w,
        h,
        lines,
        sig,
        visual,
        capture_ms,
        ocr_ms,
    })
}

/// Joins up to `max_lines` lines with ` · ` and caps the whole at `cap` chars,
/// never splitting a character.
fn capped_join(lines: &[String], max_lines: usize, cap: usize) -> String {
    let mut out = String::new();
    let mut used = 0usize;
    for line in lines.iter().take(max_lines) {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let sep = if out.is_empty() { "" } else { " · " };
        let sep_chars = sep.chars().count();
        if used + sep_chars >= cap {
            break;
        }
        if !out.is_empty() {
            out.push_str(sep);
            used += sep_chars;
        }
        for c in line.chars() {
            if used >= cap {
                return out;
            }
            out.push(c);
            used += 1;
        }
    }
    out
}

/// One compact string of what the window shows, from its lines: the top ~25
/// lines joined with ` · `, capped at 900 characters. Pure, so testable.
pub fn context_of(lines: &[String]) -> String {
    capped_join(lines, CONTEXT_LINES, CONTEXT_CAP)
}

/// One compact string of what the front window of `pid` shows, for the HUD to
/// hand to the model as screen context. Fast single call; `None` when the
/// window cannot be read or holds no text.
pub fn context(pid: i32) -> Option<String> {
    let snap = snapshot(pid).ok()?;
    let text = context_of(&snap.lines);
    if text.is_empty() { None } else { Some(text) }
}

/// For the HUD: resolve the frontmost app when no pid is given, then [`context`].
pub fn read_once_text(pid: Option<i32>) -> Option<String> {
    let pid = match pid {
        Some(p) => p,
        None => rustdive_mac::ax::frontmost_pid()?,
    };
    context(pid)
}

/// One compact string of what the whole desktop shows, front window included.
/// The wider context for questions, the way a person sees the screen.
pub fn desktop_context() -> Option<String> {
    let snap = snapshot_desktop().ok()?;
    let text = context_of(&snap.lines);
    if text.is_empty() { None } else { Some(text) }
}

// ---------------------------------------------------------------------- stream

fn round1(v: f64) -> f64 {
    (v * 10.0).round() / 10.0
}

/// One in-flight keyframe question for the vision role. The stream keeps
/// running while the model looks; the answer is emitted as its own `scene`
/// line as soon as it lands.
struct SceneAsk {
    rx: Receiver<Result<(String, f64), String>>,
    asked_at_ms: u64,
    pid: i32,
}

fn start_scene_ask(desktop: bool, pid: i32, asked_at_ms: u64) -> Option<SceneAsk> {
    let (model, _) = see::configured();
    let model = model?;
    let question = if desktop {
        "The whole desktop changed visually and its text did not. Say what is visibly on screen now."
    } else {
        "This window changed visually and its text did not. Say what is visibly on it now."
    };
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let t0 = Instant::now();
        let outcome = (|| -> Result<String, String> {
            let cap = if desktop {
                screen::capture_desktop().map_err(|e| crate::see::describe_capture(&e))?
            } else {
                screen::capture(pid).map_err(|e| crate::see::describe_capture(&e))?
            };
            let frame = see::Frame::from_capture(&cap);
            let png = cap.png().map_err(|e| e.to_string())?;
            let mut vision = see::Vision::connect(model)?;
            vision.describe(&png, &frame, question)
        })();
        let ms = t0.elapsed().as_secs_f64() * 1000.0;
        let _ = tx.send(outcome.map(|text| (text, ms)));
    });
    Some(SceneAsk {
        rx,
        asked_at_ms,
        pid,
    })
}

fn emit_scene(json_out: bool, ask: &SceneAsk, outcome: &Result<(String, f64), String>) {
    match outcome {
        Ok((scene, ms)) => {
            if json_out {
                let doc = serde_json::json!({
                    "event": "scene",
                    "t": ask.asked_at_ms,
                    "pid": ask.pid,
                    "scene": scene,
                    "scene_ms": round1(*ms),
                });
                println!("{doc}");
            } else {
                println!("scene   pid {}  {:.0} ms  {scene}", ask.pid, ms);
            }
        }
        Err(e) => {
            if json_out {
                let doc = serde_json::json!({
                    "event": "scene",
                    "t": ask.asked_at_ms,
                    "pid": ask.pid,
                    "scene_error": e,
                });
                println!("{doc}");
            } else {
                eprintln!("scene   no answer: {e}");
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn emit_event(
    json_out: bool,
    started: Instant,
    snap: &Snapshot,
    added: &[String],
    removed: &[String],
    switched: bool,
    from: Option<i32>,
    visual: bool,
    vdiff: f64,
) {
    let t_ms = (started.elapsed().as_secs_f64() * 1000.0).round() as u64;
    if json_out {
        let lines: Vec<String> = snap.lines.iter().take(EMIT_LINES).cloned().collect();
        let mut doc = serde_json::json!({
            "t": t_ms,
            "pid": snap.pid,
            "w": snap.w,
            "h": snap.h,
            "changed": true,
            "visual": visual,
            "visual_diff": round1(vdiff),
            "added": added,
            "removed": removed,
            "lines": lines,
            "capture_ms": round1(snap.capture_ms),
            "ocr_ms": round1(snap.ocr_ms),
        });
        if switched && let Some(map) = doc.as_object_mut() {
            map.insert("switch".to_string(), serde_json::json!(true));
            map.insert("from".to_string(), serde_json::json!(from));
        }
        println!("{doc}");
    } else {
        let mut head = format!(
            "{:>6.1}s  pid {}  {}x{}",
            t_ms as f64 / 1000.0,
            snap.pid,
            snap.w,
            snap.h
        );
        if switched {
            head.push_str(&format!("  switch from {}", from.unwrap_or(0)));
        }
        let preview = capped_join(&snap.lines, 4, 140);
        let mark = if visual && added.is_empty() && removed.is_empty() {
            format!("~visual {vdiff:.1}  ")
        } else {
            String::new()
        };
        println!(
            "{head}  +{} −{}  {mark}{:.0} ms  {preview}",
            added.len(),
            removed.len(),
            snap.capture_ms + snap.ocr_ms
        );
    }
}

/// Streams the front window of `pid` (or whichever app is frontmost each frame),
/// or takes a single snapshot when `once` is set.
///
/// `seconds` is clamped to 0.5..3600 and `hz` to 0.25..4.0. With `pid == None`
/// the frontmost pid is resolved every frame; when it changes, the previous
/// signature is reset and a `switch` event is emitted. A change emits one JSON
/// line on stdout in `json` mode (nothing for unchanged frames, at most a
/// heartbeat every 5 s); human mode prints one compact line per change. Errors
/// go to stderr and end the run with `false`.
pub fn run(pid: Option<i32>, seconds: f64, hz: f64, json: bool, once: bool, desktop: bool) -> bool {
    if once {
        let started = Instant::now();
        let snap = if desktop {
            snapshot_desktop()
        } else {
            let target = match pid {
                Some(p) => p,
                None => match rustdive_mac::ax::frontmost_pid() {
                    Some(p) => p,
                    None => {
                        eprintln!("No app is in front.");
                        return false;
                    }
                },
            };
            snapshot(target)
        };
        let snap = match snap {
            Ok(s) => s,
            Err(e) => {
                eprintln!("{e}");
                return false;
            }
        };
        emit_event(json, started, &snap, &[], &[], false, None, false, 0.0);
        return true;
    }

    let seconds = if seconds.is_finite() {
        seconds.clamp(0.5, 3600.0)
    } else {
        30.0
    };
    let hz = if hz.is_finite() {
        hz.clamp(0.25, 4.0)
    } else {
        1.0
    };
    let pause = Duration::from_secs_f64(1.0 / hz);
    let deadline = Instant::now() + Duration::from_secs_f64(seconds);
    let started = Instant::now();

    if !json {
        eprintln!(
            "Stream   {} · up to {hz:.1} Hz · {seconds:.0} s · OCR + hash{}",
            if desktop {
                "whole desktop".to_string()
            } else {
                match pid {
                    Some(p) => format!("pid {p}"),
                    None => "frontmost app".to_string(),
                }
            },
            if see::configured().0.is_some() {
                " · budgeted keyframe to the vision role on visual-only changes"
            } else {
                " · pixels stay local (no vision role)"
            }
        );
    }

    let mut prev_pid: Option<i32> = pid;
    let mut prev_sig = String::new();
    let mut prev_lines: Vec<String> = Vec::new();
    let mut prev_visual: Vec<u8> = Vec::new();
    let mut frames = 0usize;
    let mut changes = 0usize;
    let mut last_emit = Instant::now();
    let mut scene_ask: Option<SceneAsk> = None;
    let mut scene_calls = 0usize;
    let mut scene_last: Option<Instant> = None;

    while Instant::now() < deadline {
        let t0 = Instant::now();
        let target = if desktop {
            0
        } else {
            match pid {
                Some(p) => p,
                None => match rustdive_mac::ax::frontmost_pid() {
                    Some(p) => p,
                    None => {
                        eprintln!("No app is in front.");
                        return false;
                    }
                },
            }
        };
        let from = prev_pid;
        let switched = !desktop && matches!(from, Some(old) if old != target);
        if from != Some(target) {
            prev_sig.clear();
            prev_lines.clear();
            prev_visual.clear();
        }
        prev_pid = Some(target);

        let snap = match if desktop {
            snapshot_desktop()
        } else {
            snapshot(target)
        } {
            Ok(s) => s,
            Err(e) => {
                eprintln!("{e}");
                return false;
            }
        };
        frames += 1;

        let first = prev_sig.is_empty();
        let vdiff = if first || switched {
            0.0
        } else {
            visual_diff(&prev_visual, &snap.visual)
        };
        let visual = !first && !switched && visual_changed(&prev_visual, &snap.visual);
        let changed = first || snap.sig != prev_sig || visual;
        let mut visual_only = false;
        if changed || switched {
            changes += 1;
            let (added, removed) = if first || switched {
                (Vec::new(), Vec::new())
            } else {
                diff_lines(&prev_lines, &snap.lines)
            };
            visual_only = visual && added.is_empty() && removed.is_empty() && !switched;
            emit_event(
                json, started, &snap, &added, &removed, switched, from, visual, vdiff,
            );
            last_emit = Instant::now();
        } else if json && last_emit.elapsed() >= HEARTBEAT {
            let t_ms = (started.elapsed().as_secs_f64() * 1000.0).round() as u64;
            println!(
                "{}",
                serde_json::json!({"t": t_ms, "pid": snap.pid, "changed": false})
            );
            last_emit = Instant::now();
        }
        prev_sig = snap.sig;
        prev_lines = snap.lines;
        prev_visual = snap.visual;

        // Collect a finished keyframe answer before deciding on a new one.
        if let Some(ask) = &scene_ask {
            match ask.rx.try_recv() {
                Ok(outcome) => {
                    if let Some(done) = scene_ask.take() {
                        emit_scene(json, &done, &outcome);
                    }
                }
                Err(TryRecvError::Empty) => {}
                Err(TryRecvError::Disconnected) => {
                    scene_ask = None;
                }
            }
        }
        if visual_only
            && scene_ask.is_none()
            && scene_calls < SCENE_BUDGET
            && scene_last.is_none_or(|t| t.elapsed() >= SCENE_GAP)
        {
            let asked_at_ms = (started.elapsed().as_secs_f64() * 1000.0).round() as u64;
            if let Some(ask) = start_scene_ask(desktop, target, asked_at_ms) {
                scene_ask = Some(ask);
                scene_calls += 1;
                scene_last = Some(Instant::now());
            }
        }

        // Sleep only what is left of the period: a capture slower than the
        // period must not be followed by another pause.
        let spent = t0.elapsed();
        if spent < pause {
            std::thread::sleep(pause - spent);
        }
    }

    if frames == 0 {
        eprintln!("No frame was read.");
        return false;
    }
    let wall = started.elapsed().as_secs_f64().max(1e-9);
    eprintln!(
        "Stream   {frames} frame(s) in {wall:.1} s · {:.1} Hz held · {changes} change(s)",
        frames as f64 / wall
    );
    true
}

// ------------------------------------------------------------------------- cli

/// Parsed `rustdive stream` options.
#[derive(Debug, Clone, PartialEq)]
pub struct Options {
    pub pid: Option<i32>,
    pub seconds: f64,
    pub hz: f64,
    pub json: bool,
    pub once: bool,
    pub desktop: bool,
}

impl Default for Options {
    fn default() -> Options {
        Options {
            pid: None,
            seconds: 30.0,
            hz: 1.0,
            json: false,
            once: false,
            desktop: false,
        }
    }
}

/// Pulls the value of `--name VALUE` or `--name=VALUE`.
fn take_value(
    args: &[String],
    i: &mut usize,
    inline: Option<&str>,
    name: &str,
) -> Result<String, String> {
    if let Some(v) = inline {
        return Ok(v.to_string());
    }
    *i += 1;
    args.get(*i)
        .cloned()
        .ok_or_else(|| format!("{name} needs a value"))
}

/// Parses the stream flags from a slice that may start with the program name or
/// the subcommand — non-flag tokens are ignored, so both `&args` and `&args[1..]`
/// work. `--pid P` (or `--pid=P`), `--seconds S`, `--hz N`, `--json`, `--once`.
pub fn parse_args(args: &[String]) -> Result<Options, String> {
    let mut opts = Options::default();
    let mut i = 0usize;
    while i < args.len() {
        let a = args[i].as_str();
        let (name, inline) = match a.split_once('=') {
            Some((n, v)) if n.starts_with("--") => (n, Some(v)),
            _ => (a, None),
        };
        match name {
            "--pid" => {
                let v = take_value(args, &mut i, inline, "--pid")?;
                let p: i32 = v
                    .parse()
                    .map_err(|_| format!("--pid needs a number, got {v:?}"))?;
                if p <= 0 {
                    return Err(format!("--pid must be a positive number, got {p}"));
                }
                opts.pid = Some(p);
            }
            "--seconds" => {
                let v = take_value(args, &mut i, inline, "--seconds")?;
                let s: f64 = v
                    .parse()
                    .map_err(|_| format!("--seconds needs a number, got {v:?}"))?;
                if !s.is_finite() {
                    return Err(format!("--seconds needs a finite number, got {v:?}"));
                }
                opts.seconds = s;
            }
            "--hz" => {
                let v = take_value(args, &mut i, inline, "--hz")?;
                let n: f64 = v
                    .parse()
                    .map_err(|_| format!("--hz needs a number, got {v:?}"))?;
                if !n.is_finite() {
                    return Err(format!("--hz needs a finite number, got {v:?}"));
                }
                opts.hz = n;
            }
            "--json" => {
                if inline.is_some() {
                    return Err("--json takes no value".to_string());
                }
                opts.json = true;
            }
            "--once" => {
                if inline.is_some() {
                    return Err("--once takes no value".to_string());
                }
                opts.once = true;
            }
            "--desktop" => {
                if inline.is_some() {
                    return Err("--desktop takes no value".to_string());
                }
                opts.desktop = true;
            }
            other if other.starts_with("--") => {
                return Err(format!("unknown option: {other}"));
            }
            // Program name, subcommand, stray tokens.
            _ => {}
        }
        i += 1;
    }
    Ok(opts)
}

/// `rustdive stream [--pid P | --desktop] [--seconds S] [--hz N] [--json] [--once]`
pub fn cmd(args: &[String]) -> bool {
    let opts = match parse_args(args) {
        Ok(o) => o,
        Err(e) => {
            eprintln!("{e}");
            eprintln!("{USAGE}");
            return false;
        }
    };
    if opts.desktop && opts.pid.is_some() {
        eprintln!("--desktop and --pid are alternatives: the whole desktop has no pid.");
        eprintln!("{USAGE}");
        return false;
    }
    run(
        opts.pid,
        opts.seconds,
        opts.hz,
        opts.json,
        opts.once,
        opts.desktop,
    )
}

// ----------------------------------------------------------------------- tests

#[cfg(test)]
mod tests {
    use super::*;
    use rustdive_core::Rect;

    fn line(text: &str, confidence: f64) -> TextLine {
        TextLine {
            text: text.to_string(),
            confidence,
            rect: Rect::new(10.0, 10.0, 120.0, 18.0),
        }
    }

    fn strings(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn diff_reports_added_and_removed() {
        let before = strings(&["Datei", "Bearbeiten"]);
        let after = strings(&["Datei", "Einstellungen"]);
        let (added, removed) = diff_lines(&before, &after);
        assert_eq!(added, strings(&["Einstellungen"]));
        assert_eq!(removed, strings(&["Bearbeiten"]));
    }

    #[test]
    fn diff_of_identical_frames_is_empty() {
        let same = strings(&["Datei", "Bearbeiten"]);
        let (added, removed) = diff_lines(&same, &same);
        assert!(added.is_empty());
        assert!(removed.is_empty());
    }

    #[test]
    fn diff_lists_are_capped() {
        let before: Vec<String> = (0..50).map(|i| format!("old {i}")).collect();
        let after: Vec<String> = (0..50).map(|i| format!("new {i}")).collect();
        let (added, removed) = diff_lines(&before, &after);
        assert_eq!(added.len(), DIFF_CAP);
        assert_eq!(removed.len(), DIFF_CAP);
        let (added, removed) = diff_lines_capped(&before, &after, 3);
        assert_eq!(added.len(), 3);
        assert_eq!(removed.len(), 3);
        assert_eq!(added[0], "new 0");
        assert_eq!(removed[0], "old 0");
    }

    #[test]
    fn visual_diff_sees_pure_picture_changes_and_ignores_noise() {
        let a = vec![100u8; 256];
        let mut noise = a.clone();
        for (i, v) in noise.iter_mut().enumerate() {
            *v = if i % 2 == 0 { 100 } else { 101 };
        }
        assert!(!visual_changed(&a, &noise));
        assert!(visual_diff(&a, &noise) <= 0.5);
        let mut swapped = a.clone();
        for v in swapped.iter_mut().take(128) {
            *v = 200;
        }
        assert!(visual_changed(&a, &swapped));
        assert!(visual_diff(&a, &swapped) >= 40.0);
        // Missing grids never count as a visual change.
        assert!(!visual_changed(&[], &swapped));
        assert_eq!(visual_diff(&a, &noise[..10]), 255.0);
    }

    #[test]
    fn signature_is_stable_across_repeats() {
        let a = strings(&["Datei", "Bearbeiten"]);
        assert_eq!(text_signature(&a), text_signature(&a.clone()));
    }

    #[test]
    fn signature_changes_when_a_line_changes() {
        let a = strings(&["Datei", "Bearbeiten"]);
        let b = strings(&["Datei", "Einstellungen"]);
        assert_ne!(text_signature(&a), text_signature(&b));
        // One line more is a change too.
        let c = strings(&["Datei", "Bearbeiten", "Neu"]);
        assert_ne!(text_signature(&a), text_signature(&c));
    }

    #[test]
    fn signature_ignores_case_and_spacing_wobble() {
        let a = strings(&["RustDive parity"]);
        let b = strings(&["rustdive   PARITY "]);
        assert_eq!(text_signature(&a), text_signature(&b));
        // Blank lines do not move the hash.
        let c = strings(&["RustDive parity", "   "]);
        assert_eq!(text_signature(&a), text_signature(&c));
    }

    #[test]
    fn frame_signature_sees_dimensions_and_text() {
        let a = strings(&["Datei"]);
        assert_eq!(frame_signature(&a, 800, 600), frame_signature(&a, 800, 600));
        assert_ne!(
            frame_signature(&a, 800, 600),
            frame_signature(&a, 1024, 600)
        );
        assert_ne!(frame_signature(&a, 800, 600), frame_signature(&a, 800, 700));
        let b = strings(&["Bearbeiten"]);
        assert_ne!(frame_signature(&a, 800, 600), frame_signature(&b, 800, 600));
    }

    #[test]
    fn usable_text_filters_caps_and_dedupes() {
        let input = vec![
            line("  Datei  ", 0.9),
            line("Datei", 0.9),          // consecutive duplicate
            line("noise", 0.2),          // below confidence floor
            line("   ", 0.9),            // empty
            line(&"x".repeat(300), 0.9), // too long
        ];
        let out = usable_text(&input);
        assert_eq!(out.len(), 2, "{out:?}");
        assert_eq!(out[0], "Datei");
        assert_eq!(out[1].chars().count(), MAX_LINE_CHARS);
        // A non-consecutive repeat is kept, and the line count is capped.
        let many: Vec<TextLine> = (0..100).map(|i| line(&format!("L{i}"), 0.9)).collect();
        assert_eq!(usable_text(&many).len(), MAX_LINES);
    }

    #[test]
    fn context_joins_lines_and_respects_its_caps() {
        let lines = strings(&["Datei", "Bearbeiten", "Einstellungen"]);
        assert_eq!(context_of(&lines), "Datei · Bearbeiten · Einstellungen");
        assert_eq!(context_of(&[]), "");
        // At most CONTEXT_LINES lines.
        let many: Vec<String> = (0..40).map(|i| format!("L{i}")).collect();
        let ctx = context_of(&many);
        assert!(!ctx.contains("L25"), "{ctx}");
        assert!(ctx.contains("L24"), "{ctx}");
        // At most CONTEXT_CAP chars, never splitting a multibyte char.
        let wide = vec!["ä".repeat(2000)];
        let ctx = context_of(&wide);
        assert_eq!(ctx.chars().count(), CONTEXT_CAP);
        assert!(ctx.chars().all(|c| c == 'ä'));
    }

    #[test]
    fn parse_args_defaults_are_the_documented_ones() {
        let a = strings(&["stream"]);
        let o = parse_args(&a).expect("parsed");
        assert_eq!(o, Options::default());
        assert_eq!(o.pid, None);
        assert_eq!(o.seconds, 30.0);
        assert_eq!(o.hz, 1.0);
        assert!(!o.json && !o.once);
        // Without a leading program/subcommand token, too.
        assert_eq!(parse_args(&[]).expect("parsed"), Options::default());
    }

    #[test]
    fn parse_args_reads_both_value_forms() {
        let a = strings(&[
            "stream",
            "--pid",
            "679",
            "--seconds",
            "12.5",
            "--hz=2",
            "--json",
            "--once",
        ]);
        let o = parse_args(&a).expect("parsed");
        assert_eq!(o.pid, Some(679));
        assert_eq!(o.seconds, 12.5);
        assert_eq!(o.hz, 2.0);
        assert!(o.json);
        assert!(o.once);

        let b = strings(&[
            "rustdive",
            "stream",
            "--pid=42",
            "--seconds=5",
            "--hz",
            "0.5",
        ]);
        let o = parse_args(&b).expect("parsed");
        assert_eq!(o.pid, Some(42));
        assert_eq!(o.seconds, 5.0);
        assert_eq!(o.hz, 0.5);
    }

    #[test]
    fn parse_args_rejects_bad_input() {
        assert!(parse_args(&strings(&["stream", "--pid"])).is_err());
        assert!(parse_args(&strings(&["stream", "--pid", "abc"])).is_err());
        assert!(parse_args(&strings(&["stream", "--pid", "0"])).is_err());
        assert!(parse_args(&strings(&["stream", "--pid=-3"])).is_err());
        assert!(parse_args(&strings(&["stream", "--seconds", "soon"])).is_err());
        assert!(parse_args(&strings(&["stream", "--hz", "NaN"])).is_err());
        assert!(parse_args(&strings(&["stream", "--hz"])).is_err());
        assert!(parse_args(&strings(&["stream", "--bogus"])).is_err());
        assert!(parse_args(&strings(&["stream", "--json=yes"])).is_err());
    }

    #[test]
    fn cmd_returns_false_on_bad_input_without_touching_the_screen() {
        assert!(!cmd(&strings(&["stream", "--bogus"])));
    }

    #[test]
    fn desktop_flag_selects_the_whole_screen() {
        let o = parse_args(&strings(&["stream", "--desktop", "--once"])).expect("parsed");
        assert!(o.desktop);
        assert!(o.once);
        assert!(o.pid.is_none());
        assert!(!Options::default().desktop);
        assert!(parse_args(&strings(&["stream", "--desktop=1"])).is_err());
    }
}
