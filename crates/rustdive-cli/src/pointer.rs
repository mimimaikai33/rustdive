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

use rustdive_core::{Kind, Rect};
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
        Refused::NotPosted => {
            "the system did not accept the event (Accessibility is the usual reason)"
        }
        Refused::Unsupported => "this platform has no mouse injection",
    }
}

/// The window of that app, in points, as the screen reader sees it.
fn window_rect(pid: i32) -> Option<Rect> {
    let found = rustdive_mac::screen::focused_window(pid).ok()?;
    Some(Rect::new(
        found.origin.x,
        found.origin.y,
        found.size.0,
        found.size.1,
    ))
}

/// Everything the three refusals need, read once.
fn reach(pid: i32) -> Reach {
    Reach {
        pid,
        frontmost: rustdive_mac::ax::frontmost_pid(),
        braked: crate::serve::brake_is_set(),
        window: window_rect(pid),
    }
}

/// Journals the event, whether it was posted or refused.
///
/// A refusal is an entry of its own: "nobody tried" and "it was refused" are
/// different answers to what happened on this desktop, and the record is the only
/// place that can tell them apart afterwards.
fn record(payload: String) {
    let _ = crate::serve::journal_direct(Kind::Act, payload);
}

pub fn scroll(pid: i32, at: Option<(f64, f64)>, dx: i32, dy: i32, confirm: bool) -> bool {
    if !confirm {
        eprintln!("A scroll is not undone by pressing it again. Add --confirm to post it.");
        return false;
    }
    let reach = reach(pid);
    let window = reach.window;
    let (x, y) = match aim(window, at) {
        Ok(p) => p,
        Err(r) => {
            eprintln!("Nothing scrolled: {}.", why(r));
            record(format!("pid={pid} event=scroll refused={}", r.tag()));
            return false;
        }
    };
    match post_scroll(reach, x, y, dx, dy) {
        Ok(()) => {
            println!("Scrolled  {dx},{dy} at {x:.0},{y:.0} pt · pid {pid}");
            record(format!(
                "pid={pid} event=scroll at={x:.0},{y:.0} dx={dx} dy={dy} sent=true"
            ));
            true
        }
        Err(r) => {
            eprintln!("Nothing scrolled: {}.", why(r));
            record(format!(
                "pid={pid} event=scroll at={x:.0},{y:.0} dx={dx} dy={dy} sent=false refused={}",
                r.tag()
            ));
            false
        }
    }
}

pub fn drag(pid: i32, from: (f64, f64), to: (f64, f64), confirm: bool) -> bool {
    if !confirm {
        eprintln!("A drag moves things. Add --confirm to post it.");
        return false;
    }
    let reach = reach(pid);
    match post_drag(reach, from.0, from.1, to.0, to.1) {
        Ok(()) => {
            println!(
                "Dragged   {:.0},{:.0} → {:.0},{:.0} pt · pid {pid}",
                from.0, from.1, to.0, to.1
            );
            record(format!(
                "pid={pid} event=drag from={:.0},{:.0} to={:.0},{:.0} sent=true",
                from.0, from.1, to.0, to.1
            ));
            true
        }
        Err(r) => {
            eprintln!("Nothing dragged: {}.", why(r));
            record(format!(
                "pid={pid} event=drag from={:.0},{:.0} to={:.0},{:.0} sent=false refused={}",
                from.0,
                from.1,
                to.0,
                to.1,
                r.tag()
            ));
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{aim, point, why};
    use rustdive_core::Rect;
    use rustdive_mac::input::Refused;

    fn window() -> Rect {
        Rect::new(100.0, 200.0, 400.0, 300.0)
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
            Refused::NotPosted,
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
