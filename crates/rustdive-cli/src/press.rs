//! `rustdive press` — execute an intent instead of clicking a coordinate.
//!
//! The difference is not cosmetic. A mouse click on (x, y) can fail on the
//! Retina factor, land on a window that is by now a different one, or
//! hit a disabled button. A node ID points at the element, and
//! `AXPress` also works in the background window.
//!
//! Without `--confirm` nothing is executed. That is deliberate: a command
//! that clicks by accident is worse than one that asks too much.
//!
//! `--confirm` is not a licence, though. The node's risk goes through the same
//! `classify`/`decide` the by-goal commands use, and `Preview` and `Ask` both
//! stop it: the first means "this is too dangerous to do unasked", the second
//! means "nobody here understands what this does". Pressing the second one is how
//! a tool ends up doing something no rule covered.

use rustdive_core::NodeId;
use rustdive_core::{Decision, Risk, classify, decide, risk_input};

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

    // The gate, and not only its worst case. `decide` answers `Preview` for what
    // it recognises as irreversible and `Ask` for what it does not recognise at
    // all; both are a no, and `--confirm` answers neither. Refusing only
    // `Irreversible` here left the one hole: a node nobody understands was
    // pressed by the command that takes an id.
    if let Err(refusal) = gate(risk, decision) {
        eprintln!("{refusal}");
        return false;
    }

    if crate::serve::brake_is_set() {
        eprintln!("Stopped — nothing pressed. Clear it with `rustdive stop --clear`.");
        return false;
    }
    if let Err(e) = crate::serve::journal_direct(
        rustdive_core::journal::Kind::Decide,
        format!(
            "intent action=press pid={pid} id={} role={} risk={}",
            node.id.0,
            node.role_short(),
            risk.tag()
        ),
    ) {
        eprintln!("Journal not writable ({e}) — nothing pressed.");
        return false;
    }
    if crate::serve::brake_is_set() {
        eprintln!("Stopped — nothing pressed. Clear it with `rustdive stop --clear`.");
        return false;
    }
    let result = handle.press(target);
    let _ = crate::serve::journal_direct(
        rustdive_core::journal::Kind::Act,
        match &result {
            Ok(done) => format!(
                "pid={pid} id={} action={} posted={}",
                node.id.0, done.action, done.performed
            ),
            Err(e) => format!("pid={pid} id={} posted=false error={e}", node.id.0),
        },
    );
    match result {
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

/// Does the gate let `--confirm` through?
///
/// The same two refusals `run`, `task`, `do` and the service's press make, in the
/// same words: a switch on the command line is not an answer to a question that
/// goes to the human. The words live in one function here so that the by-id path
/// cannot drift away from the by-goal paths — it did drift, and it was the only
/// command that pressed an unknown target.
fn gate(risk: Risk, decision: Decision) -> Result<(), String> {
    match decision {
        Decision::Allow | Decision::AllowWithUndo => Ok(()),
        Decision::Preview => Err(format!(
            "Gate: preview — {} is not reversible. --confirm does not lift this.",
            risk.tag()
        )),
        // `decide` answers `Ask` for one risk only, `Unknown` — so naming the risk
        // here would read "unknown is unknown". These are `run`'s words and the
        // service's, and they say what the person has to do instead.
        Decision::Ask => Err(
            "Gate: I did not understand this — I ask instead of guessing. \
             --confirm does not lift this."
                .to_string(),
        ),
    }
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

    /// A danger the gate recognises and a question it cannot answer are both a
    /// no. `--confirm` is not an answer to either — that is the whole point of
    /// `Ask`, and it is the case this command used to press.
    #[test]
    fn confirm_does_not_lift_the_gate() {
        // The hole: `decide(Unknown) == Ask`, and `press --confirm` pressed it.
        let unknown = gate(Risk::Unknown, decide(Risk::Unknown));
        assert!(
            unknown.is_err(),
            "an unknown target is a question, not a pass"
        );
        let asked = unknown.expect_err("refused");
        assert!(asked.contains("I ask instead of guessing"), "{asked}");
        assert!(
            asked.contains("--confirm does not lift this"),
            "the refusal says so: {asked}"
        );
        assert_eq!(
            asked,
            "Gate: I did not understand this — I ask instead of guessing. --confirm does not lift this.",
            "the sentence `run` and the service print, word for word"
        );

        let irreversible = gate(Risk::Irreversible, decide(Risk::Irreversible));
        let refused = irreversible.expect_err("refused");
        assert!(refused.contains("not reversible"), "{refused}");
        assert!(refused.contains("irreversible"), "{refused}");

        // And the two levels that may run: `Allow` needs nothing, `AllowWithUndo`
        // is allowed with the intermediate state recorded — the same rule as in
        // `run`, `task` and the service.
        assert!(gate(Risk::Reversible, decide(Risk::Reversible)).is_ok());
        assert!(gate(Risk::Compensable, decide(Risk::Compensable)).is_ok());
    }

    /// Long labels are cut, and a cut is marked with an ellipsis rather than
    /// pretending the name is that short.
    #[test]
    fn a_long_label_is_cut_and_marked() {
        assert_eq!(truncate("Sichern", 48), "Sichern");
        let long = "x".repeat(60);
        let cut = truncate(&long, 48);
        assert_eq!(cut.chars().count(), 49, "48 characters and the ellipsis");
        assert!(cut.ends_with('…'), "{cut}");
    }
}
