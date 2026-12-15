//! Reading the Accessibility tree.
//!
//! The AX tree is RustDive's primary channel. A node costs the model around 20
//! tokens, a screen frame around 1200 — which is why this is read and not
//! streamed.
//!
//! Every call is C FFI against ApplicationServices and CoreFoundation. The
//! rules that hold here:
//!
//! - Every returned `CFTypeRef` is released exactly once. Whoever carries an
//!   object past a scope retains it first.
//! - Every type is checked before the cast, and the length of a returned array
//!   is checked against the request — otherwise the role slips into the slot of
//!   the position.
//! - There is a time cap per walk. A hanging app would otherwise block every
//!   call for seconds, and the agent dies of a foreign application.

use std::cell::RefCell;
use std::collections::HashMap;

use rustdive_core::{Node, NodeId, Rect, Scale, SourceError};

type CFTypeRef = *const std::ffi::c_void;
type CFStringRef = *const std::ffi::c_void;
type CFArrayRef = *const std::ffi::c_void;
type CFIndex = isize;
type CFTypeID = usize;
type CFStringEncoding = u32;
type AXUIElementRef = *const std::ffi::c_void;
type AXError = i32;
type Pid = i32;

const UTF8: CFStringEncoding = 0x0800_0100;
const AX_VALUE_CGPOINT: u32 = 1;
const AX_VALUE_CGSIZE: u32 = 2;

/// Cap for a single tree. An AX tree can be cyclic or gigantic; without a limit
/// the process hangs on a single app.
const MAX_DEPTH: usize = 24;
const MAX_NODES: usize = 3000;

/// Time budget per XPC call, in seconds. The system default is several seconds
/// — an app that is not answering right now would make every snapshot useless
/// with that.
const MESSAGING_TIMEOUT: f32 = 0.25;

/// Roles where a look at the actions is not worth it. Deliberately short:
/// `AXGroup` and `AXImage` do **not** belong here — in the Finder 22 of 25
/// nodes are images with a click action (the desktop icons).
fn never_actionable(role: &str) -> bool {
    matches!(role, "AXStaticText" | "AXSeparator" | "AXUnknown")
}

/// An app's menu bar is never the target of a normal task and dominates the
/// tree (Notes: 368 of 413 nodes). It is skipped, so it costs nothing — unless
/// someone asks for it explicitly.
fn skip_subtree(role: &str, include_menus: bool) -> bool {
    !include_menus && role == "AXMenuBar"
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct CGPoint {
    x: f64,
    y: f64,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct CGSize {
    width: f64,
    height: f64,
}

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    pub(crate) fn AXUIElementCreateApplication(pid: Pid) -> AXUIElementRef;
    fn AXUIElementSetMessagingTimeout(element: AXUIElementRef, seconds: f32) -> AXError;
    fn AXUIElementSetAttributeValue(
        element: AXUIElementRef,
        attribute: CFStringRef,
        value: CFTypeRef,
    ) -> AXError;
    fn AXUIElementCopyAttributeValue(
        element: AXUIElementRef,
        attribute: CFStringRef,
        value: *mut CFTypeRef,
    ) -> AXError;
    fn AXUIElementCopyActionNames(element: AXUIElementRef, names: *mut CFArrayRef) -> AXError;
    fn AXUIElementPerformAction(element: AXUIElementRef, action: CFStringRef) -> AXError;
    fn AXUIElementCopyMultipleAttributeValues(
        element: AXUIElementRef,
        attributes: CFArrayRef,
        options: u32,
        values: *mut CFArrayRef,
    ) -> AXError;
    fn AXValueGetValue(value: CFTypeRef, kind: u32, out: *mut std::ffi::c_void) -> u8;
    fn AXValueGetTypeID() -> CFTypeID;
}

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGWindowListCopyWindowInfo(option: u32, relative_to: u32) -> CFArrayRef;
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFRelease(cf: CFTypeRef);
    fn CFRetain(cf: CFTypeRef) -> CFTypeRef;
    fn CFGetTypeID(cf: CFTypeRef) -> CFTypeID;
    fn CFStringGetTypeID() -> CFTypeID;
    fn CFArrayGetTypeID() -> CFTypeID;
    fn CFDictionaryGetTypeID() -> CFTypeID;
    fn CFNumberGetTypeID() -> CFTypeID;
    fn CFBooleanGetTypeID() -> CFTypeID;
    fn CFNullGetTypeID() -> CFTypeID;
    fn CFBooleanGetValue(b: CFTypeRef) -> u8;
    static kCFBooleanTrue: CFTypeRef;
    fn CFArrayGetCount(arr: CFArrayRef) -> CFIndex;
    fn CFArrayGetValueAtIndex(arr: CFArrayRef, idx: CFIndex) -> *const std::ffi::c_void;
    fn CFArrayCreate(
        alloc: CFTypeRef,
        values: *const CFTypeRef,
        num: CFIndex,
        callbacks: *const std::ffi::c_void,
    ) -> CFArrayRef;
    fn CFDictionaryGetValue(dict: CFTypeRef, key: CFTypeRef) -> *const std::ffi::c_void;
    fn CFNumberGetValue(num: CFTypeRef, kind: i32, out: *mut std::ffi::c_void) -> u8;
    fn CFStringGetLength(s: CFStringRef) -> CFIndex;
    fn CFStringCreateWithCString(
        alloc: CFTypeRef,
        cstr: *const std::os::raw::c_char,
        encoding: CFStringEncoding,
    ) -> CFStringRef;
    fn CFStringGetMaximumSizeForEncoding(length: CFIndex, encoding: CFStringEncoding) -> CFIndex;
    fn CFStringGetCString(
        s: CFStringRef,
        buffer: *mut std::os::raw::c_char,
        size: CFIndex,
        encoding: CFStringEncoding,
    ) -> u8;
}

#[link(name = "System")]
unsafe extern "C" {
    fn proc_pidpath(pid: i32, buffer: *mut std::ffi::c_void, buffersize: u32) -> i32;
}

// ------------------------------------------------------------- CF ownership

/// A CFTypeRef that is released on drop.
pub struct Cf(CFTypeRef);

// SAFETY: a CFTypeRef is a reference-counted, immutable handle. The
// Accessibility functions we call on it are allowed from any thread according
// to Apple's documentation; they do not demand the main thread like AppKit
// interface classes do. The service that shares these handles keeps them
// behind a mutex and thereby lets at most one thread access them at a time.
// Without that assurance the daemon would either block one client at a time (a
// silent client stalls it for two minutes) or would have to reconnect on every
// request — that is, pay exactly the cost it is meant to avoid.
unsafe impl Send for Cf {}

impl Cf {
    fn new(p: CFTypeRef) -> Option<Self> {
        if p.is_null() { None } else { Some(Cf(p)) }
    }

    /// A second reference to the same object.
    ///
    /// For handles the caller may hold while the tree they came from is already
    /// gone.
    pub(crate) fn retained(&self) -> Cf {
        // SAFETY: self holds a reference; CFRetain raises the counter.
        unsafe { CFRetain(self.0) };
        Cf(self.0)
    }

    unsafe fn create(s: CFStringRef) -> Option<Self> {
        Self::new(s)
    }

    pub(crate) fn raw(&self) -> CFTypeRef {
        self.0
    }

    fn type_id(&self) -> CFTypeID {
        // SAFETY: self.0 is a valid, held CFTypeRef.
        unsafe { CFGetTypeID(self.0) }
    }

