//! Keyboard: text and single keys.
//!
//! Up to here RustDive could click and nothing else. Without typing there is no
//! "save as", no rename, no filling in a dialog — that is, no task that
//! deserves the name.
//!
//! Typing goes through `CGEvent`, not through `AXUIElementSetAttributeValue`.
//! The difference is not the route but the result: SetAttributeValue writes the
//! value into the node without the application hearing about it. The field
//! shows the text, but its delegate has never seen `textDidChange` —
//! suggestions stay away, "Save" stays gray, Undo has nothing to undo.
//! Electron applications ignore the call entirely, and whoever builds on it
//! waits for a change that never comes. A typed character, by contrast, is an
//! event as if from a human: the application hears it, processes it and can
//! take it back.
//!
//! Typing goes through `CGEventKeyboardSetUnicodeString`, so the text sits in
//! the event and not in a keycode from a table. A keycode table maps physical
//! keys; which character comes out is decided by the user's layout. On a US
//! layout there is no umlaut as a key of its own, and whoever hard-codes the
//! table types something else on the neighbor's machine than he means.
//!
//! What deliberately does not happen here: no global event tap, no reading
//! along, no log, no clipboard. Typing goes exclusively into the element that
//! has the focus — that is the difference between a tool and a keylogger.
//!
//! The one question that is answered without an event tap is "was the person at
//! the machine a moment ago": [`seconds_since_last_human_input`] asks the system
//! for the age of the newest input event. It reads no content, needs no
//! permission and cannot see what was typed — it can only say how long ago
//! *something* was typed. The price of that modesty is that the system answers
//! with an age and not with an event, so our own posts have to be excluded by
//! their moment rather than by their tag; the rule lives in
//! `rustdive_core::kill::InputArbiter::human_age`, next to the tag it replaces.
//!
//! The posts of this process are recorded here, at the one place that posts at
//! all: `LAST_POST_NS`. Whoever posts elsewhere (the service's click fallback
//! is one) is a different process, and this reading cannot tell its events from a
//! human's. That error goes in the safe direction — the chain stops early — and it
//! is named in the measurements document rather than papered over.

/// A single key, not text.
///
/// The difference is not cosmetic: in the core `Action::Key` carries a string
/// ("cmd+delete") because that is how a model writes it. Here stands the
/// keycode, because the operating system wants it — and because Return, Tab and
/// Escape are not characters: typed as text they become a line break in the
/// field or nothing at all.
///
/// The codes sit in the variant itself and not in a second table beside it; two
/// tables for one truth drift apart as soon as someone updates a line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u16)]
pub enum Key {
    Return = 0x24,
    Tab = 0x30,
    /// The key that is called "delete" on a Mac keyboard. Not Forward Delete
    /// (fn+delete, 0x75) — nobody needs that one to empty a field.
    Backspace = 0x33,
    Escape = 0x35,
    Left = 0x7B,
    Right = 0x7C,
    Down = 0x7D,
    Up = 0x7E,
}

/// Other spellings that models and command lines use.
///
/// Deliberately few: every alias is a second spelling that someone finds
/// wrong, and a third one that is then missing too.
const ALIASES: &[(&str, Key)] = &[
    ("enter", Key::Return),
    ("esc", Key::Escape),
    ("delete", Key::Backspace),
];

impl Key {
    /// All keys, in the order of the declaration.
    pub const ALL: [Key; 8] = [
        Key::Return,
        Key::Tab,
        Key::Backspace,
        Key::Escape,
        Key::Left,
        Key::Right,
        Key::Down,
        Key::Up,
    ];

    /// The name a model writes.
    ///
    /// A `match` and not a table: whoever adds a variant gets a compiler error
    /// here instead of an empty name.
    pub fn name(self) -> &'static str {
        match self {
            Key::Return => "return",
            Key::Tab => "tab",
            Key::Backspace => "backspace",
            Key::Escape => "escape",
            Key::Left => "left",
            Key::Right => "right",
            Key::Down => "down",
            Key::Up => "up",
        }
    }

    /// The virtual keycode that `CGEventCreateKeyboardEvent` expects.
    pub fn code(self) -> u16 {
        self as u16
    }

    /// Name to key. Upper and lower case, with and without outer spaces.
    pub fn from_name(name: &str) -> Option<Key> {
        let name = name.trim();
        if let Some(key) = Key::ALL
            .iter()
            .find(|k| k.name().eq_ignore_ascii_case(name))
        {
            return Some(*key);
        }
        ALIASES
            .iter()
            .find(|(alias, _)| alias.eq_ignore_ascii_case(name))
            .map(|(_, key)| *key)
    }
}

