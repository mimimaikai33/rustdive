//! `rustdive plan` — what the agent sees, what it would do, and why.
//!
//! Two paths, same question, different cost:
//!
//! * Path 1, heuristic: label, value, identifier, subrole, role, focus. No
//!   model, no network. Covers everything that stands literally in the tree.
//!   Measured on this machine, release build: 47 µs on a 3030-node tree in
//!   which nothing answers to the goal, 2.6 ms in which every row does — 3000
//!   candidates. A real Finder window with 1200 rows: 2.3 to 4.1 ms.
//! * Path 2, semantic: an embedding comparison. Around 60 ms. Covers what
//!   does not stand there literally — "open notes" against "Notizen", "make
//!   the window smaller" against "Minimize".
//!
//! The order is not a convenience but the result of a measurement: path 1
//! is still more than twenty times cheaper than path 2 even on the screen with
//! the most names, and more accurate on literal hits, because it does not have
//! to estimate similarity. Therefore path 1 first, and path 2 only when path 1
//! finds nothing or is unsure.
//!
//! Both paths take an element's name from the same four places and in the same
//! order — `SOURCES`, strongest first. That is not tidiness either: path 2 can
//! only be checked against path 1 if the two describe an element by the same
//! word, and on a screen where the platform keeps the names somewhere other than
//! the label, a disagreement means path 2's answer never matches path 1's.

use rustdive_core::vector::{Confidence, Scored, Thresholds};
use rustdive_core::{Node, Risk, classify, decide, risk_input, tree_context};

use crate::embed::{Embedder, Endpoint, Unavailable};
use crate::task;

/// Where an element's name can stand, strongest first.
///
/// The order is a claim about the platform, and every step of it comes from what
/// a real tree delivers — measured on this machine:
///
/// * `label` — `AXTitle`/`AXDescription`. The word the app puts on the control,
///   and the one a person reads off it.
/// * `value` — `AXValue`. For a row, a cell, a text view or a slider this is the
///   *only* name there is: measured in a Finder window with 1200 rows, 20 of the
///   3000 nodes carry a label and 291 carry a file name here; TextEdit's document
///   text stands here too. A ranking answers "what did the person see", and a
///   value is on the screen.
/// * `identifier` — `AXIdentifier`. Exact, stable, and invisible: a developer's
///   anchor rather than a name anybody reads.
/// * `subrole` — the kind of a nameless control (`AXCloseButton`,
///   `AXSearchField`). A kind is not a name: it is shared by every row of a
///   table, so it comes last and only counts for an element that has no other
///   name at all.
///
/// The labels in the ranking follow the same steps (`rank`), so a label hit can
/// never lose to a value hit of the same strength.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    Label,
    Value,
    Identifier,
    Subrole,
}

/// The sources in the order a name is looked for.
pub const SOURCES: [Source; 4] = [
    Source::Label,
    Source::Value,
    Source::Identifier,
    Source::Subrole,
];

impl Source {
    /// The text this source carries for this node, trimmed. Empty when none.
    fn text(self, node: &Node) -> &str {
        let raw = match self {
            Source::Label => &node.label,
            Source::Value => node.public_value(),
            Source::Identifier => &node.identifier,
            Source::Subrole => &node.subrole,
        };
        raw.trim()
    }

    /// What one matching goal word in this source is worth.
    ///
    /// Five apart, so the order is total: at equal strength — one word against
    /// one word — a label cannot lose to a value, nor a value to an identifier.
    ///
    /// The terms add up, as label and identifier already did before this change,
    /// so an element that carries the name in two places can outrank a labelled
    /// element that carries it in one. That is corroboration, not a weaker source
    /// winning: it is the same arithmetic the ranking always used.
    fn weight(self) -> i32 {
        match self {
            Source::Label => 40,
            Source::Value => 35,
            Source::Identifier => 30,
            Source::Subrole => 20,
        }
    }

