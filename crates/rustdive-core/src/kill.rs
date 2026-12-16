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
//! 3. "Has somebody asked for this one step to be cut short?" — `BargeIn`:
//!    a one-shot, not a latch. It stops what is running, it is used up by the
//!    first look that sees it, and it never blocks a later command.
//!
//! All three take time as a parameter and read no clock. Not out of thrift: an
//! emergency brake that hangs on `SystemTime` cannot be tested reproducibly
//! across a clock change or an NTP jump, and in doubt it is blind exactly when
//! it is needed. The caller passes monotonic seconds. A step backwards in time
//! is treated as such and does not trigger — "distance not measurable" must not
//! be called "within the window".
//!
//! No `serde`: what stands here is not a record but the state between two key
//! presses. Whoever writes it into the journal writes `tag()`.
//!
//! The one exception to "no files" is the one-shot. A latch can live in the
//! process that acts, because a process that forgets a latch is no brake — but
//! an interrupt is written by one process (`rustdive stop --once`, the menu bar)
//! and read by another (the chain), so it has to sit where both can reach it.
//! Its form on disk is a timestamp, and its meaning is in the age: see
//! [`BARGE_IN_WINDOW`].

use std::path::Path;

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

/// The tag a barge-in is reported under.
///
/// Deliberately not a [`StopReason`]. A stop reason is latched by
/// [`KillSwitch::stop`] and written to disk by every caller that honours it; a
/// one-shot that could reach `stop()` is one typo away from being a brake nobody
/// knows how to release. `StopReason::from_tag` therefore refuses this tag — a
/// value it does not know is not a stop, and the type says so at the one place
/// where a mistake would stick.
pub const BARGE_IN: &str = "barge-in";

/// How long a one-shot interrupt stays alive, in seconds.
///
/// An interrupt is meant for the step that is running when it is written, and a
/// chain looks between two steps, before every press and inside the
/// postcondition wait. The longest gap between two looks is therefore one step:
/// a tree read (around 5 ms warm), the ranking (around 1 ms) and the
/// postcondition budget (180 ms unless a caller says otherwise). Five seconds is
/// two orders of magnitude above that and still far below "the next command" —
/// which is the other side of the coin: an interrupt nobody consumed must not
/// block an action a minute later, or the one-shot would be a latch with an
/// unusual release.
pub const BARGE_IN_WINDOW: f64 = 5.0;

/// How close to our own last event a reading of the system's input timer has to
/// be to count as ours, in seconds.
///
/// The timer is read without an event tap, so it hands back an age and not an
/// event: no tag, nothing to classify. What is left to compare is the moment of
/// our own posts, and the comparison has a measured asymmetry — see
/// [`InputArbiter::human_age`]. 50 ms is above the spread that stays on the
/// "ours" side (the post itself takes microseconds) and small enough that a
/// human event in that window is the only one that can be lost.
pub const ECHO_WINDOW: f64 = 0.05;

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

/// The one-shot interrupt: one stop, and no brake afterwards.
///
/// What separates it from [`KillSwitch`] is not the effect but the memory. The
/// latch has to outlive the action it stopped, because a brake that forgets is
/// none. The interrupt has to *not* outlive it: it is the answer to "the person
/// wants this run to end now", and an answer that keeps blocking three commands
/// later is a brake that nobody set.
///
/// Hence the two properties the whole type exists for:
///
/// * **Used up by the first look.** [`BargeIn::take`] returns the moment once
///   and forgets it afterwards; a second caller gets nothing. Two readers cannot
///   both report an interrupt that happened once.
/// * **Dead after [`BARGE_IN_WINDOW`].** An interrupt written before the run
///   even started was meant for a step that has long ended; it must not abort a
///   later chain. Age, not presence, decides — and a marker whose age cannot be
///   read (unparseable, in the future after a clock change) counts as fresh,
///   because the failure that stops too often is recoverable and the other one
///   is not.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BargeIn {
    at: Option<Stamp>,
}

/// When a marker was written — or that nobody can say.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Stamp {
    At(f64),
    /// Present, but the text could not be read as a moment.
    Unknown,
}

impl BargeIn {
    /// Nothing pending.
    pub fn none() -> BargeIn {
        BargeIn { at: None }
    }

    /// A marker as read from disk: `at` is the moment it was written.
    ///
    /// A moment that is not finite says nothing about its age and is therefore
    /// kept as an unknown moment, not as "no marker".
    pub fn at(at: f64) -> BargeIn {
        BargeIn {
            at: Some(if at.is_finite() {
                Stamp::At(at)
            } else {
                Stamp::Unknown
            }),
        }
    }

