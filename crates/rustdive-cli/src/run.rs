//! `rustdive run` — one goal in one pass, with a postcondition.
//!
//! This is the smallest complete agent step: see, rank, check risk,
//! act, check whether it worked.
//!
//! Two deciders, in this order:
//!   1. the heuristic — 17 to 73 µs, covers literal hits
//!   2. the embedding — around 60 ms, only if 1 finds nothing and only
//!      with sufficient distance to the second candidate
//!
//! Both deciders have lived in `task::resolve` since the rework — the
//! same function that the chain and the service use. What stays here is
//! the measurement and the output; what gets chosen is no longer decided
//! in three places.
//!
//! The postcondition is the part that separates "correct" from "looked
//! correct": after the action the intent hash is rebuilt. If nothing
//! changed, the click was a silent no-op — and that is reported, not
//! swallowed. It holds for both deciders alike: even a model with a good
//! margin can be wrong, and then it has to be visible.

use rustdive_core::{Decision, Platform, SceneSnapshot};

use crate::task::{self, Miss};

pub fn run(pid: i32, goal: &str, confirm: bool, settle_ms: u64) -> bool {
    // The service first. It keeps the connection to every app and the
    // embedding cache warm; measured that is 3 to 8 ms against 37 ms from
    // a freshly started process. If none runs, it continues directly as
    // before — the service is a shortcut, not a requirement.
    if let Some(done) = crate::serve::run_via_daemon(pid, goal, confirm, settle_ms) {
        return done;
    }

    let display = rustdive_mac::display_info();
    let scale = display.map(|d| d.scale).unwrap_or_default();

    let Ok(handle) = rustdive_mac::ax::AppHandle::attach(pid, scale) else {
        eprintln!("Connection to app {pid} failed");
        return false;
    };

    // ---- 1. See
    let t_see = std::time::Instant::now();
    let before = match handle.capture() {
        Ok(t) => t,
        Err(e) => {
            eprintln!("Tree not readable: {e}");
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

    // ---- 2. Decide
    //
    // The resolution lives in `task::resolve` — the same function that
    // the chain and the service use. What stays here is the measurement
    // and the output: the numbers under "See" and "Rank" are what the
    // user compares, and they arise at the call site.
    let t_rank = std::time::Instant::now();
    // Tree first, the menu bar only when the tree has no answer — and the bar
    // before the model. An exact menu title is stronger evidence than a cosine
    // score: asked for "Neues Fenster" in a TextEdit whose only window was a
    // document called "fd.txt", path 2 offered that window with 0.613 and a
    // margin of 0.247, which is a confident wrong answer. Only the gate stopped
    // it. So the embedding stage runs after the bar has been read, never before.
    //
    // Reading the bar costs 7 to 10 ms warm, so it is read on a miss rather
    // than on every run.
    let (nodes, menus_read) = task::candidates(&handle, &before.nodes, goal);
    let resolved = task::resolve_expanded(&nodes, goal, true);
    let rank_us = t_rank.elapsed().as_secs_f64() * 1_000_000.0;

    let choice = match resolved {
        Ok(c) => c,
        Err(miss) => {
            println!("Goal not found: {goal:?}");
            if let Some(note) = miss_note(&miss) {
                println!("{note}");
            }
            return false;
        }
    };

    let node = choice.node;
    println!("Goal     {} {:?}", node.role_short(), node.label);
    println!("Source   {}", choice.source());
    println!("Risk     {} → {}", choice.risk.tag(), choice.decision.tag());
    println!("See      {see_ms:.1} ms · rank {rank_us:.0} µs");
    if menus_read > 0 {
        println!("Menu     {menus_read} items read");
    }

    // ---- 3. Gate
    //
    // `Preview` and `Ask` both stop, and `--confirm` answers neither of
    // them. The difference is the information: `Preview` means I know
    // what this is and it is too dangerous. `Ask` means I do not know.
    // A switch on the command line is not an answer to a question that
    // goes to the human — otherwise `--confirm` would be a license for
    // everything the heuristic does not understand.
    let decision = choice.decision;
    if decision == Decision::Preview || decision == Decision::Ask {
        if !node.enabled {
            // A disabled item is not a risk question. `AXPress` answers with
            // success and does nothing, and calling that "preview" told the
            // user the wrong reason.
            eprintln!("Gate: the item is disabled — pressing it would do nothing.");
        } else if decision == Decision::Ask {
            eprintln!("Gate: I did not understand this — I ask instead of guessing.");
            eprintln!("Reason: {} is unknown.", choice.risk.tag());
        } else {
            eprintln!("Gate: preview. Without --confirm nothing happens.");
            eprintln!("Reason: {} is not reversible.", choice.risk.tag());
        }
        return false;
    }
    if !confirm {
        println!();
        println!("Dry run. With --confirm it presses.");
        return true;
    }

    // The brake covers every path that can press, not only the service. A stop
    // that one command honours and the next ignores is no stop — and this is the
    // command an agent calls in a loop.
    if crate::serve::brake_is_set() {
        eprintln!("Stopped — nothing pressed. Clear it with `rustdive stop --clear`.");
        return false;
    }

    let front_before = rustdive_mac::ax::frontmost_pid();

    // ---- 4. Act
    //
    // The handle comes from the walk in which the node was found. A
    // second one would be the search a second time — measured 85 ms at
    // 124 nodes, for the same element.
    let Some(element) = handle.element(node.id) else {
        eprintln!("Element no longer in the tree — nothing pressed.");
        return false;
    };
    let t_act = std::time::Instant::now();
    let outcome = match handle.press_resolved(&nodes, node, &element) {
        Ok(o) => o,
        Err(e) => {
            eprintln!("Action failed: {e}");
            return false;
        }
    };
    let act_ms = t_act.elapsed().as_secs_f64() * 1000.0;
    println!(
        "Action   {} in {:.1} ms · sent {}",
        outcome.action, act_ms, outcome.performed
    );
    if !outcome.performed {
        eprintln!("The action was not accepted.");
        return false;
    }

    // ---- 5. Postcondition
    //
    // Look until something shows up, instead of sleeping and then looking
    // once. The definition of what "worked" means lives in
    // `postcondition` — in one place, so that the direct path and the
    // service do not drift apart.
    // Without an expectation: there is none here. The goal comes from the
    // ranker, and that one knows no target state — it only knows which node
    // is meant. So what "worked" means is decided by the signals, as before.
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
            eprintln!("Postcondition not measurable: {e}");
            return false;
        }
    };

    println!(
        "Check    {:.1} ms reading in {} access(es) · waited {:.0} ms (upper bound {settle_ms})",
        verdict.read_ms, verdict.attempts, verdict.waited_ms
    );
    println!(
        "  Intent {} · exact {} · target node {} · focus {}",
        if verdict.intent_changed {
            "changed"
        } else {
            "same"
        },
        if verdict.exact_changed {
            "changed"
        } else {
            "same"
        },
        if verdict.node_gone {
            "gone"
        } else {
            "still there"
        },
        if verdict.focus_changed {
            "changed"
        } else {
            "same"
        }
    );

    if verdict.ok() {
        println!("Result green — the action took effect.");
        true
    } else {
        println!(
            "Result red — silent no-op. That is the case a click without a \
             postcondition does not notice."
        );
        false
    }
}

/// The reason no node was chosen — in the wording that
/// `run` shows.
///
/// `Miss` carries the numbers, the words stand here: the chain says the
/// same thing differently, and both texts were already different before
/// the rework. What is shared is the decision, not the sentence.
fn miss_note(miss: &Miss) -> Option<String> {
    Some(match miss {
        // Without path 2 there was never a second attempt — then there is
        // nothing to explain either.
        Miss::NotAsked => return None,
        Miss::Nothing => "Path 2 returned no candidate.".to_string(),
        Miss::Unavailable(e) => format!("Path 2 not available: {e}"),
        Miss::Insecure {
            best,
            score,
            margin,
            hits,
        } => format!(
            "Path 2 found {best:?} with {score:.3}, but margin only {margin:.3} — too \
             close, I do not act. Candidates: {}",
            hits.iter()
                .map(|(l, s)| format!("{l}={s:.3}"))
                .collect::<Vec<_>>()
                .join(", ")
        ),
    })
}