    /// Content counts per word; an anchor counts once.
    ///
    /// A label or a value that carries three of the goal's words is a better
    /// answer than one that carries one. An identifier and a subrole are single
    /// words of a kind — counting them per word would let a long internal name
    /// outrank the word a person actually reads.
    fn per_word(self) -> bool {
        matches!(self, Source::Label | Source::Value)
    }

    pub fn tag(self) -> &'static str {
        match self {
            Source::Label => "label",
            Source::Value => "value",
            Source::Identifier => "identifier",
            Source::Subrole => "subrole",
        }
    }
}

/// Is this an element without a name of its own?
///
/// Only then does its subrole say anything: `AXCloseButton` is not the name of a
/// button that already says "Schließen", and every row of a table shares
/// `AXOutlineRow`, which names no row.
fn subrole_is_the_name(node: &Node) -> bool {
    node.label.trim().is_empty()
        && node.public_value().trim().is_empty()
        && node.identifier.trim().is_empty()
}

/// The name of an element, and where it came from.
///
/// One definition for both paths: path 1 ranks with it, path 2 embeds it. Two
/// orders would let the paths call the same element by two names.
///
/// A subrole is returned stripped of the platform prefix — `AXCloseButton` reads
/// as `CloseButton`, which is the word the platform gives a control whose face
/// is a glyph.
pub fn name_of(node: &Node) -> Option<(Source, &str)> {
    SOURCES.iter().copied().find_map(|source| {
        if source == Source::Subrole && !subrole_is_the_name(node) {
            return None;
        }
        let text = source.text(node);
        if text.is_empty() {
            return None;
        }
        let text = match source {
            Source::Subrole => text.strip_prefix("AX").unwrap_or(text),
            _ => text,
        };
        Some((source, text))
    })
}

/// Do two strings say the same thing, ignoring case and runs of whitespace?
///
/// Used for the exact-name rule: `IMG_2857` is not "an element that contains
/// IMG_2857 somewhere", it is that element.
fn same_words(a: &str, b: &str) -> bool {
    let mut left = a.split_whitespace();
    let mut right = b.split_whitespace();
    loop {
        match (left.next(), right.next()) {
            (None, None) => return true,
            (Some(x), Some(y)) if x == y => {}
            _ => return false,
        }
    }
}

/// A candidate with its reasoning.
pub struct Candidate<'a> {
    pub node: &'a Node,
    /// What the element is called, as it matched, and where that word came from.
    ///
    /// A caller that prints `node.label` prints an empty string for every Finder
    /// file row — the rows that path 1 can now find at all.
    pub name: &'a str,
    pub source: Source,
    pub score: i32,
    pub reasons: Vec<&'static str>,
    pub risk: Risk,
}

