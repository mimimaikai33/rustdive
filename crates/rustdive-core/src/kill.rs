//! Emergency brake and input arbitration.
//!
//! Two questions that have nothing to do with each other and are therefore
//! answered separately:
//!
//! 1. "Should everything stop?" — `KillSwitch`: twice Escape within a window.
//!    The reason is remembered and not overwritten: whoever triggered the stop
//!    remains the answer, even if three more Escapes arrive afterwards.
//! 2. "Has the human just done something themselves?" — `InputArbiter`: an
//!    event without our marker is human, one with our marker is our own.
//!
//! Both take time as a parameter and read no clock. Not out of thrift: an
//! emergency brake that hangs on `SystemTime` cannot be tested reproducibly
//! across a clock change or an NTP jump, and in doubt it is blind exactly when
//! it is needed. The caller passes monotonic seconds. A step backwards in time
//! is treated as such and does not trigger — "distance not measurable" must not
//! be called "within the window".
//!
//! No `serde`: what stands here is not a record but the state between two key
//! presses. Whoever writes it into the journal writes `tag()`.

/// The marker on every synthetic input event of the agent.
///
/// Why a value of its own and not 0:
///
/// The field that carries the value (`kCGEventSourceUserData`) exists on every
/// event — including those whose source never set it. There it reads 0. The
/// zero therefore does not mean "unmarked" but "unknown", and it is the most
/// common value in the system: keyboards, drivers and foreign programs all
/// leave it behind. If our marker were 0, we could not tell our own event from
/// one that cannot be attributed — and exactly that distinction is the whole
/// function.
///
/// A value of its own allows the positive test ("that is us") instead of the
/// negative one ("that is not us"), and it can be checked at a glance in an
/// event log.
///
/// Limit, named openly: the value stands in the source and is therefore public.
/// Whoever forges events as the same user can set it. That is why
/// [`InputArbiter::with_tag`] accepts a different value per session; this
/// constant is the default, not the truth.
///
/// The value fits in both sign widths (`0x05C7D1FE < 2^31`), so the cast to
/// `i64` for CoreGraphics stays lossless.
pub const EVENT_TAG: u64 = 0x05C7_D1FE;

/// Default window for two Escapes, in seconds.
pub const ESCAPE_WINDOW: f64 = 1.0;

/// Why the agent was stopped.
///
/// An enum and not a `String`: the reason is compared, stored in the journal and
/// checked in tests. Two call sites that spell the same reason differently are
/// an error that a `String` does not report.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StopReason {
    /// Twice Escape within the window.
    EscapeTwice,
    /// The human intervened themselves.
    HumanInput,
    /// Explicitly requested from outside.
    Explicit,
}

impl StopReason {
    pub const fn tag(self) -> &'static str {
        match self {
            StopReason::EscapeTwice => "escape-twice",
            StopReason::HumanInput => "human-input",
            StopReason::Explicit => "explicit",
        }
    }

    pub fn from_tag(s: &str) -> Option<StopReason> {
        match s {
            "escape-twice" => Some(StopReason::EscapeTwice),
            "human-input" => Some(StopReason::HumanInput),
            "explicit" => Some(StopReason::Explicit),
            _ => None,
        }
    }
}

/// The emergency brake.
///
/// Latch: once triggered it stays on until a human releases it. No timeout, no
/// automatic re-arming — a brake that releases itself is none.
#[derive(Debug, Clone)]
pub struct KillSwitch {
    window: f64,
    last_escape: Option<f64>,
    reason: Option<StopReason>,
    stopped_at: Option<f64>,
}

impl KillSwitch {
    /// Default: a window of one second.
    pub fn new() -> Self {
        Self::with_window(ESCAPE_WINDOW)
    }

    /// A different window. Negative and non-finite values are caught.
    ///
    /// A negative window would not be a narrower window but a switched-off one:
    /// `dt <= window` would never hold, the brake would never trigger, and
    /// nobody would see an error. That is why it is pulled to 0; a non-finite
    /// value falls back to the default.
    pub fn with_window(window: f64) -> Self {
        let window = if window.is_finite() {
            window.max(0.0)
        } else {
            ESCAPE_WINDOW
        };
        KillSwitch {
            window,
            last_escape: None,
            reason: None,
            stopped_at: None,
        }
    }

    pub fn window(&self) -> f64 {
        self.window
    }

    pub fn is_stopped(&self) -> bool {
        self.reason.is_some()
    }

