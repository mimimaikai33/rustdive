//! `rustdive plan` — was der Agent sieht, was er tun wuerde, und warum.
//!
//! Zwei Pfade, gleiche Frage, verschiedene Kosten:
//!
//! * Pfad 1, Heuristik: Label, Identifier, Rolle, Fokus. 17 bis 73 µs, kein
//!   Modell, kein Netz. Deckt alles ab, was woertlich im Baum steht.
//! * Pfad 2, semantisch: ein Embedding-Vergleich. Rund 60 ms. Deckt ab, was
//!   nicht woertlich dasteht — "open notes" gegen "Notizen", "mach das
//!   Fenster kleiner" gegen "Minimieren".
//!
//! Die Reihenfolge ist keine Bequemlichkeit, sondern das Ergebnis einer
//! Messung: Pfad 1 ist um drei Groessenordnungen billiger und bei woertlichen
//! Treffern genauer, weil er keine Aehnlichkeit schaetzen muss. Deshalb
//! zuerst Pfad 1, und Pfad 2 nur, wenn Pfad 1 nichts findet oder unsicher ist.

use rustdive_core::vector::{Confidence, Scored, Thresholds};
use rustdive_core::{Node, Risk, classify, decide, risk_input, tree_context};

use crate::embed::{Embedder, Endpoint, Unavailable};

/// Ein Kandidat mit Begruendung.
pub struct Candidate<'a> {
    pub node: &'a Node,
    pub score: i32,
    pub reasons: Vec<&'static str>,
    pub risk: Risk,
}

