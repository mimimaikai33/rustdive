//! `rustdive plan` — what the agent sees, what it would do, and why.
//!
//! Two paths, same question, different cost:
//!
//! * Path 1, heuristic: label, identifier, role, focus. 17 to 73 µs, no
//!   model, no network. Covers everything that stands literally in the tree.
//! * Path 2, semantic: an embedding comparison. Around 60 ms. Covers what
//!   does not stand there literally — "open notes" against "Notizen", "make
//!   the window smaller" against "Minimize".
//!
//! The order is not a convenience but the result of a measurement: path 1
//! is three orders of magnitude cheaper and more accurate on literal hits,
//! because it does not have to estimate similarity. Therefore path 1 first,
//! and path 2 only when path 1 finds nothing or is unsure.

use rustdive_core::vector::{Confidence, Scored, Thresholds};
use rustdive_core::{Node, Risk, classify, decide, risk_input, tree_context};

use crate::embed::{Embedder, Endpoint, Unavailable};
use crate::task;

/// A candidate with its reasoning.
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
        eprintln!("Connection to app {pid} failed");
        return false;
    };

    let t0 = std::time::Instant::now();
    let tree = match handle.capture() {
        Ok(t) => t,
        Err(e) => {
            eprintln!("Tree not readable: {e}");
            return false;
        }
    };
    let capture_ms = t0.elapsed().as_secs_f64() * 1000.0;

    // Tree first, the menu bar as well. A menu item stands in no window, so the
    // tree never holds it: without this the preview said "no candidate" for a
    // command that `run` then found and pressed, and the two verbs disagreed
    // about the same goal. `run` reads the bar on a miss; here the ranking is
    // the answer, so it is read before ranking and reported separately.
    let mut nodes = tree.nodes.clone();
    let menus = handle.menu_nodes().unwrap_or_default();
    let menu_count = menus.len();
    nodes.extend(menus);

    let t1 = std::time::Instant::now();
    let mut ranked = rank(&nodes, goal);
    ranked.truncate(top);
    let rank_us = t1.elapsed().as_secs_f64() * 1_000_000.0;

    println!(
        "{} · {} nodes + {} menu items · {} candidates · capture {:.1} ms · ranking {:.0} µs",
        short_app(&tree.app_id),
        tree.nodes.len(),
        menu_count,
        nodes.iter().filter(|n| n.is_target()).count(),
        capture_ms,
        rank_us
    );
    if tree.degraded || tree.truncated {
        println!("WARNING  tree incomplete — no basis for a macro");
    }
    println!();

    // ---- Path 1
    //
    // The menu bar has its own rule — equality, not closeness — and `resolve`
    // checks it before any ranking. The preview has to show it first, otherwise
    // it reports "no candidate" for the very item that `run` then presses.
    let menu_hit = task::exact_menu(&nodes, goal);
    if let Some(n) = menu_hit {
        println!("Path 1   menu bar · title exact");
        println!(
            "1. {} {} {:?}",
            n.role_short(),
            if n.enabled { "" } else { "(disabled)" },
            truncate(&n.label, 42)
        );
        println!(
            "        {} → {}",
            classify(&risk_input(n, tree_context(&nodes))).tag(),
            decide(classify(&risk_input(n, tree_context(&nodes)))).tag()
        );
        println!("        id {}", n.id.0);
        println!();
    }
    if menu_hit.is_some() {
        // The bar already answered. The ranking stands beside it for
        // comparison, not as a second answer — a second "Path 1" heading would
        // read like two competing results.
        if !ranked.is_empty() {
            println!("Also     heuristic ranking, without a model");
            for (i, c) in ranked.iter().enumerate() {
                print_candidate(i + 1, c);
            }
        }
    } else if ranked.is_empty() {
        println!("Path 1   no candidate with a literal signal");
    } else {
        println!("Path 1   heuristic, without a model");
        for (i, c) in ranked.iter().enumerate() {
            print_candidate(i + 1, c);
        }
    }

    // ---- Path 2
    if semantic {
        println!();
        match semantic_scan(&nodes, goal, top) {
            Ok(s) => {
                println!(
                    "Path 2   {} · {} candidates · {:.1} ms · dimension {}",
                    s.model, s.pool_len, s.call_ms, s.dim
                );
                for (i, h) in s.hits.iter().enumerate() {
                    let n = &nodes[h.node_index];
                    println!(
                        "{}. [{:.3}] {} {} {:?}",
                        i + 1,
                        h.score,
                        n.role_short(),
                        if n.enabled { "" } else { "(disabled)" },
                        truncate(&n.label, 42)
                    );
                    println!("        id {}", n.id.0);
                }
                println!(
                    "Confidence gap {:.3} · {}",
                    s.confidence.margin,
                    if s.confidence.confident {
                        "sure"
                    } else {
                        "too close — path 2 would not act"
                    }
                );
            }
            Err(e) => {
                println!("Path 2   not available: {e}");
                println!("         Path 1 still stands.");
            }
        }
    } else if ranked.is_empty() && menu_hit.is_none() {
        println!();
        println!("Hint     With --semantic, path 2 decides (embeddings, ~60 ms).");
    }

    println!();
    // A menu hit is the answer of this run, so it names the next step. Without
    // this the output offered --semantic although the item stood right there.
    if let Some(n) = menu_hit {
        let risk = classify(&risk_input(n, tree_context(&nodes)));
        if risk.needs_human() {
            println!("Suggestion: look first — the gate wants a human here.");
        } else {
            println!(
                "Suggestion: rustdive press --pid {pid} {} --confirm",
                n.id.0
            );
        }
        return true;
    }
    match ranked.first().map(|c| c.risk) {
        Some(r) if !r.needs_human() => {
            println!(
                "Suggestion: rustdive press --pid {pid} {} --confirm",
                ranked[0].node.id.0
            );
        }
        Some(_) => {
            println!("Suggestion: look first — the gate wants a human here.");
        }
        None if !semantic => {
            println!("Suggestion: rustdive plan --pid {pid} {goal:?} --semantic");
        }
        None => {}
    }

    true
}

