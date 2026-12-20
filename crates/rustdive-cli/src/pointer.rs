//! `rustdive scroll` and `rustdive drag` — the two events that are not a press.
//!
//! Why they are commands of their own: a list that has to be scrolled before a
//! row exists, or a file that has to be dragged to a folder, has no node to
//! press. Until now the primitives sat in `rustdive_mac::input` with tests and
//! no caller, which is the same as not having them.
//!
//! Both go through the same three refusals as a click, in the same order, because
//! they are the same kind of event: the brake outranks the request, the app meant
//! has to be the app in front, and the point has to lie in a window that can be
//! named. A coordinate outside it is not a small miss — it is a click in whatever
//! happens to be there.
//!
//! Both need `--confirm`. A scroll looks harmless and is not: on a map it zooms,
//! in a list it selects, in a dialog it changes a value. A drag moves files.

use rustdive_core::{Decision, Kind, Policy, Rect, Risk, RiskInput, decide_with_policy};
use rustdive_mac::input::{Reach, Refused};
use rustdive_mac::input::{drag as post_drag, scroll_at as post_scroll};

/// Parses a point as `x,y` in points.
///
/// Points and not pixels: every rectangle this tool reports — a node, a window,
/// an OCR line — is in points of the main display, and a command that took
/// pixels would need the display's scale factor from the caller. One space, one
/// unit, no conversion at the edge.
pub fn point(raw: &str) -> Option<(f64, f64)> {
    let (x, y) = raw.split_once(',')?;
    let x: f64 = x.trim().parse().ok()?;
    let y: f64 = y.trim().parse().ok()?;
    if !x.is_finite() || !y.is_finite() {
        return None;
    }
    Some((x, y))
}

/// Where the event lands: the point asked for, or the middle of the window.
///
/// The middle and not (0, 0): a scroll at the origin of a window lands in its
/// title bar, and a drag from there moves the window instead of what is in it.
pub fn aim(window: Option<Rect>, at: Option<(f64, f64)>) -> Result<(f64, f64), Refused> {
    let window = window.ok_or(Refused::NoWindow)?;
    match at {
        Some((x, y)) => Ok((x, y)),
        None => Ok((window.x + window.w / 2.0, window.y + window.h / 2.0)),
    }
}

/// Why an event was not posted, as one sentence.
///
/// Total on purpose: a new `Refused` variant has to be given words here, or it
/// does not compile. A message invented at the call site is how two commands end
/// up explaining the same refusal differently.
pub const fn why(refused: Refused) -> &'static str {
    match refused {
        Refused::Braked => "the brake is set — clear it with `rustdive stop --clear`",
        Refused::NotFrontmost => {
            "the target app is not in front, so the event would land elsewhere"
        }
        Refused::NoWindow => "no window of that app can be read, so there is nowhere to aim",
        Refused::NotFinite => "the point is not a number",
        Refused::TooLarge => "the amount is larger than a wheel or a hand produces (limit 5000)",
        Refused::OutsideWindow => "the point is outside the window the event was meant for",
        Refused::WindowChanged => {
            "the target window changed or moved — nothing posted; observe it again"
        }
        Refused::FocusChanged => "the keyboard focus moved to a different element",
        Refused::FocusUnknown => "keyboard focus is unknown — no input was authorized",
        Refused::NotPosted => {
            "the system did not accept the event (Accessibility is the usual reason)"
        }
        Refused::SentUnverified => {
            "an event may already have been posted — re-observe before any retry"
        }
        Refused::BrakedSentUnverified => {
            "the brake was set after an event may already have been posted — re-observe before any retry"
        }
        Refused::Unsupported => "this platform has no mouse injection",
    }
}

/// The window of that app, in points, as the screen reader sees it.
fn window_ref(pid: i32) -> Option<rustdive_mac::screen::WindowRef> {
    rustdive_mac::screen::focused_window(pid).ok()
}