    fn as_string(&self) -> Option<String> {
        // SAFETY: the type is checked before the cast.
        unsafe {
            if CFGetTypeID(self.0) != CFStringGetTypeID() {
                return None;
            }
            cfstring_to_rust(self.0)
        }
    }

    fn as_bool(&self) -> Option<bool> {
        // SAFETY: the type is checked before the cast.
        unsafe {
            if CFGetTypeID(self.0) != CFBooleanGetTypeID() {
                return None;
            }
            Some(CFBooleanGetValue(self.0) != 0)
        }
    }

    /// Elements are retained and released one by one. Mandatory as soon as they
    /// are to outlive the array: `CFArrayGetValueAtIndex` hands out unowned
    /// pointers, and an array that leaves the scope releases its contents with
    /// it.
    fn as_array_owned(&self) -> Option<Vec<Cf>> {
        // SAFETY: type check before the cast, exactly one CFRetain per element
        // and exactly one CFRelease through `Cf`.
        unsafe {
            if CFGetTypeID(self.0) != CFArrayGetTypeID() {
                return None;
            }
            let arr = self.0 as CFArrayRef;
            let n = CFArrayGetCount(arr);
            if n <= 0 || n > 20_000 {
                return Some(Vec::new());
            }
            let mut out = Vec::with_capacity(n as usize);
            for i in 0..n {
                let p = CFArrayGetValueAtIndex(arr, i);
                if p.is_null() {
                    continue;
                }
                CFRetain(p);
                if let Some(owned) = Cf::new(p) {
                    out.push(owned);
                }
            }
            Some(out)
        }
    }
}

impl Drop for Cf {
    fn drop(&mut self) {
        // SAFETY: we hold exactly one reference to this object.
        unsafe { CFRelease(self.0) }
    }
}

pub(crate) unsafe fn cfstring_to_rust(s: CFStringRef) -> Option<String> {
    // SAFETY: s is a valid CFString; the buffer size is computed from the
    // actual length, not guessed.
    unsafe {
        let len = CFStringGetLength(s);
        if len <= 0 {
            return Some(String::new());
        }
        let max = CFStringGetMaximumSizeForEncoding(len, UTF8) + 1;
        if max <= 1 || max > 8 * 1024 * 1024 {
            return None;
        }
        let mut buf = vec![0u8; max as usize];
        let ok = CFStringGetCString(s, buf.as_mut_ptr() as *mut _, max, UTF8);
        if ok == 0 {
            return None;
        }
        let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
        String::from_utf8(buf[..end].to_vec()).ok()
    }
}

fn blank(n: usize) -> Vec<Option<Cf>> {
    (0..n).map(|_| None).collect()
}

pub(crate) unsafe fn cfstring(name: &str) -> Option<Cf> {
    // SAFETY: CString is null-terminated, the string is copied.
    unsafe {
        let c = std::ffi::CString::new(name).ok()?;
        Cf::create(CFStringCreateWithCString(
            std::ptr::null(),
            c.as_ptr(),
            UTF8,
        ))
    }
}

unsafe fn attr(element: AXUIElementRef, name: &str) -> Option<Cf> {
    unsafe {
        let key = cfstring(name)?;
        let mut value: CFTypeRef = std::ptr::null();
        let err = AXUIElementCopyAttributeValue(element, key.raw(), &mut value);
        if err != 0 {
            return None;
        }
        Cf::new(value)
    }
}

unsafe fn attr_string(element: AXUIElementRef, name: &str) -> Option<String> {
    unsafe { attr(element, name).and_then(|v| v.as_string()) }
}

/// Reads several attributes in ONE XPC round trip.
///
/// Every single `AXUIElementCopyAttributeValue` is a Mach round trip to the
/// other app. With six attributes and 400 nodes that is 2400 round trips
/// instead of 400 — measured on a Notes window: 400 ms against 32 ms.
unsafe fn attr_bulk(element: AXUIElementRef, names: &[&str]) -> Vec<Option<Cf>> {
    unsafe {
        let mut keys: Vec<CFTypeRef> = Vec::with_capacity(names.len());
        let mut owned: Vec<Cf> = Vec::with_capacity(names.len());

        for name in names {
            if let Some(key) = cfstring(name) {
                keys.push(key.raw());
                owned.push(key);
            }
        }
        if keys.is_empty() {
            return blank(names.len());
        }

        // Null callbacks mean: the array does not hold its elements. That is
        // right here, because `owned` holds them for the duration of the call.
        let arr = CFArrayCreate(
            std::ptr::null(),
            keys.as_ptr(),
            keys.len() as CFIndex,
            std::ptr::null(),
        );
        let Some(arr) = Cf::new(arr) else {
            return blank(names.len());
        };

        // 0 = stop on error, and it is the right one here: measured on the same
        // window, eleven attributes answered in full with 0 and failed outright
        // with -25205 under `kAXCopyMultipleAttributeOptionsIgnoreErrors`. The
        // length check below is what makes 0 safe — a short array means the slots
        // are shifted, and shifted slots are worse than no answer.
        let mut values: CFArrayRef = std::ptr::null();
        let err = AXUIElementCopyMultipleAttributeValues(element, arr.raw(), 0, &mut values);
        if err != 0 {
            return blank(names.len());
        }
        let Some(values) = Cf::new(values) else {
            return blank(names.len());
        };
        let Some(items) = values.as_array_owned() else {
            return blank(names.len());
        };

        // Fewer values than attributes: then the slots are shifted and a role
        // would stand where a position is expected. Better to deliver nothing
        // than wrong types.
        if items.len() != names.len() {
            return blank(names.len());
        }

        let mut out = blank(names.len());
        for (i, item) in items.into_iter().enumerate() {
            if item.type_id() != CFNullGetTypeID() {
                out[i] = Some(item);
            }
        }
        out
    }
}

unsafe fn children(element: AXUIElementRef) -> Vec<Cf> {
    unsafe {
        attr(element, "AXChildren")
            .and_then(|v| v.as_array_owned())
            .unwrap_or_default()
    }
}

unsafe fn actions_of(element: AXUIElementRef) -> Vec<String> {
    unsafe {
        let mut names: CFArrayRef = std::ptr::null();
        if AXUIElementCopyActionNames(element, &mut names) != 0 {
            return Vec::new();
        }
        let Some(arr) = Cf::new(names) else {
            return Vec::new();
        };
        let Some(items) = arr.as_array_owned() else {
            return Vec::new();
        };
        // Not everything in this array is an action name: custom actions arrive
        // as the `description` of their `NSMenuItem`. Kept out here, at the one
        // boundary where they enter, so that no consumer has to know — the dump
        // reads like a list of actions again, and the gate never sees prose.
        items
            .into_iter()
            .filter_map(|c| c.as_string())
            .filter(|a| rustdive_core::gate::is_ax_action(a))
            .collect()
    }
}

unsafe fn axvalue_point(cf: &Cf) -> Option<(f64, f64)> {
    unsafe {
        if cf.type_id() != AXValueGetTypeID() {
            return None;
        }
        let mut p = CGPoint::default();
        let ok = AXValueGetValue(
            cf.raw(),
            AX_VALUE_CGPOINT,
            &mut p as *mut _ as *mut std::ffi::c_void,
        );
        if ok == 0 { None } else { Some((p.x, p.y)) }
    }
}