pub fn run(pid: i32, goal: &str, top: usize, semantic: bool) -> bool {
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
    // How many candidates share the best score, counted before the list is cut.
    //
    // A tie is not a winner. It says the tree has several things that answer to
    // that name and nothing on this screen tells them apart — which is worth
    // printing, because the reader of this output is about to press one of them.
    let best = ranked.first().map(|c| c.score);
    let tied = best.map_or(0, |b| ranked.iter().filter(|c| c.score == b).count());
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
        if tied > 1 {
            println!(
                "         the best score {} is shared by {tied} candidates — a name, not an answer",
                best.unwrap_or(0)
            );
        }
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
/// Role plus the name, where the name is the first source that carries one —
/// `name_of`, the same order path 1 ranks by. Two orders would let the paths
/// call one element by two names, and then path 2's answer could never be
/// checked against path 1's.
///
/// The role helps, because the same label means something different on a button
/// and on an image. The cleaning is `clean_label`, because the suffixes a file
/// list appends to every row land on values as well as on labels.
pub fn embed_text(node: &Node) -> Option<String> {
    let (_, raw) = name_of(node)?;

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

/// Remove only an unambiguous display locator: matching outer double quotes,
/// optionally preceded by one recognized AX role qualifier. Compound goals and
/// unquoted labels remain byte-for-byte unchanged.
fn locator_text(goal: &str) -> &str {
    let trimmed = goal.trim();
    if trimmed.len() < 2 || !trimmed.ends_with('"') {
        return trimmed;
    }
    let Some(open) = trimmed.find('"') else {
        return trimmed;
    };
    let inner = &trimmed[open + 1..trimmed.len() - 1];
    if open == 0 {
        return inner;
    }
    let qualifier = trimmed[..open].trim();
    let normalized: String = qualifier
        .chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(|c| c.to_lowercase())
        .collect();
    let role = normalized.strip_prefix("ax").unwrap_or(&normalized);
    const ROLES: &[&str] = &[
        "button",
        "textfield",
        "textarea",
        "searchfield",
        "checkbox",
        "radiobutton",
        "link",
        "menuitem",
        "tab",
        "slider",
        "statictext",
        "image",
        "cell",
        "row",
        "popupbutton",
        "combobox",
        "disclosuretriangle",
        "webarea",
    ];
    if ROLES.contains(&role) {
        inner
    } else {
        trimmed
    }
}

/// Does token occur in the lowercased text? Short tokens (up to 3 chars) must
/// match a whole word/number token, avoiding false positives like "in" inside
/// "Fenster". Longer tokens keep substring matching for compound labels.
fn text_matches(low: &str, token: &str) -> bool {
    if token.chars().count() <= 3 {
        low.split(|c: char| !c.is_alphanumeric() && c != '-')
            .any(|w| w == token)
    } else {
        low.contains(token)
    }
}

/// Ranks the nodes against the goal. No model, no random numbers.
pub fn rank<'a>(nodes: &'a [Node], goal: &str) -> Vec<Candidate<'a>> {
    let locator = locator_text(goal);
    let tokens: Vec<String> = locator
        .to_lowercase()
        .split(|c: char| !c.is_alphanumeric() && c != '-')
        // Keep two-character words too: in German ("zu", "im", "an"), French
        // ("le", "la") and many file names they carry meaning. Very short
        // matching uses whole-word boundaries below so "in" is not "Fenster".
        .filter(|t| !t.is_empty() && (t.chars().count() >= 2 || t.chars().any(|c| c.is_numeric())))
        .map(|t| t.to_string())
        .collect();
    let wanted = locator.to_lowercase();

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
        // The strongest source that matched, and its text: what the element is
        // called, and what a caller may print.
        let mut named: Option<(Source, &str)> = None;
        let mut exact = false;

        // In the order of `SOURCES`, so the reasons read strongest first.
        for source in SOURCES {
            if source == Source::Subrole && !subrole_is_the_name(n) {
                continue;
            }
            let text = source.text(n);
            if text.is_empty() {
                continue;
            }
            let low = text.to_lowercase();
            let matched = |t: &String| {
                if source == Source::Subrole {
                    // Subrole names are camel-case identifiers (AXOutlineRow),
                    // not prose: a short token like "row" is meant to match it.
                    low.contains(t.as_str())
                } else {
                    text_matches(&low, t)
                }
            };
            let words = if source.per_word() {
                tokens.iter().filter(|t| matched(t)).count()
            } else {
                usize::from(tokens.iter().any(matched))
            };
            if words > 0 {
                score += source.weight() * words as i32;
                reasons.push(match source {
                    Source::Label => "label matches",
                    Source::Value => "value matches",
                    Source::Identifier => "identifier matches",
                    Source::Subrole => "subrole matches",
                });
                if named.is_none() {
                    named = Some((source, text));
                }
            }
            // The name is the whole goal: the strongest signal a string can
            // give, and the only one that tells "IMG_2857" from "IMG_2857-2"
            // among a thousand rows that all contain the words of the goal.
            if !wanted.is_empty() && same_words(&low, &wanted) {
                exact = true;
            }
        }

        // Without a name nothing is suggested. Structure alone (pressable,
        // target role) is not enough: otherwise every button is a candidate and
        // the agent presses the first one. Failing loudly is better than
        // guessing.
        let Some((source, name)) = named else {
            continue;
        };

        if exact {
            score += 60;
            reasons.push("name is exact");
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
            name,
            source,
            score,
            reasons,
            risk,
        });
    }

    // Equal scores are broken by the length of the name that matched, not of
    // the label: for an element named by its value the label is empty, and
    // "shorter label" would then mean "no label at all".
    out.sort_by(|a, b| {
        b.score
            .cmp(&a.score)
            .then(a.name.chars().count().cmp(&b.name.chars().count()))
    });
    out
}