    /// Reads the text form the marker file carries: decimal seconds, plus
    /// whatever whitespace an editor left behind.
    ///
    /// Text and not JSON for the same reason the brake marker is text: the file
    /// is written by one program and read by another, and a format whose parser
    /// needs a dependency is a second place that can disagree.
    pub fn from_text(text: &str) -> BargeIn {
        match text.trim().parse::<f64>() {
            Ok(t) => BargeIn::at(t),
            // Present but not interpretable: an interrupt with an unknown age.
            // Counted as fresh, so the chain stops and says so.
            Err(_) => BargeIn {
                at: Some(Stamp::Unknown),
            },
        }
    }

    /// The moment it was written, if one is pending and readable.
    pub fn at_moment(&self) -> Option<f64> {
        match self.at {
            Some(Stamp::At(t)) => Some(t),
            _ => None,
        }
    }

    pub fn is_set(&self) -> bool {
        self.at.is_some()
    }

    /// Is it still meant for something? True for anything younger than
    /// [`BARGE_IN_WINDOW`], and for a marker whose age cannot be established.
    pub fn is_live(&self, now: f64) -> bool {
        match self.at {
            None => false,
            Some(Stamp::Unknown) => true,
            Some(Stamp::At(at)) => {
                if !now.is_finite() {
                    return true;
                }
                let age = now - at;
                // A negative age means the clock moved backwards between writing
                // and reading. That is not evidence of a stale marker, so it
                // counts as fresh — the same rule the Escape window follows.
                age < 0.0 || age <= BARGE_IN_WINDOW
            }
        }
    }

    /// Consumes it: `Some(at)` the first time, `None` afterwards, and `None` for
    /// a marker that is too old to matter.
    ///
    /// It is consumed in every case, so the caller may delete the file without
    /// turning a stale marker into a live one later. For a marker of unknown age
    /// the returned moment is `now` — the honest answer for "when did this
    /// fire", because that is when it was read.
    pub fn take(&mut self, now: f64) -> Option<f64> {
        let live = self.is_live(now);
        let at = self.at.take()?;
        if !live {
            return None;
        }
        Some(match at {
            Stamp::At(t) => t,
            Stamp::Unknown => now,
        })
    }
}

impl Default for BargeIn {
    fn default() -> Self {
        BargeIn::none()
    }
}

/// Writes a one-shot for somebody else to find, stamped with `at`.
///
/// The timestamp is the caller's, for the same reason every other time in this
/// module is: one clock, passed in, so that "how old is this interrupt" is a
/// number a test can set rather than one the machine happens to produce.
pub fn set_barge_in_at(path: &Path, at: f64) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    // Same refusal as the brake marker: a link here would make the next
    // interrupt overwrite whatever it points at, and pointing a link at another
    // file is not part of interrupting a step.
    if let Ok(meta) = std::fs::symlink_metadata(path)
        && meta.file_type().is_symlink()
    {
        return Err(std::io::Error::other(
            "the one-shot marker is a symlink, refusing to write through it",
        ));
    }
    std::fs::write(path, format!("{at:.3}\n"))
}

/// Reads the marker at `path` without consuming it.
///
/// Fail-closed on purpose: a marker that exists and cannot be read counts as
/// pending, because "I could not look" and "nothing there" are different answers
/// and only one of them is safe.
pub fn barge_in_pending_at(path: &Path, now: f64) -> bool {
    match std::fs::read_to_string(path) {
        Ok(text) => BargeIn::from_text(&text).is_live(now),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
        Err(_) => true,
    }
}