unsafe fn axvalue_size(cf: &Cf) -> Option<(f64, f64)> {
    unsafe {
        if cf.type_id() != AXValueGetTypeID() {
            return None;
        }
        let mut s = CGSize::default();
        let ok = AXValueGetValue(
            cf.raw(),
            AX_VALUE_CGSIZE,
            &mut s as *mut _ as *mut std::ffi::c_void,
        );
        if ok == 0 {
            None
        } else {
            Some((s.width, s.height))
        }
    }
}

fn app_path(pid: Pid) -> String {
    let mut buf = vec![0u8; 4096];
    // SAFETY: buffer and length fit together.
    let n = unsafe {
        proc_pidpath(
            pid,
            buf.as_mut_ptr() as *mut std::ffi::c_void,
            buf.len() as u32,
        )
    };
    if n <= 0 {
        return format!("pid:{pid}");
    }
    let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    String::from_utf8_lossy(&buf[..end]).to_string()
}

// ------------------------------------------------------------- window list

const KCG_WINDOW_LAYER: &str = "kCGWindowLayer";
const KCG_WINDOW_OWNER_PID: &str = "kCGWindowOwnerPID";
const KCG_WINDOW_OWNER_NAME: &str = "kCGWindowOwnerName";
const KCG_WINDOW_BOUNDS: &str = "kCGWindowBounds";
const CG_WINDOW_LIST_ON_SCREEN_ONLY: u32 = 1;
const CG_WINDOW_LIST_EXCLUDE_DESKTOP: u32 = 1 << 4;
const CF_NUMBER_SINT32: i32 = 3;
const CF_NUMBER_FLOAT64: i32 = 6;

/// The frontmost application, determined through the window list.
///
/// The direct way — `AXFocusedApplication` on the systemwide element — reports
/// kAXErrorAttributeUnsupported on this system. The window list is the better
/// anchor anyway: it is sorted from front to back, and the first normal window
/// (layer 0) belongs to the app the user is looking at.
unsafe fn frontmost_app() -> Option<(Pid, String)> {
    unsafe {
        let list = Cf::new(CGWindowListCopyWindowInfo(
            CG_WINDOW_LIST_ON_SCREEN_ONLY | CG_WINDOW_LIST_EXCLUDE_DESKTOP,
            0,
        ))?;

        for w in list.as_array_owned()? {
            let (Some(layer), Some(pid)) = (
                dict_i32(&w, KCG_WINDOW_LAYER),
                dict_i32(&w, KCG_WINDOW_OWNER_PID),
            ) else {
                continue;
            };
            if layer != 0 || pid <= 0 || pid == std::process::id() as Pid {
                continue;
            }
            if !is_real_window(dict_size(&w, KCG_WINDOW_BOUNDS)) {
                continue;
            }
            let name = dict_string(&w, KCG_WINDOW_OWNER_NAME).unwrap_or_default();
            return Some((pid, name));
        }
        None
    }
}

unsafe fn dict_value(dict: &Cf, key: &str) -> Option<CFTypeRef> {
    unsafe {
        if dict.type_id() != CFDictionaryGetTypeID() {
            return None;
        }
        let key = cfstring(key)?;
        let v = CFDictionaryGetValue(dict.raw(), key.raw());
        if v.is_null() { None } else { Some(v) }
    }
}

unsafe fn dict_i32(dict: &Cf, key: &str) -> Option<i32> {
    unsafe {
        let v = dict_value(dict, key)?;
        if CFGetTypeID(v) != CFNumberGetTypeID() {
            return None;
        }
        let mut out: i32 = 0;
        let ok = CFNumberGetValue(
            v,
            CF_NUMBER_SINT32,
            &mut out as *mut _ as *mut std::ffi::c_void,
        );
        if ok == 0 { None } else { Some(out) }
    }
}

/// Width and height of a window from `kCGWindowBounds`, in points.
///
/// The nested dictionary is borrowed from the outer one and is *not* wrapped in
/// `Cf`: that type releases what it holds, and a borrowed value released here
/// took the service down on the first call. The raw pointer lives as long as the
/// window info it came from, which is the whole of this call.
///
/// `CF_NUMBER_FLOAT64`, because bounds are doubles: asking for an SInt32 writes
/// four bytes into an eight-byte slot and leaves a denormal behind.
unsafe fn dict_size(dict: &Cf, key: &str) -> Option<(f64, f64)> {
    unsafe {
        let bounds = dict_value(dict, key)?;
        if CFGetTypeID(bounds) != CFDictionaryGetTypeID() {
            return None;
        }
        let key_w = cfstring("Width")?;
        let key_h = cfstring("Height")?;
        let (mut w, mut h): (f64, f64) = (0.0, 0.0);
        let num_w = CFDictionaryGetValue(bounds, key_w.raw());
        let num_h = CFDictionaryGetValue(bounds, key_h.raw());
        if num_w.is_null() || num_h.is_null() {
            return None;
        }
        if CFGetTypeID(num_w) != CFNumberGetTypeID() || CFGetTypeID(num_h) != CFNumberGetTypeID() {
            return None;
        }
        let ok_w = CFNumberGetValue(
            num_w,
            CF_NUMBER_FLOAT64,
            &mut w as *mut _ as *mut std::ffi::c_void,
        );
        let ok_h = CFNumberGetValue(
            num_h,
            CF_NUMBER_FLOAT64,
            &mut h as *mut _ as *mut std::ffi::c_void,
        );
        if ok_w == 0 || ok_h == 0 {
            return None;
        }
        Some((w, h))
    }
}

/// Below this a window is not a window somebody works in.
///
/// Measured with Stage Manager on: the window list carries "App Icon Window"
/// (66x82) and "Gesture Blocking Overlay" (110x148) at layer 0, owned by
/// WindowManager. The window list is sorted, so the first entry then reads as the
/// frontmost app — and every app was reported as WindowManager: the picker in the
/// window offered it as a target, and the guard on `type` would have refused a
/// correctly named app. Real windows are far larger.
const MIN_WINDOW_W: f64 = 200.0;
const MIN_WINDOW_H: f64 = 150.0;

fn is_real_window(size: Option<(f64, f64)>) -> bool {
    match size {
        Some((w, h)) => w >= MIN_WINDOW_W && h >= MIN_WINDOW_H,
        // No size is no evidence of a window.
        None => false,
    }
}

unsafe fn dict_string(dict: &Cf, key: &str) -> Option<String> {
    unsafe {
        let v = dict_value(dict, key)?;
        if CFGetTypeID(v) != CFStringGetTypeID() {
            return None;
        }
        cfstring_to_rust(v as CFStringRef)
    }
}

// ------------------------------------------------------------------- walk

/// Where the time goes. Without this split one optimizes the walk while the
/// fixed costs eat the budget.
#[derive(Debug, Clone, Copy, Default)]
pub struct Timings {
    pub frontmost_ms: f64,
    pub create_ms: f64,
    pub windows_ms: f64,
    pub walk_ms: f64,
}

/// Which windows a walk reads.
///
/// A person works in one window. Reading every window of an app reads state
/// nobody is asking about, and it is not free: measured on seven Finder windows,
/// the walk hit the node cap at 3000 nodes and took 1462 ms — for a tree that was
/// incomplete at the end anyway. Reading the focused window is the same question
/// an agent actually has, and it is the question that fits in a stream.
///
/// The scope has to be decided in ONE place: `resolve` names a node and `press`
/// looks that node up again in a fresh walk, so two different scopes mean an
/// answer that cannot be found.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum WindowScope {
    /// The window that has the focus, or every window when there is none.
    #[default]
    Focused,
    /// Every window of the app.
    All,
}