/// Name to keycode — the only place where a word becomes a key.
///
/// Pure and without a machine: no call, no state, no permission. Whoever tests
/// this tests the mapping and not the operating system.
pub fn keycode(name: &str) -> Option<u16> {
    Key::from_name(name).map(Key::code)
}

/// Splits text into pieces that fit into one event.
///
/// The Unicode buffer of a `CGEvent` is short (20 UTF-16 units); whatever goes
/// beyond is cut off without an error. So several events instead of one of
/// which only the beginning arrives. The cut is only ever between characters:
/// a cut in the middle of a surrogate pair turns one character into two broken
/// ones.
fn chunks(text: &str, max_units: usize) -> Vec<&str> {
    // A single character must always have room, otherwise the loop turns
    // without progress.
    let max = max_units.max(2);
    let mut out = Vec::new();
    let mut start = 0;
    let mut used = 0;

    for (i, ch) in text.char_indices() {
        let width = ch.len_utf16();
        if used + width > max && i > start {
            out.push(&text[start..i]);
            start = i;
            used = 0;
        }
        used += width;
    }
    if start < text.len() {
        out.push(&text[start..]);
    }
    out
}

/// Types `text` into the element that has the focus.
///
/// Returns whether the events were posted. `false` means: nothing arrived at
/// the target. `CGEventPost` reports nothing, after all — it acknowledges even
/// when the Accessibility permission is missing and the event lands in
/// nowhere. That is why the permission check stands before it; it is the only
/// place where the difference can be seen in advance.
///
/// There are no pauses between the characters here. Waiting belongs to the
/// caller, who knows whether the application is keeping up; this function only
/// posts.
///
/// A "\\n" in the text is a line break in the text, not a Return. Whoever wants
/// to submit a dialog presses `Key::Return`.
pub fn type_text(text: &str) -> bool {
    #[cfg(target_os = "macos")]
    {
        sys::type_text(text)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = text;
        false
    }
}

/// Presses a single key — down and up again.
///
/// Down alone would be half a keystroke: the key would stay pressed in the
/// system, and the next thing the user types would reach an application that
/// can do nothing with a held Escape.
pub fn press_key(key: Key) -> bool {
    #[cfg(target_os = "macos")]
    {
        sys::press(key.code())
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = key;
        false
    }
}

/// Clicks once at a point, in points from the top-left of the main screen.
///
/// The fallback for everything `AXPress` cannot do. Measured on a WebKit
/// sidebar: the row is an `AXLink`, `AXPress` reports success, and nothing
/// moves — the postcondition says "silent no-op", truthfully. A real click at
/// the element's centre is what a person does there, and it works.
///
/// The pointer is moved first: a click that arrives without a move lands in
/// windows that track hover, and some web apps open a menu on `mouseMoved` and
/// swallow the press otherwise.
pub fn click_at(x: f64, y: f64) -> bool {
    #[cfg(target_os = "macos")]
    {
        sys::click(x, y)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (x, y);
        false
    }
}

/// How long ago the person typed, clicked or moved something themselves.
///
/// One call to the system, no event tap and no permission: the HID event state
/// keeps the age of the newest input event, and that is all this asks for. It
/// cannot tell what was typed — the difference between measuring that somebody is
/// there and surveilling what they do.
///
/// `Some(seconds)` means an event that was not ours. `None` means either that
/// nothing measurable came back or that the newest event was one of ours; the two
/// are the same answer for the caller, which only ever asks "was the person here
/// a moment ago". [`rustdive_core::kill::InputArbiter::human_age`] is the rule
/// that decides, and it explains why our own posts drop out of the reading.
///
/// Not a clock: the value is an age, so no caller has to care which epoch the
/// system counts from.
pub fn seconds_since_last_human_input() -> Option<f64> {
    #[cfg(target_os = "macos")]
    {
        // A reading that is missing is no reading. `None` from the system is
        // passed on as "not measurable", not turned into 0 (which would stop
        // every chain) or into a large number (which would stop none).
        let since_event = sys::seconds_since_last_event()?;
        rustdive_core::kill::InputArbiter::human_age(since_event, sys::own_post_age())
    }
    #[cfg(not(target_os = "macos"))]
    {
        None
    }
}

