//! `fastdive plan` — was der Agent sieht, was er tun wuerde, und warum.
//!
//! Das ist Pfad 1: eine Heuristik ueber den Accessibility-Knoten, ohne
//! Modellaufruf. Sie ist bewusst nachvollziehbar — jedes Ziel traegt seine
//! Begruendung mit, damit man ihr widersprechen kann, bevor sie klickt.
//!
//! Sie ist auch der Beweis, dass ein Grossteil der Arbeit kein Modell braucht:
//! Rollen, Labels, Aktionen und Fokus stehen im Baum.

use fastdive_core::{Node, Risk, RiskInput, classify, decide};

/// Ein Kandidat mit Begruendung.
pub struct Candidate<'a> {
    pub node: &'a Node,
    pub score: i32,
    pub reasons: Vec<&'static str>,
    pub risk: Risk,
}

pub fn run(pid: i32, goal: &str, top: usize) -> bool {
    let display = fastdive_mac::display_info();
    let scale = display.map(|d| d.scale).unwrap_or_default();

    let Ok(handle) = fastdive_mac::ax::AppHandle::attach(pid, scale) else {
        eprintln!("Verbindung zur App {pid} fehlgeschlagen");
        return false;
    };

    let t0 = std::time::Instant::now();
    let tree = match handle.capture() {
        Ok(t) => t,
        Err(e) => {
            eprintln!("Baum nicht lesbar: {e}");
            return false;
        }
    };
    let capture_ms = t0.elapsed().as_secs_f64() * 1000.0;

    let t1 = std::time::Instant::now();
    let mut ranked = rank(&tree.nodes, goal);
    ranked.truncate(top);
    let rank_us = t1.elapsed().as_secs_f64() * 1_000_000.0;

    println!(
        "{} · {} Knoten · {} Kandidaten · Capture {:.1} ms · Ranking {:.0} µs",
        short_app(&tree.app_id),
        tree.nodes.len(),
        tree.nodes.iter().filter(|n| n.is_target()).count(),
        capture_ms,
        rank_us
    );
    if tree.degraded || tree.truncated {
        println!("WARNUNG  Baum unvollstaendig — keine Grundlage fuer ein Makro");
    }
    println!();

    if ranked.is_empty() {
        println!("Kein Ziel gefunden fuer: {goal:?}");
        println!("Das ist ein ehrliches Ergebnis, kein Fehler. Pfad 2 oder Pixel.");
        return true;
    }

    for (i, c) in ranked.iter().enumerate() {
        let n = c.node;
        println!(
            "{}. [{:>3}] {} {} {:?}",
            i + 1,
            c.score,
            n.role_short(),
            if n.enabled { "" } else { "(deaktiviert)" },
            truncate(&n.label, 42)
        );
        println!(
            "        {:.0},{:.0} {:.0}x{:.0} · {} · {} → {}",
            n.bounds.x,
            n.bounds.y,
            n.bounds.w,
            n.bounds.h,
            n.actions.join(" "),
            c.risk.tag(),
            decide(c.risk).tag()
        );
        println!("        warum: {}", c.reasons.join(", "));
        println!("        id {}", n.id.0);
    }

    println!();
    match ranked.first().map(|c| c.risk) {
        Some(r) if !r.needs_human() => {
            println!(
                "Vorschlag: fastdive press --pid {pid} {} --confirm",
                ranked[0].node.id.0
            );
        }
        Some(_) => {
            println!("Vorschlag: erst ansehen — das Gate will hier einen Menschen.");
        }
        None => {}
    }

    true
}