/// Result of a walk.
pub struct AxTree {
    pub app_id: String,
    pub pid: Pid,
    pub nodes: Vec<Node>,
    /// Was cut off by the depth or node cap?
    pub truncated: bool,
    /// Did an element die or fail to answer during the walk? An incomplete tree
    /// must not count as complete — otherwise one hashes half an interface and
    /// reports green.
    pub degraded: bool,
    pub depth_reached: usize,
    /// How many windows the app has.
    pub windows: usize,
    /// How many of them this walk read. `windows_read < windows` is not a defect
    /// and not an accident: it is the scope, stated.
    pub windows_read: usize,
    /// Nodes without a role and without area: pure logic nodes, not a defect.
    pub blank: usize,
    pub timings: Timings,
}

// `AXChildren` travels with the rest on purpose. It was a separate call per
// element, and that call was a Mach round trip of its own: three round trips per
// node became two. Measured nine times on the same 989-node window: p50 107.8 ms
// before, 75.7 ms after, min 96.8 -> 72.8.
const ATTRS: [&str; 11] = [
    "AXRole",
    "AXSubrole",
    "AXTitle",
    "AXDescription",
    "AXValue",
    "AXIdentifier",
    "AXPosition",
    "AXSize",
    "AXEnabled",
    "AXFocused",
    "AXChildren",
];
const A_ROLE: usize = 0;
const A_SUBROLE: usize = 1;
const A_TITLE: usize = 2;
const A_DESC: usize = 3;
const A_VALUE: usize = 4;
const A_IDENTIFIER: usize = 5;
const A_POSITION: usize = 6;
const A_SIZE: usize = 7;
const A_ENABLED: usize = 8;
const A_FOCUSED: usize = 9;
const A_CHILDREN: usize = 10;

pub fn capture_tree(scale: Scale) -> Result<AxTree, SourceError> {
    let t0 = std::time::Instant::now();
    // SAFETY: a pure query of the window list.
    let (pid, _) = unsafe { frontmost_app() }
        .ok_or_else(|| SourceError::Os("no window readable in the front list".into()))?;
    let frontmost_ms = t0.elapsed().as_secs_f64() * 1000.0;

    let mut tree = capture_tree_for_pid(pid, scale)?;
    tree.timings.frontmost_ms = frontmost_ms;
    Ok(tree)
}

/// Reads the tree of a particular application.
///
/// For tests this is the only usable way: a test that brings the app to the
/// front changes the state it wants to measure.
pub fn capture_tree_for_pid(pid: Pid, scale: Scale) -> Result<AxTree, SourceError> {
    capture_with_options(pid, scale, false)
}

/// An open connection to one application.
///
/// The reason RustDive has to be a service and not a CLI: the first AX call to
/// an app builds a Mach connection and costs around 34 ms measured. Every
/// further call in the same process costs 0.3 ms. In the CLI one pays the setup
/// on every start, in the daemon once per app.
/// A held AX handle together with a description of whom it meant.
///
/// The handle alone is not enough: macOS reuses the identifier of a vanished
/// element, and the same pointer then names a different element. Measured on a
/// Finder window with 2157 nodes: directly after the capture 697 of 697 handles
/// matched their node, a few hundred milliseconds later the handle for the radio
/// button named an `AXOutline`. Role and label are the cheapest proof that the
/// handle still means the same node.
struct Held {
    el: Cf,
    role: String,
    label: String,
}

/// Does this handle still mean the node with this role and label?
fn still_means(el: &Cf, role: &str, label: &str) -> bool {
    let jetzt_role = unsafe { attr_string(el.raw(), "AXRole") }.unwrap_or_default();
    if jetzt_role != role {
        return false;
    }
    let jetzt_label = unsafe {
        attr_string(el.raw(), "AXTitle")
            .filter(|t| !t.is_empty())
            .or_else(|| attr_string(el.raw(), "AXDescription"))
    }
    .unwrap_or_default();
    jetzt_label == label
}

pub struct AppHandle {
    pid: Pid,
    app: Cf,
    app_id: String,
    scale: Scale,
    /// The elements of the last walk, by node ID.
    ///
    /// Keeping them here is the whole point: a press that already knows the node
    /// would otherwise find it in the tree a second time — 85 ms measured at 124
    /// nodes, for a handle the first walk already had in hand.
    ///
    /// The map is replaced on every walk, not extended: an element from an old
    /// state points at something the caller no longer means.
    /// A `RefCell`, because `capture` works with `&self` and the callers hold a
    /// shared handle.
    last_elements: RefCell<HashMap<u64, Held>>,
}

impl AppHandle {
    /// Opens the connection. This is the expensive part.
    pub fn attach(pid: Pid, scale: Scale) -> Result<Self, SourceError> {
        // SAFETY: pure construction plus setting the timeout.
        unsafe {
            let app_id = app_path(pid);
            let app = Cf::new(AXUIElementCreateApplication(pid))
                .ok_or_else(|| SourceError::Os("app element cannot be created".into()))?;
            AXUIElementSetMessagingTimeout(app.raw(), MESSAGING_TIMEOUT);
            Ok(AppHandle {
                pid,
                app,
                app_id,
                scale,
                last_elements: RefCell::new(HashMap::new()),
            })
        }
    }

    pub fn pid(&self) -> Pid {
        self.pid
    }

    pub fn app_id(&self) -> &str {
        &self.app_id
    }

    /// Reads the tree over the existing connection, focused window only.
    pub fn capture(&self) -> Result<AxTree, SourceError> {
        self.capture_scoped(false, WindowScope::Focused)
    }

    /// Reads every window of the app.
    pub fn capture_all(&self) -> Result<AxTree, SourceError> {
        self.capture_scoped(false, WindowScope::All)
    }

    pub fn capture_with_options(&self, include_menus: bool) -> Result<AxTree, SourceError> {
        self.capture_scoped(include_menus, WindowScope::Focused)
    }

    pub fn capture_scoped(
        &self,
        include_menus: bool,
        scope: WindowScope,
    ) -> Result<AxTree, SourceError> {
        let mut timings = Timings::default();
        let mut elements = HashMap::new();
        // SAFETY: the handle holds the app connection for its lifetime.
        let tree = unsafe {
            read_windows(
                self,
                include_menus,
                scope,
                &mut timings,
                None,
                &mut None,
                &mut elements,
            )
        };

        // The last walk is the only one whose handles count. After a failure
        // nothing stays behind: half trees are no foundation.
        match tree {
            Ok(t) => {
                *self.last_elements.borrow_mut() = elements;
                Ok(t)
            }
            Err(e) => {
                self.last_elements.borrow_mut().clear();
                Err(e)
            }
        }
    }
}

/// Like `capture_tree_for_pid`, but with switches for special cases.
pub fn capture_with_options(
    pid: Pid,
    scale: Scale,
    include_menus: bool,
) -> Result<AxTree, SourceError> {
    AppHandle::attach(pid, scale)?.capture_with_options(include_menus)
}

/// Every window of an app, for the views that ask for everything.
pub fn capture_all_for_pid(pid: Pid, scale: Scale) -> Result<AxTree, SourceError> {
    AppHandle::attach(pid, scale)?.capture_all()
}