fn print_candidate(i: usize, c: &Candidate) {
    let n = c.node;
    println!(
        "{i}. [{:>3}] {} {} {:?} · {}",
        c.score,
        n.role_short(),
        if n.enabled { "" } else { "(disabled)" },
        truncate(c.name, 42),
        c.source.tag()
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

    // ---- where a name is read from

    /// A Finder row: the file name stands in `value`, the label is empty.
    fn row(value: &str) -> Node {
        let mut n = node("AXRow", "", &["AXShowDefaultUI"], true);
        n.value = value.into();
        n
    }

    #[test]
    fn a_value_alone_names_the_element() {
        let nodes = [row("f77.txt")];
        let r = rank(&nodes, "f77.txt");
        assert_eq!(r.len(), 1, "a row named only by its value is a candidate");
        assert_eq!(r[0].name, "f77.txt");
        assert_eq!(r[0].source, Source::Value);
        assert!(r[0].reasons.contains(&"value matches"));
    }

    #[test]
    fn a_label_beats_a_value_of_the_same_strength() {
        // Same goal word, same extras: only the source differs. A label is the
        // word the app puts on the control, a value is what it happens to hold.
        let labelled = node("AXButton", "Speichern", &["AXPress"], true);
        let mut valued = node("AXButton", "", &["AXPress"], true);
        valued.value = "Speichern".into();
        let nodes = [valued, labelled];
        let r = rank(&nodes, "speichern");
        assert_eq!(r.len(), 2);
        assert_eq!(r[0].source, Source::Label, "the label has to win");
        assert_eq!(r[1].source, Source::Value);
        assert!(r[0].score > r[1].score);
    }

    #[test]
    fn a_value_beats_an_identifier() {
        // A ranking answers "what did the person see": a value is on the screen,
        // an identifier is not.
        let mut by_value = node("AXButton", "", &["AXPress"], true);
        by_value.value = "Rechnung".into();
        let mut by_identifier = node("AXButton", "", &["AXPress"], true);
        by_identifier.identifier = "Rechnung".into();
        let nodes = [by_identifier, by_value];
        let r = rank(&nodes, "rechnung");
        assert_eq!(r[0].source, Source::Value);
        assert_eq!(r[1].source, Source::Identifier);
    }

    #[test]
    fn a_subrole_names_a_nameless_control() {
        let mut close = node("AXButton", "", &["AXPress"], true);
        close.subrole = "AXCloseButton".into();
        let nodes = [close];
        let r = rank(&nodes, "close");
        assert_eq!(r.len(), 1, "the subrole is the only name this button has");
        assert_eq!(r[0].source, Source::Subrole);
        assert_eq!(r[0].name, "AXCloseButton");
    }

    #[test]
    fn a_subrole_is_no_name_for_a_named_control() {
        // Measured: Finder gives every row of a table the subrole `AXOutlineRow`.
        // A kind shared by every sibling says nothing about which one is meant,
        // so a button that already says "Schließen" must not answer to "row".
        let mut named = node("AXButton", "Schließen", &["AXPress"], true);
        named.subrole = "AXOutlineRow".into();
        assert!(rank(std::slice::from_ref(&named), "row").is_empty());
        let mut nameless = node("AXButton", "", &["AXPress"], true);
        nameless.subrole = "AXOutlineRow".into();
        assert_eq!(rank(&[nameless], "row").len(), 1);
    }

    #[test]
    fn a_path_in_a_value_is_found_by_its_words() {
        let mut field = node("AXTextField", "", &["AXConfirm"], true);
        field.value = "/Users/sanji/Documents/Rechnung Maerz.pdf".into();
        let nodes = [field];
        let r = rank(&nodes, "rechnung");
        assert_eq!(r.len(), 1);
        assert_eq!(r[0].name, "/Users/sanji/Documents/Rechnung Maerz.pdf");
    }

    #[test]
    fn a_number_in_a_value_is_matched_by_that_number() {
        // A slider's value is a number. "40" is two characters, but it carries a
        // digit, so it stays a goal word: a number is what the control is set to,
        // and it is the only name such a control has.
        let mut slider = node("AXSlider", "", &["AXIncrement"], true);
        slider.value = "40".into();
        let nodes = [slider];
        assert_eq!(rank(&nodes, "40").len(), 1, "the number is a name");
        assert!(
            rank(&nodes, "volume").is_empty(),
            "but it is not the word for the control"
        );
    }

    #[test]
    fn an_empty_value_names_nothing() {
        let mut empty = node("AXTextField", "", &["AXConfirm"], true);
        empty.value = "   ".into();
        assert!(rank(&[empty], "suche").is_empty());
    }

    #[test]
    fn a_label_of_only_whitespace_is_no_label() {
        let mut blank = node("AXButton", "   ", &["AXPress"], true);
        blank.value = "Weiter".into();
        let nodes = [blank];
        let r = rank(&nodes, "weiter");
        assert_eq!(r.len(), 1);
        assert_eq!(r[0].source, Source::Value, "the value is the name here");
        let mut only_space = node("AXButton", "   ", &["AXPress"], true);
        only_space.value = "  ".into();
        let nothing = [only_space];
        assert!(rank(&nothing, "weiter").is_empty());
    }

    #[test]
    fn a_uuid_in_a_value_carries_no_name() {
        // Safari reports a window whose identifier is a UUID; anything in the
        // tree can hold machine text. It matches no word a person types, and it
        // never wins over a label that exists.
        let mut machine = node("AXGroup", "", &["AXPress"], true);
        machine.value = "F0AFB397-D699-407A-B388-A6E295CC1CDB".into();
        assert!(rank(std::slice::from_ref(&machine), "download").is_empty());
        let mut labelled = node("AXWindow", "Downloads", &["AXPress"], true);
        labelled.value = "F0AFB397-D699-407A-B388-A6E295CC1CDB".into();
        assert_eq!(name_of(&labelled).map(|(s, _)| s), Some(Source::Label));
    }

    #[test]
    fn an_identifier_of_only_whitespace_is_no_identifier() {
        let mut blank = node("AXButton", "", &["AXPress"], true);
        blank.identifier = "   ".into();
        assert!(rank(&[blank], "speichern").is_empty());
    }

    #[test]
    fn the_whole_goal_as_a_name_beats_a_merely_contained_one() {
        // "IMG_2857" is not "an element that contains IMG_2857 somewhere": with a
        // thousand rows whose names all contain ".txt", only exactness tells them
        // apart.
        let exact = row("a1.txt");
        let longer = row("a1.txt.bak");
        let nodes = [longer, exact];
        let r = rank(&nodes, "a1.txt");
        assert_eq!(r[0].name, "a1.txt");
        assert!(r[0].reasons.contains(&"name is exact"));
        assert!(!r[1].reasons.contains(&"name is exact"));
    }

    #[test]
    fn the_tie_is_broken_by_the_name_that_matched() {
        // Equal score, and the label of a row is empty: sorting by label length
        // would put "no name" first. The name that matched decides.
        let short = row("b.txt");
        let long = row("b.txt.backup");
        let nodes = [long, short];
        let r = rank(&nodes, "txt");
        assert_eq!(r[0].name, "b.txt");
    }

    #[test]
    fn role_qualified_note_prefers_the_exact_field_without_hiding_ties() {
        let field = node("AXTextField", "Note", &["AXPress"], true);
        let button = node("AXButton", "Save note", &["AXPress"], true);
        let nodes = [button, field.clone()];
        for goal in ["Note", "\"Note\"", "TextField \"Note\""] {
            let ranked = rank(&nodes, goal);
            assert_eq!(ranked.len(), 2, "{goal}");
            assert_eq!(ranked[0].node.role, "AXTextField", "{goal}");
            assert_eq!(ranked[0].score, 125, "{goal}");
            assert_eq!(ranked[1].score, 65, "{goal}");
            assert!(ranked[0].reasons.contains(&"name is exact"));
        }

        let second = node("AXTextField", "Note", &["AXPress"], true);
        let pair = [field, second];
        let tied = rank(&pair, "TextField \"Note\"");
        assert_eq!(tied.len(), 2);
        assert_eq!(tied[0].score, tied[1].score, "a real tie remains a tie");
    }

    #[test]
    fn role_wrapper_does_not_create_identifier_hits() {
        let mut identifier = node("AXButton", "", &["AXPress"], true);
        identifier.identifier = "textfield".into();
        assert!(rank(std::slice::from_ref(&identifier), "TextField \"Note\"").is_empty());
        assert!(rank(std::slice::from_ref(&identifier), "Button \"\"").is_empty());

        identifier.identifier = "saveButton".into();
        let partial = rank(std::slice::from_ref(&identifier), "save");
        assert_eq!(partial.len(), 1);
        assert_eq!(partial[0].score, 55);
        let exact = rank(std::slice::from_ref(&identifier), "saveButton");
        assert_eq!(exact.len(), 1);
        assert_eq!(exact[0].score, 115);
    }

    #[test]
    fn compound_goals_and_unquoted_role_names_are_unchanged() {
        let field = node("AXTextField", "Note", &["AXPress"], true);
        let button = node("AXButton", "Save note", &["AXPress"], true);
        let pair = [field, button];
        let ranked = rank(&pair, "Save note");
        assert_eq!(ranked[0].node.role, "AXButton");
        assert_eq!(ranked[0].score, 165);
        assert_eq!(ranked[1].score, 65);

        let literal = node("AXTextField", "Text field", &["AXPress"], true);
        let single = [literal];
        let ranked = rank(&single, "Text field");
        assert_eq!(ranked.len(), 1);
        assert_eq!(ranked[0].score, 165);
        assert!(ranked[0].reasons.contains(&"name is exact"));
    }

    #[test]
    fn name_of_follows_the_source_order() {
        let mut n = node("AXTextField", "", &["AXConfirm"], true);
        n.subrole = "AXSearchField".into();
        assert_eq!(name_of(&n), Some((Source::Subrole, "SearchField")));
        n.identifier = "searchField".into();
        assert_eq!(name_of(&n), Some((Source::Identifier, "searchField")));
        n.value = "hallo".into();
        assert_eq!(name_of(&n), Some((Source::Value, "hallo")));
        n.label = "Suche".into();
        assert_eq!(name_of(&n), Some((Source::Label, "Suche")));
        let bare = node("AXGroup", "  ", &["AXPress"], true);
        assert_eq!(name_of(&bare), None);
    }

    #[test]
    fn embed_text_takes_the_same_order_as_the_ranking() {
        // Before the two agreed, path 2 called this field by its identifier and
        // path 1 by its value — and then the two answers could not be compared.
        let mut n = node("AXTextField", "", &["AXConfirm"], true);
        n.identifier = "nameField".into();
        n.value = "Rechnung 2026".into();
        assert_eq!(embed_text(&n).as_deref(), Some("TextField: Rechnung 2026"));
        n.value.clear();
        assert_eq!(embed_text(&n).as_deref(), Some("TextField: nameField"));
    }
}