/// Everything the three refusals need, read once.
fn reach(pid: i32) -> Reach {
    let found = window_ref(pid);
    Reach {
        pid,
        frontmost: rustdive_mac::ax::frontmost_pid(),
        braked: crate::serve::brake_is_set(),
        window: found
            .as_ref()
            .map(|w| Rect::new(w.origin.x, w.origin.y, w.size.0, w.size.1)),
        window_id: found.map(|w| w.id),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PointerEffect {
    Scroll,
    Drag,
}

impl PointerEffect {
    fn tag(self) -> &'static str {
        match self {
            PointerEffect::Scroll => "scroll",
            PointerEffect::Drag => "drag",
        }
    }

    fn what(self) -> &'static str {
        match self {
            PointerEffect::Scroll => "scrolled",
            PointerEffect::Drag => "dragged",
        }
    }

    fn base_risk(self) -> Risk {
        match self {
            PointerEffect::Scroll => Risk::Reversible,
            PointerEffect::Drag => Risk::Unknown,
        }
    }
}

/// Synthetic pointer input keeps policy matching independent of an AX node.
/// Production uses the active policy and its policy-aware decision; tests can
/// inject both without changing the process-wide policy.
fn assess_with(
    effect: PointerEffect,
    policy: &Policy,
    decide: impl FnOnce(&RiskInput<'_>, Risk) -> Decision,
) -> (Risk, Decision) {
    let actions = Vec::new();
    let input = RiskInput {
        role: "Pointer",
        subrole: effect.tag(),
        label: effect.tag(),
        value: "",
        actions: &actions,
        dialog_open: false,
        undo_available: false,
    };
    let risk = policy.adjust(&input, effect.base_risk());
    let decision = decide(&input, risk);
    (risk, decision)
}

fn assess(effect: PointerEffect) -> (Risk, Decision) {
    assess_with(effect, Policy::active(), decide_with_policy)
}

/// The service has its own journal and brake state, but it must not invent a
/// second risk table for the same wheel event.
pub fn scroll_assessment() -> (Risk, Decision) {
    assess(PointerEffect::Scroll)
}

/// The guard and its pre-action `Kind::Decide` complete before the caller reads
/// fresh reach. A refused guard therefore cannot even trigger the fresh read.
fn prepare_event(
    risk: Risk,
    decision: Decision,
    what: &str,
    payload: String,
    before: impl FnOnce(Risk, Decision, &str, String) -> Result<(), String>,
    read_reach: impl FnOnce() -> Reach,
) -> Result<Reach, String> {
    before(risk, decision, what, payload)?;
    Ok(read_reach())
}

fn record_decision(payload: String) -> Result<(), String> {
    crate::serve::journal_direct(Kind::Decide, payload)
}

/// Journals the event, whether it was posted or refused.
///
/// A refusal is an entry of its own: "nobody tried" and "it was refused" are
/// different answers to what happened on this desktop, and the record is the only
/// place that can tell them apart afterwards.
fn record(payload: String) -> Result<(), String> {
    crate::serve::journal_direct(Kind::Act, payload)
}

/// An outcome write happens after the effect and cannot make that effect
/// un-happen. Report a journal failure explicitly and never repeat the post.
fn finish_event(
    posted: bool,
    payload: String,
    record: impl FnOnce(String) -> Result<(), String>,
) -> bool {
    if let Err(e) = record(payload) {
        if posted {
            eprintln!(
                "Journal outcome not written ({e}) — the event was already posted; do not retry."
            );
        } else {
            eprintln!("Journal refusal not written ({e}).");
        }
    }
    posted
}

pub fn scroll(pid: i32, at: Option<(f64, f64)>, dx: i32, dy: i32, confirm: bool) -> bool {
    if !confirm {
        eprintln!("A scroll is not undone by pressing it again. Add --confirm to post it.");
        return false;
    }
    let effect = PointerEffect::Scroll;
    let (risk, decision) = assess(effect);
    let requested = at
        .map(|(x, y)| format!("{x:.0},{y:.0}"))
        .unwrap_or_else(|| "default".into());
    let reach = match prepare_event(
        risk,
        decision,
        effect.what(),
        format!(
            "intent pid={pid} event=scroll at={requested} dx={dx} dy={dy} risk={} decision={}",
            risk.tag(),
            decision.tag()
        ),
        crate::guard::before,
        || reach(pid),
    ) {
        Ok(reach) => reach,
        Err(refusal) => {
            eprintln!("Nothing scrolled: {refusal}");
            if let Err(e) = record_decision(format!(
                "pid={pid} event=scroll risk={} decision={} refused=guard",
                risk.tag(),
                decision.tag()
            )) {
                eprintln!("Journal refusal not written ({e}).");
            }
            return false;
        }
    };
    // The default centre belongs to the fresh window, not to a rectangle read
    // before the policy gate and journal write.
    let (x, y) = match aim(reach.window, at) {
        Ok(p) => p,
        Err(r) => {
            eprintln!("Nothing scrolled: {}.", why(r));
            return finish_event(
                false,
                format!("pid={pid} event=scroll refused={}", r.tag()),
                record,
            );
        }
    };
    match post_scroll(reach, x, y, dx, dy) {
        Ok(()) => {
            println!("Scrolled  {dx},{dy} at {x:.0},{y:.0} pt · pid {pid}");
            finish_event(
                true,
                format!("pid={pid} event=scroll at={x:.0},{y:.0} dx={dx} dy={dy} sent=true"),
                record,
            )
        }
        Err(r) => {
            eprintln!("Nothing scrolled: {}.", why(r));
            finish_event(
                false,
                format!(
                    "pid={pid} event=scroll at={x:.0},{y:.0} dx={dx} dy={dy} sent=false refused={}",
                    r.tag()
                ),
                record,
            )
        }
    }
}

pub fn drag(pid: i32, from: (f64, f64), to: (f64, f64), confirm: bool) -> bool {
    if !confirm {
        eprintln!("A drag moves things. Add --confirm to post it.");
        return false;
    }
    let effect = PointerEffect::Drag;
    let (risk, decision) = assess(effect);
    let reach = match prepare_event(
        risk,
        decision,
        effect.what(),
        format!(
            "intent pid={pid} event=drag from={:.0},{:.0} to={:.0},{:.0} risk={} decision={}",
            from.0,
            from.1,
            to.0,
            to.1,
            risk.tag(),
            decision.tag()
        ),
        crate::guard::before,
        || reach(pid),
    ) {
        Ok(reach) => reach,
        Err(refusal) => {
            eprintln!("Nothing dragged: {refusal}");
            if let Err(e) = record_decision(format!(
                "pid={pid} event=drag risk={} decision={} refused=guard",
                risk.tag(),
                decision.tag()
            )) {
                eprintln!("Journal refusal not written ({e}).");
            }
            return false;
        }
    };
    match post_drag(reach, from.0, from.1, to.0, to.1) {
        Ok(()) => {
            println!(
                "Dragged   {:.0},{:.0} → {:.0},{:.0} pt · pid {pid}",
                from.0, from.1, to.0, to.1
            );
            finish_event(
                true,
                format!(
                    "pid={pid} event=drag from={:.0},{:.0} to={:.0},{:.0} sent=true",
                    from.0, from.1, to.0, to.1
                ),
                record,
            )
        }
        Err(r) => {
            eprintln!("Nothing dragged: {}.", why(r));
            finish_event(
                false,
                format!(
                    "pid={pid} event=drag from={:.0},{:.0} to={:.0},{:.0} sent=false refused={}",
                    from.0,
                    from.1,
                    to.0,
                    to.1,
                    r.tag()
                ),
                record,
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{PointerEffect, aim, assess_with, finish_event, point, prepare_event, why};
    use rustdive_core::{Decision, Policy, Rect, Risk, decide_with};
    use rustdive_mac::input::{Reach, Refused};

    fn window() -> Rect {
        Rect::new(100.0, 200.0, 400.0, 300.0)
    }

    fn test_reach(pid: i32) -> Reach {
        Reach {
            pid,
            frontmost: Some(pid),
            braked: false,
            window: Some(window()),
            window_id: Some(7),
        }
    }

    #[test]
    fn a_point_is_two_numbers_in_points() {
        assert_eq!(point("120,240"), Some((120.0, 240.0)));
        assert_eq!(point(" 1.5 , -2.5 "), Some((1.5, -2.5)));
    }

    /// One number is not a point, and an infinity is not a place.
    #[test]
    fn a_point_needs_two_finite_numbers() {
        assert_eq!(point("120"), None);
        assert_eq!(point("120,"), None);
        assert_eq!(point("x,240"), None);
        assert_eq!(point("inf,240"), None);
        assert_eq!(point("NaN,240"), None);
    }

    #[test]
    fn the_middle_of_the_window_is_the_default_aim() {
        assert_eq!(aim(Some(window()), None), Ok((300.0, 350.0)));
    }

    #[test]
    fn a_point_that_was_asked_for_is_used_as_it_is() {
        assert_eq!(
            aim(Some(window()), Some((110.0, 210.0))),
            Ok((110.0, 210.0))
        );
    }

    /// Without a window there is nowhere to aim, and the refused reason has to be
    /// the one a caller can act on.
    #[test]
    fn no_window_is_no_aim() {
        assert_eq!(aim(None, Some((10.0, 10.0))), Err(Refused::NoWindow));
        assert_eq!(aim(None, None), Err(Refused::NoWindow));
    }

    #[test]
    fn pointer_risks_are_policy_adjusted_without_ax_classification() {
        let policy = Policy::default();
        let (scroll_risk, scroll_decision) =
            assess_with(PointerEffect::Scroll, &policy, |input, risk| {
                decide_with(&policy, input, risk)
            });
        assert_eq!(scroll_risk, Risk::Reversible);
        assert_eq!(scroll_decision, Decision::Allow);

        let (drag_risk, drag_decision) =
            assess_with(PointerEffect::Drag, &policy, |input, risk| {
                decide_with(&policy, input, risk)
            });
        assert_eq!(drag_risk, Risk::Unknown);
        assert_eq!(drag_decision, Decision::Ask);

        let denied =
            Policy::from_json(r#"{"deny":[{"role":"Pointer","label":"scroll"}]}"#).expect("policy");
        let (risk, decision) = assess_with(PointerEffect::Scroll, &denied, |input, risk| {
            decide_with(&denied, input, risk)
        });
        assert_eq!(risk, Risk::Irreversible);
        assert_eq!(decision, Decision::Forbidden);
    }

    #[test]
    fn guard_precedes_fresh_reach_and_a_refusal_skips_the_read() {
        let events = std::cell::RefCell::new(Vec::new());
        let fresh = prepare_event(
            Risk::Reversible,
            Decision::Allow,
            "scrolled",
            "intent event=scroll".into(),
            |_, _, what, payload| {
                events.borrow_mut().push(format!("guard:{what}:{payload}"));
                Ok(())
            },
            || {
                events.borrow_mut().push("reach".into());
                test_reach(42)
            },
        );
        assert_eq!(fresh.expect("fresh reach").pid, 42);
        assert_eq!(
            events.into_inner(),
            vec!["guard:scrolled:intent event=scroll", "reach"]
        );

        let read = std::cell::Cell::new(false);
        let refused = prepare_event(
            Risk::Unknown,
            Decision::Forbidden,
            "dragged",
            "intent event=drag".into(),
            |_, _, _, _| Err("policy denied".into()),
            || {
                read.set(true);
                test_reach(42)
            },
        );
        assert_eq!(refused.expect_err("refused"), "policy denied");
        assert!(!read.get(), "a refused guard must not read fresh reach");
    }

    #[test]
    fn default_aim_uses_the_fresh_window_and_outcome_failure_does_not_repost() {
        let fresh = prepare_event(
            Risk::Reversible,
            Decision::Allow,
            "scrolled",
            "intent at=default".into(),
            |_, _, _, _| Ok(()),
            || Reach {
                window: Some(Rect::new(1000.0, 2000.0, 200.0, 100.0)),
                ..test_reach(42)
            },
        )
        .expect("fresh reach");
        assert_eq!(aim(fresh.window, None), Ok((1100.0, 2050.0)));

        let writes = std::cell::Cell::new(0);
        let posted = finish_event(true, "act sent=true".into(), |_| {
            writes.set(writes.get() + 1);
            Err("journal full".into())
        });
        assert!(posted, "the already-posted event stays honest");
        assert_eq!(writes.get(), 1, "an outcome failure must not repost");
    }

    /// Every refusal has words, and they are not the same words: two identical
    /// sentences would make the journal unable to say why.
    #[test]
    fn every_refusal_has_its_own_sentence() {
        let all = [
            Refused::Braked,
            Refused::NotFrontmost,
            Refused::NoWindow,
            Refused::NotFinite,
            Refused::TooLarge,
            Refused::OutsideWindow,
            Refused::WindowChanged,
            Refused::FocusChanged,
            Refused::FocusUnknown,
            Refused::NotPosted,
            Refused::SentUnverified,
            Refused::Unsupported,
        ];
        let mut said: Vec<&str> = all.iter().map(|r| why(*r)).collect();
        let before = said.len();
        said.sort_unstable();
        said.dedup();
        assert_eq!(said.len(), before, "two refusals share a sentence");
        assert!(all.iter().all(|r| !why(*r).is_empty()));
    }
}