unsafe fn read_windows(
    handle: &AppHandle,
    include_menus: bool,
    scope: WindowScope,
    timings: &mut Timings,
    want: Option<NodeId>,
    found: &mut Option<Cf>,
    elements: &mut HashMap<u64, Held>,
) -> Result<AxTree, SourceError> {
    let app = &handle.app;
    let app_id = handle.app_id.clone();
    let scale = handle.scale;
    let pid = handle.pid;

    // SAFETY: all pointers come from ApplicationServices and are either
    // released exactly once through `Cf` or are retained.
    unsafe {
        // Windows are the scope: a node ID only counts within a window,
        // otherwise the same buttons collide across two windows.
        let t_windows = std::time::Instant::now();
        let windows = attr(app.raw(), "AXWindows")
            .and_then(|v| v.as_array_owned())
            .unwrap_or_default();
        timings.windows_ms = t_windows.elapsed().as_secs_f64() * 1000.0;
        let windows_len = windows.len();

        // One extra call, and only for the scope that needs it: the focused
        // window is the one the person is looking at. Without a focused window —
        // the Dock, a menu bar app, an app whose window was just closed — the
        // scope falls back to every window rather than to none, because a caller
        // that gets an empty tree cannot tell why.
        let windows = match scope {
            WindowScope::All => windows,
            WindowScope::Focused => match attr(app.raw(), "AXFocusedWindow").and_then(|v| {
                // The attribute is an element, not an array.
                Cf::new({
                    CFRetain(v.raw());
                    v.raw()
                })
            }) {
                Some(focused) => vec![focused],
                None => windows,
            },
        };

        // No windows is no defect: the Dock and menu bar apps simply have none.
        let roots: Vec<(String, Cf)> = if windows.is_empty() {
            vec![(
                "app".to_string(),
                Cf::new({
                    CFRetain(app.raw());
                    app.raw()
                })
                .expect("app is retained"),
            )]
        } else {
            windows
                .into_iter()
                .enumerate()
                .map(|(i, w)| {
                    let title = attr_string(w.raw(), "AXTitle")
                        .filter(|t| !t.is_empty())
                        .unwrap_or_else(|| format!("win:{i}"));
                    (title, w)
                })
                .collect()
        };

        let t_walk = std::time::Instant::now();
        let window_count = windows_len;
        let roots_count = roots.len();
        let mut nodes = Vec::new();
        let mut truncated = false;
        let mut depth_reached = 0usize;
        let mut blank = 0usize;
        for (scope, root) in &roots {
            let mut path: Vec<u32> = Vec::new();
            walk(
                root.raw(),
                1,
                &app_id,
                scope,
                scale,
                include_menus,
                &mut path,
                &mut nodes,
                &mut truncated,
                &mut depth_reached,
                &mut blank,
                want,
                found,
                elements,
            );
            if nodes.len() >= MAX_NODES {
                truncated = true;
                break;
            }
        }

        if nodes.is_empty() {
            return Err(SourceError::Os(format!(
                "{app_id} ({pid}) returns no tree; AXWindows={window_count}",
            )));
        }

        Ok(AxTree {
            app_id,
            pid,
            nodes,
            truncated,
            // A cut-off tree is incomplete. Nodes without a role and without
            // area, by contrast, are normal and are only counted.
            degraded: truncated,
            depth_reached,
            windows: window_count,
            windows_read: roots_count,
            blank,
            timings: Timings {
                walk_ms: t_walk.elapsed().as_secs_f64() * 1000.0,
                ..*timings
            },
        })
    }
}

#[allow(clippy::too_many_arguments)]
unsafe fn walk(
    element: AXUIElementRef,
    depth: usize,
    app_id: &str,
    scope: &str,
    scale: Scale,
    include_menus: bool,
    path: &mut Vec<u32>,
    out: &mut Vec<Node>,
    truncated: &mut bool,
    depth_reached: &mut usize,
    blank: &mut usize,
    want: Option<NodeId>,
    found: &mut Option<Cf>,
    elements: &mut HashMap<u64, Held>,
) {
    if depth > MAX_DEPTH || out.len() >= MAX_NODES {
        *truncated = true;
        return;
    }
    *depth_reached = (*depth_reached).max(depth);

    // SAFETY: element came from a held array or is the retained root.
    unsafe {
        let vals = attr_bulk(element, &ATTRS);

        let role = vals[A_ROLE]
            .as_ref()
            .and_then(|c| c.as_string())
            .unwrap_or_default();

        if skip_subtree(&role, include_menus) {
            return;
        }

        let position = vals[A_POSITION].as_ref().and_then(|c| axvalue_point(c));

        let bounds = match (
            position,
            vals[A_SIZE].as_ref().and_then(|c| axvalue_size(c)),
        ) {
            (Some((x, y)), Some((w, h))) => Rect::new(x, y, w, h).from_logical(scale),
            _ => Rect::new(0.0, 0.0, 0.0, 0.0),
        };

        let title = vals[A_TITLE].as_ref().and_then(|c| c.as_string());
        let desc = vals[A_DESC].as_ref().and_then(|c| c.as_string());
        let label = title
            .filter(|s| !s.is_empty())
            .or_else(|| desc.filter(|s| !s.is_empty()))
            .unwrap_or_default();

        let actions = if never_actionable(&role) {
            Vec::new()
        } else {
            actions_of(element)
        };

        if role.is_empty() && bounds.area() == 0.0 {
            // A pure logic node. Not emitted, but descended into — otherwise
            // the subtree below it is lost.
            *blank += 1;
        } else {
            let id = NodeId::derive(app_id, scope, &role, &label, path);
            let actionable = !actions.is_empty();
            out.push(Node {
                id,
                subrole: vals[A_SUBROLE]
                    .as_ref()
                    .and_then(|c| c.as_string())
                    .unwrap_or_default(),
                role,
                label,
                value: vals[A_VALUE]
                    .as_ref()
                    .and_then(|c| c.as_string())
                    .unwrap_or_default(),
                identifier: vals[A_IDENTIFIER]
                    .as_ref()
                    .and_then(|c| c.as_string())
                    .unwrap_or_default(),
                bounds,
                actions,
                enabled: vals[A_ENABLED]
                    .as_ref()
                    .and_then(|c| c.as_bool())
                    .unwrap_or(true),
                focused: vals[A_FOCUSED]
                    .as_ref()
                    .and_then(|c| c.as_bool())
                    .unwrap_or(false),
            });

            // Every element that carries an action is taken along — the handle
            // is in hand here, and finding it again later through the node ID
            // would be a second walk (85 ms measured at 124 nodes). One CFRetain
            // per node, by contrast, costs nothing.
            if actionable {
                CFRetain(element);
                if let Some(held) = Cf::new(element) {
                    let (role, label) = out
                        .last()
                        .map(|n| (n.role.clone(), n.label.clone()))
                        .unwrap_or_default();
                    elements.insert(
                        id.0,
                        Held {
                            el: held,
                            role,
                            label,
                        },
                    );
                }
            }

            // If a target is being searched for: hold this element here as
            // well. `press_dry` and `element_for` only need one of them.
            if let Some(goal) = want
                && found.is_none()
                && id == goal
            {
                CFRetain(element);
                *found = Cf::new(element);
            }
        }

        // The children came with the bulk read. When that read fails wholesale it
        // returns nothing at all, and taking that as "no children" would turn a
        // 989-node tree into a single node without an error anywhere — so the one
        // case pays for the separate round trip it used to always pay for. A leaf
        // is not that case: a leaf answers null for its children while its role is
        // perfectly readable.
        let bulk_failed = vals.iter().all(|v| v.is_none());
        let kids = match (&vals[A_CHILDREN], bulk_failed) {
            (Some(v), _) => v.as_array_owned().unwrap_or_default(),
            (None, true) => children(element),
            (None, false) => Vec::new(),
        };
        for (i, kid) in kids.iter().enumerate() {
            if out.len() >= MAX_NODES {
                *truncated = true;
                return;
            }
            path.push(i as u32);
            walk(
                kid.raw(),
                depth + 1,
                app_id,
                scope,
                scale,
                include_menus,
                path,
                out,
                truncated,
                depth_reached,
                blank,
                want,
                found,
                elements,
            );
            path.pop();
        }
    }
}