#[cfg(target_os = "macos")]
mod sys {
    use super::chunks;
    use std::ffi::c_void;
    use std::sync::OnceLock;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::Instant;

    /// The value that means "no post yet". The counter would need 584 years to
    /// reach it.
    const NEVER: u64 = u64::MAX;

    /// When this process last posted an event of its own, in nanoseconds since
    /// `start`. `NEVER` means: not once so far.
    ///
    /// One `AtomicU64` and no lock: the posting sites are on the hot path of every
    /// keystroke, and a mutex around a number that only has to be approximately
    /// right would be the most expensive part of typing. Approximate is enough
    /// because the value is only ever compared with a reading in whole
    /// milliseconds — see `InputArbiter::human_age`.
    static LAST_POST_NS: AtomicU64 = AtomicU64::new(NEVER);

    /// The moment `LAST_POST_NS` counts from. Created on first use.
    static START: OnceLock<Instant> = OnceLock::new();

    fn start() -> Instant {
        *START.get_or_init(Instant::now)
    }

    /// Records that we have just posted. Called at the posting sites and nowhere
    /// else, so that the record cannot drift away from the events it describes.
    fn note_own_post() {
        LAST_POST_NS.store(start().elapsed().as_nanos() as u64, Ordering::Relaxed);
    }

    /// How long ago this process last posted an event of its own.
    pub(super) fn own_post_age() -> Option<f64> {
        let then = LAST_POST_NS.load(Ordering::Relaxed);
        if then == NEVER {
            return None;
        }
        let now = start().elapsed().as_nanos() as u64;
        Some(now.saturating_sub(then) as f64 / 1e9)
    }

    /// Seconds since the newest input event of any kind, straight from the HID
    /// event state. `None` when the system hands back a value that is not a
    /// distance.
    pub(super) fn seconds_since_last_event() -> Option<f64> {
        // SAFETY: one call, no pointers, no state of ours involved.
        let seconds = unsafe { CGEventSourceSecondsSinceLastEventType(HID_STATE, ANY_INPUT) };
        if seconds.is_finite() && seconds >= 0.0 {
            Some(seconds)
        } else {
            None
        }
    }

    /// How many UTF-16 units fit into one event at most. The buffer is tight;
    /// better one event more than one character less.
    const MAX_UNITS: usize = 20;

    /// kCGHIDEventTap. Events that come as if from the keyboard go there — so
    /// to the window with the focus, not to a coordinate.
    const HID_TAP: u32 = 0;

    /// kCGEventSourceStateHIDSystemState. The source that real hardware events
    /// carry as well.
    const HID_STATE: i32 = 1;

    /// kCGAnyInputEventType, which is `(CGEventType)(~0)`: keyboard, mouse and
    /// tablet alike.
    const ANY_INPUT: u32 = u32::MAX;