    /// The reason for the stop. The first one wins and is not overwritten.
    pub fn reason(&self) -> Option<StopReason> {
        self.reason
    }

    /// When the stop was triggered, in the caller's time.
    ///
    /// Without this point a stop cannot later be attributed to the step it
    /// interrupted.
    pub fn stopped_at(&self) -> Option<f64> {
        self.stopped_at
    }

    /// One Escape. Returns `true` if the agent is stopped afterwards.
    ///
    /// The window includes the edge: exactly one second apart still counts. A
    /// step backwards in time does not count and moves the reference point.
    pub fn on_escape(&mut self, t: f64) -> bool {
        if self.is_stopped() {
            return true;
        }

        let Some(last) = self.last_escape else {
            self.last_escape = Some(t);
            return false;
        };

        let dt = t - last;
        if dt < 0.0 {
            // No monotonic clock. The distance is not measurable, so nothing
            // triggers; the new point becomes the reference.
            self.last_escape = Some(t);
            return false;
        }

        if dt <= self.window {
            self.last_escape = Some(t);
            self.stop(StopReason::EscapeTwice, t);
            return true;
        }

        self.last_escape = Some(t);
        false
    }

    /// Stops, unless already stopped.
    ///
    /// The first reason stays. A later stop from a different cause changes
    /// neither the reason nor the time — otherwise "the human aborted" would
    /// turn into "Escape twice" as soon as somebody touches the key afterwards.
    pub fn stop(&mut self, reason: StopReason, t: f64) {
        if self.reason.is_some() {
            return;
        }
        self.reason = Some(reason);
        self.stopped_at = Some(t);
    }

    /// Releases the brake. Returns `true` if it had been engaged.
    ///
    /// The name is the assurance: only the place that handles a human gesture
    /// may call it. A `reset()` without this byname would have invited every
    /// call site to pass as a human.
    ///
    /// A half-remembered Escape is invalidated too. Without that, a single
    /// Escape after the reset would pair with the old one before the stop, and
    /// two key presses at any distance would have engaged the brake again.
    pub fn reset_by_human(&mut self) -> bool {
        let was_stopped = self.reason.is_some();
        self.reason = None;
        self.stopped_at = None;
        self.last_escape = None;
        was_stopped
    }
}

impl Default for KillSwitch {
    /// By hand and not derived.
    ///
    /// Derived would be `window = 0.0`: an emergency brake whose window is zero
    /// never triggers in operation and, in a test, only at the same instant.
    /// The error does not show up in any compilation.
    fn default() -> Self {
        KillSwitch::new()
    }
}

/// Where an input event comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Origin {
    /// Set by us, with [`EVENT_TAG`] or the marker of this session.
    Agent,
    /// Everything else, including events whose origin we do not know. Unknown
    /// counts as human.
    Human,
}

impl Origin {
    pub const fn tag(self) -> &'static str {
        match self {
            Origin::Agent => "agent",
            Origin::Human => "human",
        }
    }
}

/// Separates agent input from human input.
///
/// The rule is a direction, not a list: only what carries our marker is ours.
/// Everything else is a human — including an event from a foreign automation,
/// including an event without a marker. The reverse rule ("marked is suspect")
/// would lock the human out and let the agent through.
///
/// The second job is the one that counts in operation: not "was that a human a
/// moment ago" but "has the human acted since I last looked". The question is
/// asked when sending, not when receiving — between the two lies the time in
/// which a step is computed to completion.
#[derive(Debug, Clone)]
pub struct InputArbiter {
    tag: u64,
    human_events: u64,
    last_human: Option<f64>,
    pending: Option<f64>,
}

impl InputArbiter {
    pub fn new() -> Self {
        Self::with_tag(EVENT_TAG)
    }

    /// A marker of our own for this session.
    ///
    /// The constant is public; whoever knows it can set it. A value that changes
    /// per session makes imitation more expensive without changing the
    /// interface.
    pub fn with_tag(tag: u64) -> Self {
        InputArbiter {
            tag,
            human_events: 0,
            last_human: None,
            pending: None,
        }
    }

    pub fn tag(&self) -> u64 {
        self.tag
    }

    /// Only the classification, without memory.
    pub fn classify(&self, tag: u64) -> Origin {
        if tag == self.tag {
            Origin::Agent
        } else {
            Origin::Human
        }
    }

