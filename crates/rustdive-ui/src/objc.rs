//! AppKit and WebKit through the Objective-C runtime, without a foreign crate.
//!
//! Same reasoning as in `rustdive-menubar/objc.rs`: the runtime is a C library,
//! classes and selectors are pointers, and every call goes through
//! `objc_msgSend`. The one thing that must never be guessed is the signature —
//! on arm64 a wrong one does not fail, it returns nonsense. So each shape gets
//! its own declared function pointer, and the compiler does the ABI.
//!
//! Why a webview and not AppKit widgets: the page is HTML/CSS, which is the only
//! way to get an interface that looks deliberate without pulling a UI toolkit
//! into a project that has no foreign crate at all. It is the same WKWebView
//! Tauri uses on macOS — without Tauri's dependency tree, its CLI and its Node
//! tooling. The price is that everything Tauri gives for free (message bridge,
//! dev server, bundler) is here a few hundred lines of this file.

use std::ffi::{CString, c_char, c_void};

pub type Id = *const c_void;
pub type Sel = *const c_void;

/// kCFStringEncodingUTF8. NSString and CFString are toll-free bridged.
const UTF8: u32 = 0x0800_0100;

/// NSApplicationActivationPolicyRegular: a Dock icon and a real window.
const REGULAR: i64 = 0;

/// Titled | Closable | Miniaturizable | Resizable.
const STYLE: usize = 1 | 2 | 4 | 8;
/// NSBackingStoreBuffered.
const BACKING: usize = 2;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct CGPoint {
    pub x: f64,
    pub y: f64,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct CGSize {
    pub width: f64,
    pub height: f64,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct CGRect {
    pub origin: CGPoint,
    pub size: CGSize,
}

pub const fn rect(x: f64, y: f64, w: f64, h: f64) -> CGRect {
    CGRect {
        origin: CGPoint { x, y },
        size: CGSize {
            width: w,
            height: h,
        },
    }
}

#[link(name = "objc")]
unsafe extern "C" {
    fn objc_getClass(name: *const c_char) -> Id;
    fn sel_registerName(name: *const c_char) -> Sel;
    fn objc_msgSend();
    fn objc_autoreleasePoolPush() -> *mut c_void;
    fn objc_autoreleasePoolPop(pool: *mut c_void);
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFStringCreateWithCString(alloc: *const c_void, cstr: *const c_char, encoding: u32) -> Id;
    fn CFRelease(cf: *const c_void);
}

#[link(name = "AppKit", kind = "framework")]
unsafe extern "C" {
    /// The run loop mode in which a window waits for events.
    static NSDefaultRunLoopMode: Id;
}

#[link(name = "WebKit", kind = "framework")]
unsafe extern "C" {
    /// A symbol from WebKit, and the reason it is here: a framework that nothing
    /// references is dropped by the linker, its classes are never registered, and
    /// `objc_getClass("WKWebView")` returns null while everything else looks
    /// fine. Reading this constant is what keeps the framework in the binary.
    static WKErrorDomain: Id;
}

/// An NSString, released on drop.
///
/// CoreFoundation's release, not `-release`: an NSString created with
/// `CFStringCreateWithCString` is ours and must not also be autoreleased.
pub struct Text(Id);

impl Text {
    pub fn id(&self) -> Id {
        self.0
    }
}

impl Drop for Text {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { CFRelease(self.0) };
        }
    }
}

pub fn text(s: &str) -> Text {
    let Ok(c) = CString::new(s) else {
        return Text(std::ptr::null());
    };
    Text(unsafe { CFStringCreateWithCString(std::ptr::null(), c.as_ptr(), UTF8) })
}

pub fn klasse(name: &str) -> Id {
    let Ok(c) = CString::new(name) else {
        return std::ptr::null();
    };
    unsafe { objc_getClass(c.as_ptr()) }
}

fn sel(name: &str) -> Sel {
    let Ok(c) = CString::new(name) else {
        return std::ptr::null();
    };
    unsafe { sel_registerName(c.as_ptr()) }
}

macro_rules! send {
    ($f:ty, $obj:expr, $name:expr $(, $arg:expr)*) => {{
        let f: $f = unsafe { std::mem::transmute(objc_msgSend as *const ()) };
        #[allow(unused_unsafe)]
        unsafe { f($obj, sel($name) $(, $arg)*) }
    }};
}

/// A method with no arguments, returning an object.
pub fn s_id(obj: Id, name: &str) -> Id {
    send!(unsafe extern "C" fn(Id, Sel) -> Id, obj, name)
}

pub fn s_void(obj: Id, name: &str) {
    send!(unsafe extern "C" fn(Id, Sel), obj, name);
}