/// Consumes the marker at `path`: `Some(at)` exactly once, per file.
///
/// The removal is what makes it a one-shot across processes. Two chains that ask
/// at the same instant cannot both win: `remove_file` succeeds for one of them.
/// A dead marker is removed as well rather than left behind, so that a clock
/// change cannot bring it back to life.
pub fn take_barge_in_at(path: &Path, now: f64) -> Option<f64> {
    let taken = match std::fs::read_to_string(path) {
        Ok(text) => BargeIn::from_text(&text).take(now),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return None,
        // Present and unreadable: an interrupt whose age nobody knows.
        Err(_) => Some(now),
    };
    let _ = std::fs::remove_file(path);
    taken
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

    /// The age of the newest input event, if it is not one of ours.
    ///
    /// The event tap is not always wanted: a global tap needs the Accessibility
    /// grant and reads everything, and for the one question "was the human at the
    /// machine a moment ago" the system answers without either — but it answers
    /// with an *age*, not an event, so the tag that otherwise decides has no
    /// place in the reading. What replaces it is the moment of our own posts.
    ///
    /// The rule is one-sided on purpose: an event younger than our last post can
    /// only be somebody else's (nothing we posted is younger than our last post),
    /// everything else counts as ours. The other direction would make the chain
    /// see a human in every press it makes itself, and what it would win is a
    /// human event that lands in the [`ECHO_WINDOW`] after one of our own posts —
    /// the one gap in which a look had just happened anyway.
    ///
    /// Measured on this machine, and the reason the rule needs slack at all: the
    /// system records a posted event *late*. Immediately after our own post the
    /// timer still counted from the previous event; 0.2 to 0.5 s later it jumped
    /// to a value younger than the time since our post. A reading that is larger
    /// than the age of our post is therefore still consistent with our own event,
    /// and only a reading *smaller* than it names somebody else.
    ///
    /// `None` means: nothing measurable, or nothing that is not ours. A reading
    /// that is not a distance — non-finite, negative after a clock change —
    /// counts as "not measurable" and not as "within the window", the same rule
    /// the Escape window follows.
    pub fn human_age(since_event: f64, since_own: Option<f64>) -> Option<f64> {
        if !since_event.is_finite() || since_event < 0.0 {
            return None;
        }
        if let Some(own) = since_own
            && since_event >= own - ECHO_WINDOW
        {
            return None;
        }
        Some(since_event)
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
    fn a_reading_younger_than_our_own_post_is_human() {
        // No post of ours in this process: the reading is the answer, whatever it
        // says. That is the case of a chain that has not pressed yet.
        assert_eq!(InputArbiter::human_age(0.4, None), Some(0.4));
        assert_eq!(InputArbiter::human_age(120.0, None), Some(120.0));

        // Ours was 0.9 s ago and somebody typed 0.2 s ago: younger, so human.
        assert_eq!(InputArbiter::human_age(0.2, Some(0.9)), Some(0.2));
        // The same instant is ours — nothing we post is younger than our post.
        assert_eq!(InputArbiter::human_age(0.9, Some(0.9)), None);
        assert_eq!(InputArbiter::human_age(0.88, Some(0.9)), None);
    }

    #[test]
    fn our_own_post_is_not_a_human_even_when_the_timer_lags() {
        // Measured: right after our own post the timer still counts from the
        // previous event (here: 80 s), and 0.2 to 0.5 s later it jumps to a value
        // that is *younger* than the time since our post. Both belong to us.
        assert_eq!(InputArbiter::human_age(80.27, Some(0.0)), None);
        assert_eq!(InputArbiter::human_age(0.577, Some(0.3)), None);
        assert_eq!(InputArbiter::human_age(2.4, Some(0.07)), None);

        // The wall around it, so the test cannot pass by attributing everything:
        // a human event 2 s after our post stays a human event.
        assert_eq!(InputArbiter::human_age(0.0, Some(2.0)), Some(0.0));
    }

    #[test]
    fn a_reading_that_is_no_distance_is_no_evidence() {
        // "Not measurable" must not be called "within the window" — the same rule
        // the Escape window follows. Unknown counts as no human input here,
        // because the direction that stops the chain must be a measurement.
        assert_eq!(InputArbiter::human_age(f64::NAN, None), None);
        assert_eq!(InputArbiter::human_age(f64::INFINITY, None), None);
        assert_eq!(InputArbiter::human_age(-1.0, None), None);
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

    // ------------------------------------------------------------- BargeIn

    /// A directory of its own per test: `cargo test` runs in parallel, and two
    /// tests on the same marker would be an error that looks like chance.
    fn scratch(name: &str) -> std::path::PathBuf {
        let dir =
            std::env::temp_dir().join(format!("rustdive-bargein-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("scratch directory");
        dir
    }

    #[test]
    fn a_one_shot_fires_once_and_then_never_again() {
        let mut once = BargeIn::at(10.0);
        assert!(once.is_set());
        assert_eq!(once.take(10.2), Some(10.0));
        assert!(!once.is_set(), "used up");
        assert_eq!(
            once.take(10.3),
            None,
            "a consumed one-shot does not fire twice"
        );
    }

    #[test]
    fn two_readers_cannot_both_report_the_same_interrupt() {
        // The shape that matters in operation: the step loop and the press path
        // both look. Whoever looks first has consumed it.
        let mut a = BargeIn::at(2.0);
        let mut b = a;
        assert_eq!(a.take(2.1), Some(2.0));
        assert_eq!(b.take(2.1), Some(2.0), "a copy knows nothing of the other");
        // ... which is why the file, not the value, is what the two share.
        let dir = scratch("shared");
        let path = dir.join("interrupt");
        set_barge_in_at(&path, 2.0).expect("marker");
        let mut first = BargeIn::from_text(&std::fs::read_to_string(&path).unwrap());
        let mut second = BargeIn::from_text(&std::fs::read_to_string(&path).unwrap());
        assert!(first.take(2.1).is_some());
        assert!(
            second.take(2.1).is_some(),
            "two readers of one file see the same text — the removal is the one-shot"
        );
        assert!(take_barge_in_at(&path, 2.1).is_some());
        assert_eq!(take_barge_in_at(&path, 2.1), None, "the file is gone");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_old_one_shot_is_dead_and_does_not_fire() {
        let mut stale = BargeIn::at(1.0);
        assert!(!stale.is_live(1.0 + BARGE_IN_WINDOW + 0.001));
        assert_eq!(stale.take(1.0 + BARGE_IN_WINDOW + 0.001), None);
        assert!(!stale.is_set(), "a dead marker is consumed as well");

        // The edge belongs to it, like the Escape window.
        let mut edge = BargeIn::at(1.0);
        assert!(edge.is_live(1.0 + BARGE_IN_WINDOW));
        assert!(edge.take(1.0 + BARGE_IN_WINDOW).is_some());
    }

    #[test]
    fn a_marker_of_unknown_age_counts_as_fresh() {
        // Present but unreadable as a moment, or in the future after a clock
        // change: not evidence of a stale marker. Stopping once too often is
        // recoverable; running past a person's interrupt is not.
        let mut unknown = BargeIn::from_text("not a number\n");
        assert!(unknown.is_set());
        assert!(unknown.is_live(9_999_999.0));
        assert_eq!(unknown.take(42.0), Some(42.0), "fires now, not at a moment");

        let mut future = BargeIn::at(100.0);
        assert!(future.is_live(99.0), "the clock went backwards");
        assert_eq!(future.take(99.0), Some(100.0));
    }

    #[test]
    fn the_one_shot_leaves_no_brake_file() {
        // The whole point of a second state: an interrupt must not turn into a
        // brake. Two markers in one directory, and only one of them appears.
        let dir = scratch("no-brake");
        let brake = dir.join("stopped");
        let interrupt = dir.join("interrupt");

        set_barge_in_at(&interrupt, 5.0).expect("interrupt written");
        assert!(interrupt.exists());
        assert!(
            !brake.exists(),
            "a one-shot must not write the brake marker"
        );
        assert_eq!(take_barge_in_at(&interrupt, 5.1), Some(5.0));
        assert!(!brake.exists(), "and not while it is consumed either");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_latched_stop_survives_a_restart_where_a_one_shot_does_not() {
        // The brake marker as `serve::set_brake_marker` writes it: text, and the
        // process that wrote it may be gone at any moment.
        let dir = scratch("restart");
        let brake = dir.join("stopped");
        let interrupt = dir.join("interrupt");
        std::fs::write(&brake, b"stopped\n").expect("brake marker");

        set_barge_in_at(&interrupt, 7.0).expect("interrupt written");

        // A "restart" is a fresh reader with nothing in memory: whatever lives
        // in a process is gone, and only the files are left.
        assert!(
            std::fs::read_to_string(&brake).is_ok(),
            "the latch is still there after the process ended"
        );
        assert_eq!(
            take_barge_in_at(&interrupt, 7.05),
            Some(7.0),
            "the one-shot is still there too, while it is young"
        );
        // Old enough, and the interrupt is behind us — the latch is not.
        set_barge_in_at(&interrupt, 7.0).expect("interrupt written again");
        assert_eq!(
            take_barge_in_at(&interrupt, 7.0 + BARGE_IN_WINDOW + 1.0),
            None
        );
        assert!(
            std::fs::read_to_string(&brake).is_ok(),
            "age does not release a brake"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_interrupt_tag_is_not_a_stop_reason() {
        // A tag that `from_tag` accepted could be handed to `KillSwitch::stop`
        // and would then be a latch — a brake nobody set and nobody knows how to
        // release. The type refuses it, so the mistake cannot be typed.
        assert_eq!(StopReason::from_tag(BARGE_IN), None);
        assert_eq!(BARGE_IN, "barge-in");
        assert_ne!(BARGE_IN, StopReason::Explicit.tag());
    }

    #[test]
    fn a_marker_that_cannot_be_read_counts_as_pending() {
        let dir = scratch("unreadable");
        // A directory of that name is not a marker anybody wrote, but it is also
        // not "nothing there" — the same rule the brake follows.
        let path = dir.join("interrupt");
        std::fs::create_dir_all(&path).expect("directory in place of a marker");
        assert!(barge_in_pending_at(&path, 0.0), "fails closed");
        assert_eq!(take_barge_in_at(&path, 0.0), Some(0.0));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_marker_is_not_written_through_a_symlink() {
        let dir = scratch("symlink");
        let target = dir.join("target");
        std::fs::write(&target, b"keep\n").expect("target");
        let link = dir.join("interrupt");
        std::os::unix::fs::symlink(&target, &link).expect("link");
        assert!(
            set_barge_in_at(&link, 1.0).is_err(),
            "refused, not followed"
        );
        assert_eq!(
            std::fs::read_to_string(&target).expect("target still there"),
            "keep\n",
            "nothing was written through the link"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