    /// Classifies an event and, if it is human, remembers it.
    ///
    /// Every human event is remembered, even while the agent is doing nothing.
    /// Whoever records only during an action loses exactly the move that happens
    /// between two steps — and that is the most common one.
    pub fn observe(&mut self, tag: u64, t: f64) -> Origin {
        let origin = self.classify(tag);
        if origin == Origin::Human {
            self.human_events += 1;
            self.last_human = Some(t);
            self.pending = Some(t);
        }
        origin
    }

    /// When the human last did something themselves.
    pub fn last_human(&self) -> Option<f64> {
        self.last_human
    }

    /// How many human events have been seen since the last `clear`.
    pub fn human_events(&self) -> u64 {
        self.human_events
    }

    /// Has the human done something themselves since `t`?
    ///
    /// The edge belongs to it (`>=`): if a human event falls on the same instant
    /// as the step start, it counts as before. The direction of the error is
    /// intended — better to stop once too often.
    pub fn human_since(&self, t: f64) -> bool {
        match self.last_human {
            Some(h) => h >= t,
            None => false,
        }
    }

    /// The one-shot query for the sending site: was there human input since the
    /// last call, and when was it?
    ///
    /// One-shot, because a remembered state that anybody may read any number of
    /// times either blocks forever or triggers several times. Both are wrong,
    /// and neither shows up in a test if you only ask once.
    pub fn take_preemption(&mut self) -> Option<f64> {
        self.pending.take()
    }

    /// Forgets all remembered events. Only sensible after a stop.
    pub fn clear(&mut self) {
        self.human_events = 0;
        self.last_human = None;
        self.pending = None;
    }
}

