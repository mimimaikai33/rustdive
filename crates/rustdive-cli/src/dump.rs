//! `rustdive dump` — zeigt den Baum, den das Werkzeug sieht.
//!
//! Zwei Ausgaben mit unterschiedlichem Zweck: auf stdout eine Zeile pro Knoten
//! (JSONL, damit `jq` und spaetere Replays es lesen koennen), auf stderr eine
//! Zusammenfassung fuer den Menschen. Die Trennung ist Absicht — man soll die
//! Ausgabe in eine Datei leiten koennen, ohne die Diagnose mitzuschleppen.

use std::collections::HashMap;

use rustdive_core::{Node, Platform, SceneSnapshot};

pub fn run(limit: Option<usize>, pid: Option<i32>, a11y: bool, repeat: usize) -> bool {
    let display = rustdive_mac::display_info();
    let scale = display.map(|d| d.scale).unwrap_or_default();

    // Repeat im selben Prozess trennt Verbindungsaufbau von echter Arbeit.
    // Ein Daemon zahlt den Aufbau einmal, ein CLI bei jedem Aufruf.
    if repeat > 1 {
        let scale_for_loop = scale;
        let mut win = Vec::new();
        let mut walk = Vec::new();
        let mut total = Vec::new();
        for i in 0..repeat {
            let t0 = std::time::Instant::now();
            let captured = match pid {
                Some(p) => rustdive_mac::ax::capture_tree_for_pid(p, scale_for_loop),
                None => rustdive_mac::ax::capture_tree(scale_for_loop),
            };
            let ms = t0.elapsed().as_secs_f64() * 1000.0;
            match captured {
                Ok(tree) => {
                    total.push(ms);
                    win.push(tree.timings.windows_ms);
                    walk.push(tree.timings.walk_ms);
                    if i == 0 {
                        eprintln!("Knoten   {}", tree.nodes.len());
                    }
                }
                Err(e) => {
                    eprintln!("Lauf {i}: {e}");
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
        eprintln!("{repeat} Laeufe im selben Prozess");
        eprintln!("  gesamt          erster {t0s:6.1} ms · median {tp:6.1} ms");
        eprintln!("  davon windows   erster {w0:6.1} ms · median {wp:6.1} ms");
        eprintln!("  davon walk      erster {k0:6.1} ms · median {kp:6.1} ms");
        return true;
    }

    let started = std::time::Instant::now();
    if let (true, Some(p)) = (a11y, pid) {
        let on = rustdive_mac::ax::enable_manual_accessibility(p);
        eprintln!(
            "A11y     manueller Baum {}",
            if on { "eingeschaltet" } else { "nicht setzbar" }
        );
    }

    let captured = match pid {
        Some(p) => rustdive_mac::ax::capture_tree_for_pid(p, scale),
        None => rustdive_mac::ax::capture_tree(scale),
    };
    let tree = match captured {
        Ok(t) => t,
        Err(e) => {
            eprintln!("AX-Baum nicht lesbar: {e}");
            eprintln!("Hilfe: `rustdive doctor` zeigt, welche Berechtigung fehlt.");
            return false;
        }
    };
    let elapsed = started.elapsed();

    // Der Hash wird aus denselben Knoten gebildet, die auch ausgegeben werden —
    // sonst misst man etwas anderes, als man sieht.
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
    eprintln!(
        "Knoten   {} · Tiefe {} · {} Fenster · {} benannt · {} mit Aktionen · {} Ziele",
        snapshot.nodes.len(),
        tree.depth_reached,
        tree.windows,
        named,
        actionable,
        targets
    );
    if snapshot.degraded {
        eprintln!("WARNUNG  Baum unvollstaendig — kein Makro auf dieser Grundlage");
    }
    eprintln!(
        "Hash     {} · Intent {}",
        snapshot.hash_short(),
        snapshot.intent_short()
    );
    eprintln!("Dauer    {:.2} ms", elapsed.as_secs_f64() * 1000.0);
    eprintln!(
        "  davon  frontmost {:.1} · create {:.1} · windows {:.1} · walk {:.1}",
        tree.timings.frontmost_ms,
        tree.timings.create_ms,
        tree.timings.windows_ms,
        tree.timings.walk_ms
    );
    eprintln!("Rollen   {}", role_histogram(&snapshot.nodes));

    let printed: Vec<&Node> = match limit {
        Some(n) => snapshot.nodes.iter().take(n).collect(),
        None => snapshot.nodes.iter().collect(),
    };

    for node in printed {
        match serde_json::to_string(node) {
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
