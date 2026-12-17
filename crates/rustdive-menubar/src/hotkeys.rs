//! Global hotkeys for the menu bar process: the stop key `⌥⌘D` and the HUD
//! toggle `⌥⌘R` through Carbon (they need no Accessibility grant), plus a
//! double-Esc stop through a listen-only event tap when Accessibility is there.
//!
//! The handlers only set flags; the menu bar loop does the work on its next
//! tick — a Carbon handler runs inside the event call and must not block.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

static STOP: AtomicBool = AtomicBool::new(false);
static HUD: AtomicBool = AtomicBool::new(false);

/// Was the stop key pressed since the last look?
pub fn took_stop() -> bool {
    STOP.swap(false, Ordering::AcqRel)
}

/// Was the show/hide key pressed since the last look?
pub fn took_hud() -> bool {
    HUD.swap(false, Ordering::AcqRel)
}

#[cfg(target_os = "macos")]
mod sys {
    use super::*;
    use std::ffi::c_void;

    type EventRef = *mut c_void;
    type EventTargetRef = *mut c_void;
    type EventHandlerRef = *mut c_void;
    type EventHotKeyRef = *mut c_void;

    #[repr(C)]
    struct EventTypeSpec {
        event_class: u32,
        event_kind: u32,
    }

    #[repr(C)]
    struct EventHotKeyID {
        signature: u32,
        id: u32,
    }

    #[link(name = "Carbon", kind = "framework")]
    unsafe extern "C" {
        fn GetApplicationEventTarget() -> EventTargetRef;
        fn InstallEventHandler(
            target: EventTargetRef,
            handler: extern "C" fn(*mut c_void, EventRef, *mut c_void) -> i32,
            num_types: u32,
            list: *const EventTypeSpec,
            user_data: *mut c_void,
            out_ref: *mut EventHandlerRef,
        ) -> i32;
        fn RegisterEventHotKey(
            key_code: u32,
            modifiers: u32,
            id: EventHotKeyID,
            target: EventTargetRef,
            options: u32,
            out_ref: *mut EventHotKeyRef,
        ) -> i32;
        fn GetEventParameter(
            event: EventRef,
            name: u32,
            desired_type: u32,
            actual_type: *mut u32,
            buffer_size: usize,
            actual_size: *mut usize,
            data: *mut c_void,
        ) -> i32;
    }