// ------------------------------------------------------------------ Path 2

/// A node that path 2 may score.
pub struct PoolEntry {
    /// Index in `SceneSnapshot::nodes`.
    pub node_index: usize,
    /// The text that gets embedded.
    pub text: String,
}

/// A hit from path 2.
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

/// Removes the status appendages that apps attach to labels.
///
/// Finder writes "03_Finanzen, 2 Objekte" and "IMG_2857.PNG, Fehler". The
/// addition is the same or nearly the same for every row and contributes
/// nothing to the question — it only blurs the similarity between candidates
/// that differ in content. Measured on a real Finder screen:
/// 4 of 8 instead of 5 of 8 without this cleanup, together with the role prefix.
///
/// Deliberately without a regular expression: the project has no foreign
/// crates, and the cases are few and named.
pub fn clean_label(label: &str) -> String {
    let mut current = label.trim().to_string();

    // Repeatedly, because "Macintosh HD, 494,4 GB, 81 GB frei" has two appendages.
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

/// The text that is embedded for a node.
///
/// Role plus cleaned label. The role helps, because the same
/// label means something different on a button and on an image.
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

/// Chooses which nodes go to a model at all.
///
/// The restriction is not an optimization but part of the accuracy:
/// a candidate field of a hundred menu entries blurs the similarity,
/// because many entries are thematically close to each other. What cannot
/// be pressed, is not visible or has no text at all cannot be a target and
/// only makes the question harder.
pub fn semantic_pool(nodes: &[Node], max: usize) -> Vec<PoolEntry> {
    let mut out = Vec::new();
    // One entry per text, the first in tree order.
    //
    // WebKit exposes the same button more than once — measured on one application's
    // "New chat": three nodes, one label, the same rectangle. Every copy went
    // into the pool, the three scores came back 0.676 / 0.673 / 0.673, and the
    // margin between the best and the second was 0.002: the gate read that as
    // "unsure" and refused a goal that was unambiguous to anyone looking at the
    // screen. An embedding cannot tell two identical texts apart, so the copies
    // were never information — only noise in the one number the gate reads.
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();

    for (i, n) in nodes.iter().enumerate() {
        if !n.enabled || n.actions.is_empty() || n.bounds.area() <= 0.0 {
            continue;
        }
        let Some(text) = embed_text(n) else {
            continue;
        };
        if !seen.insert(text.clone()) {
            continue;
        }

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

/// Ranks the nodes semantically against the goal.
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
    // At most 48 candidates: that keeps the call under one roundtrip
    // of around 60 ms and the context small enough that the similarity
    // distinguishes instead of blurs.
    let pool = semantic_pool(nodes, 48);
    if pool.is_empty() {
        return Err(Unavailable::BadReply(
            "no candidate with text in the tree".into(),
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

// ------------------------------------------------------------------ Path 1

/// Ranks the nodes against the goal. No model, no random numbers.
pub fn rank<'a>(nodes: &'a [Node], goal: &str) -> Vec<Candidate<'a>> {
    let tokens: Vec<String> = goal
        .to_lowercase()
        .split(|c: char| !c.is_alphanumeric() && c != '-')
        .filter(|t| t.chars().count() > 2)
        .map(|t| t.to_string())
        .collect();

    let mut out: Vec<Candidate> = Vec::new();
    // Once for the whole tree: whether a dialog is open and whether there is
    // an undo is a property of the screen, not of the individual node.
    let context = tree_context(nodes);

    for n in nodes {
        if !n.enabled || n.actions.is_empty() || n.bounds.area() <= 0.0 {
            continue;
        }

        let mut score = 0i32;
        let mut reasons: Vec<&'static str> = Vec::new();

        let label = n.label.to_lowercase();
        let ident = n.identifier.to_lowercase();

        // A hit in the label is the strongest signal we have without a model.
        let mut label_hits = 0;
        for t in &tokens {
            if label.contains(t.as_str()) {
                label_hits += 1;
            }
        }
        let ident_hits = tokens.iter().any(|t| ident.contains(t.as_str()));

        // Without a content signal nothing is suggested. Structure alone
        // (pressable, target role) is not enough: otherwise every button is a
        // candidate and the agent presses the first one. Failing loudly is
        // better than guessing.
        if label_hits == 0 && !ident_hits {
            continue;
        }

        if label_hits > 0 {
            score += 40 * label_hits;
            reasons.push("label matches");
        }
        if ident_hits {
            score += 30;
            reasons.push("identifier matches");
        }

        if n.actions.iter().any(|a| a == "AXPress") {
            score += 15;
            reasons.push("pressable");
        }
        if n.focused {
            score += 20;
            reasons.push("has focus");
        }
        if matches!(
            n.role.as_str(),
            "AXButton" | "AXMenuItem" | "AXLink" | "AXDockItem" | "AXTextField" | "AXCheckBox"
        ) {
            score += 10;
            reasons.push("target role");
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
        if n.enabled { "" } else { "(disabled)" },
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
    println!("        why: {}", c.reasons.join(", "));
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
            node("AXButton", "Delete all", &["AXPress"], true),
        ];
        let r = rank(&nodes, "delete");
        assert_eq!(r[0].node.label, "Delete all");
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
            clean_label("Protokoll 2026.txt, Fehler"),
            "Protokoll 2026.txt"
        );
        assert_eq!(
            clean_label("Macintosh HD, 494,4 GB, 81 GB frei"),
            "Macintosh HD"
        );
    }

    #[test]
    fn echter_inhalt_bleibt_stehen() {
        // A comma is not a status suffix. "Rechnung, Maerz" has to stay.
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

    /// Measured on a WebKit sidebar: the same button three times in one tree.
    /// The copies made the semantic margin 0.002, and the gate refused a goal
    /// that was obvious on screen.
    #[test]
    fn pool_haelt_ein_label_einmal() {
        let nodes = vec![
            node("AXButton", "Neue Sitzung", &["AXPress"], true),
            node("AXButton", "Neue Sitzung", &["AXPress"], true),
            node("AXButton", "Neue Sitzung", &["AXPress"], true),
            node("AXButton", "Kontext", &["AXPress"], true),
        ];
        let pool = semantic_pool(&nodes, 48);
        assert_eq!(pool.len(), 2);
        // The first occurrence wins, so the index still points into the tree.
        assert_eq!(pool[0].node_index, 0);
        assert_eq!(pool[1].node_index, 3);
    }

    #[test]
    fn pool_haelt_die_obergrenze_ein() {
        let nodes: Vec<Node> = (0..200)
            .map(|i| node("AXButton", &format!("Button {i}"), &["AXPress"], true))
            .collect();
        assert_eq!(semantic_pool(&nodes, 48).len(), 48);
    }

    #[test]
    fn pool_indices_zeigen_auf_den_ursprungsbaum() {
        // The index has to point at `nodes`, not at the filtered pile:
        // otherwise the agent acts on the wrong node.
        let mut unsichtbar = node("AXButton", "Weg", &["AXPress"], true);
        unsichtbar.bounds = Rect::new(0.0, 0.0, 0.0, 0.0);
        let nodes = vec![unsichtbar, node("AXButton", "Ziel", &["AXPress"], true)];
        let pool = semantic_pool(&nodes, 48);
        assert_eq!(pool[0].node_index, 1);
        assert_eq!(nodes[pool[0].node_index].label, "Ziel");
    }
}