/// Turns on the full Accessibility tree of a Chromium/Electron app.
///
/// Without this attribute Electron apps deliver only a shell — measured on one:
/// a single node although the app showed a window full of content. The attribute
/// can be set from outside; the app has to do nothing for it.
pub fn enable_manual_accessibility(pid: Pid) -> bool {
    // SAFETY: app is retained, the attribute is a known switch.
    unsafe {
        let Some(app) = Cf::new(AXUIElementCreateApplication(pid)) else {
            return false;
        };
        AXUIElementSetMessagingTimeout(app.raw(), MESSAGING_TIMEOUT);
        set_true(app.raw(), "AXManualAccessibility")
    }
}

unsafe fn set_true(element: AXUIElementRef, name: &str) -> bool {
    unsafe {
        let Some(key) = cfstring(name) else {
            return false;
        };
        AXUIElementSetAttributeValue(element, key.raw(), kCFBooleanTrue) == 0
    }
}

/// The PID of the frontmost application. For postconditions that do not become
/// visible in the tree of the target app — a Dock click changes the focus, not
/// the Dock.
pub fn frontmost_pid() -> Option<Pid> {
    // SAFETY: a pure query of the window list.
    unsafe { frontmost_app().map(|(pid, _)| pid) }
}

/// The apps that have a normal window on screen, front to back.
///
/// From the same list `frontmost_app` reads, and for the same reason: the window
/// list is ordered, so the first entry is the app the user is looking at. A
/// picker in the window needs exactly this — which app a goal would go to, and
/// which others are there — without an app of the same name appearing twice
/// because it owns three windows.
pub fn apps() -> Vec<(Pid, String)> {
    // SAFETY: a pure query of the window list.
    let raw = unsafe {
        let Some(list) = Cf::new(CGWindowListCopyWindowInfo(
            CG_WINDOW_LIST_ON_SCREEN_ONLY | CG_WINDOW_LIST_EXCLUDE_DESKTOP,
            0,
        )) else {
            return Vec::new();
        };
        let Some(windows) = list.as_array_owned() else {
            return Vec::new();
        };
        let mut out: Vec<(Pid, String)> = Vec::new();
        for w in windows {
            let (Some(layer), Some(pid)) = (
                dict_i32(&w, KCG_WINDOW_LAYER),
                dict_i32(&w, KCG_WINDOW_OWNER_PID),
            ) else {
                continue;
            };
            // Own windows only in the list, not as targets: this program appears
            // in the window list like any other app, and a picker that offers
            // itself is a loop nobody wants.
            if layer != 0 || pid <= 0 || pid == std::process::id() as Pid {
                continue;
            }
            // Stage Manager's icon windows and gesture overlays are layer 0 and
            // would otherwise take the first place — see `MIN_WINDOW_W`.
            if !is_real_window(dict_size(&w, KCG_WINDOW_BOUNDS)) {
                continue;
            }
            out.push((
                pid,
                dict_string(&w, KCG_WINDOW_OWNER_NAME).unwrap_or_default(),
            ));
        }
        out
    };
    unique_apps(raw)
}

/// First occurrence wins, which keeps the front-to-back order.
fn unique_apps(entries: Vec<(Pid, String)>) -> Vec<(Pid, String)> {
    let mut seen = std::collections::HashSet::new();
    entries
        .into_iter()
        .filter(|(pid, _)| seen.insert(*pid))
        .collect()
}

/// Diagnostics only: is there an AX connection at all?
pub fn has_accessibility() -> bool {
    // SAFETY: a pure status query through the window list, not through
    // AXFocusedApplication (which is not supported on this system).
    unsafe { frontmost_app().is_some() }
}

/// Result of a press attempt.
pub struct PressOutcome {
    pub node: Option<Node>,
    pub nodes_seen: usize,
    pub action: String,
    pub performed: bool,
    pub elapsed_ms: f64,
    /// Context of the tree the node came from: open dialog, undo.
    ///
    /// Delivered here because the tree was read anyway. Guessing it in the
    /// caller was the mistake that `risk_input` now makes impossible.
    pub context: rustdive_core::TreeContext,
}

impl AppHandle {
    /// Finds the node and decides which action would fit — without performing
    /// anything. The basis for preview and gate.
    pub fn press_dry(&self, target: NodeId) -> Result<PressOutcome, SourceError> {
        let t0 = std::time::Instant::now();
        let mut timings = Timings::default();
        let mut found: Option<Cf> = None;

        // SAFETY: the handle holds the connection; `found` takes ownership
        // through CFRetain.
        let tree = unsafe {
            read_windows(
                self,
                false,
                // The same scope `capture` used: a node ID only means something in
                // the tree that produced it.
                WindowScope::Focused,
                &mut timings,
                Some(target),
                &mut found,
                &mut HashMap::new(),
            )
        }?;
        let mut node = tree.nodes.iter().find(|n| n.id == target).cloned();

        // A menu item stands in no window, so the window walk cannot reach it.
        // The bar is read only when the tree has no answer — and reading it also
        // registers the element, so the press that follows can use the handle.
        // Without this, the ID that `plan` prints was good for nothing but a
        // "no node with this ID".
        if node.is_none() {
            node = self
                .menu_nodes()
                .ok()
                .and_then(|menus| menus.into_iter().find(|n| n.id == target));
        }

        let action = node.as_ref().map(|n| pick_action(&n.actions)).unwrap_or("");
        let action = action.to_string();

        let context = rustdive_core::tree_context(&tree.nodes);
        Ok(PressOutcome {
            node,
            nodes_seen: tree.nodes.len(),
            action,
            performed: false,
            elapsed_ms: t0.elapsed().as_secs_f64() * 1000.0,
            context,
        })
    }

    /// The element for a node ID.
    ///
    /// Needed for subscriptions at the element: `AXObserver` only reports
    /// element-level events to whoever subscribed *at that element*. Subscribed
    /// at the program root, `AXSelectedChildrenChanged` never arrives, and that
    /// then looks like "this program reports nothing".
    pub fn element_for(&self, target: NodeId) -> Option<Cf> {
        let mut timings = Timings::default();
        let mut found: Option<Cf> = None;
        // SAFETY: as in `press`; the tree is only read.
        unsafe {
            read_windows(
                self,
                false,
                // The same scope `capture` used: a node ID only means something in
                // the tree that produced it.
                WindowScope::Focused,
                &mut timings,
                Some(target),
                &mut found,
                &mut HashMap::new(),
            )
        }
        .ok()?;
        found
    }

