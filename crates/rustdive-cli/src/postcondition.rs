//! Did the action take effect?
//!
//! This question used to sit in two places: the direct path and the service.
//! Both counted the same four signals, and the service carried a comment
//! that named the problem exactly — the same click was green on one path
//! and red on the other. A postcondition that depends on the call path
//! is not a postcondition.
//!
//! So here is one answer for both, and four signals instead of one:
//!
//!   * **Intent** — the intent changed: roles, labels, actions.
//!     That is the most robust hint, because it does not look at pixels
//!     or IDs.
//!   * **exact** — the hash of the whole tree changed. Finer, but also
//!     more sensitive: one blinking timestamp is enough.
//!   * **target node gone** — the element that was pressed no longer
//!     exists. The most common real sign of an effect.
//!   * **focus changed** — another app came to the front. A click that
//!     does that had an effect, even if the tree stays the same.
//!
//! And one point that is *not* here: nothing waits for a
//! notification. It does not arrive reliably, and when it does, the
//! element is often already gone. Comparing two trees needs neither a
//! notification nor a node ID that survives the action.
//!
//! And a second point that comes up when chaining: the four signals
//! answer "did something move", not "did what was expected happen".
//! For one step that is enough. For a chain it is not — a click that
//! opens the wrong menu also moves, and the next step then builds on
//! a state that nobody wanted. Therefore the caller can pass an `Expect`.
//! If one is set, it decides alone; the four signals still stay in the
//! `Verdict`, so the display keeps showing what was actually visible.
//! zeigt, was tatsaechlich zu sehen war.

use std::time::{Duration, Instant};

use rustdive_core::{Expect, Node, NodeId, Platform, SceneSnapshot};
use rustdive_mac::ax::AppHandle;

/// How long to wait between two accesses.
///
/// Not zero: a loop without a pause loads the machine and therefore sees
/// the change later, not earlier. Not thirty: then the postcondition
/// would be a wait again.
const PAUSE_MS: u64 = 8;

/// What was visible after the action.
#[derive(Debug, Clone, Copy)]
pub struct Verdict {
    pub intent_changed: bool,
    pub exact_changed: bool,
    pub node_gone: bool,
    pub focus_changed: bool,
    /// Whether the expectation set beforehand took effect. `None` means:
    /// there was none, and the signals decide.
    pub expect_met: Option<bool>,
    /// How often the tree was read until something was visible.
    pub attempts: usize,
    /// Time the reading itself cost.
    pub read_ms: f64,
    /// Time that passed between the accesses.
    pub waited_ms: f64,
}

impl Verdict {
    /// Whether something changed.
    ///
    /// Deliberately *not* `exact_changed` alone: the hash of the whole tree
    /// also changes when a timestamp ticks or an animation runs. Measured
    /// on a run in which nothing was pressed at all (`sent false`), the
    /// hash still reported "changed" — green on noise. For a postcondition
    /// that is the worst error, because it feels like success.
    ///
    /// So only the robust signals are counted: `intent` looks at roles,
    /// labels and actions, `node_gone` at the element that was pressed,
    /// `focus_changed` at the app that came to the front. The hash is in
    /// `moved()` and in the display, but it does not decide.
    pub fn changed(&self) -> bool {
        self.intent_changed || self.node_gone || self.focus_changed
    }

    /// The fine distinction for the display: did the tree move at all,
    /// whether robust or not?
    pub fn moved(&self) -> bool {
        self.intent_changed || self.exact_changed || self.node_gone || self.focus_changed
    }

    /// The verdict: does the step count as having taken effect?
    ///
    /// If there is an expectation, it decides — it was set before and
    /// knows what should be there. Without it, the most robust signal
    /// decides, which is the previous behavior.
    ///
    /// Deliberately a separate method and not `changed()` with other content:
    /// `changed` is the observation, `ok` the verdict. Whoever puts both
    /// in one function has two definitions of "worked" again — exactly
    /// the state that `postcondition` grew out of.
    pub fn ok(&self) -> bool {
        self.expect_met.unwrap_or_else(|| self.changed())
    }
}

/// Watches until something has shown up — at most `budget_ms` long.
///
/// The upper bound is not a detail. A postcondition without a limit hangs
/// on an app that does not react, and a hang is worse than any wait it
/// replaces. In the worst case this costs exactly as much as the earlier
/// `sleep(settle_ms)`; in the usual case it costs one tree read and a pause.
/// If `expect` is set, it decides alone: it keeps looking until the
/// expectation holds or the budget is used up. A tree that moved then no
/// longer ends the loop — that is exactly the difference between "something
/// happened" and "what was expected is there". Without `expect` it stays
/// with the previous behavior.
/// Was the node there before, and is it gone now?
///
/// "Gone" is evidence only when it existed. A menu item stands in no window and
/// therefore in no tree, so its absence afterwards says nothing about whether
/// the press worked — and for exactly that reason `bench --no-act "Neues
/// Fenster"` reported green 9 times out of 9 without pressing anything. An
/// unverifiable action has to read as unverified, not as green.
pub fn left(before: &[Node], after: &[Node], node: NodeId) -> bool {
    before.iter().any(|n| n.id == node) && !after.iter().any(|n| n.id == node)
}