    #[link(name = "ApplicationServices", kind = "framework")]
    unsafe extern "C" {
        fn CGEventTapCreate(
            tap: u32,
            place: u32,
            options: u32,
            events_of_interest: u64,
            callback: extern "C" fn(*mut c_void, u32, *mut c_void, *mut c_void) -> *mut c_void,
            user_info: *mut c_void,
        ) -> *mut c_void;
        fn CGEventGetIntegerValueField(event: *mut c_void, field: u32) -> i64;
    }

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        fn CFMachPortCreateRunLoopSource(
            allocator: *mut c_void,
            port: *mut c_void,
            order: i64,
        ) -> *mut c_void;
        fn CFRunLoopGetCurrent() -> *mut c_void;
        fn CFRunLoopAddSource(run_loop: *mut c_void, source: *mut c_void, mode: *mut c_void);
        static kCFRunLoopCommonModes: *mut c_void;
    }

    // Carbon's well-known numbers.
    const EVENT_CLASS_KEYBOARD: u32 = 0x6b657962; // 'keyb'
    const EVENT_HOT_KEY_PRESSED: u32 = 5;
    const PARAM_DIRECT_OBJECT: u32 = 0x2d2d2d2d; // '----'
    const TYPE_HOT_KEY_ID: u32 = 0x686b6964; // 'hkid'
    const HOTKEY_SIGNATURE: u32 = 0x52444b20; // 'RDK '
    const CMD_KEY: u32 = 0x100;
    const OPTION_KEY: u32 = 0x800;
    const KEY_D: u32 = 2;
    const KEY_R: u32 = 15;

    const KEY_DOWN: u32 = 10;

    extern "C" fn carbon_handler(_next: *mut c_void, event: EventRef, _user: *mut c_void) -> i32 {
        let mut id = EventHotKeyID {
            signature: 0,
            id: 0,
        };
        let status = unsafe {
            GetEventParameter(
                event,
                PARAM_DIRECT_OBJECT,
                TYPE_HOT_KEY_ID,
                std::ptr::null_mut(),
                std::mem::size_of::<EventHotKeyID>(),
                std::ptr::null_mut(),
                &mut id as *mut EventHotKeyID as *mut c_void,
            )
        };
        if status == 0 && id.signature == HOTKEY_SIGNATURE {
            match id.id {
                1 => STOP.store(true, Ordering::Release),
                2 => HUD.store(true, Ordering::Release),
                _ => {}
            }
        }
        0
    }

    /// Double Esc within this window stops everything, like the stop key.
    const DOUBLE_ESC_MS: u64 = 600;
    static LAST_ESC_MS: AtomicU64 = AtomicU64::new(0);

    fn now_ms() -> u64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0)
    }

    extern "C" fn esc_tap(
        _proxy: *mut c_void,
        kind: u32,
        event: *mut c_void,
        _user: *mut c_void,
    ) -> *mut c_void {
        // The tap was disabled by the system (timeout or a human gesture):
        // nothing to do, the system re-enables it by itself.
        if kind == 0xFFFF_FFFE || kind == 0xFFFF_FFFF {
            return event;
        }
        if kind == KEY_DOWN && !event.is_null() {
            let code = unsafe { CGEventGetIntegerValueField(event, 9) };
            if code == 53 {
                let now = now_ms();
                let last = LAST_ESC_MS.swap(now, Ordering::AcqRel);
                if now.saturating_sub(last) <= DOUBLE_ESC_MS {
                    LAST_ESC_MS.store(0, Ordering::Release);
                    STOP.store(true, Ordering::Release);
                }
            }
        }
        event
    }

    /// Installs the hotkeys. Returns how many of the two Carbon keys were
    /// registered; a missing hotkey is not fatal (the menu still works).
    pub fn install() -> usize {
        let target = unsafe { GetApplicationEventTarget() };
        if target.is_null() {
            return 0;
        }
        let spec = EventTypeSpec {
            event_class: EVENT_CLASS_KEYBOARD,
            event_kind: EVENT_HOT_KEY_PRESSED,
        };
        let mut handler: EventHandlerRef = std::ptr::null_mut();
        unsafe {
            let status = InstallEventHandler(
                target,
                carbon_handler,
                1,
                &spec,
                std::ptr::null_mut(),
                &mut handler,
            );
            if status != 0 {
                return 0;
            }
        }
        let mut registered = 0usize;
        for (code, modifiers, id) in [
            (KEY_D, CMD_KEY | OPTION_KEY, 1u32),
            (KEY_R, CMD_KEY | OPTION_KEY, 2u32),
        ] {
            let mut hot: EventHotKeyRef = std::ptr::null_mut();
            let status = unsafe {
                RegisterEventHotKey(
                    code,
                    modifiers,
                    EventHotKeyID {
                        signature: HOTKEY_SIGNATURE,
                        id,
                    },
                    target,
                    0,
                    &mut hot,
                )
            };
            if status == 0 && !hot.is_null() {
                registered += 1;
            }
        }
        // Listen-only tap for the double-Esc stop. Without Accessibility
        // permission CGEventTapCreate returns null and the stop key stays the
        // one global gesture.
        let mask: u64 = 1 << KEY_DOWN;
        let tap = unsafe {
            CGEventTapCreate(
                1, // kCGSessionEventTap
                0, // kCGHeadInsertEventTap
                1, // kCGEventTapOptionListenOnly
                mask,
                esc_tap,
                std::ptr::null_mut(),
            )
        };
        if !tap.is_null() {
            unsafe {
                let source = CFMachPortCreateRunLoopSource(std::ptr::null_mut(), tap, 0);
                if !source.is_null() {
                    let run_loop = CFRunLoopGetCurrent();
                    if !run_loop.is_null() {
                        CFRunLoopAddSource(run_loop, source, kCFRunLoopCommonModes);
                    }
                }
            }
        }
        registered
    }
}

/// Registers the global keys. Call once on the main thread before the loop.
pub fn install() -> usize {
    #[cfg(target_os = "macos")]
    {
        sys::install()
    }
    #[cfg(not(target_os = "macos"))]
    {
        0
    }
}
