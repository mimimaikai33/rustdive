//! `rustdive press` — execute an intent instead of clicking a coordinate.
//!
//! The difference is not cosmetic. A mouse click on (x, y) can fail on the
//! Retina factor, land on a window that is by now a different one, or
//! hit a disabled button. A node ID points at the element, and
//! `AXPress` also works in the background window.
//!
//! Without `--confirm` nothing is executed. That is deliberate: a command
//! that clicks by accident is worse than one that asks too much.

use rustdive_core::NodeId;
use rustdive_core::{Risk, classify, decide, risk_input};

pub fn run(pid: i32, raw_id: &str, confirm: bool) -> bool {
    let Ok(id) = raw_id.parse::<u64>() else {
        eprintln!(
            "The node ID must be a number. Example: rustdive press --pid 679 1285095612713491432"
        );
        return false;
    };
    let target = NodeId(id);

    let display = rustdive_mac::display_info();
    let scale = display.map(|d| d.scale).unwrap_or_default();

    let Ok(handle) = rustdive_mac::ax::AppHandle::attach(pid, scale) else {
        eprintln!("Connection to app {pid} failed");
        return false;
    };

    let outcome = match handle.press_dry(target) {
        Ok(o) => o,
        Err(e) => {
            eprintln!("Tree not readable: {e}");
            return false;
        }
    };

    let Some(node) = outcome.node else {
        eprintln!(
            "No node with this ID. The tree has {} nodes now — IDs change when the tree changes.",
            outcome.nodes_seen
        );
        return false;
    };

    // The context comes from the same tree the node comes from.
    let risk = classify(&risk_input(&node, outcome.context));
    let decision = decide(risk);

    println!(
        "Target   {} {} \"{}\"",
        node.role,
        node.subrole,
        truncate(&node.label, 48)
    );
    println!(
        "Area     {:.0},{:.0} {:.0}x{:.0}",
        node.bounds.x, node.bounds.y, node.bounds.w, node.bounds.h
    );
    println!("Actions  {}", node.actions.join(" "));
    println!("Active   {}", node.enabled);
    println!("Risk     {} → {}", risk.tag(), decision.tag());

    if !node.enabled {
        eprintln!("The node is disabled. AXPress would be a silent no-op.");
        return false;
    }

    // Marked before anything else happens, preview included: the point of the
    // ring is to be there *before* the press, and this command never reaches the
    // service — it holds the node and its rectangle itself. Without this line the
    // overlay stayed dark for every by-ID press, which is the one path a person
    // types by hand.
    crate::serve::publish_target(&node, scale.factor);

    if !confirm {
        println!();
        println!("Nothing executed. With --confirm, AXPress is sent.");
        return true;
    }

    if risk == Risk::Irreversible {
        eprintln!("Refused: irreversible action. The gate only lets it through via a human.");
        return false;
    }

    if crate::serve::brake_is_set() {
        eprintln!("Stopped — nothing pressed. Clear it with `rustdive stop --clear`.");
        return false;
    }
    match handle.press(target) {
        Ok(done) => {
            println!(
                "Sent {} in {:.1} ms · success {}",
                done.action, done.elapsed_ms, done.performed
            );
            done.performed
        }
        Err(e) => {
            eprintln!("Press failed: {e}");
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
