//! `rustdive run` — ein Ziel in einem Durchlauf, mit Nachbedingung.
//!
//! Das ist der kleinste vollstaendige Agentenschritt: sehen, ranken, Risiko
//! pruefen, handeln, pruefen ob es gewirkt hat.
//!
//! Zwei Entscheider, in dieser Reihenfolge:
//!   1. die Heuristik — 17 bis 73 µs, deckt woertliche Treffer ab
//!   2. das Embedding — rund 60 ms, nur wenn 1 nichts findet und nur mit
//!      ausreichendem Abstand zum zweiten Kandidaten
//!
//! Die Nachbedingung ist der Teil, der "richtig" von "sah richtig aus"
//! trennt: nach der Aktion wird der Intent-Hash neu gebildet. Hat sich nichts
//! geaendert, war der Klick ein stiller No-Op — und das wird gemeldet, nicht
//! verschluckt. Das gilt fuer beide Entscheider gleich: auch ein Modell mit
//! gutem Abstand kann danebenliegen, und dann muss es sichtbar sein.

use rustdive_core::{
    Decision, Node, Platform, Risk, SceneSnapshot, TreeContext, decide, risk_input, tree_context,
};

use crate::plan;

/// Wer das Ziel gewaehlt hat.
enum Source<'a> {
    Heuristic(plan::Candidate<'a>),
    Semantic {
        node: &'a Node,
        score: f32,
        margin: f32,
        call_ms: f64,
    },
}

impl<'a> Source<'a> {
    fn node(&self) -> &'a Node {
        match self {
            Source::Heuristic(c) => c.node,
            Source::Semantic { node, .. } => node,
        }
    }

    fn describe(&self) -> String {
        match self {
            Source::Heuristic(c) => format!(
                "Pfad 1 · Score {} · {}",
                c.score,
                c.reasons.join(", ")
            ),
            Source::Semantic {
                score,
                margin,
                call_ms,
                ..
            } => format!(
                "Pfad 2 · Embedding {score:.3} · Abstand {margin:.3} · {call_ms:.1} ms"
            ),
        }
    }

    fn risk(&self, context: TreeContext) -> Risk {
        match self {
            Source::Heuristic(c) => c.risk,
            Source::Semantic { node, .. } => {
                rustdive_core::classify(&risk_input(node, context))
            }
        }
    }
}

