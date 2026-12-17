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
use rustdive_mac::ax::{AppHandle, Drift};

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
    /// The pressed node itself changed (label/value/actions/enabled/focus/frame)
    /// in the after tree. This is the target-specific evidence; broad intent or
    /// focus changes elsewhere are diagnostics, not proof this action worked.
    pub target_changed: bool,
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
    /// A semantic change *plus* the hash moving is the case a control whose
    /// effect shows elsewhere produces: a calculator digit leaves the button
    /// untouched and changes the display, which changes both the intent
    /// (roles, labels, actions) and the hash. Counting that pair as evidence
    /// is what makes a digit press green instead of a silent no-op.
    pub fn changed(&self) -> bool {
        self.target_changed || self.node_gone || (self.intent_changed && self.exact_changed)
    }

    /// The fine distinction for the display: did the tree move at all,
    /// whether robust or not?
    pub fn moved(&self) -> bool {
        self.intent_changed
            || self.exact_changed
            || self.node_gone
            || self.focus_changed
            || self.target_changed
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

/// What one probe may ask the world, without reading a tree.
///
/// A trait and not a direct call into the platform, because the probe is the one
/// part of this module whose *price* is the whole point, and a price cannot be
/// tested on a machine: a stub sensor counts walks and scripts what the probe
/// sees, so the tests below prove which tree reads the loop skips and which it
/// does not.
trait Sensor {
    /// The pid in front, from the window list. No AX round trip.
    fn front(&self) -> Option<i32>;
    /// How far the pressed element has drifted from the node the baseline tree
    /// saw. `None` means: it does not answer, or there is no baseline to compare
    /// — both are a reason to read the tree, never a reason to believe it.
    fn target(&self) -> Option<Drift>;
    /// Which element holds the keyboard focus right now, as role and label.
    fn focused(&self) -> Option<(String, String)>;
    /// A full tree read, sealed like every other snapshot.
    fn tree(&self) -> Result<SceneSnapshot, String>;
}

/// The live sensor: the app handle, plus the node the baseline tree knew.
struct Live<'a> {
    handle: &'a AppHandle,
    /// `None` when the baseline tree never held the pressed node — a menu item
    /// stands in no window. Then the probe has nothing to compare with, every
    /// attempt reads the tree, and the postcondition costs what it cost before.
    baseline: Option<Node>,
}

impl Sensor for Live<'_> {
    fn front(&self) -> Option<i32> {
        rustdive_mac::ax::frontmost_pid()
    }

    fn target(&self) -> Option<Drift> {
        let baseline = self.baseline.as_ref()?;
        Some(self.handle.revalidate(baseline.id)?.drift_from(baseline))
    }

    fn focused(&self) -> Option<(String, String)> {
        self.handle.focused_element()
    }

    fn tree(&self) -> Result<SceneSnapshot, String> {
        let after = self.handle.capture().map_err(|e| e.to_string())?;
        Ok(SceneSnapshot::seal_with(
            Platform::MacOs,
            rustdive_mac::display_info(),
            after.nodes.clone(),
            after.degraded || after.truncated,
        ))
    }
}

/// What the probe cost, next to what the tree reads cost.
///
/// Reported separately from `Verdict` on purpose: the verdict is the answer and
/// must not change because a price changed. Whoever wants to publish a latency
/// reads this.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Probe {
    /// How many probes ran. Each is 2 to 4 round trips.
    pub probes: usize,
    /// Time the probes cost together.
    pub probe_ms: f64,
    /// How many full trees were read. This is the number the probe reduces.
    pub walks: usize,
}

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