pub fn check(
    handle: &AppHandle,
    before: &SceneSnapshot,
    node: NodeId,
    front_before: Option<i32>,
    budget_ms: u64,
    expect: Option<&Expect>,
) -> Result<Verdict, String> {
    let deadline = Instant::now() + Duration::from_millis(budget_ms);
    let mut attempts = 0usize;
    let mut read_ms = 0.0f64;
    let mut waited_ms = 0.0f64;

    loop {
        attempts += 1;

        let t_read = Instant::now();
        let after = handle.capture().map_err(|e| e.to_string())?;
        read_ms += t_read.elapsed().as_secs_f64() * 1000.0;

        let snap = SceneSnapshot::seal_with(
            Platform::MacOs,
            rustdive_mac::display_info(),
            after.nodes.clone(),
            after.degraded || after.truncated,
        );
        let front_after = rustdive_mac::ax::frontmost_pid();

        let verdict = Verdict {
            intent_changed: before.intent != snap.intent,
            exact_changed: before.hash != snap.hash,
            node_gone: left(&before.nodes, &after.nodes, node),
            focus_changed: front_before.is_some() && front_before != front_after,
            expect_met: expect.map(|e| e.holds_snapshot(&snap)),
            attempts,
            read_ms,
            waited_ms,
        };

        if verdict.ok() || Instant::now() >= deadline {
            return Ok(verdict);
        }

        std::thread::sleep(Duration::from_millis(PAUSE_MS));
        waited_ms += PAUSE_MS as f64;
    }
}

#[cfg(test)]
mod tests {
    use super::{Verdict, left};
    use rustdive_core::{Node, NodeId, Rect};

    fn node(id: u64) -> Node {
        Node {
            id: NodeId(id),
            role: "AXMenuItem".into(),
            subrole: String::new(),
            label: "Neues Fenster".into(),
            value: String::new(),
            identifier: String::new(),
            bounds: Rect::new(0.0, 0.0, 0.0, 0.0),
            actions: vec!["AXPress".into()],
            enabled: true,
            focused: false,
        }
    }

    #[test]
    fn a_node_that_was_never_there_is_not_gone() {
        // The regression the bench control caught: `bench --no-act "Neues
        // Fenster"` reported green nine times out of nine without a press,
        // because a menu item is absent from the tree before and after.
        assert!(!left(&[node(2)], &[node(2)], NodeId(1)));
    }

    #[test]
    fn a_node_that_was_there_and_left_is_gone() {
        assert!(left(&[node(1), node(2)], &[node(2)], NodeId(1)));
    }

    #[test]
    fn a_node_that_stayed_is_not_gone() {
        assert!(!left(&[node(1)], &[node(1)], NodeId(1)));
    }

    fn only(exact: bool) -> Verdict {
        Verdict {
            intent_changed: false,
            exact_changed: exact,
            node_gone: false,
            focus_changed: false,
            expect_met: None,
            attempts: 1,
            read_ms: 0.0,
            waited_ms: 0.0,
        }
    }

    /// A verdict with all four signals set — the case "the tree moved".
    /// What follows from it is decided by the expectation.
    fn bewegt(expect: Option<bool>) -> Verdict {
        Verdict {
            intent_changed: true,
            exact_changed: true,
            node_gone: true,
            focus_changed: true,
            expect_met: expect,
            attempts: 2,
            read_ms: 7.0,
            waited_ms: 8.0,
        }
    }

    /// The case that really occurred while measuring: nothing pressed,
    /// the tree moved anyway (timestamp, animation). That must not count
    /// as success.
    #[test]
    fn hash_allein_ist_kein_erfolg() {
        assert!(!only(true).changed());
        assert!(only(true).moved());
    }

    #[test]
    fn belastbare_signale_entscheiden() {
        let mut v = only(false);
        assert!(!v.changed());

        v.intent_changed = true;
        assert!(v.changed());

        let mut v = only(false);
        v.node_gone = true;
        assert!(v.changed());

        let mut v = only(false);
        v.focus_changed = true;
        assert!(v.changed());
    }

    /// The reason for the rework: a moved tree is not a success when the
    /// expectation did not take effect. All four signals say "yes",
    /// the verdict is still red.
    #[test]
    fn erfuellte_erwartung_ist_das_urteil() {
        let v = bewegt(Some(false));
        assert!(v.changed(), "the signals read moved");
        assert!(!v.ok(), "the expectation did not take effect, so red");

        let v = bewegt(Some(true));
        assert!(v.ok());
    }

    /// A fulfilled expectation is green even when nothing moved — for
    /// instance when the expected state was already there. That is the
    /// difference between observation and verdict.
    #[test]
    fn erfuellte_erwartung_ohne_bewegung_ist_gruen() {
        let mut v = only(false);
        v.expect_met = Some(true);
        assert!(!v.changed());
        assert!(v.ok());
    }

    /// Without an expectation everything stays as before — that is the
    /// promise to callers that do not (yet) set one.
    #[test]
    fn ohne_erwartung_entscheiden_die_signale() {
        assert!(bewegt(None).ok());

        let mut v = bewegt(None);
        v.intent_changed = false;
        v.node_gone = false;
        v.focus_changed = false;
        assert!(!v.ok());
        assert!(!v.changed());
    }
}