/// Rankt die Knoten gegen das Ziel. Kein Modell, keine Zufallszahlen.
pub fn rank<'a>(nodes: &'a [Node], goal: &str) -> Vec<Candidate<'a>> {
    let tokens: Vec<String> = goal
        .to_lowercase()
        .split(|c: char| !c.is_alphanumeric() && c != '-')
        .filter(|t| t.chars().count() > 2)
        .map(|t| t.to_string())
        .collect();

    let mut out: Vec<Candidate> = Vec::new();

    for n in nodes {
        if !n.enabled || n.actions.is_empty() || n.bounds.area() <= 0.0 {
            continue;
        }

        let mut score = 0i32;
        let mut reasons: Vec<&'static str> = Vec::new();

        let label = n.label.to_lowercase();
        let ident = n.identifier.to_lowercase();

        // Treffer im Label ist das staerkste Signal, das wir ohne Modell haben.
        let mut label_hits = 0;
        for t in &tokens {
            if label.contains(t.as_str()) {
                label_hits += 1;
            }
        }
        let ident_hits = tokens.iter().any(|t| ident.contains(t.as_str()));

        // Ohne inhaltliches Signal wird nichts vorgeschlagen. Struktur allein
        // (drueckbar, Zielrolle) reicht nicht: sonst ist jeder Knopf ein
        // Kandidat und der Agent druecke den erstbesten. Laut scheitern ist
        // besser als raten.
        if label_hits == 0 && !ident_hits {
            continue;
        }

        if label_hits > 0 {
            score += 40 * label_hits as i32;
            reasons.push("Label trifft");
        }
        if ident_hits {
            score += 30;
            reasons.push("Identifier trifft");
        }

        if n.actions.iter().any(|a| a == "AXPress") {
            score += 15;
            reasons.push("drueckbar");
        }
        if n.focused {
            score += 20;
            reasons.push("hat den Fokus");
        }
        if matches!(
            n.role.as_str(),
            "AXButton" | "AXMenuItem" | "AXLink" | "AXDockItem" | "AXTextField" | "AXCheckBox"
        ) {
            score += 10;
            reasons.push("Zielrolle");
        }

        let risk = classify(&RiskInput {
            role: &n.role,
            subrole: &n.subrole,
            label: &n.label,
            value: &n.value,
            actions: &n.actions,
            dialog_open: false,
            undo_available: true,
        });

        out.push(Candidate {
            node: n,
            score,
            reasons,
            risk,
        });
    }

    out.sort_by(|a, b| {
        b.score
            .cmp(&a.score)
            .then(a.node.label.len().cmp(&b.node.label.len()))
    });
    out
}

fn short_app(path: &str) -> String {
    path.rsplit('/')
        .find(|s| !s.is_empty())
        .unwrap_or(path)
        .to_string()
}

fn truncate(s: &str, max: usize) -> String {
    let mut out: String = s.chars().take(max).collect();
    if s.chars().count() > max {
        out.push('…');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use fastdive_core::{NodeId, Rect};

    fn node(role: &str, label: &str, actions: &[&str], enabled: bool) -> Node {
        Node {
            id: NodeId::derive("app", "win", role, label, &[0]),
            role: role.into(),
            subrole: String::new(),
            label: label.into(),
            value: String::new(),
            identifier: String::new(),
            bounds: Rect::new(10.0, 10.0, 80.0, 24.0),
            actions: actions.iter().map(|s| s.to_string()).collect(),
            enabled,
            focused: false,
        }
    }

    #[test]
    fn label_treffer_gewinnt_gegen_zufallsknopf() {
        let nodes = vec![
            node("AXButton", "Abbrechen", &["AXPress"], true),
            node("AXButton", "Downloads sortieren", &["AXPress"], true),
        ];
        let r = rank(&nodes, "sortier die downloads");
        assert_eq!(r[0].node.label, "Downloads sortieren");
    }

    #[test]
    fn deaktivierte_und_flaechlose_knoten_werden_nicht_angeboten() {
        let mut leer = node("AXButton", "Downloads", &["AXPress"], true);
        leer.bounds = Rect::new(0.0, 0.0, 0.0, 0.0);
        let nodes = vec![
            node("AXButton", "Downloads", &["AXPress"], false),
            leer,
            node("AXStaticText", "Downloads", &[], true),
        ];
        assert!(rank(&nodes, "downloads").is_empty());
    }

    #[test]
    fn ohne_signal_kein_vorschlag() {
        let nodes = vec![node("AXButton", "Weiter", &["AXPress"], true)];
        assert!(rank(&nodes, "rechnung exportieren").is_empty());
    }

    #[test]
    fn loeschknopf_bekommt_irreversibles_risiko() {
        let nodes = vec![
            node("AXButton", "Weiter", &["AXPress"], true),
            node("AXButton", "Alle löschen", &["AXPress"], true),
        ];
        let r = rank(&nodes, "löschen");
        assert_eq!(r[0].node.label, "Alle löschen");
        assert_eq!(r[0].risk, Risk::Irreversible);
        assert!(r[0].risk.needs_human());
    }
}