    type CGEventRef = *mut c_void;
    type CGEventSourceRef = *mut c_void;

    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        fn CGEventCreateKeyboardEvent(source: CGEventSourceRef, key: u16, down: bool)
        -> CGEventRef;
        fn CGEventKeyboardSetUnicodeString(event: CGEventRef, length: usize, units: *const u16);
        fn CGEventPost(tap: u32, event: CGEventRef);
        fn CGEventSourceCreate(state: i32) -> CGEventSourceRef;
        fn CGEventSourceSetLocalEventsSuppressionInterval(source: CGEventSourceRef, seconds: f64);
        /// The age of the newest event in an event source. The only question this
        /// file asks the system about the person, and it answers with a duration
        /// and no content.
        fn CGEventSourceSecondsSinceLastEventType(state: i32, kind: u32) -> f64;
    }

    /// kCGEventLeftMouseDown / kCGEventLeftMouseUp.
    const LEFT_DOWN: u32 = 1;
    const LEFT_UP: u32 = 2;
    /// kCGMouseButtonLeft, and kCGHIDEventTap again: a click from here must be
    /// indistinguishable from a click from the mouse.
    const LEFT_BUTTON: u32 = 0;

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct CGPoint {
        x: f64,
        y: f64,
    }

    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        fn CGEventCreateMouseEvent(
            source: CGEventSourceRef,
            kind: u32,
            at: CGPoint,
            button: u32,
        ) -> CGEventRef;
        fn CGWarpMouseCursorPosition(at: CGPoint) -> i32;
    }

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        fn CFRelease(cf: *const c_void);
    }

    /// Moves the pointer, then presses and releases the left button.
    pub(super) fn click(x: f64, y: f64) -> bool {
        let point = CGPoint { x, y };
        // SAFETY: two events created and released exactly once; the source is
        // released after them. Posting copies the event into the system.
        unsafe {
            let _ = CGWarpMouseCursorPosition(point);
            let source = CGEventSourceCreate(HID_STATE);
            if source.is_null() {
                return false;
            }
            let down = CGEventCreateMouseEvent(source, LEFT_DOWN, point, LEFT_BUTTON);
            let up = CGEventCreateMouseEvent(source, LEFT_UP, point, LEFT_BUTTON);
            let mut ok = false;
            if !down.is_null() && !up.is_null() {
                CGEventPost(HID_TAP, down);
                // A click with no dwell is a click in the same millisecond as the
                // move, and some apps rate-limit that into nothing.
                std::thread::sleep(std::time::Duration::from_millis(30));
                CGEventPost(HID_TAP, up);
                ok = true;
            }
            if !down.is_null() {
                CFRelease(down as *const c_void);
            }
            if !up.is_null() {
                CFRelease(up as *const c_void);
            }
            CFRelease(source as *const c_void);
            if ok {
                note_own_post();
            }
            ok
        }
    }

    /// Posts a key pair. `text` only when typing, otherwise `None`.
    ///
    /// The magic tag by which the host will later separate its own events from
    /// human ones is deliberately missing here: it belongs in one place, not in
    /// two.
    fn post_pair(source: CGEventSourceRef, key: u16, text: Option<&[u16]>) -> bool {
        // SAFETY: both events are created and released exactly once after
        // posting; `text` lives for the duration of the call.
        unsafe {
            let down = CGEventCreateKeyboardEvent(source, key, true);
            let up = CGEventCreateKeyboardEvent(source, key, false);
            if down.is_null() || up.is_null() {
                if !down.is_null() {
                    CFRelease(down as *const c_void);
                }
                if !up.is_null() {
                    CFRelease(up as *const c_void);
                }
                return false;
            }
            if let Some(units) = text {
                // Both events carry the text: some applications insert on the
                // press, others on the release.
                CGEventKeyboardSetUnicodeString(down, units.len(), units.as_ptr());
                CGEventKeyboardSetUnicodeString(up, units.len(), units.as_ptr());
            }
            CGEventPost(HID_TAP, down);
            CGEventPost(HID_TAP, up);
            CFRelease(down as *const c_void);
            CFRelease(up as *const c_void);
            // The one place every keyboard event passes through, and therefore
            // the one place the moment of our own posting is recorded. A second
            // caller that forgot it would make our event look human — and the
            // chain would stop after a step it did itself.
            note_own_post();
            true
        }
    }

    /// The permission without which every event lands in nowhere.
    fn allowed() -> bool {
        crate::tcc_status().accessibility
    }

    pub fn press(key: u16) -> bool {
        if !allowed() {
            return false;
        }
        // SAFETY: pure event creation; the source is released.
        unsafe {
            let source = CGEventSourceCreate(HID_STATE);
            if !source.is_null() {
                // The system default swallows real input for a quarter of a
                // second after one of our own events. Irrelevant for text, not
                // for "click, then type".
                CGEventSourceSetLocalEventsSuppressionInterval(source, 0.0);
            }
            let ok = post_pair(source, key, None);
            if !source.is_null() {
                CFRelease(source as *const c_void);
            }
            ok
        }
    }

    pub fn type_text(text: &str) -> bool {
        // Empty text posts nothing; that is not a success.
        if text.is_empty() || !allowed() {
            return false;
        }
        // The keycode is meaningless when typing — the Unicode buffer carries
        // the character. 0 is the value other tools use as well.
        let mut ok = true;
        // SAFETY: the source lives across all pieces and is released once at
        // the end; every piece is its own valid buffer.
        unsafe {
            let source = CGEventSourceCreate(HID_STATE);
            if !source.is_null() {
                CGEventSourceSetLocalEventsSuppressionInterval(source, 0.0);
            }
            for piece in chunks(text, MAX_UNITS) {
                let units: Vec<u16> = piece.encode_utf16().collect();
                if !post_pair(source, 0, Some(&units)) {
                    ok = false;
                    break;
                }
            }
            if !source.is_null() {
                CFRelease(source as *const c_void);
            }
        }
        ok
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keycodes_are_the_ones_of_the_system() {
        // Numbers from <HIToolbox/Events.h>, deliberately as literals: the test
        // should check the declaration and not itself.
        assert_eq!(keycode("return"), Some(0x24));
        assert_eq!(keycode("tab"), Some(0x30));
        assert_eq!(keycode("backspace"), Some(0x33));
        assert_eq!(keycode("escape"), Some(0x35));
        assert_eq!(keycode("left"), Some(0x7B));
        assert_eq!(keycode("right"), Some(0x7C));
        assert_eq!(keycode("down"), Some(0x7D));
        assert_eq!(keycode("up"), Some(0x7E));
    }

    #[test]
    fn names_and_codes_belong_together() {
        for key in Key::ALL {
            assert_eq!(Key::from_name(key.name()), Some(key));
            assert_eq!(keycode(key.name()), Some(key.code()));
        }
        // No code twice: two keys with the same code would be one key that does
        // something other than its name says.
        for (i, a) in Key::ALL.iter().enumerate() {
            for b in &Key::ALL[i + 1..] {
                assert_ne!(a.code(), b.code(), "{} and {}", a.name(), b.name());
            }
        }
    }

    #[test]
    fn names_also_work_uppercase_and_with_spaces() {
        assert_eq!(keycode("  Return "), Some(0x24));
        assert_eq!(keycode("ESC"), Some(0x35));
        assert_eq!(keycode("Tab"), Some(0x30));
    }

    #[test]
    fn aliases_lead_to_the_same_key() {
        assert_eq!(keycode("enter"), keycode("return"));
        assert_eq!(keycode("delete"), keycode("backspace"));
    }

    #[test]
    fn unknown_input_is_no_key() {
        assert_eq!(keycode(""), None);
        assert_eq!(keycode("   "), None);
        assert_eq!(keycode("hyper"), None);
        // A single character is text, not a key — otherwise someone types "a"
        // and presses the A key in a foreign window while doing it.
        assert_eq!(keycode("a"), None);
    }

    #[test]
    fn text_is_split_at_character_boundaries() {
        assert!(chunks("", 20).is_empty());
        assert_eq!(chunks("hallo", 20), vec!["hallo"]);
        assert_eq!(chunks("abcdef", 4), vec!["abcd", "ef"]);
    }

    #[test]
    fn no_character_gets_torn_apart() {
        // A non-ASCII letter is one UTF-16 unit, an emoji two. A cut in the middle
        // of the surrogate pair turns one character into two broken ones.
        let parts = chunks("aé😀b", 2);
        assert_eq!(parts, vec!["aé", "😀", "b"]);
        for part in &parts {
            assert!(part.encode_utf16().count() <= 2);
        }
        // Put back together it is the text that was meant to be typed.
        assert_eq!(parts.concat(), "aé😀b");
    }

    #[test]
    fn a_cap_below_one_character_breaks_nothing() {
        let parts = chunks("😀😀", 1);
        assert_eq!(parts.len(), 2);
        assert_eq!(parts.concat(), "😀😀");
    }
}
