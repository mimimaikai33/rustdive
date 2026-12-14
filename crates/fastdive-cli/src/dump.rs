//! `fastdive dump` — zeigt den Baum, den das Werkzeug sieht.
//!
//! Zwei Ausgaben mit unterschiedlichem Zweck: auf stdout eine Zeile pro Knoten
//! (JSONL, damit `jq` und spaetere Replays es lesen koennen), auf stderr eine
//! Zusammenfassung fuer den Menschen. Die Trennung ist Absicht — man soll die
//! Ausgabe in eine Datei leiten koennen, ohne die Diagnose mitzuschleppen.

use std::collections::HashMap;

use fastdive_core::{Node, Platform, SceneSnapshot, Scale};

pub fn run(limit: Option<usize>, pid: Option<i32>, a11y: bool) -> bool {
    let display = fastdive_mac::display_info();
    let scale = display.map(|d| d.scale).unwrap_or_else(Scale::default);

    let started = std::time::Instant::now();
    if let (true, Some(p)) = (a11y, pid) {
        let on = fastdive_mac::ax::enable_manual_accessibility(p);
        eprintln!("A11y     manueller Baum {}", if on { "eingeschaltet" } else { "nicht setzbar" });
    }

    let captured = match pid {
        Some(p) => fastdive_mac::ax::capture_tree_for_pid(p, scale),
        None => fastdive_mac::ax::capture_tree(scale),
    };
    let tree = match captured {
        Ok(t) => t,
        Err(e) => {
            eprintln!("AX-Baum nicht lesbar: {e}");
            eprintln!("Hilfe: `fastdive doctor` zeigt, welche Berechtigung fehlt.");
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
    let named = snapshot.nodes.iter().filter(|n| !n.label.is_empty()).count();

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