pub fn run(pid: i32, goal: &str, top: usize, semantic: bool) -> bool {
    let display = rustdive_mac::display_info();
    let scale = display.map(|d| d.scale).unwrap_or_default();

    let Ok(handle) = rustdive_mac::ax::AppHandle::attach(pid, scale) else {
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

    // ---- Pfad 1
    if ranked.is_empty() {
        println!("Pfad 1   kein Kandidat mit woertlichem Signal");
    } else {
        println!("Pfad 1   Heuristik, ohne Modell");
        for (i, c) in ranked.iter().enumerate() {
            print_candidate(i + 1, c);
        }
    }

    // ---- Pfad 2
    if semantic {
        println!();
        match semantic_scan(&tree.nodes, goal, top) {
            Ok(s) => {
                println!(
                    "Pfad 2   {} · {} Kandidaten · {:.1} ms · Dimension {}",
                    s.model, s.pool_len, s.call_ms, s.dim
                );
                for (i, h) in s.hits.iter().enumerate() {
                    let n = &tree.nodes[h.node_index];
                    println!(
                        "{}. [{:.3}] {} {} {:?}",
                        i + 1,
                        h.score,
                        n.role_short(),
                        if n.enabled { "" } else { "(deaktiviert)" },
                        truncate(&n.label, 42)
                    );
                    println!("        id {}", n.id.0);
                }
                println!(
                    "Konfidenz Abstand {:.3} · {}",
                    s.confidence.margin,
                    if s.confidence.confident {
                        "sicher"
                    } else {
                        "zu knapp — Pfad 2 wuerde nicht handeln"
                    }
                );
            }
            Err(e) => {
                println!("Pfad 2   nicht verfuegbar: {e}");
                println!("         Pfad 1 steht trotzdem.");
            }
        }
    } else if ranked.is_empty() {
        println!();
        println!("Hinweis  Mit --semantic entscheidet Pfad 2 (Embeddings, ~60 ms).");
    }

    println!();
    match ranked.first().map(|c| c.risk) {
        Some(r) if !r.needs_human() => {
            println!(
                "Vorschlag: rustdive press --pid {pid} {} --confirm",
                ranked[0].node.id.0
            );
        }
        Some(_) => {
            println!("Vorschlag: erst ansehen — das Gate will hier einen Menschen.");
        }
        None if !semantic => {
            println!("Vorschlag: rustdive plan --pid {pid} {goal:?} --semantic");
        }
        None => {}
    }

    true
}

// ------------------------------------------------------------------ Pfad 2

/// Ein Knoten, den Pfad 2 bewerten darf.
pub struct PoolEntry {
    /// Index in `SceneSnapshot::nodes`.
    pub node_index: usize,
    /// Der Text, der eingebettet wird.
    pub text: String,
}

/// Ein Treffer von Pfad 2.
pub struct Hit {
    pub node_index: usize,
    pub score: f32,
}

pub struct SemanticScan {
    pub hits: Vec<Hit>,
    pub confidence: Confidence,
    pub call_ms: f64,
    pub dim: usize,
    pub model: String,
    pub pool_len: usize,
}

/// Entfernt Statusanhaengsel, die Apps an Beschriftungen haengen.
///
/// Finder schreibt "03_Finanzen, 2 Objekte" und "IMG_2857.PNG, Fehler". Der
/// Zusatz ist fuer jede Zeile gleich oder fast gleich und traegt nichts zur
/// Frage bei — er verwischt nur die Aehnlichkeit zwischen Kandidaten, die
/// sich inhaltlich unterscheiden. Gemessen auf einem echten Finder-Schirm:
/// 4 von 8 statt 5 von 8 ohne diese Bereinigung, zusammen mit dem Rollenpraefix.
///
/// Bewusst ohne regulaeren Ausdruck: das Projekt hat keine Fremd-Crates, und
/// die Faelle sind wenige und benannt.
pub fn clean_label(label: &str) -> String {
    let mut current = label.trim().to_string();

    // Mehrfach, weil "Macintosh HD, 494,4 GB, 81 GB frei" zwei Anhaengsel hat.
    for _ in 0..3 {
        let Some((head, tail)) = current.rsplit_once(", ") else {
            break;
        };
        let t = tail.trim();
        let starts_digit = t
            .chars()
            .next()
            .map(|c| c.is_ascii_digit())
            .unwrap_or(false);

        let status = t == "Fehler"
            || t.contains("Objekt")
            || t.contains("Elemente")
            || t.contains("Eintr")
            || t.starts_with("von ")
            || (starts_digit && (t.contains("GB") || t.contains("MB") || t.contains("KB")));

        if !status || head.trim().is_empty() {
            break;
        }
        current = head.trim().to_string();
    }

    current
}

/// Der Text, der fuer einen Knoten eingebettet wird.
///
/// Rolle plus bereinigte Beschriftung. Die Rolle hilft, weil dieselbe
/// Beschriftung auf einem Knopf und auf einem Bild etwas anderes bedeutet.
pub fn embed_text(node: &Node) -> Option<String> {
    let raw = if !node.label.trim().is_empty() {
        node.label.trim()
    } else if !node.identifier.trim().is_empty() {
        node.identifier.trim()
    } else if !node.value.trim().is_empty() {
        node.value.trim()
    } else {
        return None;
    };

    let cleaned = clean_label(raw);
    if cleaned.is_empty() || cleaned.chars().count() > 80 {
        return None;
    }

    let role = node.role_short();
    if role.is_empty() {
        Some(cleaned)
    } else {
        Some(format!("{role}: {cleaned}"))
    }
}

/// Waehlt, welche Knoten ueberhaupt an ein Modell gehen.
///
/// Die Einschraenkung ist keine Optimierung, sondern Teil der Genauigkeit:
/// ein Kandidatenfeld aus hundert Menueeintraegen verwischt die Aehnlichkeit,
/// weil viele Eintraege thematisch nah beieinander liegen. Was nicht
/// drueckbar, nicht sichtbar oder ohne jeden Text ist, kann kein Ziel sein und
/// macht die Frage nur schwerer.
pub fn semantic_pool(nodes: &[Node], max: usize) -> Vec<PoolEntry> {
    let mut out = Vec::new();

    for (i, n) in nodes.iter().enumerate() {
        if !n.enabled || n.actions.is_empty() || n.bounds.area() <= 0.0 {
            continue;
        }
        let Some(text) = embed_text(n) else {
            continue;
        };

        out.push(PoolEntry {
            node_index: i,
            text,
        });
        if out.len() >= max {
            break;
        }
    }

    out
}

/// Rangt die Knoten semantisch gegen das Ziel.
pub fn semantic_scan(nodes: &[Node], goal: &str, top: usize) -> Result<SemanticScan, Unavailable> {
    semantic_scan_with(
        nodes,
        goal,
        top,
        Endpoint::from_env(),
        Thresholds::default(),
    )
}

pub fn semantic_scan_with(
    nodes: &[Node],
    goal: &str,
    top: usize,
    endpoint: Endpoint,
    thresholds: Thresholds,
) -> Result<SemanticScan, Unavailable> {
    // Hoechstens 48 Kandidaten: das haelt den Aufruf unter einem Roundtrip
    // von rund 60 ms und den Kontext klein genug, dass die Aehnlichkeit
    // unterscheidet statt verwischt.
    let pool = semantic_pool(nodes, 48);
    if pool.is_empty() {
        return Err(Unavailable::BadReply(
            "kein Kandidat mit Text im Baum".into(),
        ));
    }

    let texts: Vec<String> = pool.iter().map(|p| p.text.clone()).collect();

    let mut embedder = Embedder::connect(endpoint)?;
    let model = embedder.endpoint.model.clone();
    let result = embedder.rank_against(goal, &texts, thresholds)?;

    let hits: Vec<Hit> = result
        .ranked
        .iter()
        .take(top)
        .map(|s: &Scored| Hit {
            node_index: pool[s.index].node_index,
            score: s.score,
        })
        .collect();

    Ok(SemanticScan {
        hits,
        confidence: result.confidence,
        call_ms: result.call_ms,
        dim: result.dim,
        model,
        pool_len: pool.len(),
    })
}

// ------------------------------------------------------------------ Pfad 1

/// Rankt die Knoten gegen das Ziel. Kein Modell, keine Zufallszahlen.
pub fn rank<'a>(nodes: &'a [Node], goal: &str) -> Vec<Candidate<'a>> {
    let tokens: Vec<String> = goal
        .to_lowercase()
        .split(|c: char| !c.is_alphanumeric() && c != '-')
        .filter(|t| t.chars().count() > 2)
        .map(|t| t.to_string())
        .collect();

    let mut out: Vec<Candidate> = Vec::new();
    // Einmal fuer den ganzen Baum: ob ein Dialog offen ist und ob es ein Undo
    // gibt, ist eine Eigenschaft des Schirms, nicht des einzelnen Knotens.
    let context = tree_context(nodes);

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
            score += 40 * label_hits;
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

        let risk = classify(&risk_input(n, context));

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

