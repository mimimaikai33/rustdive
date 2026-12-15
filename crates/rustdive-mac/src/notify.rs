//! Notifications from another program.
//!
//! Up to here the same pattern held for every postcondition: act, then wait.
//! `sleep(180)` sits at the places where the interface has to catch up, and
//! those 180 ms are time nobody needs — they are there because there was no
//! way to *know* when it is done. A wait is always the upper bound of what is
//! possible, never the truth.
//!
//! `AXObserver` closes that gap. The system reports as soon as something
//! changes, and by then it has already happened. No guessing, no waiting on
//! credit, and no postcondition that happens to hold because 180 ms were
//! enough.
//!
//! The observer runs in its own run loop. The deadline is exact:
//! `CFRunLoopRunInMode` blocks until the event or until the deadline is over
//! and returns on the first event. Nothing is polled — a polling interval
//! would be a wait again, only a smaller one.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use crate::ax::{AXUIElementCreateApplication, cfstring, cfstring_to_rust};

type AXObserverRef = *mut std::ffi::c_void;
// `*const`, not `*mut`: AXUIElementRef is a CFTypeRef, and that is const.
// This used to say `*mut` while ax.rs declared the same function with
// `*const` — two signatures for one symbol. Identical at the ABI level, but
// the compiler warns for good reason, and whoever changes one of them later
// changes only one. The declaration now comes from ax.rs.
type AXUIElementRef = *const std::ffi::c_void;
type CFStringRef = *const std::ffi::c_void;
type CFRunLoopRef = *mut std::ffi::c_void;
type CFRunLoopSourceRef = *mut std::ffi::c_void;
type Void = std::ffi::c_void;

type ObserverCallback = extern "C" fn(AXObserverRef, AXUIElementRef, CFStringRef, *mut Void);

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn AXObserverCreate(pid: i32, callback: ObserverCallback, out: *mut AXObserverRef) -> i32;
    fn AXObserverAddNotification(
        observer: AXObserverRef,
        element: AXUIElementRef,
        notification: CFStringRef,
        refcon: *mut Void,
    ) -> i32;
    fn AXObserverGetRunLoopSource(observer: AXObserverRef) -> CFRunLoopSourceRef;
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFRunLoopGetCurrent() -> CFRunLoopRef;
    fn CFRunLoopAddSource(rl: CFRunLoopRef, source: CFRunLoopSourceRef, mode: CFStringRef);
    fn CFRunLoopRunInMode(mode: CFStringRef, seconds: f64, return_after_source: u8) -> i32;
    fn CFRelease(cf: *const Void);
    static kCFRunLoopDefaultMode: CFStringRef;
}

/// What happened, and when.
#[derive(Clone, Debug)]
pub struct Event {
    pub name: String,
    pub at: Instant,
}

/// The buffer between callback and measurer.
///
/// A `static` and not a pointer through `refcon`, because the callback comes
/// from C and must not skip a panic: `Mutex::lock` returns a `Result`, which
/// is checked here. The run loop runs on the same thread as the waiter, so
/// there is no race — but a `static` is still the more honest form, because
/// the C callback knows no ownership.
static EVENTS: Mutex<Vec<Event>> = Mutex::new(Vec::new());

extern "C" fn record(_obs: AXObserverRef, _el: AXUIElementRef, name: CFStringRef, _ctx: *mut Void) {
    // SAFETY: `name` is a valid CFStringRef that the system holds for the
    // duration of the callback. It is only read here.
    let label = unsafe { cfstring_to_rust(name) }.unwrap_or_default();
    let at = Instant::now();
    if let Ok(mut v) = EVENTS.lock() {
        v.push(Event { name: label, at });
    }
}

/// An observer on one program.
pub struct Observer {
    observer: AXObserverRef,
    pid: i32,
}

// SAFETY: the observer is a CF object with an internal lock; it is only used
// by the thread that created it, and `record` writes into a locked buffer.
unsafe impl Send for Observer {}

impl Observer {
    /// Subscribes to a program.
    ///
    /// Not every notification exists on every element — a program without a
    /// text field does not know `AXValueChanged`. Whatever is not accepted is
    /// skipped; the rest stays usable. Returns `None` if the program does not
    /// answer at all.
    pub fn attach(pid: i32, notifications: &[&str]) -> Option<Self> {
        Self::create(pid, &[], notifications)
    }

    /// Subscribes to one particular element as well.
    ///
    /// Both are needed, not either-or: element-level events
    /// (`AXSelectedChildrenChanged`, `AXValueChanged`) only reach whoever
    /// listens at the element, and window events (`AXWindowCreated`) arrive at
    /// the program root. Whoever registers only one of the two addresses loses
    /// half of them and takes that for silence.
    pub fn attach_at(pid: i32, element: &crate::ax::Cf, notifications: &[&str]) -> Option<Self> {
        Self::create(pid, &[element.raw()], notifications)
    }

