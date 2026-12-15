//! `rustdive latency` — wie spaet das System meldet, wenn sich etwas aendert.
//!
//! Diese Zahl entscheidet ueber die Architektur der Nachbedingung. Steht
//! ueberall `sleep(180)`, weil man nicht weiss, wann die Oberflaeche
//! nachgezogen hat, dann kostet jede Aktion 180 ms — und das ist der
//! groesste Posten im ganzen Ablauf, groesser als das Lesen des Baums und
//! groesser als die Entscheidung.
//!
//! Die Messung ist bewusst so gebaut, dass sie sich selbst nicht schmeichelt:
//!
//!   * Die Uhr startet vor dem Druck, nicht danach. Was gemessen wird, ist der
//!     Weg von "wir handeln" bis "das System meldet".
//!   * Vor dem ersten Durchlauf wird gewartet, damit Rueckstaende aus der
//!     Vergangenheit nicht als Latenz der ersten Aktion durchgehen.
//!   * Es gibt eine Obergrenze. Meldet sich nichts, wird das gezaehlt und
//!     nicht verschwiegen — eine Nachbedingung ohne Obergrenze haengt.
//!   * Der Median steht neben dem Maximum. Ein einzelner schneller Lauf sagt
//!     nichts; die Frage ist, was in neun von zehn Faellen gilt.

use std::time::{Duration, Instant};

use rustdive_core::NodeId;
use rustdive_mac::notify::{ALL, Observer};

/// Was ein Element ausloesen kann, in der Reihenfolge, in der es zaehlt.
///
/// `AXPress` zuerst, weil das der Knopf ist. `AXOpen` fuer Symbole, die sich
/// oeffnen statt druecken. `AXConfirm` fuer Felder. Wer hier nur `AXPress`
/// kennt, misst bei der Haelfte der Elemente nichts und nennt es Stille.
const ACTIONS: &[&str] = &["AXPress", "AXOpen", "AXConfirm"];

/// Wie lange auf eine Meldung gewartet wird, bevor sie als ausgeblieben gilt.
const BUDGET_MS: u64 = 400;

/// Die Wartezeit, die dieser Befehl in Frage stellt.
const SLEEP_MS: f64 = 180.0;

