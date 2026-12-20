//! `rustdive dump` — shows the tree the tool sees.
//!
//! Two outputs with different purposes: on stdout one line per node
//! (JSONL, so `jq` and later replays can read it), on stderr a
//! summary for the human. The split is deliberate — one should be able to
//! pipe the output into a file without dragging the diagnosis along.

use std::collections::HashMap;

use rustdive_core::{Node, Platform, SceneSnapshot};

pub fn run(limit: Option<usize>, pid: Option<i32>, a11y: bool, repeat: usize, all: bool) -> bool {
    let display = rustdive_mac::display_info();
    let scale = match rustdive_mac::checked_display_scale(display) {
        Ok(scale) => scale,
        Err(error) => {
            eprintln!("{error}");
            return false;
        }
    };

    // Repeat in the same process separates connection setup from real work.
    // A daemon pays the setup once, a CLI on every call.
    if repeat > 1 {
        let scale_for_loop = scale;
        let mut win = Vec::new();
        let mut walk = Vec::new();
        let mut total = Vec::new();
        for i in 0..repeat {
            let t0 = std::time::Instant::now();
            let captured = match (pid, all) {
                (Some(p), true) => rustdive_mac::ax::capture_all_for_pid(p, scale_for_loop),
                (Some(p), false) => rustdive_mac::ax::capture_tree_for_pid(p, scale_for_loop),
                (None, _) => rustdive_mac::ax::capture_tree(scale_for_loop),
            };
            let ms = t0.elapsed().as_secs_f64() * 1000.0;
            match captured {
                Ok(tree) => {
                    total.push(ms);
                    win.push(tree.timings.windows_ms);
                    walk.push(tree.timings.walk_ms);
                    if i == 0 {
                        eprintln!("Nodes    {}", tree.nodes.len());
                    }
                }
                Err(e) => {
                    eprintln!("Run {i}: {e}");
                    return false;
                }
            }
        }
        fn stats(mut v: Vec<f64>) -> (f64, f64) {
            v.sort_by(|a, b| a.partial_cmp(b).unwrap());
            (v[0], v[v.len() / 2])
        }
        let (w0, wp) = stats(win);
        let (k0, kp) = stats(walk);
        let (t0s, tp) = stats(total);
        eprintln!();
        eprintln!("{repeat} runs in the same process");
        eprintln!("  total           first {t0s:6.1} ms · median {tp:6.1} ms");
        eprintln!("  of it windows   first {w0:6.1} ms · median {wp:6.1} ms");
        eprintln!("  of it walk      first {k0:6.1} ms · median {kp:6.1} ms");
        return true;
    }

    let started = std::time::Instant::now();
    if let (true, Some(p)) = (a11y, pid) {
        let on = rustdive_mac::ax::enable_manual_accessibility(p);
        eprintln!(
            "A11y     manual tree {}",
            if on { "enabled" } else { "not settable" }
        );
    }

    let captured = match (pid, all) {
        (Some(p), true) => rustdive_mac::ax::capture_all_for_pid(p, scale),
        (Some(p), false) => rustdive_mac::ax::capture_tree_for_pid(p, scale),
        (None, _) => rustdive_mac::ax::capture_tree(scale),
    };
    let tree = match captured {
        Ok(t) => t,
        Err(e) => {
            eprintln!("AX tree not readable: {e}");
            eprintln!("Help: `rustdive doctor` shows which permission is missing.");
            return false;
        }
    };
    let elapsed = started.elapsed();

    // The hash is built from the same nodes that are printed —
    // otherwise one measures something other than what one sees.
    let snapshot = SceneSnapshot::seal_with(
        Platform::MacOs,
        display,
        tree.nodes.clone(),
        tree.degraded || tree.truncated,
    );

    let actionable = snapshot.actionable().count();
    let targets = snapshot.targets().count();
    let named = snapshot
        .nodes
        .iter()
        .filter(|n| !n.label.is_empty())
        .count();

    if let Some(d) = display {
        eprintln!(
            "Display  {:.0}x{:.0} pt / {}x{} px · {:.2}x",
            d.logical_w(),
            d.logical_h(),
            d.physical_w,
            d.physical_h,
            d.scale.factor
        );
    }
    eprintln!("App      {} (pid {})", tree.app_id, tree.pid);
    // "1 of 7" and not just "7": the count of windows an app HAS says nothing
    // about how many were read, and a reader who takes the first for the second
    // thinks a 900-node window was 7 windows of work.
    eprintln!(
        "Nodes    {} · depth {} · {} of {} windows · {} named · {} with actions · {} targets",
        snapshot.nodes.len(),
        tree.depth_reached,
        tree.windows_read,
        tree.windows,
        named,
        actionable,
        targets
    );
    if snapshot.degraded {
        eprintln!("WARNING  tree incomplete — no macro on this basis");
    }
    eprintln!(
        "Hash     {} · intent {}",
        snapshot.hash_short(),
        snapshot.intent_short()
    );
    eprintln!("Time     {:.2} ms", elapsed.as_secs_f64() * 1000.0);
    eprintln!(
        "  of it  frontmost {:.1} · create {:.1} · windows {:.1} · walk {:.1}",
        tree.timings.frontmost_ms,
        tree.timings.create_ms,
        tree.timings.windows_ms,
        tree.timings.walk_ms
    );
    eprintln!("Roles    {}", role_histogram(&snapshot.nodes));

    let printed: Vec<&Node> = match limit {
        Some(n) => snapshot.nodes.iter().take(n).collect(),
        None => snapshot.nodes.iter().collect(),
    };

    for node in printed {
        let shown = node.redacted();
        match serde_json::to_string(&shown) {
            Ok(line) => println!("{line}"),
            Err(e) => {
                eprintln!("Serialisierung fehlgeschlagen: {e}");
                return false;
            }
        }
    }

    true
}

fn role_histogram(nodes: &[Node]) -> String {
    let mut counts: HashMap<&str, usize> = HashMap::new();
    for n in nodes {
        let role = n.role.strip_prefix("AX").unwrap_or(&n.role);
        *counts.entry(role).or_insert(0) += 1;
    }
    let mut pairs: Vec<(&str, usize)> = counts.into_iter().collect();
    pairs.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(b.0)));
    pairs
        .iter()
        .take(8)
        .map(|(role, n)| format!("{role}:{n}"))
        .collect::<Vec<_>>()
        .join(" ")
}
