//! `fastdive press` — eine Absicht ausfuehren, statt eine Koordinate zu klicken.
//!
//! Der Unterschied ist nicht kosmetisch. Ein Mausklick auf (x, y) kann am
//! Retina-Faktor scheitern, auf einem inzwischen anderen Fenster landen oder
//! einen deaktivierten Knopf treffen. Eine Node-ID zeigt auf das Element, und
//! `AXPress` funktioniert auch im Hintergrundfenster.
//!
//! Ohne `--confirm` wird nichts ausgefuehrt. Das ist Absicht: ein Befehl, der
//! versehentlich klickt, ist schlimmer als einer, der zu viel fragt.

use fastdive_core::{Risk, RiskInput, classify, decide};
use fastdive_core::NodeId;

pub fn run(pid: i32, raw_id: &str, confirm: bool) -> bool {
    let Ok(id) = raw_id.parse::<u64>() else {
        eprintln!("Node-ID muss eine Zahl sein. Beispiel: fastdive press --pid 679 1285095612713491432");
        return false;
    };
    let target = NodeId(id);

    let display = fastdive_mac::display_info();
    let scale = display.map(|d| d.scale).unwrap_or_default();

    let Ok(handle) = fastdive_mac::ax::AppHandle::attach(pid, scale) else {
        eprintln!("Verbindung zur App {pid} fehlgeschlagen");
        return false;
    };

    let outcome = match handle.press_dry(target) {
        Ok(o) => o,
        Err(e) => {
            eprintln!("Baum nicht lesbar: {e}");
            return false;
        }
    };

    let Some(node) = outcome.node else {
        eprintln!(
            "Kein Knoten mit dieser ID. Der Baum hat jetzt {} Knoten — IDs aendern sich, wenn sich der Baum aendert.",
            outcome.nodes_seen
        );
        return false;
    };

    let risk = classify(&RiskInput {
        role: &node.role,
        subrole: &node.subrole,
        label: &node.label,
        value: &node.value,
        actions: &node.actions,
        dialog_open: false,
        undo_available: true,
    });
    let decision = decide(risk);

    println!("Ziel     {} {} \"{}\"", node.role, node.subrole, truncate(&node.label, 48));
    println!("Flaeche  {:.0},{:.0} {:.0}x{:.0}", node.bounds.x, node.bounds.y, node.bounds.w, node.bounds.h);
    println!("Aktionen {}", node.actions.join(" "));
    println!("Aktiv    {}", node.enabled);
    println!("Risiko   {} → {}", risk.tag(), decision.tag());

    if !node.enabled {
        eprintln!("Der Knoten ist deaktiviert. AXPress waere ein stiller No-Op.");
        return false;
    }

    if !confirm {
        println!();
        println!("Nichts ausgefuehrt. Mit --confirm wird AXPress gesendet.");
        return true;
    }

    if risk == Risk::Irreversible {
        eprintln!("Verweigert: irreversible Aktion. Das Gate laesst sie nur ueber den Menschen durch.");
        return false;
    }

    match handle.press(target) {
        Ok(done) => {
            println!(
                "Gesendet {} in {:.1} ms · Erfolg {}",
                done.action, done.elapsed_ms, done.performed
            );
            done.performed
        }
        Err(e) => {
            eprintln!("Press fehlgeschlagen: {e}");
            false
        }
    }
}

fn truncate(s: &str, max: usize) -> String {
    let mut out: String = s.chars().take(max).collect();
    if s.chars().count() > max {
        out.push('…');
    }
    out
}