pub fn s_bool(obj: Id, name: &str) -> bool {
    send!(unsafe extern "C" fn(Id, Sel) -> i8, obj, name) != 0
}

pub fn s_void_id(obj: Id, name: &str, arg: Id) {
    send!(unsafe extern "C" fn(Id, Sel, Id), obj, name, arg);
}

pub fn s_id_id(obj: Id, name: &str, arg: Id) -> Id {
    send!(unsafe extern "C" fn(Id, Sel, Id) -> Id, obj, name, arg)
}

pub fn s_id_i64_bool(obj: Id, name: &str, a: i64, b: bool) -> Id {
    send!(
        unsafe extern "C" fn(Id, Sel, i64, i8) -> Id,
        obj,
        name,
        a,
        b as i8
    )
}

pub fn s_void_id_id(obj: Id, name: &str, a: Id, b: Id) {
    send!(unsafe extern "C" fn(Id, Sel, Id, Id), obj, name, a, b);
}

/// Reads an NSString-returning getter as Rust text.
///
/// `UTF8String` and not `description`: the former is a plain C string with no
/// lifetime of its own, the latter a formatted one that would also work for
/// numbers and objects this must never accept.
pub fn s_text(obj: Id, name: &str) -> Option<String> {
    let s = s_id(obj, name);
    if s.is_null() {
        return None;
    }
    s_string(s)
}

/// The bytes of an NSString object that is already in hand.
pub fn s_string(s: Id) -> Option<String> {
    if s.is_null() {
        return None;
    }
    let raw = send!(
        unsafe extern "C" fn(Id, Sel) -> *const c_char,
        s,
        "UTF8String"
    );
    if raw.is_null() {
        return None;
    }
    // SAFETY: a NUL-terminated C string owned by the string object, which is
    // alive for the length of this call.
    Some(
        unsafe { std::ffi::CStr::from_ptr(raw) }
            .to_string_lossy()
            .to_string(),
    )
}

thread_local! {
    /// One formatter per thread, made on first use and never freed: the thread
    /// lives as long as the process, and building a formatter per line would cost
    /// more than the line it formats.
    static UHR: std::cell::Cell<Id> = const { std::cell::Cell::new(std::ptr::null()) };
}

/// The local time of day, `12:04:31`, from the system's own formatter.
///
/// Not `SystemTime` arithmetic: without a crate, turning seconds since 1970 into
/// a local hour means hard-coding the platform's timezone rules and its idea of
/// when the clock changes. Foundation has both, and a fixed `HH:mm:ss` is one
/// string and no parsing.
pub fn clock() -> String {
    // Autoreleased objects need a pool; the caller of this is a reader thread
    // that has none.
    let pool = unsafe { objc_autoreleasePoolPush() };
    let text = uhr();
    unsafe { objc_autoreleasePoolPop(pool) };
    text.unwrap_or_else(|| String::from("--:--:--"))
}

fn uhr() -> Option<String> {
    let now = s_id(klasse("NSDate"), "date");
    let formatter = UHR.with(|slot| {
        if !slot.get().is_null() {
            return slot.get();
        }
        let f = s_id(klasse("NSDateFormatter"), "new");
        if f.is_null() {
            return std::ptr::null();
        }
        let fmt = text("HH:mm:ss");
        s_void_id(f, "setDateFormat:", fmt.id());
        slot.set(f);
        f
    });
    s_string(s_id_id(formatter, "stringFromDate:", now))
}

/// `evaluateJavaScript:completionHandler:` — the completion is nil, which the
/// method accepts: the answer is not needed, because the page reports back
/// through its own state.
pub fn run_js(web: Id, code: &str) {
    let js = text(code);
    if js.id().is_null() {
        return;
    }
    send!(
        unsafe extern "C" fn(Id, Sel, Id, Id),
        web,
        "evaluateJavaScript:completionHandler:",
        js.id(),
        std::ptr::null()
    );
}

/// The application, one window, one webview.
pub struct Fenster {
    app: Id,
    window: Id,
    web: Id,
}

impl Fenster {
    /// Opens a window titled `title` with the page at `page` (a file URL).
    ///
    /// Returns `None` when AppKit or WebKit cannot be reached; the caller prints
    /// that instead of showing an empty frame.
    pub fn neu(title: &str, page: &str, width: f64, height: f64) -> Result<Fenster, &'static str> {
        // Read for the linker's sake, see `WKErrorDomain`.
        let _ = unsafe { WKErrorDomain };

