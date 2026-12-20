//! Shared pre-action guard for the direct CLI paths (`press`, `run`, `mail`).
//!
//! The policy refusal, the brake and the journal intent used to be copied at
//! each call site and drifted: the retry in `run` pressed a second time without
//! asking again, and `mail send` journalled after the message had already left.
//! One place, so a new action path cannot forget a step.

use rustdive_core::{Decision, Risk};

/// Does a spoken or typed confirmation get past the gate?
///
/// Every table decision passes (`Unknown`, `Preview`, `Ask`, `Allow`,
/// `AllowWithUndo`): the person already answered. Only a policy refusal stops
/// it, and that is `Forbidden` — a deny rule or a policy file that could not
/// be compiled (fail closed).
pub fn gate(risk: Risk, decision: Decision, what: &str) -> Result<(), String> {
    if decision != Decision::Forbidden {
        return Ok(());
    }
    Err(format!(
        "Gate: the policy forbids this ({}) — nothing {what}.",
        risk.tag()
    ))
}

/// Refuses a side effect while the brake is set: the marker on disk, or a
/// one-shot interrupt nobody has consumed yet.
pub fn brake_clear(what: &str) -> Result<(), String> {
    if crate::serve::brake_is_set() {
        return Err(format!(
            "Stopped — nothing {what}. Clear it with `rustdive stop --clear`."
        ));
    }
    Ok(())
}

/// Journals the intent before a side effect. A journal that cannot be written
/// is a refusal: an action that leaves no trace must not run.
pub fn journal_intent(payload: String, what: &str) -> Result<(), String> {
    crate::serve::journal_direct(rustdive_core::journal::Kind::Decide, payload)
        .map_err(|e| format!("Journal not writable ({e}) — nothing {what}."))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GuardErrorKind {
    Gate,
    Brake,
    Journal,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GuardError {
    pub kind: GuardErrorKind,
    pub message: String,
}

impl GuardError {
    fn new(kind: GuardErrorKind, message: String) -> GuardError {
        GuardError { kind, message }
    }
}

/// The injectable core of [`before`]: gate, brake, journal the intent, then the
/// brake once more. The error kind lets a caller preserve a stopped exit code or
/// distinguish an unwritable journal without parsing English messages.
pub fn before_with(
    risk: Risk,
    decision: Decision,
    what: &str,
    payload: String,
    brake: impl Fn(&str) -> Result<(), String>,
    journal: impl FnOnce(String, &str) -> Result<(), String>,
) -> Result<(), GuardError> {
    gate(risk, decision, what).map_err(|e| GuardError::new(GuardErrorKind::Gate, e))?;
    brake(what).map_err(|e| GuardError::new(GuardErrorKind::Brake, e))?;
    journal(payload, what).map_err(|e| GuardError::new(GuardErrorKind::Journal, e))?;
    brake(what).map_err(|e| GuardError::new(GuardErrorKind::Brake, e))
}

/// The checks immediately around a side effect, in order: gate, brake, journal
/// the intent, then the brake once more — a stop that arrived while the journal
/// was being written still counts.
pub fn before(risk: Risk, decision: Decision, what: &str, payload: String) -> Result<(), String> {
    before_with(risk, decision, what, payload, brake_clear, journal_intent).map_err(|e| e.message)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_policy_refusal_stops_a_typed_confirmation() {
        assert!(gate(Risk::Unknown, Decision::Ask, "pressed").is_ok());
        assert!(gate(Risk::Irreversible, Decision::Preview, "pressed").is_ok());
        assert!(gate(Risk::Reversible, Decision::Allow, "pressed").is_ok());
        assert!(gate(Risk::Compensable, Decision::AllowWithUndo, "pressed").is_ok());

        let refusal = gate(Risk::Reversible, Decision::Forbidden, "pressed").expect_err("refused");
        assert!(refusal.contains("policy"), "{refusal}");
        assert!(refusal.contains("nothing pressed"), "{refusal}");

        let refusal = gate(Risk::Unknown, Decision::Forbidden, "sent").expect_err("refused");
        assert!(refusal.contains("nothing sent"), "{refusal}");
    }

    #[test]
    fn before_with_orders_brake_intent_and_second_brake() {
        let events = std::cell::RefCell::new(Vec::new());
        before_with(
            Risk::Reversible,
            Decision::Allow,
            "scrolled",
            "intent".into(),
            |_| {
                events.borrow_mut().push("brake");
                Ok(())
            },
            |_, _| {
                events.borrow_mut().push("decide");
                Ok(())
            },
        )
        .expect("guard passes");
        assert_eq!(events.into_inner(), vec!["brake", "decide", "brake"]);
    }

    #[test]
    fn before_with_preserves_the_refusal_kind() {
        let called = std::cell::Cell::new(false);
        let err = before_with(
            Risk::Unknown,
            Decision::Forbidden,
            "sent",
            "intent".into(),
            |_| {
                called.set(true);
                Ok(())
            },
            |_, _| {
                called.set(true);
                Ok(())
            },
        )
        .expect_err("policy refuses");
        assert_eq!(err.kind, GuardErrorKind::Gate);
        assert!(
            !called.get(),
            "a gate refusal has no brake or journal side effect"
        );

        let err = before_with(
            Risk::Unknown,
            Decision::Ask,
            "sent",
            "intent".into(),
            |_| Err("stopped".into()),
            |_, _| Ok(()),
        )
        .expect_err("brake refuses");
        assert_eq!(err.kind, GuardErrorKind::Brake);

        let err = before_with(
            Risk::Unknown,
            Decision::Ask,
            "sent",
            "intent".into(),
            |_| Ok(()),
            |_, _| Err("journal failed".into()),
        )
        .expect_err("journal refuses");
        assert_eq!(err.kind, GuardErrorKind::Journal);
    }
}
