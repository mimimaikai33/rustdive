//! `fastdive run` — ein Ziel in einem Durchlauf, mit Nachbedingung.
//!
//! Das ist der kleinste vollstaendige Agentenschritt: sehen, ranken, Risiko
//! pruefen, handeln, pruefen ob es gewirkt hat. Kein Modell. Genau das ist die
//! Behauptung des Projekts — ein grosser Teil der Arbeit braucht keins.
//!
//! Die Nachbedingung ist der Teil, der "richtig" von "sah richtig aus"
//! trennt: nach der Aktion wird der Intent-Hash neu gebildet. Hat sich nichts
//! geaendert, war der Klick ein stiller No-Op — und das wird gemeldet, nicht
//! verschluckt.

use fastdive_core::{Decision, Platform, SceneSnapshot, decide};

use crate::plan;

pub fn run(pid: i32, goal: &str, confirm: bool, settle_ms: u64) -> bool {
    let display = fastdive_mac::display_info();
    let scale = display.map(|d| d.scale).unwrap_or_default();

    let Ok(handle) = fastdive_mac::ax::AppHandle::attach(pid, scale) else {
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

    // ---- 2. Ranken
    let t_rank = std::time::Instant::now();
    let ranked = plan::rank(&before.nodes, goal);
    let rank_us = t_rank.elapsed().as_secs_f64() * 1_000_000.0;

    let Some(candidate) = ranked.first() else {
        println!("Ziel nicht gefunden: {goal:?}");
        println!("Kein Kandidat mit Signal im Baum. Pfad 2 waere hier dran.");
        return false;
    };

    let node = candidate.node;
    println!(
        "Ziel     {} {:?} · Score {} · {}",
        node.role_short(),
        node.label,
        candidate.score,
        candidate.reasons.join(", ")
    );
    println!(
        "Risiko   {} → {}",
        candidate.risk.tag(),
        decide(candidate.risk).tag()
    );
    println!("Sehen   {see_ms:.1} ms · Ranken {rank_us:.0} µs");

    // ---- 3. Gate
    let decision = decide(candidate.risk);
    if decision == Decision::Preview {
        eprintln!("Gate: Vorschau. Ohne --confirm passiert nichts.");
        if !confirm {
            eprintln!("Grund: {} ist nicht spekulationsfaehig.", candidate.risk.tag());
            return false;
        }
        eprintln!("--confirm gesetzt: irreversible Aktion wird trotzdem verweigert.");
        return false;
    }
    if !confirm {
        println!();
        println!("Trockenlauf. Mit --confirm wird gedrueckt.");
        return true;
    }

    let front_before = fastdive_mac::ax::frontmost_pid();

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
    std::thread::sleep(std::time::Duration::from_millis(settle_ms));
    let t_verify = std::time::Instant::now();
    let after = match handle.capture() {
        Ok(t) => t,
        Err(e) => {
            eprintln!("Nachbedingung nicht messbar: {e}");
            return false;
        }
    };
    let verify_ms = t_verify.elapsed().as_secs_f64() * 1000.0;
    let snap_after = SceneSnapshot::seal_with(
        Platform::MacOs,
        display,
        after.nodes.clone(),
        after.degraded || after.truncated,
    );

    let intent_changed = snap_before.intent != snap_after.intent;
    let exact_changed = snap_before.hash != snap_after.hash;
    let node_gone = !after.nodes.iter().any(|n| n.id == node.id);
    let front_after = fastdive_mac::ax::frontmost_pid();
    let focus_changed = front_before.is_some() && front_before != front_after;

    println!("Pruefung {verify_ms:.1} ms nach {settle_ms} ms Warten");
    println!(
        "  Intent {} · exakt {} · Zielknoten {} · Fokus {}",
        if intent_changed { "geaendert" } else { "gleich" },
        if exact_changed { "geaendert" } else { "gleich" },
        if node_gone { "weg" } else { "noch da" },
        if focus_changed { "gewechselt" } else { "gleich" }
    );

    if intent_changed || exact_changed || node_gone || focus_changed {
            println!("Ergebnis gruen — die Aktion hat gewirkt.");
        true
    } else {
        println!("Ergebnis rot — stiller No-Op. Das ist der Fall, den ein Klick ohne Nachbedingung nicht merkt.");
        false
    }
}