    /// Subscribes to several elements at once.
    ///
    /// Needed for measurement, not for operation: the same press on the same
    /// element changes nothing the second time, and then the system reports
    /// nothing either. Whoever presses only one node measures once and then
    /// silence — and takes the silence for latency.
    pub fn attach_at_many(
        pid: i32,
        elements: &[&crate::ax::Cf],
        notifications: &[&str],
    ) -> Option<Self> {
        let refs: Vec<*const Void> = elements.iter().map(|e| e.raw()).collect();
        Self::create(pid, &refs, notifications)
    }

    fn create(pid: i32, extra: &[*const Void], notifications: &[&str]) -> Option<Self> {
        let mut observer: AXObserverRef = std::ptr::null_mut();
        // SAFETY: `record` has the signature AXObserverCreate expects and
        // lives longer than the observer (it is a function, not a value).
        let rc = unsafe { AXObserverCreate(pid, record, &mut observer as *mut _) };
        if rc != 0 || observer.is_null() {
            return None;
        }

        let element = unsafe { AXUIElementCreateApplication(pid) };
        if element.is_null() {
            unsafe { CFRelease(observer) };
            return None;
        }

        let mut targets: Vec<AXUIElementRef> = vec![element];
        for e in extra {
            targets.push(*e as AXUIElementRef);
        }

        for target in &targets {
            for name in notifications {
                if let Some(cf) = unsafe { cfstring(name) } {
                    unsafe {
                        AXObserverAddNotification(
                            observer,
                            *target,
                            cf.raw() as CFStringRef,
                            std::ptr::null_mut(),
                        );
                    }
                }
            }
        }
        unsafe { CFRelease(element) };

        let source = unsafe { AXObserverGetRunLoopSource(observer) };
        if source.is_null() {
            unsafe { CFRelease(observer) };
            return None;
        }
        // SAFETY: the run loop of the current thread lives until the end of
        // the thread, so longer than this observer.
        unsafe {
            CFRunLoopAddSource(CFRunLoopGetCurrent(), source, kCFRunLoopDefaultMode);
        }

        Some(Observer { observer, pid })
    }

    pub fn pid(&self) -> i32 {
        self.pid
    }

    /// Forgets everything that has arrived so far.
    ///
    /// Must stand *before* the action and not after it. Whoever clears after
    /// the action throws away exactly the message they are waiting for, and on
    /// the next pump gets an old one out of the queue — with a timestamp that
    /// then seems to fit the new action.
    pub fn clear(&self) {
        if let Ok(mut v) = EVENTS.lock() {
            v.clear();
        }
    }

    /// Waits for the first notification or until the deadline is over.
    ///
    /// The deadline is exact and not polled: `CFRunLoopRunInMode` returns as
    /// soon as a source was served. `None` means nothing was reported within
    /// the whole deadline — which is itself a measurement.
    ///
    /// The timestamp of the event is the moment the run loop picks it up — not
    /// the moment the system sent it. That is no imprecision but the quantity
    /// that counts: nobody could have known earlier. Whoever confuses the two
    /// measures a latency that does not exist.
    pub fn wait(&self, budget: Duration) -> Option<Event> {
        // SAFETY: the mode is an identifier exported by the framework and is
        // valid for the duration of the call.
        unsafe {
            CFRunLoopRunInMode(kCFRunLoopDefaultMode, budget.as_secs_f64(), 1);
        }
        EVENTS.lock().ok().and_then(|mut v| {
            if v.is_empty() {
                None
            } else {
                Some(v.remove(0))
            }
        })
    }
}

impl Drop for Observer {
    fn drop(&mut self) {
        // SAFETY: the observer was created in `attach` and held until here; it
        // is released exactly once.
        unsafe { CFRelease(self.observer) };
    }
}

/// The notifications that can come into question for a postcondition.
///
/// Deliberately broad: which of them a program actually sends is only known
/// once you have listened. Too narrow a list measures zero events and looks
/// like "the system reports nothing".
pub const ALL: &[&str] = &[
    "AXFocusedUIElementChanged",
    "AXFocusedWindowChanged",
    "AXWindowCreated",
    "AXWindowMoved",
    "AXWindowResized",
    "AXSelectedChildrenChanged",
    "AXValueChanged",
    "AXLayoutChanged",
    "AXTitleChanged",
    "AXUIElementDestroyed",
    "AXMenuOpened",
    "AXMenuClosed",
];
