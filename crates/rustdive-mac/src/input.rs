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

/// How fast posted input moves. `RUSTDIVE_PACE=slow|normal|fast`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pace {
    Slow,
    Normal,
    Fast,
}

/// Parses a pace name; anything else is Normal.
pub fn parse_pace(raw: &str) -> Pace {
    match raw.trim().to_ascii_lowercase().as_str() {
        "slow" | "langsam" => Pace::Slow,
        "fast" | "schnell" => Pace::Fast,
        _ => Pace::Normal,
    }
}

/// The pace the user configured, read once per call (a setting, not a hot path).
pub fn pace() -> Pace {
    parse_pace(&std::env::var("RUSTDIVE_PACE").unwrap_or_default())
}

/// How long a click holds between down and up.
fn click_dwell() -> std::time::Duration {
    std::time::Duration::from_millis(match pace() {
        Pace::Slow => 60,
        Pace::Normal => 30,
        Pace::Fast => 8,
    })
}

/// How long the pointer glides to its target. A person does not teleport: the
/// cursor travels in a short curve, so hover menus and gestures that track a
/// real pointer see it arrive. Fast stays snappy, normal is barely noticeable.
fn move_duration(distance: f64) -> std::time::Duration {
    let ms = match pace() {
        Pace::Slow => (distance * 0.25).clamp(90.0, 450.0),
        Pace::Normal => (distance * 0.10).clamp(45.0, 180.0),
        Pace::Fast => (distance * 0.04).clamp(15.0, 70.0),
    };
    std::time::Duration::from_millis(ms.round() as u64)
}

/// A short settle at the target before the button goes down, so hover state
/// (menus, CAPTCHA checkboxes) has been drawn before the click lands.
fn hover_dwell() -> std::time::Duration {
    std::time::Duration::from_millis(match pace() {
        Pace::Slow => 50,
        Pace::Normal => 16,
        Pace::Fast => 4,
    })
}

/// How long a drag waits between its move events.
fn drag_step() -> std::time::Duration {
    std::time::Duration::from_millis(match pace() {
        Pace::Slow => 24,
        Pace::Normal => 12,
        Pace::Fast => 4,
    })
}

/// How long a key stays down between press and release. A zero-length press is
/// shorter than a keyboard samples; a few milliseconds is both human and fast.
fn key_dwell() -> std::time::Duration {
    std::time::Duration::from_millis(match pace() {
        Pace::Slow => 28,
        Pace::Normal => 10,
        Pace::Fast => 3,
    })
}

/// How long typing waits between Unicode chunks (0 means none).
fn type_gap() -> std::time::Duration {
    std::time::Duration::from_millis(match pace() {
        Pace::Slow => 20,
        Pace::Normal => 0,
        Pace::Fast => 0,
    })
}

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

/// The modifier masks of a posted key combination (`CGEventFlags`).
const FLAG_SHIFT: u64 = 1 << 17;
const FLAG_CONTROL: u64 = 1 << 18;
const FLAG_ALTERNATE: u64 = 1 << 19;
const FLAG_COMMAND: u64 = 1 << 20;

/// A key combination such as `cmd+t`, `cmd+shift+z`, `ctrl+cmd+f`.
///
/// Pure: no machine, no permission. The key part may be a single character, a
/// `Key` name (`return`, `tab`, `left`, …) or a common punctuation name.
pub fn chord(spec: &str) -> Option<(u64, u16)> {
    let parts: Vec<&str> = spec
        .split('+')
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .collect();
    if parts.len() < 2 {
        return None;
    }
    let mut flags = 0u64;
    for m in &parts[..parts.len() - 1] {
        let word = m.to_ascii_lowercase();
        flags |= match word.as_str() {
            "cmd" | "command" | "meta" | "super" => FLAG_COMMAND,
            "ctrl" | "control" => FLAG_CONTROL,
            "alt" | "opt" | "option" => FLAG_ALTERNATE,
            "shift" => FLAG_SHIFT,
            _ => return None,
        };
    }
    if flags == 0 {
        return None;
    }
    let key = chord_key(parts[parts.len() - 1])?;
    Some((flags, key))
}

/// Virtual keycode of the non-modifier half of a chord.
pub fn chord_key(name: &str) -> Option<u16> {
    if let Some(k) = Key::from_name(name) {
        return Some(k.code());
    }
    let low = name.trim().to_ascii_lowercase();
    let code = match low.as_str() {
        "space" | "leertaste" => 0x31,
        "del" | "forwarddelete" => 0x75,
        "home" | "pos1" => 0x73,
        "end" | "ende" => 0x77,
        "pageup" | "page_up" | "prior" => 0x74,
        "pagedown" | "page_down" | "next" => 0x79,
        "minus" | "-" => 0x1B,
        "plus" | "=" => 0x18,
        "comma" | "," => 0x2B,
        "period" | "." => 0x2F,
        "slash" | "/" => 0x2C,
        "[" | "bracketleft" => 0x21,
        "]" | "bracketright" => 0x1E,
        _ => single_keycode(&low)?,
    };
    Some(code)
}

