//! `rustdive live` — the stream, not the step.
//!
//! What this changes, and why it is the shape it is: the competitor that set the
//! bar streams video and audio continuously and lets the model act whenever it
//! wants, instead of asking for a screenshot, waiting, acting, asking again. The
//! latency of that loop is the round trip, not the thinking.
//!
//! For this tool the picture is the accessibility tree, and the same rule
//! applies: read it continuously over one connection instead of once per goal.
//! Measured on this machine, a full walk of a browser window costs 100–400 ms and
//! the press itself 0.1 ms — so the stream is bounded by the reading, and saying
//! that out loud is more useful than a frames-per-second claim nobody can keep.
//!
//! What comes out is one JSON line per *change* and nothing per unchanged frame:
//! a consumer that wants to know what happened does not have to diff, and a
//! consumer that only wants a heartbeat can count lines. The statistics go to
//! stderr, so a pipe stays parseable.

use std::time::{Duration, Instant};

/// What one frame looked like, small enough to compare in microseconds.
///
/// Not the whole node: the signature is what a change is visible in, and keeping
/// the tree alive between frames would hold a stale copy of every element.
fn signature(role: &str, label: &str, x: f64, y: f64, w: f64, h: f64) -> String {
    format!("{role}\u{1}{label}\u{1}{x:.0},{y:.0},{w:.0},{h:.0}")
}

/// The labels that appeared or disappeared between two frames.
///
/// Set difference and not a diff algorithm: the tree has no order that a reader
/// could rely on, and a moved element is a new signature in the same set. The
/// result is meant for a person reading a terminal, so it is capped.
pub fn changed_labels(
    previous: &[String],
    current: &[String],
    cap: usize,
) -> (Vec<String>, Vec<String>) {
    let before: std::collections::HashSet<&str> = previous.iter().map(String::as_str).collect();
    let after: std::collections::HashSet<&str> = current.iter().map(String::as_str).collect();

    let mut added: Vec<String> = Vec::new();
    let mut removed: Vec<String> = Vec::new();
    for s in current {
        if !before.contains(s.as_str()) {
            added.push(name_of(s));
            if added.len() >= cap {
                break;
            }
        }
    }
    for s in previous {
        if !after.contains(s.as_str()) {
            removed.push(name_of(s));
            if removed.len() >= cap {
                break;
            }
        }
    }
    (added, removed)
}

/// The readable part of a signature: the label, or the role when it has none.
fn name_of(signature: &str) -> String {
    let mut parts = signature.split('\u{1}');
    let role = parts.next().unwrap_or("");
    let label = parts.next().unwrap_or("");
    let name = if label.trim().is_empty() { role } else { label };
    name.chars().take(48).collect()
}