fn print_candidate(i: usize, c: &Candidate) {
    let n = c.node;
    println!(
        "{i}. [{:>3}] {} {} {:?}",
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
    use rustdive_core::{NodeId, Rect};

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

    #[test]
    fn pool_laesst_weg_was_kein_ziel_sein_kann() {
        let mut ohne_flaeche = node("AXButton", "Unsichtbar", &["AXPress"], true);
        ohne_flaeche.bounds = Rect::new(0.0, 0.0, 0.0, 0.0);
        let nodes = vec![
            node("AXButton", "Speichern", &["AXPress"], true),
            node("AXButton", "Aus", &["AXPress"], false),
            ohne_flaeche,
            node("AXStaticText", "Nur Text", &[], true),
            node("AXButton", "   ", &["AXPress"], true),
        ];
        let pool = semantic_pool(&nodes, 48);
        assert_eq!(pool.len(), 1);
        assert_eq!(pool[0].text, "Button: Speichern");
        assert_eq!(pool[0].node_index, 0);
    }

    #[test]
    fn pool_nimmt_identifier_wenn_das_label_fehlt() {
        let mut n = node("AXButton", "", &["AXPress"], true);
        n.identifier = "saveButton".into();
        let pool = semantic_pool(&[n], 48);
        assert_eq!(pool[0].text, "Button: saveButton");
    }

    #[test]
    fn pool_nimmt_den_wert_wenn_alles_andere_fehlt() {
        let mut n = node("AXTextField", "", &["AXPress"], true);
        n.value = "Rechnung 2026".into();
        let pool = semantic_pool(&[n], 48);
        assert_eq!(pool[0].text, "TextField: Rechnung 2026");
    }

    #[test]
    fn statusanhaengsel_werden_entfernt() {
        assert_eq!(clean_label("03_Finanzen, 2 Objekte"), "03_Finanzen");
        assert_eq!(clean_label("04_Dev_Projekte, Fehler"), "04_Dev_Projekte");
        assert_eq!(
            clean_label("Notiz von ChatGPT.txt, Fehler"),
            "Notiz von ChatGPT.txt"
        );
        assert_eq!(
            clean_label("Macintosh HD, 494,4 GB, 81 GB frei"),
            "Macintosh HD"
        );
    }

    #[test]
    fn echter_inhalt_bleibt_stehen() {
        // Ein Komma ist kein Statusanhaengsel. "Rechnung, Maerz" muss bleiben.
        assert_eq!(clean_label("Rechnung, Maerz"), "Rechnung, Maerz");
        assert_eq!(clean_label("Schreibtisch"), "Schreibtisch");
        assert_eq!(
            clean_label("Foto am 04.12.26 um 01.13, Fehler"),
            "Foto am 04.12.26 um 01.13"
        );
        assert_eq!(
            clean_label("dual-tui-demo.mp4, Fehler"),
            "dual-tui-demo.mp4"
        );
    }

    #[test]
    fn einahnengsel_ohne_hauptteil_wird_nicht_verschluckt() {
        assert_eq!(clean_label(", Fehler"), ", Fehler");
    }

    #[test]
    fn pool_haelt_die_obergrenze_ein() {
        let nodes: Vec<Node> = (0..200)
            .map(|i| node("AXButton", &format!("Knopf {i}"), &["AXPress"], true))
            .collect();
        assert_eq!(semantic_pool(&nodes, 48).len(), 48);
    }

    #[test]
    fn pool_indices_zeigen_auf_den_ursprungsbaum() {
        // Der Index muss auf `nodes` zeigen, nicht auf den gefilterten Haufen:
        // sonst handelt der Agent auf dem falschen Knoten.
        let mut unsichtbar = node("AXButton", "Weg", &["AXPress"], true);
        unsichtbar.bounds = Rect::new(0.0, 0.0, 0.0, 0.0);
        let nodes = vec![unsichtbar, node("AXButton", "Ziel", &["AXPress"], true)];
        let pool = semantic_pool(&nodes, 48);
        assert_eq!(pool[0].node_index, 1);
        assert_eq!(nodes[pool[0].node_index].label, "Ziel");
    }
}