        let pool = unsafe { objc_autoreleasePoolPush() };
        let app = s_id(klasse("NSApplication"), "sharedApplication");
        if app.is_null() {
            unsafe { objc_autoreleasePoolPop(pool) };
            return Err("NSApplication is not there");
        }
        s_id_i64_bool(app, "setActivationPolicy:", REGULAR, false);
        // Without this a process that is not launched through LaunchServices has
        // an application object that never finishes starting: the window is
        // created, ordered front, and stays invisible behind everything.
        s_void(app, "finishLaunching");

        let window = s_id(klasse("NSWindow"), "alloc");
        let window = send!(
            unsafe extern "C" fn(Id, Sel, CGRect, usize, usize, i8) -> Id,
            window,
            "initWithContentRect:styleMask:backing:defer:",
            rect(0.0, 0.0, width, height),
            STYLE,
            BACKING,
            false as i8
        );
        if window.is_null() {
            unsafe { objc_autoreleasePoolPop(pool) };
            return Err("NSWindow could not be created");
        }
        let t = text(title);
        s_void_id(window, "setTitle:", t.id());
        s_void(window, "center");
        // Closing the window must not free it: this process keeps the object and
        // asks it for state on every tick.
        send!(
            unsafe extern "C" fn(Id, Sel, i8),
            window,
            "setReleasedWhenClosed:",
            false as i8
        );

        if klasse("WKWebView").is_null() {
            unsafe { objc_autoreleasePoolPop(pool) };
            return Err("WKWebView is not registered (WebKit not loaded)");
        }
        let config = s_id(klasse("WKWebViewConfiguration"), "alloc");
        let config = s_id(config, "init");
        if config.is_null() {
            unsafe { objc_autoreleasePoolPop(pool) };
            return Err("WKWebViewConfiguration could not be created");
        }
        let web = s_id(klasse("WKWebView"), "alloc");
        let web = send!(
            unsafe extern "C" fn(Id, Sel, CGRect, Id) -> Id,
            web,
            "initWithFrame:configuration:",
            rect(0.0, 0.0, width, height),
            config
        );
        if web.is_null() {
            unsafe { objc_autoreleasePoolPop(pool) };
            return Err("WKWebView could not be created");
        }
        // A page on the disk, not a string: a file URL gets relative paths,
        // CSS and JS as files instead of one concatenated blob.
        let path = text(page);
        let file = s_id_id(klasse("NSURL"), "fileURLWithPath:", path.id());
        if !file.is_null() {
            let dir = text(
                std::path::Path::new(page)
                    .parent()
                    .map(|p| p.to_string_lossy().to_string())
                    .unwrap_or_else(|| "/".into())
                    .as_str(),
            );
            let base = s_id_id(klasse("NSURL"), "fileURLWithPath:", dir.id());
            s_void_id_id(web, "loadFileURL:allowingReadAccessToURL:", file, base);
        }

        s_void_id(window, "setContentView:", web);
        send!(
            unsafe extern "C" fn(Id, Sel, i8),
            app,
            "activateIgnoringOtherApps:",
            true as i8
        );
        s_void_id(window, "makeKeyAndOrderFront:", std::ptr::null());

        unsafe { objc_autoreleasePoolPop(pool) };
        Ok(Fenster { app, window, web })
    }

    /// Pushes state into the page.
    pub fn js(&self, code: &str) {
        run_js(self.web, code);
    }

    /// The page's current address, which carries the goal the person submitted.
    pub fn adresse(&self) -> Option<String> {
        let url = s_id(self.web, "URL");
        if url.is_null() {
            return None;
        }
        s_text(url, "absoluteString")
    }

    /// Is the window still open? A closed window means: quit.
    pub fn offen(&self) -> bool {
        s_bool(self.window, "isVisible")
    }

    /// Waits up to `seconds` for an event and processes it.
    ///
    /// A hand-driven loop instead of `[app run]`, so that the caller can push
    /// state between two ticks without a timer object or a block ABI.
    pub fn takt(&self, seconds: f64) {
        let pool = unsafe { objc_autoreleasePoolPush() };
        let until = send!(
            unsafe extern "C" fn(Id, Sel, f64) -> Id,
            klasse("NSDate"),
            "dateWithTimeIntervalSinceNow:",
            seconds
        );
        let event = send!(
            unsafe extern "C" fn(Id, Sel, usize, Id, Id, i8) -> Id,
            self.app,
            "nextEventMatchingMask:untilDate:inMode:dequeue:",
            usize::MAX,
            until,
            unsafe { NSDefaultRunLoopMode },
            true as i8
        );
        if !event.is_null() {
            s_void_id(self.app, "sendEvent:", event);
        }
        s_void(self.app, "updateWindows");
        unsafe { objc_autoreleasePoolPop(pool) };
    }
}