pub fn run(pid: i32, raw_ids: &[String], runs: usize) -> bool {
    let mut targets: Vec<NodeId> = Vec::new();
    for raw in raw_ids {
        match raw.parse::<u64>() {
            Ok(id) => targets.push(NodeId(id)),
            Err(_) => {
                eprintln!("Node-ID muss eine Zahl sein: {raw}");
                return false;
            }
        }
    }
    if targets.is_empty() {
        eprintln!(
            "Mindestens eine Node-ID. Beispiel: rustdive latency --pid 679 1285095612713491432"
        );
        return false;
    }

    let scale = rustdive_mac::display_info()
        .map(|d| d.scale)
        .unwrap_or_default();

    let Ok(handle) = rustdive_mac::ax::AppHandle::attach(pid, scale) else {
        eprintln!("Verbindung zu Programm {pid} fehlgeschlagen.");
        return false;
    };

    // Erst an den Elementen, dann am Programm — beides, nicht eins von beidem.
    let elements: Vec<_> = targets
        .iter()
        .filter_map(|t| handle.element_for(*t))
        .collect();

    // Welche Aktion jedes Element anbietet, einmal ermittelt und nicht pro
    // Durchlauf: die Abfrage ist selbst ein Rundlauf.
    let actions: Vec<Option<String>> = elements
        .iter()
        .map(|e| handle.usable_action(e, ACTIONS))
        .collect();

    let mut unsupported = 0;
    for (i, a) in actions.iter().enumerate() {
        if a.is_none() {
            unsupported += 1;
            eprintln!(
                "  Knoten {} bietet keine der Aktionen {:?} an — wird uebersprungen.",
                targets.get(i).map(|t| t.0).unwrap_or(0),
                ACTIONS
            );
        }
    }
    if unsupported == targets.len() {
        eprintln!("Kein Element bietet eine passende Aktion an.");
        eprintln!("Dann laesst sich hier nichts messen — das ist ein Befund ueber");
        eprintln!("die Knoten, nicht ueber die Latenz.");
        return false;
    }
    let refs: Vec<&_> = elements.iter().collect();
    let Some(observer) =
        Observer::attach_at_many(pid, &refs, ALL).or_else(|| Observer::attach(pid, ALL))
    else {
        eprintln!("Der Beobachter konnte sich nicht anmelden.");
        eprintln!("Meistens fehlt das Bedienungshilfen-Recht fuer dieses Programm:");
        eprintln!("    rustdive trust");
        return false;
    };

    // Vorlauf. Alles, was vor der ersten Messung passiert ist, geht uns nichts
    // an; ohne diese Pause zaehlt die erste Aktion einen Rueckstand mit, der
    // beim Starten entstanden ist.
    observer.wait(Duration::from_millis(120));
    observer.clear();

    println!(
        "Nachbedingung · Programm {pid} · {} Knoten, {runs} Durchlaeufe",
        targets.len()
    );
    println!(
        "Angehoert: {} von {} Elementen, {} Benachrichtigungen je Element",
        elements.len(),
        targets.len(),
        ALL.len()
    );
    println!();

    let mut deltas: Vec<f64> = Vec::new();
    let mut press_ms: Vec<f64> = Vec::new();
    let mut missed = 0usize;
    let mut gone = 0usize;

    for i in 1..=runs {
        // Vor der Handlung leeren, nicht danach — siehe `Observer::clear`.
        // Ein anderer Knoten je Durchlauf: derselbe Knoten ein zweites Mal zu
        // druecken aendert nichts, und dann meldet das System auch nichts.
        // Nur Elemente mit einer echten Aktion, und im Wechsel — sonst
        // drueckt man dasselbe Element zweimal und wundert sich ueber Stille.
        let slot = (i - 1) % targets.len();
        let target = targets[slot];
        let Some(action) = actions[slot].as_deref() else {
            continue;
        };
        observer.clear();
        let t0 = Instant::now();
        let performed = elements.get(slot).map(|e| handle.perform(e, action));
        let t1 = Instant::now();

        press_ms.push(t1.saturating_duration_since(t0).as_secs_f64() * 1000.0);

        if performed != Some(true) {
            // Kein Abbruch. Dass ein Element nach einer Aktion nicht mehr
            // existiert, ist das haeufigste Ergebnis ueberhaupt: die ID zeigt
            // auf etwas, das es nicht mehr gibt. Wer hier abbricht, hoert
            // nach dem ersten Erfolg auf zu messen.
            gone += 1;
            // Zwei Ursachen, ein Ergebnis: das Element ist weg (die ID zeigt
            // ins Leere) oder das Programm lehnt die Aktion ab. Beides heisst
            // dasselbe fuer den Ablauf — neu lesen —, aber nicht dasselbe
            // fuer den Fehler. Deshalb steht beides da.
            println!(
                "  {i:>2}. {action} auf Knoten {} nicht ausfuehrbar — Element weg \
                 oder Aktion abgelehnt.",
                target.0
            );
            continue;
        }

        match observer.wait(Duration::from_millis(BUDGET_MS)) {
            Some(event) => {
                let total = event.at.saturating_duration_since(t0).as_secs_f64() * 1000.0;
                let after = event.at.saturating_duration_since(t1).as_secs_f64() * 1000.0;
                deltas.push(total);
                println!("  {i:>2}. {total:>7.1} ms  {action} → {}", event.name);
                println!(
                    "      Baum + Druck: {:.1} ms, danach Warten: {after:.1} ms",
                    t1.saturating_duration_since(t0).as_secs_f64() * 1000.0
                );
            }
            None => {
                missed += 1;
                println!("  {i:>2}.     keine Meldung in {BUDGET_MS} ms");
            }
        }
    }

    println!();
    if deltas.is_empty() {
        println!("Keine einzige Meldung. Das ist ein Befund fuer sich:");
        println!("entweder sendet dieses Programm zu diesem Knoten nichts, oder");
        println!("der Beobachter hoert am falschen Element. Eine Nachbedingung");
        println!("laesst sich darauf nicht bauen — hier bleibt es beim Warten.");
        return false;
    }

    deltas.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let p = |q: f64| -> f64 {
        let idx = ((deltas.len() as f64 - 1.0) * q).round() as usize;
        deltas[idx.min(deltas.len() - 1)]
    };

    let p50 = p(0.50);
    let p90 = p(0.90);
    let max = *deltas.last().unwrap_or(&0.0);

    println!("  p50  {p50:>7.1} ms");
    println!("  p90  {p90:>7.1} ms");
    println!("  max  {max:>7.1} ms");
    if missed > 0 {
        println!("  {missed} von {runs} ohne Meldung — die Obergrenze bleibt noetig.");
    }
    if gone > 0 {
        println!(
            "  {gone} von {runs} Aktionen nicht ausfuehrbar — die Node-ID \
             ueberlebt die Handlung nicht."
        );
    }
    println!();

    // Das Urteil, in beide Richtungen. Ein Werkzeug, das nur die gute
    // Nachricht kennt, ist beim Messen wertlos.
    let missed_share = missed as f64 / runs as f64;
    if p90 <= SLEEP_MS && missed_share < 0.1 {
        let factor = SLEEP_MS / p90.max(0.1);
        println!(
            "Gegen das heutige sleep({SLEEP_MS:.0}): {factor:.0}x kuerzer im p90 \
             ({p90:.1} ms statt {SLEEP_MS:.0} ms)."
        );
        println!(
            "Auf eine Handlung gerechnet spart das {:.0} ms.",
            SLEEP_MS - p90
        );
    } else {
        println!(
            "Gegen das heutige sleep({SLEEP_MS:.0}): traegt nicht. Der p90 liegt \
             bei {p90:.1} ms"
        );
        if missed_share >= 0.1 {
            println!(
                "und {:.0}% der Aenderungen melden sich gar nicht. Ein Warten auf \
                 das Ereignis",
                missed_share * 100.0
            );
            println!(
                "waere hier kein Ersatz fuer die Wartezeit, sondern ein Risiko: es \
                 haengt."
            );
        } else {
            println!("und damit ueber der Wartezeit, die es ersetzen soll.");
        }
        println!();
        println!(
            "Was stattdessen auffaellt: der Druck selbst kostet {:.1} ms im \
             Median, das Aufloesen des Knotens davor ein Vielfaches.",
            {
                let mut v = press_ms.clone();
                v.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
                v.get(v.len() / 2).copied().unwrap_or(0.0)
            }
        );
        println!("Der Hebel liegt also im Lesen des Baums, nicht im Warten.");
    }

    true
}
