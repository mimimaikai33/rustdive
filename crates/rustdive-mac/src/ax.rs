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

pub mod native;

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
    fn AXUIElementGetPid(element: AXUIElementRef, pid: *mut Pid) -> AXError;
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
    fn CFEqual(a: CFTypeRef, b: CFTypeRef) -> u8;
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

impl Clone for Cf {
    fn clone(&self) -> Self {
        self.retained()
    }
}

impl std::fmt::Debug for Cf {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("Cf").field(&(self.0 as usize)).finish()
    }
}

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

    /// Whether two retained handles denote the same CF object. This is an
    /// identity comparison, not a comparison of role, label, or frame.
    pub fn same_object(&self, other: &Cf) -> bool {
        // SAFETY: both handles are live and retained by their owners.
        unsafe { CFEqual(self.0, other.0) != 0 }
    }

    /// The process that owns an AX element. Non-AX CF objects return None.
    pub fn owner_pid(&self) -> Option<Pid> {
        let mut pid = 0;
        // SAFETY: the handle is live; AXUIElementGetPid writes one integer.
        let code = unsafe { AXUIElementGetPid(self.0, &mut pid) };
        (code == 0 && pid > 0).then_some(pid)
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

/// The three successful outcomes of a strict attribute read. In particular,
/// `kAXErrorNoValue` is authoritative absence, while a successful null return
/// is anomalous and must not be silently treated as proof that an attribute is
/// absent. Native security decisions need that distinction.
pub(crate) enum StrictAttr {
    Absent,
    Present(Cf),
    Null,
}

/// A strict attribute read: an AX error is not the same thing as an attribute
/// that is absent. Native guards use this so an unreadable focus or window can
/// never turn into a fallback tree or a successful-looking empty value.
pub(crate) unsafe fn attr_strict(
    element: AXUIElementRef,
    name: &str,
) -> Result<StrictAttr, SourceError> {
    unsafe {
        let key = cfstring(name)
            .ok_or_else(|| SourceError::Os(format!("{name} cannot be represented")))?;
        let mut value: CFTypeRef = std::ptr::null();
        let err = AXUIElementCopyAttributeValue(element, key.raw(), &mut value);
        if err == -25212 {
            // kAXErrorNoValue: the attribute exists but has no value. This is
            // deliberately different from an empty CFString and from an AX
            // messaging/permission failure.
            return Ok(StrictAttr::Absent);
        }
        if err != 0 {
            return Err(SourceError::Os(format!(
                "AX attribute {name} failed with error {err}"
            )));
        }
        if value.is_null() {
            return Ok(StrictAttr::Null);
        }
        Cf::new(value)
            .map(StrictAttr::Present)
            .ok_or_else(|| SourceError::Os(format!("AX attribute {name} returned no value")))
    }
}

/// Compatibility view for readers that only need value-or-absent. Security
/// decisions use `attr_strict` directly so successful null stays distinguishable.
unsafe fn attr_result(element: AXUIElementRef, name: &str) -> Result<Option<Cf>, SourceError> {
    unsafe {
        match attr_strict(element, name)? {
            StrictAttr::Absent | StrictAttr::Null => Ok(None),
            StrictAttr::Present(value) => Ok(Some(value)),
        }
    }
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
    unsafe { frontmost_app_matching(false) }
}

/// The application that is actually in front. Unlike the picker, a security
/// guard must not skip this process: if RustDive's own panel is frontmost, a
/// target app behind it is not a valid destination for mouse or keyboard input.
unsafe fn frontmost_app_for_guard() -> Option<(Pid, String)> {
    unsafe { frontmost_app_matching(true) }
}

unsafe fn frontmost_app_matching(include_own: bool) -> Option<(Pid, String)> {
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
            if layer != 0 || pid <= 0 || (!include_own && pid == std::process::id() as Pid) {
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
    /// Only the application-reported focused AX window. Missing attributes,
    /// AX errors, and empty window lists are errors; there is deliberately no
    /// all-windows or application-root fallback in this scope.
    FocusedStrict,
}

/// Result of a walk.
pub struct AxTree {
    pub app_id: String,
    pub pid: Pid,
    pub nodes: Vec<Node>,
    /// Nodes inside an `AXWebArea`, including the web root itself. Browser
    /// chrome such as the address and find bars is deliberately not included.
    pub web_node_ids: Vec<NodeId>,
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
    /// The exact focused AX window root for a `FocusedStrict` capture. Normal
    /// captures leave this None; native effects require a retained root handle
    /// and compare it with CFEqual on every fresh guard.
    pub ax_root: Option<Cf>,
}

fn is_web_area(role: &str, subrole: &str) -> bool {
    role == "AXWebArea" || subrole == "AXWebArea"
}

fn web_context(ancestor: bool, role: &str, subrole: &str) -> bool {
    ancestor || is_web_area(role, subrole)
}

impl AxTree {
    /// The captured nodes that belong to web content, not browser chrome.
    pub fn web_nodes(&self) -> Vec<&Node> {
        let ids: std::collections::HashSet<NodeId> = self.web_node_ids.iter().copied().collect();
        self.nodes
            .iter()
            .filter(|node| ids.contains(&node.id))
            .collect()
    }

    /// Whether this capture proves readable web content in one complete window.
    /// This is an AX readiness statement, not `document.readyState`.
    ///
    /// Completeness is about the window this walk read: `windows_read == 1`
    /// says exactly one window was read in full. The total `windows` count is
    /// deliberately not part of the statement — a second Safari window next to
    /// the focused one changes nothing about the read window's completeness.
    /// Measured in the browser bench: with two windows open the old
    /// `windows == 1` clause refused every web capture persistently and killed
    /// runs after typing ("AX web content is not complete and ready").
    pub fn web_content_ready(&self) -> bool {
        !self.degraded
            && !self.truncated
            && self.windows_read == 1
            && self.ax_root.is_some()
            && self
                .web_nodes()
                .into_iter()
                .any(|node| is_web_area(&node.role, &node.subrole) && node.bounds.area() > 0.0)
    }
}

// `AXChildren` travels with the rest on purpose. It was a separate call per
// element, and that call was a Mach round trip of its own: three round trips per
// node became two. Measured nine times on the same 989-node window: p50 107.8 ms
// before, 75.7 ms after, min 96.8 -> 72.8.
//
// `AXPlaceholderValue` is the twelfth for the same reason: one more slot in a
// call that is already going out, not a call of its own. A separate read would
// cost a round trip per element, which on the 3000-node window is the whole
// budget (see docs/measurements/text.md for the measured delta).
//
// The array order is the slot order: `AXUIElementCopyMultipleAttributeValues`
// answers in request order, and `A_*` below name the slots. The two move
// together or the tree reads a role where a position belongs.
const ATTRS: [&str; 12] = [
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
    "AXPlaceholderValue",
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
const A_PLACEHOLDER: usize = 10;
const A_CHILDREN: usize = 11;

/// The word on the element: title, else description, else the prompt.
///
/// `AXPlaceholderValue` is the fourth place a name can stand and the one this
/// reader did not fetch until now. It is what an empty web input has instead of
/// a name: a `<input placeholder="Search the web">` reports nothing for title,
/// description and value, and the prompt is the only word on it.
///
/// It is folded into the label instead of being carried beside it, and it stays
/// folded after something has been typed into the field. The reason is identity:
/// a node's ID is derived from its label, and a prompt that vanished with the
/// content would hand the same field a new identity the moment somebody
/// types — after the handle was taken, which is exactly when a stale identity
/// does damage. The prompt belongs to the field, not to what is in it.
///
/// Where the two really differ — a field *showing* its prompt versus one that
/// has a name of its own — the reader tells them apart by the value (see
/// `sources` in text.rs), so nothing is lost by not keeping a second string.
///
/// Not every app publishes a prompt: both `NSSearchField`s measured on this
/// system (Finder's and Safari's) answer `nil` for this attribute, and are named
/// by their subrole instead. Measured in docs/measurements/text.md.
fn label_of(title: Option<&str>, desc: Option<&str>, placeholder: Option<&str>) -> String {
    let filled = |s: Option<&str>| s.filter(|s| !s.is_empty()).map(str::to_string);
    filled(title)
        .or_else(|| filled(desc))
        .or_else(|| filled(placeholder))
        .unwrap_or_default()
}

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
///
/// One round trip, four attributes: the label is assembled by the same rule the
/// walk used (`label_of`), otherwise a field named by its prompt would fail its
/// own identity check and lose its handle on every access.
fn still_means(el: &Cf, role: &str, label: &str) -> bool {
    const NAMES: [&str; 4] = ["AXRole", "AXTitle", "AXDescription", "AXPlaceholderValue"];
    // SAFETY: the caller holds the element; every returned object is released
    // exactly once through `Cf`.
    let vals = unsafe { attr_bulk(el.raw(), &NAMES) };
    let string = |i: usize| vals[i].as_ref().and_then(|c| c.as_string());
    if string(0).unwrap_or_default() != role {
        return false;
    }
    label_of(
        string(1).as_deref(),
        string(2).as_deref(),
        string(3).as_deref(),
    ) == label
}

/// What one element says about itself, read without reading the tree.
///
/// A tree walk reads twelve attributes of every element — 990 of them for one
/// web view — to answer a question about a single one. A revalidation reads seven
/// attributes of that one element, in a single
/// `AXUIElementCopyMultipleAttributeValues` call. It exists because a cached
/// tree has to be checked for a price that is smaller than the walk it replaces,
/// otherwise the cache is only a promise.
#[derive(Debug, Clone)]
pub struct NodeState {
    pub role: String,
    pub label: String,
    pub enabled: bool,
    /// In pixels, like `Node::bounds`; empty when the element reports no frame.
    pub bounds: Rect,
    /// Whether the element answered with a frame at all. A menu item that is not
    /// open has none — its node carries an empty rectangle as well, so the two
    /// say the same thing and no comparison invents a difference.
    pub has_frame: bool,
    /// Action names the live element currently offers. Compared as a sorted set
    /// so ordering differences never look like drift.
    pub actions: Vec<String>,
}

/// How far a live element has drifted from the node a cache said it was.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Drift {
    /// Role, label and frame are what the tree said.
    Same,
    /// The same element, moved: role and label are unchanged, the frame is not.
    /// The identity holds, the coordinates do not — a caller that drew a ring or
    /// planned a click at those coordinates has to redraw, but nothing about the
    /// element is in doubt.
    Moved,
    /// No longer the same element: role or label changed, or it stopped being
    /// enabled. Nothing may be pressed on this state — what the cache knew about
    /// it is gone.
    Changed,
}

impl NodeState {
    /// Whether this state still means the node with this role, label and frame.
    ///
    /// Role and label identify, the frame places. Split into three answers and
    /// not two, because "moved" and "became something else" call for different
    /// reactions: a moved element is still the target of the press, a changed one
    /// is not.
    pub fn drift_from(&self, node: &Node) -> Drift {
        if self.role != node.role || self.label != node.label {
            return Drift::Changed;
        }
        // A disabled element is a silent no-op: `AXPress` acknowledges it with
        // success and does nothing (measured: code 0 in 0.1 ms, no effect). So a
        // flip in either direction means the cached node no longer describes what
        // a press would do, and the tree has to be read again.
        if self.enabled != node.enabled {
            return Drift::Changed;
        }
        let mut live_actions = self.actions.clone();
        let mut node_actions = node.actions.clone();
        live_actions.sort();
        node_actions.sort();
        if live_actions != node_actions {
            return Drift::Changed;
        }
        // Only when both sides have a frame: a menu item stands in no window, and
        // its live element may report one anyway.
        if self.has_frame
            && node.bounds.area() > 0.0
            && self.bounds.area() > 0.0
            && self.bounds.quantized() != node.bounds.quantized()
        {
            return Drift::Moved;
        }
        Drift::Same
    }

    /// Whether this state is the element a node describes: same role, same
    /// label, and — when both sides report a frame — the same place.
    ///
    /// Stricter than "not `Drift::Changed`": the question here is not whether a
    /// cached node still means what it meant, but whether *this* element is the
    /// one that was aimed at. Two fields with the same name stand in different
    /// places, so a moved frame is a different element and not a detail.
    pub fn is_the_node(&self, node: &Node) -> bool {
        if self.role != node.role || self.label != node.label {
            return false;
        }
        !self.has_frame
            || node.bounds.area() <= 0.0
            || self.bounds.quantized() == node.bounds.quantized()
    }
}

/// The seven attributes that describe an element without walking a tree.
///
/// The order is the slot order, as with `ATTRS`: `state_from` reads by index.
const STATE_ATTRS: [&str; 8] = [
    "AXRole",
    "AXTitle",
    "AXDescription",
    "AXPlaceholderValue",
    "AXEnabled",
    "AXPosition",
    "AXSize",
    "AXActions",
];

/// Turns the values of `STATE_ATTRS` into a state.
///
/// `None` when the element answered nothing at all — gone, or the handle
/// recycled — or when the slice is not exactly as long as the attribute list:
/// a short answer would index into the wrong slot and call one attribute by
/// another's name. One attribute missing is normal (a leaf has no title, a
/// button has no frame); all of them missing is an element that is no longer
/// there.
fn state_from(vals: &[Option<Cf>], scale: Scale) -> Option<NodeState> {
    if vals.len() != STATE_ATTRS.len() || vals.iter().all(|v| v.is_none()) {
        return None;
    }
    let string = |i: usize| vals[i].as_ref().and_then(|c| c.as_string());
    let (position, size) = (
        vals[5].as_ref().and_then(|c| unsafe { axvalue_point(c) }),
        vals[6].as_ref().and_then(|c| unsafe { axvalue_size(c) }),
    );
    let (bounds, has_frame) = match (position, size) {
        (Some((x, y)), Some((w, h))) => (Rect::new(x, y, w, h).from_logical(scale), true),
        _ => (Rect::new(0.0, 0.0, 0.0, 0.0), false),
    };
    let actions = vals[7]
        .as_ref()
        .and_then(|v| v.as_array_owned())
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item.as_string())
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    Some(NodeState {
        role: string(0).unwrap_or_default(),
        label: label_of(
            string(1).as_deref(),
            string(2).as_deref(),
            string(3).as_deref(),
        ),
        enabled: vals[4].as_ref().and_then(|c| c.as_bool()).unwrap_or(true),
        bounds,
        has_frame,
        actions,
    })
}

/// The live state of an element: the same attributes as `state_from`, with the
/// actions read the way the tree walk reads them.
///
/// macOS 27 answers the `AXActions` attribute with an empty list for some apps
/// (Calculator's buttons) while `AXUIElementCopyActionNames` still lists
/// `AXPress`. A revalidation that compared the tree's actions against that
/// attribute refused every press with "element changed between resolution and
/// press".
#[cfg(target_os = "macos")]
fn live_state(element: &Cf, scale: Scale) -> Option<NodeState> {
    // SAFETY: element is retained by the caller; returned objects are released
    // exactly once through `Cf`.
    let vals = unsafe { attr_bulk(element.raw(), &STATE_ATTRS) };
    let mut state = state_from(&vals, scale)?;
    state.actions = unsafe { actions_of(element.raw()) };
    Some(state)
}

/// Bulk AX reads collapse an unreadable optional subrole to an empty string.
/// Strict native trees therefore never expose bulk values for text-input
/// roles: a secure field must not become readable merely because its subrole
/// was temporarily unavailable. The exact native target reads its value later
/// through the strict security gate in `ax::native` instead.
fn bulk_text_input(role: &str, subrole: &str) -> bool {
    ["AXTextField", "AXTextArea", "AXComboBox", "AXSearchField"]
        .iter()
        .any(|candidate| role.eq_ignore_ascii_case(candidate))
        || role.eq_ignore_ascii_case("AXSecureTextField")
        || subrole.eq_ignore_ascii_case("AXSecureTextField")
        || (subrole.eq_ignore_ascii_case("AXSearchField") && !role.eq_ignore_ascii_case("AXButton"))
}

fn redact_strict_node(node: &mut Node) {
    // An empty role is also unreadable evidence, not proof that a value is
    // safe to publish. Non-text values with an established role remain useful
    // for ordinary page observation. Secure role and subrole forms both count.
    if node.role.trim().is_empty() || node.is_secure() || bulk_text_input(&node.role, &node.subrole)
    {
        node.value.clear();
    }
}

fn redact_strict_tree(tree: &mut AxTree) {
    for node in &mut tree.nodes {
        redact_strict_node(node);
    }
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
        let scale = scale.validate().map_err(SourceError::Os)?;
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
            Ok(mut t) => {
                if scope == WindowScope::FocusedStrict {
                    redact_strict_tree(&mut t);
                }
                *self.last_elements.borrow_mut() = elements;
                Ok(t)
            }
            Err(e) => {
                self.last_elements.borrow_mut().clear();
                Err(e)
            }
        }
    }

    /// Capture only the application-reported focused window, with no fallback.
    pub fn capture_strict(&self) -> Result<AxTree, SourceError> {
        self.capture_scoped(false, WindowScope::FocusedStrict)
    }

    /// Capture one exact element in the same strict walk that supplies its
    /// window root. The returned handle is retained and belongs to this tree;
    /// callers must not substitute a handle found by a later, looser walk.
    pub fn capture_element_strict(&self, target: NodeId) -> Result<(AxTree, Cf), SourceError> {
        let mut timings = Timings::default();
        let mut elements = HashMap::new();
        let mut found = None;
        let mut tree = unsafe {
            read_windows(
                self,
                false,
                WindowScope::FocusedStrict,
                &mut timings,
                Some(target),
                &mut found,
                &mut elements,
            )
        }?;
        redact_strict_tree(&mut tree);
        let element = found.ok_or_else(|| {
            SourceError::Os(format!(
                "target node {target:?} was not present in the strict AX walk"
            ))
        })?;
        *self.last_elements.borrow_mut() = elements;
        Ok((tree, element))
    }

    /// The application-reported keyboard-focus element, preserving the
    /// difference between missing and unreadable. `Ok(None)` is unknown focus,
    /// not proof that another element has it.
    pub fn focused_handle(&self) -> Result<Option<Cf>, SourceError> {
        unsafe { attr_result(self.app.raw(), "AXFocusedUIElement") }
    }
}