fn single_keycode(low: &str) -> Option<u16> {
    let mut chars = low.chars();
    let ch = chars.next()?;
    if chars.next().is_some() {
        return None;
    }
    Some(match ch {
        'a' => 0x00,
        's' => 0x01,
        'd' => 0x02,
        'f' => 0x03,
        'h' => 0x04,
        'g' => 0x05,
        'z' => 0x06,
        'x' => 0x07,
        'c' => 0x08,
        'v' => 0x09,
        'b' => 0x0B,
        'q' => 0x0C,
        'w' => 0x0D,
        'e' => 0x0E,
        'r' => 0x0F,
        'y' => 0x10,
        't' => 0x11,
        '1' => 0x12,
        '2' => 0x13,
        '3' => 0x14,
        '4' => 0x15,
        '6' => 0x16,
        '5' => 0x17,
        '9' => 0x19,
        '7' => 0x1A,
        '8' => 0x1C,
        '0' => 0x1D,
        'o' => 0x1F,
        'u' => 0x20,
        'i' => 0x22,
        'p' => 0x23,
        'l' => 0x25,
        'j' => 0x26,
        'k' => 0x28,
        'n' => 0x2D,
        'm' => 0x2E,
        _ => return None,
    })
}

/// Posts either half of a shortcut down and up with the modifier flags held.
pub fn press_chord(spec: &str) -> bool {
    #[cfg(target_os = "macos")]
    {
        match chord(spec) {
            Some((flags, keycode)) => sys::press_chord(flags, keycode),
            None => false,
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = spec;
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
        if !x.is_finite() || !y.is_finite() || !sys::allowed() {
            return false;
        }
        sys::click(x, y)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (x, y);
        false
    }
}

/// A double click at a point: the pointer glides there once, then both pairs
/// carry the system's click count so a list row or file opens as it does by hand.
pub fn double_click_at(x: f64, y: f64) -> bool {
    #[cfg(target_os = "macos")]
    {
        if !x.is_finite() || !y.is_finite() || !sys::allowed() {
            return false;
        }
        sys::double_click(x, y)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (x, y);
        false
    }
}

/// Moves the pointer to a point the way a hand does, without pressing.
pub fn move_to(x: f64, y: f64) -> bool {
    #[cfg(target_os = "macos")]
    {
        if !x.is_finite() || !y.is_finite() || !sys::allowed() {
            return false;
        }
        sys::move_to(x, y)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (x, y);
        false
    }
}

// ---------------------------------------------------- the blind-post decisions
//
// A click aims at an element the tree named, and the tree says where it is. A
// scroll and a drag are the two posts that aim at a *coordinate*: the wheel goes
// wherever the pointer is, and a drag is two points with nothing in between. That
// is why they get a gate of their own, and why the gate is made of facts from
// outside the coordinates — no arithmetic on a number can tell you whether the
// window it was meant for is still in front.
//
// Everything below is the decision. The post itself is three lines of `CGEvent`
// at the bottom of this file, and it is the only part that cannot be tested
// without a machine, so it is deliberately the only part that is not.

/// What the machine says before an event is posted into a window, in points —
/// the unit `CGEvent` is posted in.
///
/// Four facts, and each of them is a way for a coordinate to be wrong even
/// though the number is right: the person pressed the brake while the tree was
/// being ranked, another app came to the front, the window moved, or there is no
/// window at all. A stub in the tests, a reading of the system in the caller.
#[derive(Debug, Clone, Copy)]
pub struct Reach {
    /// The app this event is meant for.
    pub pid: i32,
    /// The app that is in front, as the system reports it now.
    pub frontmost: Option<i32>,
    /// Whether the brake is set.
    pub braked: bool,
    /// The window the event would land in, in points. `None` when no window of
    /// that app can be read: a window that cannot be named is not a place to
    /// post a blind coordinate into.
    pub window: Option<rustdive_core::Rect>,
}

/// Why an event was not posted.
///
/// A refusal and not a `false`: `false` said "did not work", and every caller
/// then had to invent the reason for a message. The reason is here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refused {
    /// The brake is set. Checked first on every path: it is the one stop that
    /// outranks a request.
    Braked,
    /// The app meant is not the app in front.
    NotFrontmost,
    /// No readable window for that app, so nowhere to aim.
    NoWindow,
    /// A coordinate that is not a number.
    NotFinite,
    /// An amount no wheel or hand produces.
    TooLarge,
    /// The point is outside the window the event was meant for.
    OutsideWindow,
    /// The system did not accept the event — Accessibility is the usual reason.
    NotPosted,
    /// This platform has no mouse injection at all.
    Unsupported,
}

