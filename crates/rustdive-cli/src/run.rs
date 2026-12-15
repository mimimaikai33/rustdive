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
//! Beide Entscheider stehen seit dem Umbau in `task::resolve` — dieselbe
//! Funktion, die die Kette und der Dienst benutzen. Hier bleibt die Messung
//! und die Ausgabe; was gewaehlt wird, wird nicht mehr an drei Stellen
//! entschieden.
//!
//! Die Nachbedingung ist der Teil, der "richtig" von "sah richtig aus"
//! trennt: nach der Aktion wird der Intent-Hash neu gebildet. Hat sich nichts
//! geaendert, war der Klick ein stiller No-Op — und das wird gemeldet, nicht
//! verschluckt. Das gilt fuer beide Entscheider gleich: auch ein Modell mit
//! gutem Abstand kann danebenliegen, und dann muss es sichtbar sein.

use rustdive_core::{Decision, Platform, SceneSnapshot};

use crate::task::{self, Miss};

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

    // ---- 2. Entscheiden
    //
    // Die Aufloesung steht in `task::resolve` — dieselbe Funktion, die die
    // Kette und der Dienst benutzen. Was hier bleibt, ist die Messung und die
    // Ausgabe: die Zahlen unter "Sehen" und "Ranken" sind das, was der Nutzer
    // vergleicht, und sie entstehen am Aufrufort.
    let t_rank = std::time::Instant::now();
    let resolved = task::resolve(&before.nodes, goal, true);
    let rank_us = t_rank.elapsed().as_secs_f64() * 1_000_000.0;

    let choice = match resolved {
        Ok(c) => c,
        Err(miss) => {
            println!("Ziel nicht gefunden: {goal:?}");
            if let Some(note) = miss_note(&miss) {
                println!("{note}");
            }
            return false;
        }
    };

    let node = choice.node;
    println!("Ziel     {} {:?}", node.role_short(), node.label);
    println!("Quelle   {}", choice.source());
    println!("Risiko   {} → {}", choice.risk.tag(), choice.decision.tag());
    println!("Sehen   {see_ms:.1} ms · Ranken {rank_us:.0} µs");

    // ---- 3. Gate
    //
    // `Preview` und `Ask` halten beide an, und `--confirm` beantwortet keins
    // von beiden. Der Unterschied ist die Auskunft: `Preview` heisst, ich weiss
    // was das ist und es ist zu gefaehrlich. `Ask` heisst, ich weiss es nicht.
    // Ein Schalter auf der Kommandozeile ist keine Antwort auf eine Frage, die
    // an den Menschen geht — sonst waere `--confirm` ein Freibrief fuer alles,
    // was die Heuristik nicht versteht.
    let decision = choice.decision;
    if decision == Decision::Preview || decision == Decision::Ask {
        match decision {
            Decision::Ask => {
                eprintln!("Gate: das habe ich nicht verstanden — ich frage statt zu raten.");
                eprintln!("Grund: {} ist unbekannt.", choice.risk.tag());
            }
            _ => {
                eprintln!("Gate: Vorschau. Ohne --confirm passiert nichts.");
                eprintln!("Grund: {} ist nicht spekulationsfaehig.", choice.risk.tag());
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
    //
    // Der Griff kommt aus dem Walk, in dem der Knoten gefunden wurde. Ein
    // zweiter waere die Suche ein zweites Mal — gemessen 85 ms bei 124
    // Knoten, fuer dasselbe Element.
    let Some(element) = handle.element(node.id) else {
        eprintln!("Element nicht mehr im Baum — nichts gedrueckt.");
        return false;
    };
    let t_act = std::time::Instant::now();
    let outcome = match handle.press_resolved(&before.nodes, node, &element) {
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
        if verdict.intent_changed {
            "geaendert"
        } else {
            "gleich"
        },
        if verdict.exact_changed {
            "geaendert"
        } else {
            "gleich"
        },
        if verdict.node_gone { "weg" } else { "noch da" },
        if verdict.focus_changed {
            "gewechselt"
        } else {
            "gleich"
        }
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

/// Der Grund, warum kein Knoten gewaehlt wurde — in der Formulierung, die
/// `run` zeigt.
///
/// `Miss` traegt die Zahlen, die Worte stehen hier: die Kette sagt dieselbe
/// Sache anders, und beide Texte waren schon vor dem Umbau verschieden. Geteilt
/// ist die Entscheidung, nicht der Satz.
fn miss_note(miss: &Miss) -> Option<String> {
    Some(match miss {
        // Ohne Pfad 2 gab es nie einen zweiten Versuch — dann gibt es auch
        // nichts zu erklaeren.
        Miss::NotAsked => return None,
        Miss::Nothing => "Pfad 2 lieferte keinen Kandidaten.".to_string(),
        Miss::Unavailable(e) => format!("Pfad 2 nicht verfuegbar: {e}"),
        Miss::Insecure {
            best,
            score,
            margin,
            hits,
        } => format!(
            "Pfad 2 fand {best:?} mit {score:.3}, aber Abstand nur {margin:.3} — zu knapp, \
             ich handle nicht. Kandidaten: {}",
            hits.iter()
                .map(|(l, s)| format!("{l}={s:.3}"))
                .collect::<Vec<_>>()
                .join(", ")
        ),
    })
}