/// Decode a strict AXValue read. Only authoritative absence becomes `None`;
/// an anomalous successful null is an error, never a post-effect state delta.
fn value_from_strict(value: StrictAttr) -> Result<Option<String>, SourceError> {
    match value {
        StrictAttr::Absent => Ok(None),
        StrictAttr::Null => Err(SourceError::Os(
            "AXValue returned anomalous null; native value read refused".into(),
        )),
        StrictAttr::Present(value) => value
            .as_string()
            .map(Some)
            .ok_or_else(|| SourceError::Os("AXValue is not a string".into())),
    }
}

/// Read an AXValue for a native target without collapsing an empty string, an
/// authoritative missing value, an anomalous null, and an AX error together.
pub fn value_of(element: &Cf) -> Result<Option<String>, SourceError> {
    let value = unsafe { attr_strict(element.raw(), "AXValue")? };
    value_from_strict(value)
}

/// Picks the one window title that means `want`.
///
/// Exact (case-insensitive) wins; otherwise a title that contains the words or
/// is contained in them. More than one candidate is refused, naming them: the
/// same rule the ranker follows, because a window is as wrong a guess as a
/// button. `Err` carries the sentence the caller can show.
pub fn match_window_title(titles: &[String], want: &str) -> Result<usize, String> {
    let w = want
        .trim()
        .trim_matches(|c| c == '"' || c == '\'')
        .trim()
        .to_lowercase();
    if w.is_empty() {
        return Err("no window title given".into());
    }
    let low: Vec<String> = titles.iter().map(|t| t.to_lowercase()).collect();
    let named = |list: &[String]| -> String {
        list.iter()
            .filter(|t| !t.is_empty())
            .cloned()
            .collect::<Vec<_>>()
            .join(", ")
    };
    let exact: Vec<usize> = (0..titles.len()).filter(|&i| low[i] == w).collect();
    if exact.len() == 1 {
        return Ok(exact[0]);
    }
    let partial: Vec<usize> = (0..titles.len())
        .filter(|&i| !low[i].is_empty() && (low[i].contains(&w) || w.contains(&low[i])))
        .collect();
    match partial.len() {
        1 => Ok(partial[0]),
        0 => Err(format!(
            "no window matches {want:?}; open: {}",
            named(titles)
        )),
        _ => Err(format!(
            "{} windows match {want:?}: {}",
            partial.len(),
            named(
                &partial
                    .iter()
                    .map(|&i| titles[i].clone())
                    .collect::<Vec<_>>()
            )
        )),
    }
}