    /// The first action the element really offers.
    ///
    /// `AXPress` is not available everywhere. Desktop icons offer `AXOpen` and
    /// `AXShowMenu`, text fields `AXConfirm`. Whoever sends `AXPress` blindly
    /// gets an error code — or, worse, a program that acknowledges the call with
    /// success and does nothing. Afterwards one waits for a change that can
    /// never come and takes that for latency.
    pub fn usable_action(&self, element: &Cf, preference: &[&str]) -> Option<String> {
        let actions = unsafe { actions_of(element.raw()) };
        for wanted in preference {
            if actions.iter().any(|a| a == wanted) {
                return Some((*wanted).to_string());
            }
        }
        None
    }

    /// Performs an action on an element that is already resolved.
    ///
    /// The difference from `press` is the measurement: `press` first searches
    /// the element in the tree and then presses, and reading the tree takes
    /// longer than everything else. Whoever measures the latency of the
    /// notification with it measures their own search along with it and gets
    /// numbers that are twenty times too high. Here only the action sits between
    /// the time marks.
    pub fn perform(&self, element: &Cf, action: &str) -> bool {
        // SAFETY: element is retained, action is a known constant.
        unsafe {
            match cfstring(action) {
                Some(a) => AXUIElementPerformAction(element.raw(), a.raw()) == 0,
                None => false,
            }
        }
    }

    /// The handle for a node from the last walk.
    ///
    /// Reads only the menu bar: its entries and their items.
    ///
    /// The bar hangs on the app, not on a window. The normal walk starts at the
    /// windows and therefore never sees it — not even when `include_menus` is
    /// set. Reading it along every time is not an option: it brings 116
    /// (TextEdit) to 176 (Finder) items that are almost never the target.
    /// Measured on a Finder window with 2157 nodes: capture without the menu
    /// 3093 ms, with `include_menus` switched on 3020 ms — the bar did not come
    /// along at all, the flag alone changes nothing.
    ///
    /// Hence this separate, targeted access: four attributes per item instead of
    /// eight, and only when someone asks for it. A pure title scan over the bar
    /// costs 7 to 10 ms warm.
    ///
    /// Submenus (an item that itself opens a menu) are not read along: their
    /// items only come into being when they are unfolded. Whoever wants "sort by
    /// name" opens "sort by" first — that is a step like any other and no
    /// exception in the reader.
    pub fn menu_nodes(&self) -> Result<Vec<Node>, SourceError> {
        let mut out = Vec::new();
        // SAFETY: the handle holds the app connection; all pointers come from
        // ApplicationServices and are released exactly once through `Cf`.
        unsafe {
            let Some(bar) = attr(self.app.raw(), "AXMenuBar") else {
                // The Dock and background services have no menu bar. That is no
                // defect and therefore no error.
                return Ok(out);
            };

            let mut elements = HashMap::new();
            let eintraege = children(bar.raw());
            for (i, eintrag) in eintraege.iter().enumerate() {
                for (j, menu) in children(eintrag.raw()).iter().enumerate() {
                    for (k, punkt) in children(menu.raw()).iter().enumerate() {
                        let role = attr_string(punkt.raw(), "AXRole").unwrap_or_default();
                        if role != "AXMenuItem" {
                            continue;
                        }
                        let label = attr_string(punkt.raw(), "AXTitle").unwrap_or_default();
                        if label.is_empty() {
                            // Separators and the invisible: no targets.
                            continue;
                        }
                        let enabled = attr(punkt.raw(), "AXEnabled")
                            .and_then(|c| c.as_bool())
                            .unwrap_or(true);
                        let actions = actions_of(punkt.raw());

                        // The path is the position in the bar, not the label:
                        // two menus may name the same item, and "Save" stays
                        // "Save" even when "Save as ..." stands next to it.
                        let id = NodeId::derive(
                            &self.app_id,
                            "menubar",
                            &role,
                            &label,
                            &[i as u32, j as u32, k as u32],
                        );

                        if !actions.is_empty() {
                            CFRetain(punkt.raw());
                            if let Some(held) = Cf::new(punkt.raw()) {
                                elements.insert(
                                    id.0,
                                    Held {
                                        el: held,
                                        role: role.clone(),
                                        label: label.clone(),
                                    },
                                );
                            }
                        }

                        out.push(Node {
                            id,
                            role,
                            subrole: String::new(),
                            label,
                            value: String::new(),
                            identifier: String::new(),
                            // A menu item has no area on screen that one could
                            // point at while the menu is closed.
                            bounds: Rect::new(0.0, 0.0, 0.0, 0.0),
                            actions,
                            enabled,
                            focused: false,
                        });
                    }
                }
            }
            // The handles are added, they replace nothing: after a menu action
            // the button in the window must still be pressable.
            self.last_elements.borrow_mut().extend(elements);
        }
        Ok(out)
    }

    /// Returns its own handle (retained) so the caller can hold it without
    /// holding the tree.
    ///
    /// The check happens before the return. A handle that no longer means the
    /// same node is not a handle but a trap: the caller gets `None` and reads
    /// the tree again instead of pressing beside the target on a hunch. The
    /// entry is dropped in the process, so the check does not read the same two
    /// attributes on every further access.
    pub fn element(&self, target: NodeId) -> Option<Cf> {
        let mut map = self.last_elements.borrow_mut();
        let passt = {
            let h = map.get(&target.0)?;
            still_means(&h.el, &h.role, &h.label)
        };
        if !passt {
            map.remove(&target.0);
            return None;
        }
        map.get(&target.0).map(|h| h.el.retained())
    }

    /// Performs an action and reports why it did not work.
    ///
    /// `perform` only answers "yes or no". Here the code matters: an element
    /// that vanished between resolution and press answers with
    /// `kAXErrorInvalidUIElement` — and that is a different finding from an app
    /// that refuses the action.
    fn perform_checked(&self, element: &Cf, action: &str) -> Result<(), SourceError> {
        // SAFETY: element is retained, action is a known constant, and the
        // CFString lives until the end of the call.
        let code = unsafe {
            match cfstring(action) {
                Some(a) => AXUIElementPerformAction(element.raw(), a.raw()),
                None => return Err(SourceError::Os("action cannot be represented".into())),
            }
        };
        if code == 0 {
            Ok(())
        } else {
            Err(perform_failure(code))
        }
    }

    /// Presses a node whose element is already at hand.
    ///
    /// The difference from `press` is the search: there is none. Whoever just
    /// resolved the node has the element from the same walk — a second one would
    /// be 85 ms for nothing.
    ///
    /// The element can vanish between resolution and press (window closed, app
    /// quit, dialog confirmed). Then an `Err` comes back here and not a
    /// `performed: false`: the difference between "did not work" and "was no
    /// longer there" is the difference between a silent no-op and a finding.
    pub fn press_resolved(
        &self,
        nodes: &[Node],
        node: &Node,
        element: &Cf,
    ) -> Result<PressOutcome, SourceError> {
        let t0 = std::time::Instant::now();

        // The handle comes from outside, from a tree that is a few milliseconds
        // old. If it does not even mean the node by role, nothing is pressed: a
        // failure is information, a press on a foreign element is damage.
        if !still_means(element, &node.role, &node.label) {
            return Err(perform_failure(-25202));
        }

        // A disabled element is a silent no-op: `AXPress` acknowledges it with
        // success and does nothing (measured on a grayed-out menu item: code 0 in
        // 0.1 ms, no effect). Whoever takes that as success reports an action
        // that never happened.
        if !node.enabled {
            return Err(SourceError::Os(format!(
                "element {:?} is disabled — reachable but not triggerable; nothing pressed",
                node.label
            )));
        }

        let action = pick_action(&node.actions);

        if action.is_empty() {
            return Ok(PressOutcome {
                node: Some(node.clone()),
                nodes_seen: nodes.len(),
                action: String::new(),
                performed: false,
                elapsed_ms: t0.elapsed().as_secs_f64() * 1000.0,
                context: rustdive_core::tree_context(nodes),
            });
        }

        self.perform_checked(element, action)?;

        Ok(PressOutcome {
            node: Some(node.clone()),
            nodes_seen: nodes.len(),
            action: action.to_string(),
            performed: true,
            elapsed_ms: t0.elapsed().as_secs_f64() * 1000.0,
            context: rustdive_core::tree_context(nodes),
        })
    }

