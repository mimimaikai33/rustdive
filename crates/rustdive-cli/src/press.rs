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
use rustdive_core::{Decision, Node, Risk, TreeContext, classify, decide_with_policy, risk_input};

pub fn run(pid: i32, raw_id: &str, confirm: bool) -> bool {
    let Ok(id) = raw_id.parse::<u64>() else {
        eprintln!(
            "The node ID must be a number. Example: rustdive press --pid 679 1285095612713491432"
        );
        return false;
    };
    let target = NodeId(id);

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
    let (risk, decision) = assess(&node, outcome.context);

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
    if let Err(refusal) = crate::guard::before(
        risk,
        decision,
        "pressed",
        format!(
            "intent action=press pid={pid} id={} role={} risk={}",
            node.id.0,
            node.role_short(),
            risk.tag()
        ),
    ) {
        eprintln!("{refusal}");
        return false;
    }
    // The ring above marked the target before any gate, preview included.
    // Every gate has passed now, so the cursor takes over and names the doing.
    crate::serve::publish_cursor(node.bounds, scale.factor, crate::serve::STATUS_WORKING);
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
    let ok = match result {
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
    };
    // The press is over: the "Working…" cursor must not outlive it. The
    // overlay's own staleness rule would keep it on screen ten more seconds,
    // and a finished press would look like a running one.
    let _ = std::fs::remove_file(crate::serve::target_path());
    ok
}

/// The node's risk and the policy-aware gate decision.
///
/// `decide` alone never returns `Forbidden`, so a deny rule or a policy file
/// that failed to parse could not stop a typed `--confirm`. The policy-aware
/// decision is what `--confirm` is answered against.
fn assess(node: &Node, context: TreeContext) -> (Risk, Decision) {
    let input = risk_input(node, context);
    let risk = classify(&input);
    (risk, decide_with_policy(&input, risk))
}

/// Does the gate let `--confirm` through?
///
/// A spoken or typed command is the person's decision: every table decision
/// passes. Only a policy refusal (`Forbidden`) stops it, in one function so
/// that the by-id path cannot drift away from the by-goal paths.
#[cfg(test)]
fn gate(risk: Risk, decision: Decision) -> Result<(), String> {
    crate::guard::gate(risk, decision, "pressed")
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
    use rustdive_core::{Rect, decide};

    fn node(label: &str) -> Node {
        Node {
            id: NodeId(7),
            role: "AXButton".into(),
            subrole: String::new(),
            label: label.into(),
            value: String::new(),
            identifier: String::new(),
            bounds: Rect::new(0.0, 0.0, 10.0, 10.0),
            actions: vec!["AXPress".into()],
            enabled: true,
            focused: false,
        }
    }

    /// Every table decision passes; only a policy refusal stops `--confirm`.
    #[test]
    fn confirm_passes_every_table_decision_and_only_policy_stops() {
        assert!(gate(Risk::Unknown, decide(Risk::Unknown)).is_ok());
        assert!(gate(Risk::Irreversible, decide(Risk::Irreversible)).is_ok());
        assert!(gate(Risk::Reversible, decide(Risk::Reversible)).is_ok());
        assert!(gate(Risk::Compensable, decide(Risk::Compensable)).is_ok());

        let refused = gate(Risk::Reversible, Decision::Forbidden).expect_err("refused");
        assert!(refused.contains("policy"), "{refused}");
    }

    /// A deny rule and a policy file that cannot be parsed both reach the gate
    /// as `Forbidden`, which `--confirm` does not answer.
    ///
    /// Each runs in a child process because `Policy::active()` is a process-wide
    /// `OnceLock`: the parent cannot swap the active policy under a parallel test.
    #[test]
    fn a_policy_deny_and_a_broken_policy_refuse_a_confirmed_press() {
        let exe = std::env::current_exe().expect("test binary path");
        let dir =
            std::env::temp_dir().join(format!("rustdive-press-policy-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        for (mode, content) in [
            ("deny", r#"{"deny":[{"label":"Sichern"}]}"#),
            ("broken", "{ not json"),
        ] {
            let policy = dir.join(format!("policy-{mode}.json"));
            std::fs::write(&policy, content).unwrap();
            let home = dir.join(format!("home-{mode}"));
            let out = std::process::Command::new(&exe)
                .args([
                    "--ignored",
                    "--exact",
                    "press::tests::policy_child",
                    "--nocapture",
                ])
                .env("RUSTDIVE_POLICY", &policy)
                .env("HOME", &home)
                .env("RUSTDIVE_TEST_POLICY", mode)
                .output()
                .expect("child test runs");
            let log = format!(
                "stdout: {}\nstderr: {}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            );
            assert!(out.status.success(), "mode {mode} was not refused: {log}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    #[ignore]
    fn policy_child() {
        let mode = std::env::var("RUSTDIVE_TEST_POLICY").unwrap_or_default();
        let node = node("Sichern");
        let (risk, decision) = assess(
            &node,
            TreeContext {
                dialog_open: false,
                undo_available: false,
            },
        );
        assert_eq!(
            decision,
            Decision::Forbidden,
            "mode {mode}, risk {}",
            risk.tag()
        );
        let refusal = gate(risk, decision).expect_err("policy refusal reaches the gate");
        assert!(refusal.contains("policy"), "{refusal}");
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