impl AppHandle {
    /// Titles and elements of the app's windows, in the order the app lists
    /// them (front to back).
    pub fn windows(&self) -> Vec<(String, Cf)> {
        // SAFETY: pure query on the retained application element.
        unsafe {
            attr(self.app.raw(), "AXWindows")
                .and_then(|v| v.as_array_owned())
                .unwrap_or_default()
                .into_iter()
                .map(|w| {
                    let title = attr_string(w.raw(), "AXTitle").unwrap_or_default();
                    (title, w)
                })
                .collect()
        }
    }

    /// Title of the window the app itself calls focused, read now.
    pub fn focused_window_title(&self) -> Option<String> {
        // SAFETY: attribute read on the retained application element.
        unsafe {
            let focused = attr(self.app.raw(), "AXFocusedWindow")?;
            attr_string(focused.raw(), "AXTitle")
        }
    }

    /// Raises the one window matching `want` and confirms the app then reports
    /// that same window as focused. A raise that is not confirmed is refused:
    /// the next step presses into whatever window is in front.
    pub fn raise_window(&self, want: &str) -> Result<String, SourceError> {
        let wins = self.windows();
        let titles: Vec<String> = wins.iter().map(|(t, _)| t.clone()).collect();
        let idx = match_window_title(&titles, want).map_err(SourceError::Os)?;
        let (title, window) = &wins[idx];
        // SAFETY: the window element is retained by `wins`, action is constant.
        let performed = unsafe {
            match cfstring("AXRaise") {
                Some(a) => AXUIElementPerformAction(window.raw(), a.raw()) == 0,
                None => false,
            }
        };
        if !performed {
            return Err(SourceError::Os(format!(
                "the window {title:?} did not accept AXRaise"
            )));
        }
        let started = std::time::Instant::now();
        loop {
            let now = self.focused_window_title();
            if now.as_deref() == Some(title.as_str()) {
                return Ok(title.clone());
            }
            if started.elapsed() > std::time::Duration::from_millis(450) {
                return Err(SourceError::Os(format!(
                    "raised {title:?}, but the app still reports {:?} as focused",
                    now.unwrap_or_default()
                )));
            }
            std::thread::sleep(std::time::Duration::from_millis(30));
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
        let strict = scope == WindowScope::FocusedStrict;
        let windows = if strict {
            match attr_result(app.raw(), "AXWindows")? {
                Some(value) => value
                    .as_array_owned()
                    .ok_or_else(|| SourceError::Os("AXWindows is not an array".into()))?,
                None => Vec::new(),
            }
        } else {
            attr(app.raw(), "AXWindows")
                .and_then(|v| v.as_array_owned())
                .unwrap_or_default()
        };
        timings.windows_ms = t_windows.elapsed().as_secs_f64() * 1000.0;
        let windows_len = windows.len();
        if strict && windows_len == 0 {
            return Err(SourceError::Os(format!(
                "{app_id} ({pid}) has no readable AXWindows; native capture refused"
            )));
        }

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
            WindowScope::FocusedStrict => {
                let focused = attr_result(app.raw(), "AXFocusedWindow")?.ok_or_else(|| {
                    SourceError::Os("AXFocusedWindow is missing; native capture refused".into())
                })?;
                vec![focused]
            }
        };
        if strict && windows.len() != 1 {
            return Err(SourceError::Os(
                "native capture did not resolve exactly one focused AX window".into(),
            ));
        }

        // No windows is no defect for ordinary reads: the Dock and menu bar
        // apps simply have none. The strict scope returned above instead.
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

        let ax_root = if strict {
            roots.first().map(|(_, root)| root.retained())
        } else {
            None
        };
        let t_walk = std::time::Instant::now();
        let window_count = windows_len;
        let roots_count = roots.len();
        let mut nodes = Vec::new();
        let mut web_node_ids = Vec::new();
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
                false,
                &mut web_node_ids,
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
            web_node_ids,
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
            ax_root,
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
    web_ancestor: bool,
    web_node_ids: &mut Vec<NodeId>,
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
        let subrole = vals[A_SUBROLE]
            .as_ref()
            .and_then(|c| c.as_string())
            .unwrap_or_default();
        let web_ancestor = web_context(web_ancestor, &role, &subrole);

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
        let placeholder = vals[A_PLACEHOLDER].as_ref().and_then(|c| c.as_string());
        let label = label_of(title.as_deref(), desc.as_deref(), placeholder.as_deref());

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
            let mut value = vals[A_VALUE]
                .as_ref()
                .and_then(|c| c.as_string())
                .unwrap_or_default();
            // A password field's value is a secret; macOS masks it to bullets,
            // and it still has no business in a tree, a prompt or a journal.
            // Providers may report the secure marker as either role or subrole.
            if role.eq_ignore_ascii_case("AXSecureTextField")
                || subrole.eq_ignore_ascii_case("AXSecureTextField")
            {
                value.clear();
            }
            out.push(Node {
                id,
                subrole,
                role,
                label,
                value,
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
            if web_ancestor {
                web_node_ids.push(id);
            }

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
                web_ancestor,
                web_node_ids,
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

/// Asks a WebKit app to build its full Accessibility tree.
///
/// `AXEnhancedUserInterface` is the switch the assistive clients set on a WebKit
/// app. Without it the app answers with its chrome and reports no windows at all
/// — measured on a browser with pages open: `AXWindows` came back empty and the
/// walk returned 34 nodes of toolbar. It is the counterpart to
/// `enable_manual_accessibility`, which is the switch a Chromium app wants; a
/// caller that does not know which engine it faces sets both.
///
/// Nothing is read here and nothing is decided: the app builds the tree on its
/// own, and the next walk sees it.
pub fn enable_enhanced_ui(pid: Pid) -> bool {
    // SAFETY: app is retained, the attribute is a known switch.
    unsafe {
        let Some(app) = Cf::new(AXUIElementCreateApplication(pid)) else {
            return false;
        };
        AXUIElementSetMessagingTimeout(app.raw(), MESSAGING_TIMEOUT);
        set_true(app.raw(), "AXEnhancedUserInterface")
    }
}

/// The PID of the frontmost application. For postconditions that do not become
/// visible in the tree of the target app — a Dock click changes the focus, not
/// the Dock.
pub fn frontmost_pid() -> Option<Pid> {
    // SAFETY: a pure query of the window list. This is a security guard, not
    // the app picker: our own frontmost window must count as frontmost too.
    unsafe { frontmost_app_for_guard().map(|(pid, _)| pid) }
}

/// Frontmost PID and owner name for diagnostics. Authorization still compares
/// only the PID through `frontmost_pid`; a name never proves app identity.
pub fn frontmost_app_info() -> Option<(Pid, String)> {
    // SAFETY: a pure query of the same guard-oriented window list.
    unsafe { frontmost_app_for_guard() }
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

    /// Reads back what one element of the last walk says about itself now.
    ///
    /// One round trip, seven attributes: role, title, description, prompt,
    /// enabled, position, size. That is the whole price of proving that a cached
    /// tree still means what it meant — a walk of the same app costs a hundred
    /// times as much (see `docs/measurements/latency.md`).
    ///
    /// `None` means the element answered nothing at all: it is gone, or the
    /// handle has been recycled for another element. A caller must take that as
    /// "not this node any more" and read the tree, never as "unchanged".
    ///
    /// The handle is borrowed, not taken: `element` is the one that decides
    /// whether a press may use it, and it re-checks in front of the action.
    pub fn revalidate(&self, target: NodeId) -> Option<NodeState> {
        let map = self.last_elements.borrow();
        let held = map.get(&target.0)?;
        // SAFETY: the handle holds the element for the length of the borrow, and
        // every returned object is released exactly once through `Cf`.
        live_state(&held.el, self.scale)
    }

    /// The value of one node, read from its element in one round trip.
    ///
    /// The cheap read-back: a walk answers "did this field's value change" for a
    /// whole tree, and a caller that has the node ID already has the handle. The
    /// identity check inside `element` is included in the price — a handle that
    /// no longer means the node is `None`, not an answer.
    pub fn value(&self, target: NodeId) -> Option<String> {
        let element = self.element(target)?;
        // SAFETY: the element is retained for the length of this call.
        unsafe { attr_string(element.raw(), "AXValue") }
    }

    /// The element that holds the keyboard focus right now, described like a
    /// node.
    ///
    /// Two round trips: the app names the focused element, that element answers
    /// `STATE_ATTRS` in one call. `focused_element` says *what* has the focus in
    /// one line; this one makes the same element comparable to a node, which is
    /// what a caller needs to prove that a focus write landed where it was
    /// aimed. That proof is the point of the whole focus path: a focus nobody
    /// confirmed must not be typed into.
    pub fn focused_state(&self) -> Option<NodeState> {
        // SAFETY: the app element is held by the handle; the focused element is
        // retained by `Cf` and released exactly once.
        unsafe {
            let focused = attr(self.app.raw(), "AXFocusedUIElement")?;
            live_state(&focused, self.scale)
        }
    }

    /// Puts the keyboard focus on an element by writing `AXFocused = true`.
    ///
    /// The way in for elements that offer no `AXPress`: a Finder list row has
    /// `AXOpen`, `AXShowMenu` and `AXConfirm`, and pressing any of them opens the
    /// file or submits the row — none of them focuses the filename field. A click
    /// at the row's centre selects the row and leaves the keyboard focus on the
    /// cell, so the text never arrives (measured, see
    /// `docs/measurements/text.md`).
    ///
    /// The write is the same attribute the walk reads, so the caller can check
    /// it with `focused_state` afterwards. Nothing is assumed here: an app may
    /// refuse the write, or acknowledge it and leave the focus where it was.
    pub fn focus(&self, element: &Cf) -> Result<(), SourceError> {
        // SAFETY: element is retained by the caller; the attribute name and the
        // boolean are held for the length of the call.
        let code = unsafe {
            let Some(key) = cfstring("AXFocused") else {
                return Err(SourceError::Os("AXFocused cannot be represented".into()));
            };
            AXUIElementSetAttributeValue(element.raw(), key.raw(), kCFBooleanTrue)
        };
        if code == 0 {
            Ok(())
        } else {
            Err(set_failure(code))
        }
    }

    /// Which element holds the keyboard focus right now, as role and label.
    ///
    /// Two round trips: the app answers with the element, the element with the
    /// two attributes that name it. Cheap enough for a postcondition probe that
    /// would otherwise read the whole tree, and the focus is the one thing a
    /// press changes that has nothing to do with the pressed element.
    pub fn focused_element(&self) -> Option<(String, String)> {
        // SAFETY: the app element is held by the handle; the focused element is
        // retained by `Cf`.
        unsafe {
            let focused = attr(self.app.raw(), "AXFocusedUIElement")?;
            let role = attr_string(focused.raw(), "AXRole").unwrap_or_default();
            let label = attr_string(focused.raw(), "AXTitle")
                .filter(|t| !t.is_empty())
                .or_else(|| attr_string(focused.raw(), "AXDescription"))
                .unwrap_or_default();
            Some((role, label))
        }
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

        // Live revalidation immediately before the action: role, label, frame,
        // enabled and actions are all read from the element now. A cached node
        // that has moved or changed its action set is not the thing that was
        // resolved.
        // SAFETY: element is retained by the caller; returned objects are released.
        let live = live_state(element, self.scale).ok_or_else(|| perform_failure(-25202))?;
        match live.drift_from(node) {
            Drift::Same => {}
            Drift::Moved => {
                return Err(SourceError::Os(
                    "element moved between resolution and press — nothing pressed".into(),
                ));
            }
            Drift::Changed => {
                if std::env::var_os("RUSTDIVE_AX_DEBUG").is_some() {
                    eprintln!(
                        "ax drift: live role={:?} label={:?} enabled={} actions={:?} bounds={:?} vs node role={:?} label={:?} enabled={} actions={:?} bounds={:?}",
                        live.role,
                        live.label,
                        live.enabled,
                        live.actions,
                        live.bounds,
                        node.role,
                        node.label,
                        node.enabled,
                        node.actions,
                        node.bounds
                    );
                }
                return Err(SourceError::Os(
                    "element changed between resolution and press (role, label, frame, state or actions) — nothing pressed".into(),
                ));
            }
        }

        // A disabled element is a silent no-op: `AXPress` acknowledges it with
        // success and does nothing (measured on a grayed-out menu item: code 0 in
        // 0.1 ms, no effect). Whoever takes that as success reports an action
        // that never happened.
        if !node.enabled || !live.enabled {
            return Err(SourceError::Os(format!(
                "element {:?} is disabled — reachable but not triggerable; nothing pressed",
                node.label
            )));
        }

        let action = pick_action(&node.actions);
        if !action.is_empty() && !live.actions.iter().any(|a| a == action) {
            return Err(SourceError::Os(format!(
                "element {:?} no longer offers {action} — nothing pressed",
                node.label
            )));
        }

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
        // No cached shortcut with a fabricated tree context: read the tree now
        // so the gate sees the real dialog/undo context, then revalidate the
        // element immediately before performing the action.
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

        if node.as_ref().is_some_and(|n| !n.enabled) {
            return Err(SourceError::Os(format!(
                "element {:?} is disabled — reachable but not triggerable; nothing pressed",
                node.as_ref().map(|n| n.label.as_str()).unwrap_or("")
            )));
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

/// What a refused `AXUIElementSetAttributeValue` means.
///
/// The four codes that a focus write actually produces on this system. -25205 is
/// the important one: the attribute exists and the app will not have it written —
/// a read-only element, and the reason a caller needs a fallback instead of a
/// retry.
fn set_failure(code: i32) -> SourceError {
    let text = match code {
        // -25202: the element no longer exists.
        -25202 => "element vanished before it could be focused".to_string(),
        -25204 => "the app did not answer in time".to_string(),
        -25205 => "the element does not accept the focus attribute".to_string(),
        -25201 => "the focus attribute was refused as an illegal argument".to_string(),
        -25208 => "the element does not implement setting the focus".to_string(),
        other => format!("AXUIElementSetAttributeValue failed with {other}"),
    };
    SourceError::Os(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A `Cf` holding one string, for the tests that parse attribute slots and
    /// need no app: building a CFString is a local operation.
    fn cf(text: &str) -> Option<Cf> {
        unsafe { cfstring(text) }
    }

    /// A node the way a walk would leave it: a button with a frame.
    fn node() -> Node {
        Node {
            id: NodeId(7),
            role: "AXButton".into(),
            subrole: String::new(),
            label: "Änderungsdatum".into(),
            value: String::new(),
            identifier: String::new(),
            bounds: Rect::new(100.0, 200.0, 40.0, 20.0),
            actions: vec!["AXPress".into()],
            enabled: true,
            focused: false,
        }
    }

    fn tree(nodes: Vec<Node>, web_node_ids: Vec<NodeId>) -> AxTree {
        AxTree {
            app_id: "test".into(),
            pid: 1,
            nodes,
            web_node_ids,
            truncated: false,
            degraded: false,
            depth_reached: 0,
            windows: 1,
            windows_read: 1,
            blank: 0,
            timings: Timings::default(),
            ax_root: cf("synthetic-axis-root"),
        }
    }

    fn web_tree() -> AxTree {
        let mut root = node();
        root.id = NodeId(1);
        root.role = "AXWebArea".into();
        root.subrole = String::new();
        let mut field = node();
        field.id = NodeId(2);
        field.role = "AXTextField".into();
        let mut chrome = node();
        chrome.id = NodeId(3);
        chrome.role = "AXTextField".into();
        chrome.label = "Address".into();
        tree(vec![root, field, chrome], vec![NodeId(1), NodeId(2)])
    }

    /// The state a revalidation reads back for that node, unchanged.
    fn state() -> NodeState {
        NodeState {
            role: "AXButton".into(),
            label: "Änderungsdatum".into(),
            enabled: true,
            bounds: Rect::new(100.0, 200.0, 40.0, 20.0),
            has_frame: true,
            actions: vec!["AXPress".into()],
        }
    }

    #[test]
    fn native_value_null_is_an_error_not_an_absent_baseline() {
        assert_eq!(value_from_strict(StrictAttr::Absent).unwrap(), None);
        assert!(value_from_strict(StrictAttr::Null).is_err());
        let empty = cf("").map(StrictAttr::Present).unwrap();
        assert_eq!(value_from_strict(empty).unwrap(), Some(String::new()));
        let present = cf("value").map(StrictAttr::Present).unwrap();
        assert_eq!(
            value_from_strict(present).unwrap(),
            Some("value".to_string())
        );
    }

    #[test]
    fn strict_tree_redaction_does_not_trust_a_missing_subrole() {
        let mut ordinary_field = node();
        ordinary_field.role = "AXTextField".into();
        ordinary_field.subrole.clear();
        ordinary_field.value = "secret-like bulk value".into();
        redact_strict_node(&mut ordinary_field);
        assert_eq!(ordinary_field.value, "");

        let mut secure_field = ordinary_field.clone();
        secure_field.subrole = "AXSecureTextField".into();
        secure_field.value = "masked secret".into();
        redact_strict_node(&mut secure_field);
        assert_eq!(secure_field.value, "");

        let mut secure_role = node();
        secure_role.role = "axsecuretextfield".into();
        secure_role.subrole.clear();
        secure_role.value = "role-form secret".into();
        redact_strict_node(&mut secure_role);
        assert_eq!(secure_role.value, "");
        assert_eq!(secure_role.public_value(), "");

        let mut unknown_role = node();
        unknown_role.role.clear();
        unknown_role.value = "unclassified value".into();
        redact_strict_node(&mut unknown_role);
        assert_eq!(unknown_role.value, "");

        let mut static_text = node();
        static_text.role = "AXStaticText".into();
        static_text.value = "visible page text".into();
        redact_strict_node(&mut static_text);
        assert_eq!(static_text.value, "visible page text");
    }

    #[test]
    fn an_unchanged_element_has_not_drifted() {
        assert_eq!(state().drift_from(&node()), Drift::Same);
    }

    /// The reason for the third answer: a moved element is still the target of
    /// the press, and refusing it would refuse a press that is fine.
    #[test]
    fn a_moved_element_is_the_same_element_elsewhere() {
        let mut moved = state();
        moved.bounds = Rect::new(100.0, 400.0, 40.0, 20.0);
        assert_eq!(moved.drift_from(&node()), Drift::Moved);
    }

    #[test]
    fn another_role_or_label_is_another_element() {
        let mut other = state();
        other.role = "AXStaticText".into();
        assert_eq!(other.drift_from(&node()), Drift::Changed);

        let mut renamed = state();
        renamed.label = "Größe".into();
        assert_eq!(renamed.drift_from(&node()), Drift::Changed);
    }

    /// A disabled element answers `AXPress` with success and does nothing, so a
    /// flip in either direction is a change of state and not a detail.
    #[test]
    fn a_flipped_enabled_is_a_change_and_not_a_detail() {
        let mut off = state();
        off.enabled = false;
        assert_eq!(off.drift_from(&node()), Drift::Changed);
    }

    /// The actions are part of the identity, because the press door picks one of
    /// them: the same rectangle with a different set of actions is a different
    /// thing to do there, and a cache that ignored it could press "Öffnen" where
    /// it had resolved "Umbenennen".
    #[test]
    fn a_changed_set_of_actions_is_a_change() {
        let mut other = state();
        other.actions = vec!["AXOpen".into(), "AXShowMenu".into()];
        assert_eq!(other.drift_from(&node()), Drift::Changed);

        // Order is not identity: the same actions in another order are the same.
        let mut reversed = state();
        reversed.actions = vec!["AXPress".into()];
        assert_eq!(reversed.drift_from(&node()), Drift::Same);
    }

    /// A menu item stands in no window: its node carries an empty rectangle while
    /// its live element may report one. Comparing those two would call every menu
    /// item changed, and then no menu press would ever be cached.
    #[test]
    fn a_frame_that_one_side_does_not_have_is_no_difference() {
        let mut menu = node();
        menu.bounds = Rect::new(0.0, 0.0, 0.0, 0.0);
        assert_eq!(state().drift_from(&menu), Drift::Same);

        let mut without = state();
        without.has_frame = false;
        without.bounds = Rect::new(0.0, 0.0, 0.0, 0.0);
        assert_eq!(without.drift_from(&node()), Drift::Same);
    }

    #[test]
    fn web_context_includes_the_root_and_its_descendants_only() {
        assert!(!web_context(false, "AXTextField", ""));
        assert!(web_context(false, "AXWebArea", ""));
        assert!(web_context(false, "AXGroup", "AXWebArea"));
        assert!(web_context(true, "AXTextField", ""));
    }

    #[test]
    fn web_nodes_exclude_browser_chrome_and_a_visible_root_is_ready() {
        let tree = web_tree();
        let ids: Vec<NodeId> = tree.web_nodes().into_iter().map(|node| node.id).collect();
        assert_eq!(ids, vec![NodeId(1), NodeId(2)]);
        assert!(tree.web_content_ready());
    }

    #[test]
    fn incomplete_or_ambiguous_web_captures_are_not_ready() {
        let mut chrome_only = web_tree();
        chrome_only.web_node_ids = vec![NodeId(3)];
        assert!(!chrome_only.web_content_ready());

        let mut no_root_frame = web_tree();
        no_root_frame.nodes[0].bounds = Rect::new(0.0, 0.0, 0.0, 0.0);
        assert!(!no_root_frame.web_content_ready());

        let mut degraded = web_tree();
        degraded.degraded = true;
        assert!(!degraded.web_content_ready());

        let mut truncated = web_tree();
        truncated.truncated = true;
        assert!(!truncated.web_content_ready());

        let mut multiple_windows = web_tree();
        multiple_windows.windows_read = 2;
        assert!(!multiple_windows.web_content_ready());
    }

    /// Measured in the browser bench: Safari with a second window next to the
    /// focused one reported windows=2, windows_read=1, and the old
    /// `windows == 1` clause refused every web capture persistently — a
    /// form-fill run died after typing before its Save click. A bystander
    /// window says nothing about the read window's completeness.
    #[test]
    fn a_bystander_window_does_not_make_the_read_window_unready() {
        let mut two_windows = web_tree();
        two_windows.windows = 2;
        assert!(two_windows.web_content_ready());
    }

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

    // ---- the prompt slot

    /// The batch and its slot numbers are one thing in two places. If a name is
    /// added or moved without its constant, every node reads a role where a
    /// position stands — and that is silent, because the values are all strings
    /// and all non-empty.
    #[test]
    fn the_slots_and_the_attribute_names_move_together() {
        const SLOTS: [usize; 12] = [
            A_ROLE,
            A_SUBROLE,
            A_TITLE,
            A_DESC,
            A_VALUE,
            A_IDENTIFIER,
            A_POSITION,
            A_SIZE,
            A_ENABLED,
            A_FOCUSED,
            A_PLACEHOLDER,
            A_CHILDREN,
        ];
        let mut sorted = SLOTS;
        sorted.sort_unstable();
        assert_eq!(
            sorted,
            [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11],
            "every slot is named exactly once"
        );
        assert_eq!(ATTRS.len(), 12, "one value comes back per requested name");
        assert_eq!(ATTRS[A_PLACEHOLDER], "AXPlaceholderValue");
        assert_eq!(ATTRS[A_CHILDREN], "AXChildren");
        assert_eq!(ATTRS[A_ROLE], "AXRole");
        assert_eq!(ATTRS[A_FOCUSED], "AXFocused");

        let mut names: Vec<&str> = ATTRS.to_vec();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), ATTRS.len(), "no attribute is asked for twice");
    }

    /// The case the whole attribute exists for: an empty field whose only word
    /// is its prompt.
    #[test]
    fn a_prompt_names_a_field_that_has_nothing_else() {
        assert_eq!(label_of(None, None, Some("Search")), "Search");
        assert_eq!(label_of(Some(""), Some(""), Some("Suchen")), "Suchen");
    }

    /// A prompt is the weakest of the three, not a peer: an element with a title
    /// keeps it, otherwise every search field would answer to two names.
    #[test]
    fn a_prompt_never_overrides_a_title() {
        assert_eq!(label_of(Some("Adresse"), None, Some("Search")), "Adresse");
        assert_eq!(label_of(None, Some("Adresse"), Some("Search")), "Adresse");
    }

    /// No prompt, no title, no description: the label stays empty exactly as
    /// before the attribute was read. A field without a prompt must not become
    /// nameless-by-accident, and a node that was nameless must stay so.
    #[test]
    fn without_a_prompt_the_label_is_what_it_was() {
        assert_eq!(label_of(None, None, None), "");
        assert_eq!(label_of(Some(""), None, Some("")), "");
        assert_eq!(label_of(Some("Titel"), Some("Beschreibung"), None), "Titel");
    }

    /// Parsing the state attributes, with the two texts that name an element.
    /// Position, size and enabled are absent here — a frame and a boolean are
    /// not things a test can build — and a missing frame has to read as "no
    /// frame", not as a frame at the origin.
    #[test]
    fn a_state_is_parsed_from_its_slots() {
        let vals = vec![
            cf("AXTextField"),
            cf(""),
            cf(""),
            cf("Search"),
            None,
            None,
            None,
            None,
        ];
        let state = state_from(&vals, Scale::one()).expect("four of eight is an answer");
        assert_eq!(state.role, "AXTextField");
        assert_eq!(state.label, "Search", "the prompt is the name");
        assert!(state.enabled, "an absent AXEnabled means enabled");
        assert!(!state.has_frame);
        assert!(state.actions.is_empty(), "no actions is an empty list");
    }

    /// Nothing readable is not a state. Taking it as one would let a caller
    /// compare against a role of "" and confirm whatever answered nothing.
    #[test]
    fn no_answer_is_no_state() {
        let empty: Vec<Option<Cf>> = vec![None, None, None, None, None, None, None, None];
        assert!(state_from(&empty, Scale::one()).is_none());
        assert!(state_from(&[], Scale::one()).is_none());
    }

    /// Two fields with the same name stand in different places: the focused one
    /// has to be *this* one, not a neighbour with the same label.
    #[test]
    fn the_same_name_in_another_place_is_another_element() {
        let mut state = state();
        state.role = "AXTextField".into();
        state.label = "Search".into();
        let mut field = node();
        field.role = "AXTextField".into();
        field.label = "Search".into();
        field.bounds = Rect::new(100.0, 200.0, 40.0, 20.0);
        assert!(state.is_the_node(&field));

        state.bounds = Rect::new(100.0, 400.0, 40.0, 20.0);
        assert!(
            !state.is_the_node(&field),
            "a field 200 points lower is not the one that was aimed at"
        );
    }

    /// A refused focus write is a finding with a reason, not a retry. The code is
    /// the one a read-only element produces.
    #[test]
    fn a_refused_focus_write_says_what_was_refused() {
        let e = set_failure(-25205);
        let text = e.to_string();
        assert!(text.contains("focus"), "{text}");
        assert!(
            !text.contains("-25205"),
            "no number in the sentence: {text}"
        );
        assert!(set_failure(-25299).to_string().contains("-25299"));
    }

    /// Window titles: exact wins, one partial is taken, two partials refuse,
    /// nothing names what is open.
    #[test]
    fn a_window_title_picks_one_window_or_refuses() {
        let t = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let titles = t(&["Inbox", "Rechnung Mai", "Rechnung Juni", "Entwurf"]);
        assert_eq!(match_window_title(&titles, "inbox"), Ok(0));
        assert_eq!(match_window_title(&titles, "Entwurf"), Ok(3));
        assert_eq!(match_window_title(&titles, "\"Rechnung Mai\""), Ok(1));
        let amb = match_window_title(&titles, "Rechnung").unwrap_err();
        assert!(amb.contains("2 windows match"), "{amb}");
        assert!(amb.contains("Rechnung Mai") && amb.contains("Rechnung Juni"));
        let none = match_window_title(&titles, "Kalender").unwrap_err();
        assert!(none.contains("no window matches"), "{none}");
        assert!(none.contains("Inbox"), "{none}");
        assert!(match_window_title(&titles, "  ").is_err());
        // An empty title (a panel) never matches anything, not even "".
        assert!(match_window_title(&t(&["", "Inbox"]), "panel").is_err());
    }
}