    /// Triggers `AXPress` on a node — without a mouse, without coordinates.
    ///
    /// That is the difference between a click and an intent: a coordinate can be
    /// off by a factor of two (Retina) or land on a window that is different by
    /// now. A node ID points at the element. Incidentally it also works in the
    /// background window.
    pub fn press(&self, target: NodeId) -> Result<PressOutcome, SourceError> {
        // The last walk kept the elements. Taking them is the same press without
        // a second tree run — at 124 nodes those are the measured 85 ms, for a
        // handle the first walk already had.
        //
        // On a failure there is NO walk and second press: a second attempt on a
        // dead element would be a press on a hunch. Only when the handle is
        // missing or the element names no fitting action is the tree read as
        // before.
        if let Some(element) = self.element(target)
            && let Some(action) = self.usable_action(&element, rustdive_core::TRIGGER_ACTIONS)
        {
            let t0 = std::time::Instant::now();
            self.perform_checked(&element, &action)?;
            return Ok(PressOutcome {
                node: None,
                nodes_seen: 0,
                action,
                performed: true,
                elapsed_ms: t0.elapsed().as_secs_f64() * 1000.0,
                context: rustdive_core::TreeContext {
                    dialog_open: false,
                    undo_available: false,
                },
            });
        }

        let t0 = std::time::Instant::now();
        let mut timings = Timings::default();
        let mut found: Option<Cf> = None;

        // SAFETY: as above.
        let tree = unsafe {
            read_windows(
                self,
                false,
                // The same scope `capture` used: a node ID only means something in
                // the tree that produced it.
                WindowScope::Focused,
                &mut timings,
                Some(target),
                &mut found,
                &mut HashMap::new(),
            )
        }?;
        let node = tree.nodes.iter().find(|n| n.id == target).cloned();

        let Some(element) = found else {
            return Ok(PressOutcome {
                node: None,
                nodes_seen: tree.nodes.len(),
                action: String::new(),
                performed: false,
                elapsed_ms: t0.elapsed().as_secs_f64() * 1000.0,
                context: rustdive_core::tree_context(&tree.nodes),
            });
        };

        let action = node.as_ref().map(|n| pick_action(&n.actions)).unwrap_or("");

        let context = rustdive_core::tree_context(&tree.nodes);

        if action.is_empty() {
            return Ok(PressOutcome {
                node,
                nodes_seen: tree.nodes.len(),
                action: String::new(),
                performed: false,
                elapsed_ms: t0.elapsed().as_secs_f64() * 1000.0,
                context,
            });
        }

        // SAFETY: element is retained, action is a known constant.
        let performed = unsafe {
            match cfstring(action) {
                Some(a) => AXUIElementPerformAction(element.raw(), a.raw()) == 0,
                None => false,
            }
        };

        Ok(PressOutcome {
            node,
            nodes_seen: tree.nodes.len(),
            action: action.to_string(),
            performed,
            elapsed_ms: t0.elapsed().as_secs_f64() * 1000.0,
            context,
        })
    }
}

/// Which action a node offers, in the order in which we try them.
///
/// `AXConfirm` is the second grip: text fields and some dialogs offer no
/// `AXPress`, and whoever only asks for that gets an action that does not exist.
fn pick_action(actions: &[String]) -> &'static str {
    rustdive_core::TRIGGER_ACTIONS
        .iter()
        .find(|want| actions.iter().any(|a| a == *want))
        .copied()
        .unwrap_or("")
}

/// What a failed `AXUIElementPerformAction` means.
///
/// The codes are in `AXError.h`; the three that occur in operation get a
/// sentence that is readable without the header. Everything else keeps its
/// number — an invented explanation would be worse than a number.
fn perform_failure(code: i32) -> SourceError {
    let text = match code {
        // -25202: the element no longer exists. The most frequent reason is
        // that it vanished between resolution and press.
        -25202 => "element vanished between resolution and press".to_string(),
        -25206 => "the element does not offer this action".to_string(),
        -25204 => "the app did not answer in time".to_string(),
        other => format!("AXUIElementPerformAction failed with {other}"),
    };
    SourceError::Os(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The default is the window the person is in, and it is a test because the
    /// default is the whole design: seven Finder windows cost 2981 ms and hit the
    /// node cap, the focused one costs 37 ms. Flipping this silently would put the
    /// slow read back into every path, and nothing would fail.
    #[test]
    fn the_default_scope_is_the_focused_window() {
        assert_eq!(WindowScope::default(), WindowScope::Focused);
    }

    /// Sizes measured on this machine with Stage Manager on. The two small ones
    /// belong to WindowManager and used to be reported as the frontmost app.
    #[test]
    fn stage_manager_helpers_are_not_windows() {
        assert!(!is_real_window(Some((66.0, 82.0))));
        assert!(!is_real_window(Some((110.0, 148.0))));
        assert!(!is_real_window(None));
        assert!(is_real_window(Some((1040.0, 732.0))));
        assert!(is_real_window(Some((200.0, 150.0))));
    }

    /// Three windows of one app are one entry in a picker, and the order stays
    /// the window list's: front to back.
    #[test]
    fn an_app_appears_once_and_stays_in_order() {
        let entries = vec![
            (700, "Editor".to_string()),
            (679, "Finder".to_string()),
            (700, "Editor".to_string()),
            (681, "Notes".to_string()),
        ];
        assert_eq!(
            unique_apps(entries),
            vec![
                (700, "Editor".to_string()),
                (679, "Finder".to_string()),
                (681, "Notes".to_string())
            ]
        );
    }

    /// The most frequent reason for a failure is an element that vanished
    /// between resolution and press. The text has to say that — the user reads
    /// it, and "failed with -25202" says nothing to them.
    #[test]
    fn a_vanished_element_has_a_sentence_and_no_number() {
        let e = perform_failure(-25202);
        let text = e.to_string();
        assert!(text.contains("vanished"), "{text}");
        assert!(
            !text.contains("-25202"),
            "no number in the sentence: {text}"
        );
    }

    /// Unknown codes keep their number: that is the only information one can
    /// still take from an error report.
    #[test]
    fn an_unknown_code_keeps_its_number() {
        let e = perform_failure(-25299);
        assert!(e.to_string().contains("-25299"), "{e}");
    }

    /// The order is a decision, not chance: `AXPress` is the button,
    /// `AXConfirm` only the fallback.
    #[test]
    fn press_comes_before_confirm() {
        let beide = vec!["AXConfirm".to_string(), "AXPress".to_string()];
        assert_eq!(pick_action(&beide), "AXPress");

        let nur_confirm = vec!["AXConfirm".to_string()];
        assert_eq!(pick_action(&nur_confirm), "AXConfirm");

        let nichts = vec!["AXShowMenu".to_string()];
        assert_eq!(pick_action(&nichts), "", "otherwise it presses blindly");
    }
}