/// Whether the pressed node itself carries a different state after the action.
///
/// Broad `intent` changes can come from a blinking timestamp elsewhere, and a
/// frontmost-pid change says nothing about the target. Only the node the action
/// aimed at changing (or disappearing) counts as effect evidence.
pub fn target_changed(before: &[Node], after: &[Node], node: NodeId) -> bool {
    let Some(b) = before.iter().find(|n| n.id == node) else {
        return false;
    };
    let Some(a) = after.iter().find(|n| n.id == node) else {
        return false;
    };
    b.role != a.role
        || b.subrole != a.subrole
        || b.label != a.label
        || b.value != a.value
        || b.identifier != a.identifier
        || b.actions != a.actions
        || b.enabled != a.enabled
        || b.focused != a.focused
        || b.bounds.quantized() != a.bounds.quantized()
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
///
/// The verdict is unchanged; only its price is. Between two tree reads the loop
/// asks the probe — the target's own six attributes, the focused element and the
/// pid in front, 2 to 4 round trips instead of a walk — and reads the tree only
/// when that probe says something moved, when the first attempt still needs its
/// baseline, when an `expect` has to be judged against a whole tree, and once at
/// the end of the budget. So a verdict is never a guess: every one of them comes
/// from a tree that was really read.
pub fn check(
    handle: &AppHandle,
    before: &SceneSnapshot,
    node: NodeId,
    front_before: Option<i32>,
    budget_ms: u64,
    expect: Option<&Expect>,
) -> Result<Verdict, String> {
    check_probed(handle, before, node, front_before, budget_ms, expect).map(|(v, _)| v)
}

/// What one verdict came to, and the tree it read last.
///
/// The tree travels with the verdict so that whatever is tried next stands on it
/// instead of on the state before the action. A retry after a click has to be
/// judged against the state the first action left behind, and that state was
/// already read: handing it in costs nothing, while not handing it in costs
/// either a second baseline walk or a wrong attribution — a click that repeats
/// an effect the press already had would look green on a tree it never moved.
#[derive(Debug)]
pub struct Checked {
    pub verdict: Verdict,
    pub probe: Probe,
    /// The last tree this verdict really read: the state the action left.
    pub after: SceneSnapshot,
}

/// `check`, and what the probe cost.
pub fn check_probed(
    handle: &AppHandle,
    before: &SceneSnapshot,
    node: NodeId,
    front_before: Option<i32>,
    budget_ms: u64,
    expect: Option<&Expect>,
) -> Result<(Verdict, Probe), String> {
    check_probed_after(handle, before, node, front_before, budget_ms, expect)
        .map(|c| (c.verdict, c.probe))
}

/// `check_probed`, and the tree the verdict ended on.
///
/// The caller that may try a second action afterwards takes `after` as the
/// baseline of the next check: then only the read that follows that second
/// action is new, because its "before" is a tree that was already paid for.
/// Without it the next check either reads a baseline of its own or compares the
/// second action against the state before the first one — a price and a wrong
/// answer, respectively.
pub fn check_probed_after(
    handle: &AppHandle,
    before: &SceneSnapshot,
    node: NodeId,
    front_before: Option<i32>,
    budget_ms: u64,
    expect: Option<&Expect>,
) -> Result<Checked, String> {
    let sensor = Live {
        handle,
        baseline: before.nodes.iter().find(|n| n.id == node).cloned(),
    };
    let focus_before = before
        .nodes
        .iter()
        .find(|n| n.focused)
        .map(|n| (n.role.clone(), n.label.clone()));
    let (verdict, probe, after) = watching(
        &sensor,
        before,
        node,
        front_before,
        focus_before.as_ref(),
        budget_ms,
        expect,
    )?;
    Ok(Checked {
        verdict,
        probe,
        after,
    })
}

/// Did the probe see anything that a tree would have to confirm?
///
/// Deliberately generous: every answer but "the same element, the same focus,
/// the same app in front" sends the loop to the tree. A false alarm costs a walk
/// that the old loop would have paid anyway; a missed change would cost the
/// verdict, and that is the one thing a postcondition may not do.
fn moved<S: Sensor>(
    sensor: &S,
    front_before: Option<i32>,
    focus_before: Option<&(String, String)>,
) -> bool {
    if front_before.is_some() && front_before != sensor.front() {
        return true;
    }
    match sensor.target() {
        // Gone, or no baseline to compare against.
        None => return true,
        Some(Drift::Same) => {}
        Some(Drift::Moved) | Some(Drift::Changed) => return true,
    }
    if let Some(want) = focus_before {
        // A different element holding the focus is a change even when the app in
        // front stayed: a dialog took it, or a press moved it into a field.
        if sensor.focused().as_ref() != Some(want) {
            return true;
        }
    }
    false
}

fn watching<S: Sensor>(
    sensor: &S,
    before: &SceneSnapshot,
    node: NodeId,
    front_before: Option<i32>,
    focus_before: Option<&(String, String)>,
    budget_ms: u64,
    expect: Option<&Expect>,
) -> Result<(Verdict, Probe, SceneSnapshot), String> {
    let deadline = Instant::now() + Duration::from_millis(budget_ms);
    let mut attempts = 0usize;
    let mut read_ms = 0.0f64;
    let mut waited_ms = 0.0f64;
    let mut probe = Probe::default();

    loop {
        // Four reasons to read the tree, and only the ones that cannot be
        // answered from a handful of attributes are on this list.
        let mut look = attempts == 0                // the baseline is a tree, not a belief
            || expect.is_some()          // an expectation is a statement about the whole tree
            || Instant::now() >= deadline; // the last word is a tree, never a probe

        if !look {
            let t_probe = Instant::now();
            look = moved(sensor, front_before, focus_before);
            probe.probe_ms += t_probe.elapsed().as_secs_f64() * 1000.0;
            probe.probes += 1;
        }

        if look {
            attempts += 1;
            let t_read = Instant::now();
            let snap = sensor.tree()?;
            read_ms += t_read.elapsed().as_secs_f64() * 1000.0;
            probe.walks += 1;

            let front_after = sensor.front();
            let verdict = Verdict {
                intent_changed: before.intent != snap.intent,
                exact_changed: before.hash != snap.hash,
                node_gone: left(&before.nodes, &snap.nodes, node),
                focus_changed: front_before.is_some() && front_before != front_after,
                target_changed: target_changed(&before.nodes, &snap.nodes, node),
                expect_met: expect.map(|e| e.holds_snapshot(&snap)),
                attempts,
                read_ms,
                waited_ms,
            };

            if verdict.ok() || Instant::now() >= deadline {
                // The tree goes back with the verdict: it is the state this
                // action left, and the only honest baseline for whatever is
                // tried next.
                return Ok((verdict, probe, snap));
            }
        }

        std::thread::sleep(Duration::from_millis(PAUSE_MS));
        waited_ms += PAUSE_MS as f64;
    }
}

#[cfg(test)]
mod tests {
    use super::{Sensor, Verdict, left, watching};
    use rustdive_core::{Expect, Node, NodeId, Platform, Rect, SceneSnapshot};
    use rustdive_mac::ax::Drift;
    use std::cell::Cell;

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
            target_changed: false,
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
            target_changed: true,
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
        let v = only(false);
        assert!(!v.changed());

        // A control whose effect shows elsewhere: the tree changed in meaning
        // and content (calculator digit → display), the button itself did not.
        let mut elsewhere = only(true);
        elsewhere.intent_changed = true;
        assert!(elsewhere.changed());

        let mut v = only(false);
        v.target_changed = true;
        assert!(v.changed());

        let mut v = only(false);
        v.node_gone = true;
        assert!(v.changed());

        // Broad intent and focus changes elsewhere are not target evidence.
        let mut v = only(false);
        v.intent_changed = true;
        v.focus_changed = true;
        assert!(!v.changed());
        assert!(v.moved());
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
        v.target_changed = false;
        assert!(!v.ok());
        assert!(!v.changed());
    }

    // ------------------------------------------------------------ the probe

    /// A sensor that costs nothing and can be scripted: what the probe sees, what
    /// the tree holds, and how often each was asked.
    ///
    /// It exists for one reason: the probe's whole claim is about *how many trees
    /// the loop reads*, and that claim cannot be checked on a machine where every
    /// walk costs 80 ms and the answer depends on the desktop.
    struct Attrappe {
        /// One entry per read; the last one repeats.
        trees: Vec<SceneSnapshot>,
        reads: Cell<usize>,
        probe: Option<Drift>,
        front: Option<i32>,
        focus: Option<(String, String)>,
        /// How often the probe looked at the target.
        looked: Cell<usize>,
    }

    impl Attrappe {
        fn new(trees: Vec<SceneSnapshot>) -> Attrappe {
            Attrappe {
                trees,
                reads: Cell::new(0),
                probe: Some(Drift::Same),
                front: Some(1),
                focus: None,
                looked: Cell::new(0),
            }
        }

        fn reads(&self) -> usize {
            self.reads.get()
        }

        fn looked(&self) -> usize {
            self.looked.get()
        }
    }

    impl Sensor for Attrappe {
        fn front(&self) -> Option<i32> {
            self.front
        }

        fn target(&self) -> Option<Drift> {
            self.looked.set(self.looked.get() + 1);
            self.probe
        }

        fn focused(&self) -> Option<(String, String)> {
            self.focus.clone()
        }

        fn tree(&self) -> Result<SceneSnapshot, String> {
            let i = self.reads.get();
            self.reads.set(i + 1);
            let last = self.trees.len() - 1;
            Ok(self.trees[i.min(last)].clone())
        }
    }

    fn snapshot(nodes: Vec<Node>) -> SceneSnapshot {
        SceneSnapshot::seal(Platform::MacOs, None, nodes)
    }

    /// A budget long enough for several probe rounds: 40 ms against an 8 ms pause
    /// and a sensor that costs nothing.
    const BUDGET: u64 = 40;

    /// Nothing moved: the loop probes and reads the tree twice — once for the
    /// baseline, once because the budget is spent and the last word has to be a
    /// tree. Both are rules of the design, not economy.
    #[test]
    fn a_quieter_target_costs_two_trees_instead_of_one_per_attempt() {
        let before = snapshot(vec![node(1)]);
        let sensor = Attrappe::new(vec![before.clone()]);
        let (verdict, probe, _) =
            watching(&sensor, &before, NodeId(1), Some(1), None, BUDGET, None).expect("verdict");

        assert_eq!(sensor.reads(), 2, "baseline plus the last word");
        assert_eq!(probe.walks, 2);
        assert!(
            probe.probes >= 2,
            "the gap between two trees has to be probed, not walked: {}",
            probe.probes
        );
        assert_eq!(sensor.looked(), probe.probes, "one look per counted probe");
        assert!(!verdict.ok(), "nothing moved, so nothing is green");
    }

    /// The probe sees the target stop answering and hints: the tree confirms a
    /// moment later that the node is gone, which is the most common real sign of
    /// an effect.
    ///
    /// The first tree is the unchanged one, the second is the tree after the
    /// change — so the second read is the probe's doing and not the baseline's.
    #[test]
    fn a_probe_that_hints_reads_the_tree_earlier_than_the_deadline() {
        let before = snapshot(vec![node(1), node(2)]);
        let sensor = {
            let mut s = Attrappe::new(vec![before.clone(), snapshot(vec![node(2)])]);
            s.probe = None;
            s
        };
        let (verdict, probe, _) =
            watching(&sensor, &before, NodeId(1), Some(1), None, BUDGET, None).expect("verdict");

        assert_eq!(sensor.reads(), 2, "the baseline and the confirmation");
        assert_eq!(probe.walks, 2);
        assert_eq!(
            probe.probes, 1,
            "one look was enough to send it to the tree"
        );
        assert!(verdict.node_gone);
        assert!(verdict.ok());
    }

    /// A hint on every look means a tree on every attempt — the safe direction:
    /// a false alarm costs a walk the old loop would have paid anyway.
    #[test]
    fn a_probe_that_keeps_hinting_keeps_reading() {
        let before = snapshot(vec![node(1)]);
        let sensor = {
            let mut s = Attrappe::new(vec![before.clone()]);
            s.probe = Some(Drift::Changed);
            s
        };
        let (verdict, probe, _) =
            watching(&sensor, &before, NodeId(1), Some(1), None, BUDGET, None).expect("verdict");

        assert_eq!(sensor.reads(), verdict.attempts);
        assert_eq!(probe.walks, verdict.attempts);
        assert!(verdict.attempts >= 2, "the budget allowed more than one");
        assert!(!verdict.ok(), "a tree that never moved is not green");
    }

    /// An expectation is a statement about the whole tree, so the probe cannot
    /// judge it. The loop then reads like before — no probe, one tree per attempt
    /// — and pays the old price on purpose.
    #[test]
    fn an_expectation_is_never_judged_on_a_probe() {
        let before = snapshot(vec![node(1)]);
        let sensor = Attrappe::new(vec![before.clone()]);
        // Never true: the loop has to use the whole budget.
        let expect = Expect::NodePresent(NodeId(99));

        let (verdict, probe, _) = watching(
            &sensor,
            &before,
            NodeId(1),
            Some(1),
            None,
            BUDGET,
            Some(&expect),
        )
        .expect("verdict");

        assert_eq!(probe.probes, 0, "an expectation needs trees, not probes");
        assert_eq!(
            sensor.reads(),
            verdict.attempts,
            "every attempt is a tree, as before"
        );
        assert!(verdict.attempts >= 2, "the budget allowed more than one");
        assert_eq!(verdict.expect_met, Some(false));
        assert!(!verdict.ok());
    }

    /// A target the baseline tree never held — a menu item — has nothing the
    /// probe could compare, so every attempt reads a tree. Unverifiable is not
    /// the same as unchanged.
    #[test]
    fn a_target_without_a_baseline_is_read_on_every_attempt() {
        let before = snapshot(vec![node(1)]);
        // The tree holds a node of interest, but the probe cannot compare it with
        // anything, because the baseline did not.
        let sensor = {
            let mut s = Attrappe::new(vec![before.clone()]);
            s.probe = None;
            s
        };
        let (verdict, probe, _) =
            watching(&sensor, &before, NodeId(7), Some(1), None, BUDGET, None).expect("verdict");

        assert_eq!(sensor.reads(), verdict.attempts);
        assert_eq!(probe.walks, verdict.attempts);
        assert!(verdict.attempts >= 2, "the budget allowed more than one");
        assert!(!verdict.ok());
    }

    /// The one thing that may not change: the verdict. A tree that never moves
    /// gives the same four signals whether the loop probes between the reads or
    /// walks — only the price differs.
    #[test]
    fn the_probe_changes_the_price_and_not_the_verdict() {
        let before = snapshot(vec![node(1), node(2)]);
        // One tree, unchanged: the loop is allowed to stop only because the budget
        // is spent, in both runs.
        let tree = vec![before.clone()];

        // Probed: the target looks untouched, so the loop waits and lets the tree
        // at the end of the budget decide.
        let quiet = Attrappe::new(tree.clone());
        let (probed, probed_cost, _) =
            watching(&quiet, &before, NodeId(1), Some(1), None, BUDGET, None).expect("verdict");

        // Walking: every look hints, so every attempt reads a tree — what the loop
        // did before the probe existed.
        let loud = {
            let mut s = Attrappe::new(tree);
            s.probe = Some(Drift::Changed);
            s
        };
        let (walked, walked_cost, _) =
            watching(&loud, &before, NodeId(1), Some(1), None, BUDGET, None).expect("verdict");

        assert_eq!(probed.intent_changed, walked.intent_changed);
        assert_eq!(probed.exact_changed, walked.exact_changed);
        assert_eq!(probed.node_gone, walked.node_gone);
        assert_eq!(probed.focus_changed, walked.focus_changed);
        assert_eq!(probed.ok(), walked.ok());
        assert_eq!(probed.changed(), walked.changed());
        assert!(!probed.ok(), "a tree that never moved is not green");

        // And the price does differ, which is the whole point.
        assert_eq!(probed_cost.walks, 2, "baseline and the last word");
        assert!(
            walked_cost.walks > probed_cost.walks,
            "walking every attempt has to cost more trees: {} vs {}",
            walked_cost.walks,
            probed_cost.walks
        );
    }

    /// The retry after a click stands on the tree the first verdict read, not on
    /// the one from before the press. Two checks, two reads: the second adds the
    /// read that follows its own action and nothing else.
    ///
    /// The flags are the proof. The tree the first check ended on no longer holds
    /// the node it saw leave, so a check that quietly fell back to the old
    /// baseline would report that node as gone a second time and call the tree
    /// changed — a click credited with an effect it never had.
    #[test]
    fn a_second_check_stands_on_the_first_checks_last_tree() {
        let t0 = snapshot(vec![node(1), node(2)]);
        let t1 = snapshot(vec![node(2)]);
        // Both checks read the same tree: the first saw the press take the node
        // away, and after the click nothing moves.
        let sensor = Attrappe::new(vec![t1.clone(), t1.clone()]);

        // Budget 0 still reads once: the first read is not a wait, it is the
        // verdict itself.
        let (first, walked, after) =
            watching(&sensor, &t0, NodeId(1), Some(1), None, 0, None).expect("verdict");
        assert!(first.node_gone, "the press took the node away");
        assert_eq!(walked.walks, 1);
        assert_eq!(sensor.reads(), 1);

        let (second, cost, _) =
            watching(&sensor, &after, NodeId(1), Some(1), None, 0, None).expect("verdict");
        assert_eq!(cost.walks, 1, "only the read behind the click is new");
        assert_eq!(sensor.reads(), 2, "one read per action, no baseline walk");
        assert_eq!(second.attempts, 1);
        assert!(!second.intent_changed);
        assert!(!second.exact_changed, "nothing moved after the first check");
        assert!(
            !second.node_gone,
            "judged against the tree the first check read"
        );
        assert!(!second.ok(), "a click that changed nothing is red");
    }
}