impl Refused {
    /// The word in a message and in a journal, one spelling.
    pub const fn tag(self) -> &'static str {
        match self {
            Refused::Braked => "braked",
            Refused::NotFrontmost => "not_frontmost",
            Refused::NoWindow => "no_window",
            Refused::NotFinite => "not_finite",
            Refused::TooLarge => "too_large",
            Refused::OutsideWindow => "outside_window",
            Refused::NotPosted => "not_posted",
            Refused::Unsupported => "unsupported",
        }
    }

    /// One sentence for the person who asked for the scroll.
    pub const fn message(self) -> &'static str {
        match self {
            Refused::Braked => "stopped — clear it with `rustdive stop --clear`",
            Refused::NotFrontmost => "target app is not frontmost",
            Refused::NoWindow => "target app has no readable window — nothing posted",
            Refused::NotFinite => "the coordinate is not a number",
            Refused::TooLarge => "the scroll amount is larger than any wheel produces",
            Refused::OutsideWindow => "the point is outside the window the event was meant for",
            Refused::NotPosted => {
                "the system did not accept the event — Accessibility is the usual reason"
            }
            Refused::Unsupported => "this platform has no mouse injection",
        }
    }
}

/// Is this point inside that rectangle? The edge counts as inside.
///
/// A window's frame is inclusive in the way the person sees it: the pixel on the
/// border belongs to the window, and refusing a scroll aimed at the last row of
/// a list because it sits one point from the edge would be an off-by-one in the
/// direction of a bug report.
fn inside(window: rustdive_core::Rect, x: f64, y: f64) -> bool {
    x >= window.x
        && x <= window.x + window.w
        && y >= window.y
        && y <= window.y + window.h
        && window.w > 0.0
        && window.h > 0.0
}

/// May a scroll wheel event be posted at this point?
///
/// The order is the order of what is cheapest to be wrong about: the brake
/// first, because it is the one instruction that overrides the request; then
/// whose window this would be; then whether there is a window at all; then the
/// geometry. A point outside the window is not a smaller mistake than a brake —
/// it is only cheaper to notice.
pub fn may_scroll(reach: Reach, x: f64, y: f64, dx: i32, dy: i32) -> Result<(), Refused> {
    if reach.braked {
        return Err(Refused::Braked);
    }
    if reach.frontmost != Some(reach.pid) {
        return Err(Refused::NotFrontmost);
    }
    if !x.is_finite() || !y.is_finite() {
        return Err(Refused::NotFinite);
    }
    if dx.abs() > 5000 || dy.abs() > 5000 {
        return Err(Refused::TooLarge);
    }
    let Some(window) = reach.window else {
        return Err(Refused::NoWindow);
    };
    if !inside(window, x, y) {
        return Err(Refused::OutsideWindow);
    }
    Ok(())
}

/// May a drag be posted from one point to another?
///
/// Both ends, in one window, and no third case: a drag that starts in one
/// application and ends in another is a drop the person cannot see coming, and a
/// drag that leaves the window it started in is a gesture the application never
/// asked for.
pub fn may_drag(
    reach: Reach,
    from_x: f64,
    from_y: f64,
    to_x: f64,
    to_y: f64,
) -> Result<(), Refused> {
    may_scroll(reach, from_x, from_y, 0, 0)?;
    if !to_x.is_finite() || !to_y.is_finite() {
        return Err(Refused::NotFinite);
    }
    let Some(window) = reach.window else {
        return Err(Refused::NoWindow);
    };
    if !inside(window, to_x, to_y) {
        return Err(Refused::OutsideWindow);
    }
    Ok(())
}

/// Scrolls at a screen coordinate, if the machine agrees to it.
///
/// Positive `dy` scrolls up in CG coordinates; callers pass direction-aware
/// deltas. The post goes through `post`, which is a parameter for one reason: a
/// test can hand in a counter and prove that a refusal posts nothing and an
/// allowance posts exactly once, without a wheel anywhere near it.
fn scroll_with<F>(reach: Reach, x: f64, y: f64, dx: i32, dy: i32, post: F) -> Result<(), Refused>
where
    F: FnOnce(f64, f64, i32, i32) -> bool,
{
    may_scroll(reach, x, y, dx, dy)?;
    if post(x, y, dx, dy) {
        Ok(())
    } else {
        Err(Refused::NotPosted)
    }
}

/// Drags from one point to another, if the machine agrees to it.
fn drag_with<F>(reach: Reach, from: (f64, f64), to: (f64, f64), post: F) -> Result<(), Refused>
where
    F: FnOnce(f64, f64, f64, f64) -> bool,
{
    may_drag(reach, from.0, from.1, to.0, to.1)?;
    if post(from.0, from.1, to.0, to.1) {
        Ok(())
    } else {
        Err(Refused::NotPosted)
    }
}

/// Scrolls at a screen coordinate. Refuses before it posts, and says why.
pub fn scroll_at(reach: Reach, x: f64, y: f64, dx: i32, dy: i32) -> Result<(), Refused> {
    #[cfg(target_os = "macos")]
    {
        scroll_with(reach, x, y, dx, dy, |x, y, dx, dy| {
            sys::scroll(x, y, dx, dy)
        })
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (reach, x, y, dx, dy);
        Err(Refused::Unsupported)
    }
}