impl Default for InputArbiter {
    fn default() -> Self {
        InputArbiter::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // ---------------------------------------------------------- KillSwitch

    #[test]
    fn two_escapes_in_one_window_stop() {
        let mut k = KillSwitch::new();
        assert!(!k.on_escape(0.0));
        assert!(k.on_escape(0.5));
        assert!(k.is_stopped());
        assert_eq!(k.reason(), Some(StopReason::EscapeTwice));
        assert_eq!(k.stopped_at(), Some(0.5));
    }

    #[test]
    fn two_escapes_in_two_seconds_do_not_stop() {
        let mut k = KillSwitch::new();
        assert!(!k.on_escape(0.0));
        assert!(!k.on_escape(2.0));
        assert!(!k.is_stopped());
        assert_eq!(k.reason(), None);
    }

    #[test]
    fn an_escape_exactly_on_the_window_edge_stops() {
        let mut k = KillSwitch::new();
        assert!(!k.on_escape(0.0));
        assert!(k.on_escape(ESCAPE_WINDOW), "the edge belongs to it");
    }

    #[test]
    fn a_third_escape_after_the_stop_does_not_change_the_reason() {
        let mut k = KillSwitch::new();
        k.stop(StopReason::HumanInput, 1.0);
        assert!(k.on_escape(1.5));
        assert!(k.on_escape(1.6));
        assert_eq!(k.reason(), Some(StopReason::HumanInput));
        assert_eq!(k.stopped_at(), Some(1.0), "the first stop stays the stop");
    }

    #[test]
    fn time_running_backwards_does_not_trigger() {
        let mut k = KillSwitch::new();
        assert!(!k.on_escape(10.0));
        assert!(!k.on_escape(9.0), "a step back is not a distance");
        assert!(!k.is_stopped());

        // The step back moves the reference point: 9.0 now counts as the first
        // press. Three seconds later is a first press again.
        assert!(!k.on_escape(12.0), "too far from the new reference point");
        assert!(!k.is_stopped());
    }

    #[test]
    fn the_default_has_a_window() {
        // A derived default would be window = 0.0 — a brake that never triggers.
        assert_eq!(KillSwitch::default().window(), ESCAPE_WINDOW);
        assert!(!KillSwitch::default().is_stopped());
    }

    #[test]
    fn a_broken_window_does_not_switch_the_brake_off() {
        assert_eq!(KillSwitch::with_window(-1.0).window(), 0.0);
        assert_eq!(KillSwitch::with_window(f64::NAN).window(), ESCAPE_WINDOW);
        assert_eq!(
            KillSwitch::with_window(f64::INFINITY).window(),
            ESCAPE_WINDOW
        );

        // A window of zero means: only two Escapes in the same instant.
        let mut k = KillSwitch::with_window(0.0);
        assert!(!k.on_escape(4.0));
        assert!(k.on_escape(4.0));
    }

    #[test]
    fn reset_releases_the_brake_and_invalidates_the_old_escape() {
        let mut k = KillSwitch::new();
        assert!(!k.on_escape(0.0));
        assert!(k.on_escape(0.5));
        assert!(k.reset_by_human());
        assert!(!k.is_stopped());
        assert_eq!(k.stopped_at(), None);
        assert!(!k.reset_by_human(), "nothing to release means false");

        // A single Escape after the reset does not pair with the old one before
        // the stop.
        assert!(!k.on_escape(0.9));
        assert!(!k.is_stopped());
    }

    #[test]
    fn reasons_have_stable_tags() {
        assert_eq!(StopReason::EscapeTwice.tag(), "escape-twice");
        assert_eq!(StopReason::HumanInput.tag(), "human-input");
        assert_eq!(StopReason::Explicit.tag(), "explicit");
        assert_eq!(
            StopReason::from_tag("human-input"),
            Some(StopReason::HumanInput)
        );
        assert_eq!(StopReason::from_tag("doesnotexist"), None);
    }

    // -------------------------------------------------------- InputArbiter

    #[test]
    fn a_human_event_without_a_marker_interrupts() {
        let mut a = InputArbiter::new();
        assert_eq!(a.observe(0, 1.0), Origin::Human);
        assert_eq!(a.last_human(), Some(1.0));
        assert!(a.human_since(0.5));
        assert_eq!(a.take_preemption(), Some(1.0));
    }

    #[test]
    fn our_own_event_with_a_marker_does_not_interrupt() {
        let mut a = InputArbiter::new();
        assert_eq!(a.observe(EVENT_TAG, 1.0), Origin::Agent);
        assert_eq!(a.last_human(), None);
        assert!(!a.human_since(0.0));
        assert_eq!(a.take_preemption(), None);
        assert_eq!(a.human_events(), 0);
    }

    #[test]
    fn a_foreign_marker_counts_as_human() {
        // Not our marker is not "unknown" but "somebody else" — and that is a
        // human until the opposite is proven.
        let mut a = InputArbiter::new();
        assert_eq!(a.observe(0xDEAD_BEEF, 1.0), Origin::Human);
        assert_eq!(a.observe(EVENT_TAG + 1, 2.0), Origin::Human);
        assert_eq!(a.human_events(), 2);
    }

    #[test]
    fn the_marker_can_be_changed_per_session() {
        let mut a = InputArbiter::with_tag(0xABCD_1234);
        assert_eq!(a.observe(0xABCD_1234, 1.0), Origin::Agent);
        assert_eq!(
            a.observe(EVENT_TAG, 2.0),
            Origin::Human,
            "the default is then a foreign marker"
        );
    }

    #[test]
    fn preemption_is_reported_exactly_once() {
        let mut a = InputArbiter::new();
        a.observe(0, 1.0);
        assert_eq!(a.take_preemption(), Some(1.0));
        assert_eq!(a.take_preemption(), None, "not a second time");
        assert_eq!(a.human_events(), 1, "the event stays counted");
    }

    #[test]
    fn an_event_on_the_step_boundary_counts_as_before() {
        let mut a = InputArbiter::new();
        a.observe(0, 5.0);
        assert!(a.human_since(5.0), ">= is intended: better stop too often");
        assert!(!a.human_since(5.1));
    }

    #[test]
    fn a_human_event_counts_even_without_agent_work() {
        // Whoever records only during an action loses the move between two
        // steps. The arbiter does not distinguish by whether something is
        // running right now.
        let mut a = InputArbiter::new();
        assert_eq!(a.observe(0, 3.0), Origin::Human);
        assert_eq!(a.human_events(), 1);
        assert_eq!(a.observe(EVENT_TAG, 4.0), Origin::Agent);
        assert_eq!(a.human_events(), 1);
    }

    #[test]
    fn clear_forgets_everything() {
        let mut a = InputArbiter::new();
        a.observe(0, 1.0);
        a.clear();
        assert_eq!(a.last_human(), None);
        assert_eq!(a.human_events(), 0);
        assert_eq!(a.take_preemption(), None);
    }

    #[test]
    fn the_marker_is_not_zero_and_fits_in_i64() {
        // 0 is the value of every event whose source never set the field. If our
        // marker were 0, it could not be checked.
        assert_ne!(EVENT_TAG, 0);
        assert_eq!(EVENT_TAG, 0x05C7D1FE);
        assert!(
            EVENT_TAG <= i64::MAX as u64,
            "the cast to i64 stays lossless"
        );
    }
}
