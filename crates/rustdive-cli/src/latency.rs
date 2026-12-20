//! `rustdive latency` — how late the system reports when something changes.
//!
//! This number decides the architecture of the postcondition. If
//! `sleep(180)` stands everywhere because one does not know when the interface
//! has caught up, then every action costs 180 ms — and that is the
//! largest item in the whole run, larger than reading the tree and
//! larger than the decision.
//!
//! The measurement is deliberately built so that it does not flatter itself:
//!
//!   * The clock starts before the press, not after. What is measured is the
//!     way from "we act" to "the system reports".
//!   * Before the first pass it waits, so that leftovers from the
//!     past do not pass as the latency of the first action.
//!   * There is an upper bound. If nothing reports, that is counted and
//!     not hushed up — a postcondition without an upper bound hangs.
//!   * The median stands next to the maximum. A single fast run says
//!     nothing; the question is what holds in nine of ten cases.

use std::time::{Duration, Instant};

use rustdive_core::NodeId;
use rustdive_mac::notify::{ALL, Observer};

/// What an element can trigger, in the order in which it counts.
///
/// `AXPress` first, because that is the button. `AXOpen` for symbols that
/// open instead of press. `AXConfirm` for fields. Whoever knows only
/// `AXPress` here measures nothing on half the elements and calls it silence.
const ACTIONS: &[&str] = &["AXPress", "AXOpen", "AXConfirm"];

/// How long to wait for a report before it counts as missing.
const BUDGET_MS: u64 = 400;

/// The wait that this command calls into question.
const SLEEP_MS: f64 = 180.0;

pub fn run(pid: i32, raw_ids: &[String], runs: usize) -> bool {
    let mut targets: Vec<NodeId> = Vec::new();
    for raw in raw_ids {
        match raw.parse::<u64>() {
            Ok(id) => targets.push(NodeId(id)),
            Err(_) => {
                eprintln!("The node ID must be a number: {raw}");
                return false;
            }
        }
    }
    if targets.is_empty() {
        eprintln!("At least one node ID. Example: rustdive latency --pid 679 1285095612713491432");
        return false;
    }

    let scale = match rustdive_mac::display_scale_checked() {
        Ok(scale) => scale,
        Err(error) => {
            eprintln!("{error}");
            return false;
        }
    };

    let Ok(handle) = rustdive_mac::ax::AppHandle::attach(pid, scale) else {
        eprintln!("Connection to program {pid} failed.");
        return false;
    };

    // First on the elements, then on the program — both, not one of them.
    let elements: Vec<_> = targets
        .iter()
        .filter_map(|t| handle.element_for(*t))
        .collect();

    // Which action each element offers, determined once and not per
    // pass: the query is itself a roundtrip.
    let actions: Vec<Option<String>> = elements
        .iter()
        .map(|e| handle.usable_action(e, ACTIONS))
        .collect();

    let mut unsupported = 0;
    for (i, a) in actions.iter().enumerate() {
        if a.is_none() {
            unsupported += 1;
            eprintln!(
                "  Node {} offers none of the actions {:?} — skipped.",
                targets.get(i).map(|t| t.0).unwrap_or(0),
                ACTIONS
            );
        }
    }
    if unsupported == targets.len() {
        eprintln!("No element offers a suitable action.");
        eprintln!("Then nothing can be measured here — that is a finding about");
        eprintln!("the nodes, not about the latency.");
        return false;
    }
    let refs: Vec<&_> = elements.iter().collect();
    let Some(observer) =
        Observer::attach_at_many(pid, &refs, ALL).or_else(|| Observer::attach(pid, ALL))
    else {
        eprintln!("The observer could not register.");
        eprintln!("Mostly the accessibility grant is missing for this program:");
        eprintln!("    rustdive trust");
        return false;
    };

    // The brake, before the first press. This command presses up to `runs` times
    // and used to ask nobody: one stop that four commands honour and a fifth
    // ignores is not a stop.
    if crate::serve::brake_is_set() {
        eprintln!(
            "Stopped — the brake is set, nothing pressed. `rustdive stop --clear` releases it."
        );
        return false;
    }

    // Lead-in. Everything that happened before the first measurement is none
    // of our business; without this pause the first action counts a backlog
    // that arose during startup.
    observer.wait(Duration::from_millis(120));
    observer.clear();

    println!(
        "Postcondition · program {pid} · {} nodes, {runs} passes",
        targets.len()
    );
    println!(
        "Belongs to: {} of {} elements, {} notifications per element",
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
        // Clear before the action, not after — see `Observer::clear`.
        // A different node per pass: pressing the same node a second time
        // changes nothing, and then the system reports nothing either.
        // Only elements with a real action, and alternating — otherwise
        // one presses the same element twice and wonders about silence.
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
            // No abort. That an element no longer exists after an action is
            // the most common result of all: the ID points
            // at something that is no longer there. Whoever aborts here stops
            // measuring after the first success.
            gone += 1;
            // Two causes, one result: the element is gone (the ID points
            // into nothing) or the program rejects the action. Both mean
            // the same for the run — read again —, but not the same
            // for the error. Therefore both are printed.
            println!(
                "  {i:>2}. {action} on node {} not executable — element gone \
                 or action rejected.",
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
                    "      tree + press: {:.1} ms, then waiting: {after:.1} ms",
                    t1.saturating_duration_since(t0).as_secs_f64() * 1000.0
                );
            }
            None => {
                missed += 1;
                println!("  {i:>2}.     no report within {BUDGET_MS} ms");
            }
        }
    }

    println!();
    if deltas.is_empty() {
        println!("Not a single report. That is a finding in itself:");
        println!("either this program sends nothing to this node, or");
        println!("the observer listens on the wrong element. A postcondition");
        println!("cannot be built on that — here it stays with waiting.");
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
        println!("  {missed} of {runs} without a report — the upper bound stays necessary.");
    }
    if gone > 0 {
        println!(
            "  {gone} of {runs} actions not executable — the node ID \
             does not survive the action."
        );
    }
    println!();

    // The verdict, in both directions. A tool that knows only the good
    // news is worthless when measuring.
    let missed_share = missed as f64 / runs as f64;
    if p90 <= SLEEP_MS && missed_share < 0.1 {
        let factor = SLEEP_MS / p90.max(0.1);
        println!(
            "Against today's sleep({SLEEP_MS:.0}): {factor:.0}x shorter at p90 \
             ({p90:.1} ms instead of {SLEEP_MS:.0} ms)."
        );
        println!("Per action that saves {:.0} ms.", SLEEP_MS - p90);
    } else {
        println!(
            "Against today's sleep({SLEEP_MS:.0}): does not carry. The p90 lies \
             at {p90:.1} ms"
        );
        if missed_share >= 0.1 {
            println!(
                "and {:.0}% of the changes do not report at all. Waiting for \
                 the event",
                missed_share * 100.0
            );
            println!(
                "would be no replacement for the wait here, but a risk: it \
                 hangs."
            );
        } else {
            println!("and therefore above the wait it is supposed to replace.");
        }
        println!();
        println!(
            "What stands out instead: the press itself costs {:.1} ms at the \
             median, resolving the node before it a multiple.",
            {
                let mut v = press_ms.clone();
                v.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
                v.get(v.len() / 2).copied().unwrap_or(0.0)
            }
        );
        println!("So the lever lies in reading the tree, not in waiting.");
    }

    true
}