pub fn run(pid: i32, goal: &str, confirm: bool, settle_ms: u64) -> bool {
    // Erst der Dienst. Er haelt die Verbindung zu jeder App und den
    // Embedding-Cache warm; gemessen sind das 3 bis 8 ms gegen 37 ms aus
    // einem frisch gestarteten Prozess. Laeuft keiner, geht es direkt weiter
    // wie vorher — der Dienst ist eine Abkuerzung, keine Voraussetzung.
    if let Some(done) = crate::serve::run_via_daemon(pid, goal, confirm, settle_ms) {
        return done;
    }

    let display = rustdive_mac::display_info();
    let scale = display.map(|d| d.scale).unwrap_or_default();

    let Ok(handle) = rustdive_mac::ax::AppHandle::attach(pid, scale) else {
        eprintln!("Verbindung zur App {pid} fehlgeschlagen");
        return false;
    };

    // ---- 1. Sehen
    let t_see = std::time::Instant::now();
    let before = match handle.capture() {
        Ok(t) => t,
        Err(e) => {
            eprintln!("Baum nicht lesbar: {e}");
            return false;
        }
    };
    let see_ms = t_see.elapsed().as_secs_f64() * 1000.0;
    let snap_before = SceneSnapshot::seal_with(
        Platform::MacOs,
        display,
        before.nodes.clone(),
        before.degraded || before.truncated,
    );

    // ---- 2. Entscheiden: Pfad 1, dann Pfad 2
    let t_rank = std::time::Instant::now();
    let ranked = plan::rank(&before.nodes, goal);
    let rank_us = t_rank.elapsed().as_secs_f64() * 1_000_000.0;

    let mut semantic_note: Option<String> = None;

    let source: Option<Source> = match ranked.first() {
        Some(c) => Some(Source::Heuristic(plan::Candidate {
            node: c.node,
            score: c.score,
            reasons: c.reasons.clone(),
            risk: c.risk,
        })),
        None => {
            // Pfad 1 hat nichts gefunden. Jetzt darf das Modell ran — aber
            // nur, wenn es sich deutlich genug ist. Ein knapper Abstand ist
            // keine Entscheidung, sondern ein Muenzwurf mit Modell davor.
            match plan::semantic_scan(&before.nodes, goal, 3) {
                Ok(scan) => match scan.hits.first() {
                    Some(hit) if scan.confidence.confident => {
                        Some(Source::Semantic {
                            node: &before.nodes[hit.node_index],
                            score: hit.score,
                            margin: scan.confidence.margin,
                            call_ms: scan.call_ms,
                        })
                    }
                    Some(hit) => {
                        semantic_note = Some(format!(
                            "Pfad 2 fand {:?} mit {:.3}, aber Abstand nur {:.3} — zu knapp, \
                             ich handle nicht. Kandidaten: {}",
                            before.nodes[hit.node_index].label,
                            hit.score,
                            scan.confidence.margin,
                            scan.hits
                                .iter()
                                .map(|h| format!(
                                    "{}={:.3}",
                                    before.nodes[h.node_index].label, h.score
                                ))
                                .collect::<Vec<_>>()
                                .join(", ")
                        ));
                        None
                    }
                    None => {
                        semantic_note = Some("Pfad 2 lieferte keinen Kandidaten.".into());
                        None
                    }
                },
                Err(e) => {
                    semantic_note = Some(format!("Pfad 2 nicht verfuegbar: {e}"));
                    None
                }
            }
        }
    };

    let Some(source) = source else {
        println!("Ziel nicht gefunden: {goal:?}");
        if let Some(note) = semantic_note {
            println!("{note}");
        }
        return false;
    };

    let node = source.node();
    // Der Kontext kommt aus dem Baum, nicht aus einer Vorgabe: ob ein Dialog
    // offen ist, entscheidet mit darueber, ob ein harmlos klingendes "OK"
    // gedrueckt werden darf.
    let context = tree_context(&before.nodes);
    let risk = source.risk(context);

    println!("Ziel     {} {:?}", node.role_short(), node.label);
    println!("Quelle   {}", source.describe());
    println!("Risiko   {} → {}", risk.tag(), decide(risk).tag());
    println!("Sehen   {see_ms:.1} ms · Ranken {rank_us:.0} µs");

    // ---- 3. Gate
    //
    // `Preview` und `Ask` halten beide an, und `--confirm` beantwortet keins
    // von beiden. Der Unterschied ist die Auskunft: `Preview` heisst, ich weiss
    // was das ist und es ist zu gefaehrlich. `Ask` heisst, ich weiss es nicht.
    // Ein Schalter auf der Kommandozeile ist keine Antwort auf eine Frage, die
    // an den Menschen geht — sonst waere `--confirm` ein Freibrief fuer alles,
    // was die Heuristik nicht versteht.
    let decision = decide(risk);
    if decision == Decision::Preview || decision == Decision::Ask {
        match decision {
            Decision::Ask => {
                eprintln!("Gate: das habe ich nicht verstanden — ich frage statt zu raten.");
                eprintln!("Grund: {} ist unbekannt.", risk.tag());
            }
            _ => {
                eprintln!("Gate: Vorschau. Ohne --confirm passiert nichts.");
                eprintln!("Grund: {} ist nicht spekulationsfaehig.", risk.tag());
            }
        }
        return false;
    }
    if !confirm {
        println!();
        println!("Trockenlauf. Mit --confirm wird gedrueckt.");
        return true;
    }

    let front_before = rustdive_mac::ax::frontmost_pid();

    // ---- 4. Handeln
    let t_act = std::time::Instant::now();
    let outcome = match handle.press(node.id) {
        Ok(o) => o,
        Err(e) => {
            eprintln!("Aktion fehlgeschlagen: {e}");
            return false;
        }
    };
    let act_ms = t_act.elapsed().as_secs_f64() * 1000.0;
    println!(
        "Aktion   {} in {:.1} ms · gesendet {}",
        outcome.action, act_ms, outcome.performed
    );
    if !outcome.performed {
        eprintln!("Die Aktion wurde nicht angenommen.");
        return false;
    }

    // ---- 5. Nachbedingung
    //
    // Nachsehen, bis sich etwas zeigt, statt zu schlafen und dann einmal zu
    // schauen. Die Definition dessen, was "gewirkt" heisst, steht in
    // `postcondition` — an einer Stelle, damit der direkte Weg und der Dienst
    // nicht auseinanderlaufen.
    // Ohne Erwartung: hier gibt es keine. Das Ziel kommt aus dem Ranker, und
    // der kennt keinen Zielzustand — er weiss nur, welcher Knoten gemeint ist.
    // Was "gewirkt" heisst, entscheiden deshalb wie bisher die Signale.
    let verdict = match crate::postcondition::check(
        &handle,
        &snap_before,
        node.id,
        front_before,
        settle_ms,
        None,
    ) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("Nachbedingung nicht messbar: {e}");
            return false;
        }
    };

    println!(
        "Pruefung {:.1} ms Lesen in {} Zugriff(en) · gewartet {:.0} ms (Obergrenze {settle_ms})",
        verdict.read_ms, verdict.attempts, verdict.waited_ms
    );
    println!(
        "  Intent {} · exakt {} · Zielknoten {} · Fokus {}",
        if verdict.intent_changed { "geaendert" } else { "gleich" },
        if verdict.exact_changed { "geaendert" } else { "gleich" },
        if verdict.node_gone { "weg" } else { "noch da" },
        if verdict.focus_changed { "gewechselt" } else { "gleich" }
    );

    if verdict.ok() {
        println!("Ergebnis gruen — die Aktion hat gewirkt.");
        true
    } else {
        println!(
            "Ergebnis rot — stiller No-Op. Das ist der Fall, den ein Klick ohne \
             Nachbedingung nicht merkt."
        );
        false
    }
}