/// Watches one app until `seconds` are over.
pub fn run(pid: i32, seconds: f64, hz: f64) -> bool {
    let display = rustdive_mac::display_info();
    let scale = match rustdive_mac::checked_display_scale(display) {
        Ok(scale) => scale,
        Err(error) => {
            eprintln!("{error}");
            return false;
        }
    };

    let Ok(handle) = rustdive_mac::ax::AppHandle::attach(pid, scale) else {
        eprintln!("Connection to app {pid} failed");
        return false;
    };

    let seconds = seconds.clamp(0.5, 3600.0);
    let hz = hz.clamp(0.2, 20.0);
    let pause = Duration::from_secs_f64(1.0 / hz);
    let deadline = Instant::now() + Duration::from_secs_f64(seconds);

    // The header goes to stderr with the statistics: stdout is the stream, and a
    // stream with a greeting in it is not a stream.
    eprintln!("Live     pid {pid} · up to {hz:.1} Hz · {seconds:.0} s · one connection");

    let mut previous: Vec<String> = Vec::new();
    let mut captures: Vec<f64> = Vec::new();
    let mut frames = 0usize;
    let mut changes = 0usize;
    let started = Instant::now();

    while Instant::now() < deadline {
        let t0 = Instant::now();
        let tree = match handle.capture() {
            Ok(t) => t,
            Err(e) => {
                eprintln!("Tree not readable: {e}");
                return false;
            }
        };
        let capture_ms = t0.elapsed().as_secs_f64() * 1000.0;
        captures.push(capture_ms);
        frames += 1;

        let current: Vec<String> = tree
            .nodes
            .iter()
            .map(|n| {
                signature(
                    &n.role, &n.label, n.bounds.x, n.bounds.y, n.bounds.w, n.bounds.h,
                )
            })
            .collect();

        if !previous.is_empty() && current != previous {
            changes += 1;
            let (added, removed) = changed_labels(&previous, &current, 6);
            println!(
                "{}",
                serde_json::json!({
                    "t_ms": (started.elapsed().as_secs_f64() * 1000.0).round() as u64,
                    "capture_ms": (capture_ms * 10.0).round() / 10.0,
                    "nodes": tree.nodes.len(),
                    "changed": true,
                    "added": added,
                    "removed": removed,
                })
            );
        }
        previous = current;

        // Sleep only what is left of the period: a capture that took longer than
        // the period must not be followed by another pause, or the stream would
        // report a rate it never held.
        let spent = t0.elapsed();
        if spent < pause {
            std::thread::sleep(pause - spent);
        }
    }

    if captures.is_empty() {
        eprintln!("No frame was read.");
        return false;
    }
    captures.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let p50 = captures[captures.len() / 2];
    let p90 = captures[(captures.len() * 9 / 10).min(captures.len() - 1)];
    let wall = started.elapsed().as_secs_f64();
    eprintln!(
        "Frames   {frames} in {wall:.1} s · {:.1} Hz held · {changes} change(s)",
        frames as f64 / wall
    );
    eprintln!(
        "Capture  p50 {p50:.1} ms · p90 {p90:.1} ms · max {:.1} ms",
        captures[captures.len() - 1]
    );
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sig(role: &str, label: &str) -> String {
        signature(role, label, 0.0, 0.0, 10.0, 10.0)
    }

    #[test]
    fn a_new_label_is_reported_once() {
        let before = vec![sig("AXButton", "Save"), sig("AXButton", "Cancel")];
        let after = vec![
            sig("AXButton", "Save"),
            sig("AXButton", "Cancel"),
            sig("AXStaticText", "Saved"),
        ];
        let (added, removed) = changed_labels(&before, &after, 6);
        assert_eq!(added, vec!["Saved".to_string()]);
        assert!(removed.is_empty());
    }

    #[test]
    fn a_vanished_label_is_reported_as_gone() {
        let before = vec![sig("AXButton", "Delete"), sig("AXButton", "Save")];
        let after = vec![sig("AXButton", "Save")];
        let (added, removed) = changed_labels(&before, &after, 6);
        assert!(added.is_empty());
        assert_eq!(removed, vec!["Delete".to_string()]);
    }

    #[test]
    fn an_element_without_a_label_is_named_by_its_role() {
        let before: Vec<String> = Vec::new();
        let after = vec![sig("AXGroup", "")];
        let (added, _) = changed_labels(&before, &after, 6);
        assert_eq!(added, vec!["AXGroup".to_string()]);
    }

    #[test]
    fn a_moved_element_counts_as_a_change() {
        // Same label, same role, other rectangle: the signature differs, so a
        // window that was dragged is a change and not silence.
        let before = vec![signature("AXButton", "Save", 0.0, 0.0, 10.0, 10.0)];
        let after = vec![signature("AXButton", "Save", 40.0, 0.0, 10.0, 10.0)];
        assert_ne!(before, after);
        let (added, removed) = changed_labels(&before, &after, 6);
        assert_eq!(added.len(), 1);
        assert_eq!(removed.len(), 1);
    }

    #[test]
    fn the_cap_holds() {
        let before: Vec<String> = Vec::new();
        let after: Vec<String> = (0..50).map(|i| sig("AXButton", &format!("B{i}"))).collect();
        let (added, _) = changed_labels(&before, &after, 6);
        assert_eq!(added.len(), 6);
    }
}