/// Drags from one point to another. Refuses before it posts, and says why.
pub fn drag(reach: Reach, from_x: f64, from_y: f64, to_x: f64, to_y: f64) -> Result<(), Refused> {
    #[cfg(target_os = "macos")]
    {
        drag_with(reach, (from_x, from_y), (to_x, to_y), |a, b, c, d| {
            sys::drag(a, b, c, d)
        })
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (reach, from_x, from_y, to_x, to_y);
        Err(Refused::Unsupported)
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

    /// Seconds since the newest deliberate input event — a key, a click, a
    /// scroll, a modifier — straight from the HID event state. Passive pointer
    /// movement does not count: a hand resting on the mouse while the person
    /// speaks must not read as "the person took over".
    pub(super) fn seconds_since_last_event() -> Option<f64> {
        let mut newest = f64::INFINITY;
        for kind in DELIBERATE_INPUT {
            // SAFETY: one call, no pointers, no state of ours involved.
            let seconds = unsafe { CGEventSourceSecondsSinceLastEventType(HID_STATE, kind) };
            if seconds.is_finite() && seconds >= 0.0 && seconds < newest {
                newest = seconds;
            }
        }
        if newest.is_finite() {
            Some(newest)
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

    /// Deliberate input: keyDown(10), flagsChanged(12), leftMouseDown(1),
    /// rightMouseDown(3), otherMouseDown(25), scrollWheel(22). Mouse-moved (5)
    /// and dragged (6) are left out on purpose.
    const DELIBERATE_INPUT: [u32; 6] = [10, 12, 1, 3, 25, 22];

    type CGEventRef = *mut c_void;
    type CGEventSourceRef = *mut c_void;

    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        fn CGEventCreateKeyboardEvent(source: CGEventSourceRef, key: u16, down: bool)
        -> CGEventRef;
        fn CGEventKeyboardSetUnicodeString(event: CGEventRef, length: usize, units: *const u16);
        fn CGEventSetFlags(event: CGEventRef, flags: u64);
        fn CGEventPost(tap: u32, event: CGEventRef);
        fn CGEventSourceCreate(state: i32) -> CGEventSourceRef;
        fn CGEventSourceSetLocalEventsSuppressionInterval(source: CGEventSourceRef, seconds: f64);
        /// The age of the newest event in an event source. The only question this
        /// file asks the system about the person, and it answers with a duration
        /// and no content.
        fn CGEventSourceSecondsSinceLastEventType(state: i32, kind: u32) -> f64;
        fn CGEventSetIntegerValueField(event: CGEventRef, field: u32, value: i64);
        /// The current pointer event, and its location — the start of a glide.
        fn CGEventCreate(source: CGEventSourceRef) -> CGEventRef;
        fn CGEventGetLocation(event: CGEventRef) -> CGPoint;
        fn CGEventCreateScrollWheelEvent2(
            source: CGEventSourceRef,
            units: u32,
            wheel_count: u32,
            wheel1: i32,
            wheel2: i32,
            wheel3: i32,
        ) -> CGEventRef;
    }

    /// kCGEventSourceUserData: our own events carry this tag so the input
    /// arbiter can tell them apart from human input.
    const SOURCE_USER_DATA: u32 = 42;
    const SCROLL_UNIT_LINE: u32 = 1;

    fn tag(event: CGEventRef) {
        if !event.is_null() {
            // SAFETY: event is a live CGEvent; field/value are integers.
            unsafe {
                CGEventSetIntegerValueField(
                    event,
                    SOURCE_USER_DATA,
                    rustdive_core::EVENT_TAG as i64,
                );
            }
        }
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

    /// kCGEventMouseMoved and kCGMouseEventClickState.
    const MOVED: u32 = 5;
    const CLICK_STATE: u32 = 1;

    fn pointer_now() -> Option<CGPoint> {
        // SAFETY: a null source creates a current-state event; the location is
        // read before the event is released.
        unsafe {
            let event = CGEventCreate(std::ptr::null_mut());
            if event.is_null() {
                return None;
            }
            let p = CGEventGetLocation(event);
            CFRelease(event as *const c_void);
            if p.x.is_finite() && p.y.is_finite() {
                Some(p)
            } else {
                None
            }
        }
    }

    unsafe fn post_mouse(source: CGEventSourceRef, kind: u32, at: CGPoint) -> bool {
        let event = unsafe { CGEventCreateMouseEvent(source, kind, at, LEFT_BUTTON) };
        if event.is_null() {
            return false;
        }
        tag(event);
        unsafe { CGEventPost(HID_TAP, event) };
        unsafe { CFRelease(event as *const c_void) };
        true
    }

    /// Glides the pointer from where it is to `to` in a gentle curve: paused
    /// ease, a bend that keeps it off the straight rail, and a final event at
    /// the exact point so hover targets are certain where it stopped.
    unsafe fn glide(source: CGEventSourceRef, to: CGPoint) {
        let Some(from) = pointer_now() else {
            // No reading of the current pointer: warp once so the click still
            // lands, then carry on as a zero-length glide.
            unsafe { CGWarpMouseCursorPosition(to) };
            return;
        };
        let dx = to.x - from.x;
        let dy = to.y - from.y;
        let dist = (dx * dx + dy * dy).sqrt();
        let duration = super::move_duration(dist);
        let steps = ((duration.as_millis() / 8).clamp(4, 26)) as usize;
        if dist >= 2.0 && duration.as_millis() > 0 {
            let sign = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| if d.subsec_nanos() % 2 == 0 { 1.0 } else { -1.0 })
                .unwrap_or(1.0);
            let bend = (dist * 0.07).clamp(3.0, 18.0) * sign;
            let nx = -dy / dist;
            let ny = dx / dist;
            let cx = (from.x + to.x) / 2.0 + nx * bend;
            let cy = (from.y + to.y) / 2.0 + ny * bend;
            let per = duration / steps as u32;
            for i in 1..=steps {
                let t = i as f64 / steps as f64;
                let e = t * t * (3.0 - 2.0 * t);
                // Quadratic Bézier at the eased parameter.
                let u = 1.0 - e;
                let px = u * u * from.x + 2.0 * u * e * cx + e * e * to.x;
                let py = u * u * from.y + 2.0 * u * e * cy + e * e * to.y;
                unsafe { post_mouse(source, MOVED, CGPoint { x: px, y: py }) };
                if !per.is_zero() {
                    std::thread::sleep(per);
                }
            }
        }
        unsafe { post_mouse(source, MOVED, to) };
    }

    unsafe fn click_pair(source: CGEventSourceRef, at: CGPoint, count: i64) -> bool {
        // SAFETY: two events created and released exactly once; the source is
        // released by the caller. Posting copies the event into the system.
        unsafe {
            let down = CGEventCreateMouseEvent(source, LEFT_DOWN, at, LEFT_BUTTON);
            let up = CGEventCreateMouseEvent(source, LEFT_UP, at, LEFT_BUTTON);
            let mut ok = false;
            if !down.is_null() && !up.is_null() {
                if count > 1 {
                    CGEventSetIntegerValueField(down, CLICK_STATE, count);
                    CGEventSetIntegerValueField(up, CLICK_STATE, count);
                }
                tag(down);
                tag(up);
                CGEventPost(HID_TAP, down);
                // A click with no dwell is a click in the same millisecond as
                // the move, and some apps rate-limit that into nothing.
                std::thread::sleep(super::click_dwell());
                CGEventPost(HID_TAP, up);
                ok = true;
            }
            if !down.is_null() {
                CFRelease(down as *const c_void);
            }
            if !up.is_null() {
                CFRelease(up as *const c_void);
            }
            ok
        }
    }

    /// Glides to the point, settles, then presses and releases the left button.
    pub(super) fn click(x: f64, y: f64) -> bool {
        if !allowed() {
            return false;
        }
        let point = CGPoint { x, y };
        // SAFETY: source created and released once; every event is released in
        // its helper. Posting copies the event into the system.
        unsafe {
            let source = CGEventSourceCreate(HID_STATE);
            if source.is_null() {
                return false;
            }
            CGEventSourceSetLocalEventsSuppressionInterval(source, 0.0);
            glide(source, point);
            let hover = super::hover_dwell();
            if !hover.is_zero() {
                std::thread::sleep(hover);
            }
            let ok = click_pair(source, point, 1);
            CFRelease(source as *const c_void);
            if ok {
                note_own_post();
            }
            ok
        }
    }

    /// One glide, two pairs: the second pair marks click state 2 the way the
    /// system reports a double click.
    pub(super) fn double_click(x: f64, y: f64) -> bool {
        if !allowed() {
            return false;
        }
        let point = CGPoint { x, y };
        unsafe {
            let source = CGEventSourceCreate(HID_STATE);
            if source.is_null() {
                return false;
            }
            CGEventSourceSetLocalEventsSuppressionInterval(source, 0.0);
            glide(source, point);
            let hover = super::hover_dwell();
            if !hover.is_zero() {
                std::thread::sleep(hover);
            }
            let first = click_pair(source, point, 1);
            std::thread::sleep(std::time::Duration::from_millis(40));
            let second = click_pair(source, point, 2);
            CFRelease(source as *const c_void);
            if first && second {
                note_own_post();
            }
            first && second
        }
    }

    pub(super) fn move_to(x: f64, y: f64) -> bool {
        if !allowed() {
            return false;
        }
        let point = CGPoint { x, y };
        unsafe {
            let source = CGEventSourceCreate(HID_STATE);
            if source.is_null() {
                return false;
            }
            CGEventSourceSetLocalEventsSuppressionInterval(source, 0.0);
            glide(source, point);
            CFRelease(source as *const c_void);
            note_own_post();
            true
        }
    }

    /// Scrolls at a point by posting a wheel event.
    pub(super) fn scroll(x: f64, y: f64, dx: i32, dy: i32) -> bool {
        if !allowed() {
            return false;
        }
        let point = CGPoint { x, y };
        // SAFETY: event created/released once; source released once.
        unsafe {
            let source = CGEventSourceCreate(HID_STATE);
            if source.is_null() {
                return false;
            }
            CGEventSourceSetLocalEventsSuppressionInterval(source, 0.0);
            glide(source, point);
            let event = CGEventCreateScrollWheelEvent2(source, SCROLL_UNIT_LINE, 2, dy, dx, 0);
            let mut ok = false;
            if !event.is_null() {
                tag(event);
                CGEventSetIntegerValueField(event, 0, 0);
                CGEventPost(HID_TAP, event);
                ok = true;
                CFRelease(event as *const c_void);
            }
            CFRelease(source as *const c_void);
            if ok {
                note_own_post();
            }
            ok
        }
    }

    /// Press, drag, release. Each event is tagged; the intermediate moves are
    /// several positions so apps that need movement events see a real drag.
    pub(super) fn drag(x1: f64, y1: f64, x2: f64, y2: f64) -> bool {
        if !allowed() {
            return false;
        }
        // kCGEventLeftMouseDragged = 6
        const DRAGGED: u32 = 6;
        // SAFETY: events created/released once; source released once.
        unsafe {
            let source = CGEventSourceCreate(HID_STATE);
            if source.is_null() {
                return false;
            }
            CGEventSourceSetLocalEventsSuppressionInterval(source, 0.0);
            let from = CGPoint { x: x1, y: y1 };
            let to = CGPoint { x: x2, y: y2 };
            glide(source, from);
            std::thread::sleep(super::hover_dwell());
            let down = CGEventCreateMouseEvent(source, LEFT_DOWN, from, LEFT_BUTTON);
            if down.is_null() {
                CFRelease(source as *const c_void);
                return false;
            }
            tag(down);
            CGEventPost(HID_TAP, down);
            CFRelease(down as *const c_void);
            let dx = x2 - x1;
            let dy = y2 - y1;
            let dist = (dx * dx + dy * dy).sqrt();
            let steps = ((dist / 28.0).round() as usize).clamp(10, 26);
            // A drag rarely runs ruler-straight: bend the path a little.
            let cx = (x1 + x2) / 2.0 - dy * 0.06;
            let cy = (y1 + y2) / 2.0 + dx * 0.06;
            for i in 1..=steps {
                let t = i as f64 / steps as f64;
                let e = t * t * (3.0 - 2.0 * t);
                let u = 1.0 - e;
                let px = u * u * x1 + 2.0 * u * e * cx + e * e * x2;
                let py = u * u * y1 + 2.0 * u * e * cy + e * e * y2;
                let ev =
                    CGEventCreateMouseEvent(source, DRAGGED, CGPoint { x: px, y: py }, LEFT_BUTTON);
                if !ev.is_null() {
                    tag(ev);
                    CGEventPost(HID_TAP, ev);
                    CFRelease(ev as *const c_void);
                }
                std::thread::sleep(super::drag_step());
            }
            let up = CGEventCreateMouseEvent(source, LEFT_UP, to, LEFT_BUTTON);
            if !up.is_null() {
                tag(up);
                CGEventPost(HID_TAP, up);
                CFRelease(up as *const c_void);
            }
            CFRelease(source as *const c_void);
            note_own_post();
            true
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
            tag(down);
            tag(up);
            CGEventPost(HID_TAP, down);
            std::thread::sleep(super::key_dwell());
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
    pub(super) fn allowed() -> bool {
        crate::tcc_status().accessibility
    }

    /// Posts a shortcut: key down and up with modifier flags on both events.
    pub(super) fn press_chord(flags: u64, key: u16) -> bool {
        if !allowed() {
            return false;
        }
        // SAFETY: both events created and released once; source released once.
        unsafe {
            let source = CGEventSourceCreate(HID_STATE);
            if source.is_null() {
                return false;
            }
            let down = CGEventCreateKeyboardEvent(source, key, true);
            let up = CGEventCreateKeyboardEvent(source, key, false);
            let ok = !down.is_null() && !up.is_null();
            if ok {
                CGEventSetFlags(down, flags);
                CGEventSetFlags(up, flags);
                tag(down);
                tag(up);
                CGEventPost(HID_TAP, down);
                std::thread::sleep(super::key_dwell());
                CGEventPost(HID_TAP, up);
                note_own_post();
            }
            if !down.is_null() {
                CFRelease(down as *const c_void);
            }
            if !up.is_null() {
                CFRelease(up as *const c_void);
            }
            CFRelease(source as *const c_void);
            ok
        }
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
            let gap = super::type_gap();
            for (i, piece) in chunks(text, MAX_UNITS).into_iter().enumerate() {
                if i > 0 && !gap.is_zero() {
                    std::thread::sleep(gap);
                }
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

    // --------------------------------------------- the blind-post decisions
    //
    // A scroll and a drag aim at a coordinate, not at an element the tree named,
    // so the only thing standing between a stale point and the wrong window is
    // this gate. It is tested here with a stub `Reach` and a stub poster: no
    // wheel, no window, no machine.

    /// A window at 100,200 of 800x600 points, and everything in order at it.
    fn reach() -> Reach {
        Reach {
            pid: 42,
            frontmost: Some(42),
            braked: false,
            window: Some(rustdive_core::Rect::new(100.0, 200.0, 800.0, 600.0)),
        }
    }

    #[test]
    fn the_brake_stops_a_scroll_before_anything_else() {
        let braked = Reach {
            braked: true,
            ..reach()
        };
        assert_eq!(
            may_scroll(braked, 300.0, 300.0, 0, -3),
            Err(Refused::Braked)
        );
        // The brake outranks every other reason, because it is the one
        // instruction that overrides the request: a person who said stop gets one
        // sentence, not a list of everything else that was also wrong.
        let everything_wrong = Reach {
            braked: true,
            frontmost: None,
            window: None,
            ..reach()
        };
        assert_eq!(
            may_drag(everything_wrong, 0.0, 0.0, 1.0, 1.0),
            Err(Refused::Braked)
        );

        // And a refused scroll reaches no poster at all.
        let mut posted = 0;
        assert_eq!(
            scroll_with(braked, 300.0, 300.0, 0, -3, |_, _, _, _| {
                posted += 1;
                true
            }),
            Err(Refused::Braked)
        );
        assert_eq!(posted, 0, "the brake posts nothing");
    }

    #[test]
    fn an_app_that_is_not_in_front_gets_no_wheel() {
        let behind = Reach {
            frontmost: Some(7),
            ..reach()
        };
        assert_eq!(
            may_scroll(behind, 300.0, 300.0, 0, -3),
            Err(Refused::NotFrontmost)
        );
        // No frontmost app at all is not "anything goes".
        let none = Reach {
            frontmost: None,
            ..reach()
        };
        assert_eq!(
            may_scroll(none, 300.0, 300.0, 0, -3),
            Err(Refused::NotFrontmost)
        );
        // The point is inside the window in both cases: being in the wrong window
        // is not a geometry question.
        assert!(inside(
            rustdive_core::Rect::new(100.0, 200.0, 800.0, 600.0),
            300.0,
            300.0
        ));
    }

    #[test]
    fn a_point_outside_the_window_is_refused() {
        // The corner belongs to the window; one point past it does not.
        assert!(
            may_scroll(reach(), 100.0, 200.0, 0, -3).is_ok(),
            "top left corner"
        );
        assert!(
            may_scroll(reach(), 900.0, 800.0, 0, -3).is_ok(),
            "bottom right corner"
        );
        assert_eq!(
            may_scroll(reach(), 900.5, 800.0, 0, -3),
            Err(Refused::OutsideWindow)
        );
        assert_eq!(
            may_scroll(reach(), 900.0, 800.5, 0, -3),
            Err(Refused::OutsideWindow)
        );
        assert_eq!(
            may_scroll(reach(), 99.5, 300.0, 0, -3),
            Err(Refused::OutsideWindow)
        );
        assert_eq!(
            may_scroll(reach(), 300.0, 199.5, 0, -3),
            Err(Refused::OutsideWindow)
        );

        // A window with no size is not a place to aim at.
        let empty = Reach {
            window: Some(rustdive_core::Rect::new(100.0, 200.0, 0.0, 0.0)),
            ..reach()
        };
        assert_eq!(
            may_scroll(empty, 100.0, 200.0, 0, -3),
            Err(Refused::OutsideWindow)
        );
        // No window at all is a different answer, because it needs a different
        // repair: one is a moved window, the other is an app with none.
        let gone = Reach {
            window: None,
            ..reach()
        };
        assert_eq!(
            may_scroll(gone, 300.0, 300.0, 0, -3),
            Err(Refused::NoWindow)
        );
    }

    #[test]
    fn a_number_that_is_not_a_number_and_an_amount_no_wheel_produces() {
        assert_eq!(
            may_scroll(reach(), f64::NAN, 300.0, 0, -3),
            Err(Refused::NotFinite)
        );
        assert_eq!(
            may_scroll(reach(), 300.0, f64::INFINITY, 0, -3),
            Err(Refused::NotFinite)
        );
        assert_eq!(
            may_scroll(reach(), 300.0, 300.0, 0, 5001),
            Err(Refused::TooLarge)
        );
        assert_eq!(
            may_scroll(reach(), 300.0, 300.0, -5001, 0),
            Err(Refused::TooLarge)
        );
        // The bound itself is allowed: it is a bound and not a hint.
        assert!(may_scroll(reach(), 300.0, 300.0, 5000, 0).is_ok());
    }

    #[test]
    fn an_allowed_scroll_posts_exactly_once_with_the_coordinates_it_was_given() {
        let mut posts = 0;
        let mut seen = (0.0, 0.0, 0, 0);
        let out = scroll_with(reach(), 400.0, 500.0, 2, -7, |x, y, dx, dy| {
            posts += 1;
            seen = (x, y, dx, dy);
            true
        });
        assert_eq!(out, Ok(()));
        assert_eq!(posts, 1, "one scroll is one event");
        assert_eq!(seen, (400.0, 500.0, 2, -7), "the point is passed unchanged");
    }

    #[test]
    fn a_system_that_refuses_the_post_says_so() {
        // A missing Accessibility grant arrives here as a no. The gate let the
        // event through — the system did not — and the two are different answers.
        assert_eq!(
            scroll_with(reach(), 400.0, 500.0, 0, -1, |_, _, _, _| false),
            Err(Refused::NotPosted)
        );
    }

    #[test]
    fn a_drag_needs_both_ends_in_the_same_window() {
        let mut posts = 0;
        assert_eq!(
            scroll_with(reach(), 400.0, 500.0, 0, 0, |_, _, _, _| {
                posts += 1;
                true
            }),
            Ok(())
        );
        assert_eq!(
            drag_with(reach(), (200.0, 300.0), (800.0, 700.0), |a, b, c, d| {
                posts += 1;
                assert_eq!((a, b, c, d), (200.0, 300.0, 800.0, 700.0));
                true
            }),
            Ok(())
        );
        assert_eq!(posts, 2, "both posts were reached");

        // A start outside the window is refused before anything is posted.
        let mut posts = 0;
        assert_eq!(
            drag_with(reach(), (50.0, 300.0), (800.0, 700.0), |_, _, _, _| {
                posts += 1;
                true
            }),
            Err(Refused::OutsideWindow)
        );
        // An end outside it too: the drop would land on another app or on the
        // desktop, which is a gesture nobody named.
        assert_eq!(
            drag_with(reach(), (200.0, 300.0), (1500.0, 700.0), |_, _, _, _| {
                posts += 1;
                true
            }),
            Err(Refused::OutsideWindow)
        );
        assert_eq!(posts, 0, "a refused drag posts nothing");

        // A non-finite end is the same refusal as a non-finite start.
        assert_eq!(
            may_drag(reach(), 200.0, 300.0, f64::NAN, 700.0),
            Err(Refused::NotFinite)
        );
        assert_eq!(
            may_drag(reach(), f64::NAN, 300.0, 200.0, 700.0),
            Err(Refused::NotFinite)
        );
    }

    #[test]
    fn every_refusal_has_its_own_word_and_its_own_sentence() {
        let all = [
            Refused::Braked,
            Refused::NotFrontmost,
            Refused::NoWindow,
            Refused::NotFinite,
            Refused::TooLarge,
            Refused::OutsideWindow,
            Refused::NotPosted,
            Refused::Unsupported,
        ];
        let mut tags: Vec<&str> = all.iter().map(|r| r.tag()).collect();
        tags.sort_unstable();
        let count = tags.len();
        tags.dedup();
        assert_eq!(tags.len(), count, "two refusals share a word");
        for r in all {
            assert!(!r.message().is_empty(), "{r:?}");
        }
    }

    #[test]
    fn shortcuts_parse_to_flags_and_the_right_keycode() {
        assert_eq!(super::chord("cmd+t"), Some((super::FLAG_COMMAND, 0x11)));
        assert_eq!(
            super::chord("command+shift+z"),
            Some((super::FLAG_COMMAND | super::FLAG_SHIFT, 0x06))
        );
        assert_eq!(
            super::chord("ctrl+cmd+f"),
            Some((super::FLAG_CONTROL | super::FLAG_COMMAND, 0x03))
        );
        assert_eq!(
            super::chord("cmd+return"),
            Some((super::FLAG_COMMAND, 0x24))
        );
        assert_eq!(super::chord("cmd+["), Some((super::FLAG_COMMAND, 0x21)));
        assert_eq!(super::chord("cmd+space"), Some((super::FLAG_COMMAND, 0x31)));
        assert_eq!(super::chord("t"), None, "a bare key is no chord");
        assert_eq!(super::chord("cmd+"), None);
        assert_eq!(super::chord("hyper+t"), None);
    }

    #[test]
    fn pace_names_parse_and_anything_else_is_normal() {
        assert_eq!(parse_pace("slow"), Pace::Slow);
        assert_eq!(parse_pace(" Langsam "), Pace::Slow);
        assert_eq!(parse_pace("fast"), Pace::Fast);
        assert_eq!(parse_pace("schnell"), Pace::Fast);
        assert_eq!(parse_pace("warp"), Pace::Normal);
        assert_eq!(parse_pace(""), Pace::Normal);
    }
}
