//! macOS backend.
//!
//! Today: display geometry, TCC status and the Accessibility tree. All of it
//! through C FFI against CoreGraphics and ApplicationServices — no ObjC
//! runtime, which is why the core stays platform-free.

use rustdive_core::{DisplayInfo, Platform, Scale, SceneSnapshot, SnapshotSource, SourceError};

#[cfg(target_os = "macos")]
pub mod ax;
pub mod input;
pub mod notify;
pub mod proc;

pub use imp::*;

/// Reads the state through the Accessibility tree.
pub struct MacSource {
    pub scale: Scale,
}

impl MacSource {
    pub fn new(scale: Scale) -> Self {
        Self { scale }
    }

    /// Takes the scale from the main display when none is set.
    pub fn detect() -> Self {
        let scale = display_info().map(|d| d.scale).unwrap_or_default();
        Self { scale }
    }
}

impl SnapshotSource for MacSource {
    fn snapshot(&self) -> Result<SceneSnapshot, SourceError> {
        #[cfg(target_os = "macos")]
        {
            let tree = ax::capture_tree(self.scale)?;
            Ok(SceneSnapshot::seal_with(
                Platform::MacOs,
                display_info(),
                tree.nodes,
                tree.degraded || tree.truncated,
            ))
        }
        #[cfg(not(target_os = "macos"))]
        {
            Err(SourceError::Unsupported("AX snapshots exist only on macOS"))
        }
    }
}

/// What the user has allowed RustDive to do.
///
/// Both rights are mandatory. Screen Recording is needed for verification (did
/// the click land?), Accessibility for the Accessibility tree and injection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TccStatus {
    pub accessibility: bool,
    pub screen_recording: bool,
}

impl TccStatus {
    pub fn complete(&self) -> bool {
        self.accessibility && self.screen_recording
    }

    pub fn missing(&self) -> Vec<&'static str> {
        let mut out = Vec::new();
        if !self.screen_recording {
            out.push("Screen Recording");
        }
        if !self.accessibility {
            out.push("Accessibility");
        }
        out
    }
}

#[cfg(target_os = "macos")]
mod imp {
    use super::{DisplayInfo, TccStatus};
    use rustdive_core::Scale;

    type CGDirectDisplayID = u32;
    type CGDisplayModeRef = *mut std::ffi::c_void;
    type Boolean = u8;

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

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct CGRect {
        origin: CGPoint,
        size: CGSize,
    }

    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        fn CGMainDisplayID() -> CGDirectDisplayID;
        fn CGDisplayPixelsWide(display: CGDirectDisplayID) -> usize;
        fn CGDisplayPixelsHigh(display: CGDirectDisplayID) -> usize;
        fn CGDisplayBounds(display: CGDirectDisplayID) -> CGRect;
        fn CGDisplayCopyDisplayMode(display: CGDirectDisplayID) -> CGDisplayModeRef;
        fn CGDisplayModeGetPixelWidth(mode: CGDisplayModeRef) -> usize;
        fn CGDisplayModeGetPixelHeight(mode: CGDisplayModeRef) -> usize;
        fn CGDisplayModeRelease(mode: CGDisplayModeRef);
        fn CGPreflightScreenCaptureAccess() -> Boolean;
        fn CGRequestScreenCaptureAccess() -> Boolean;
    }

    #[link(name = "ApplicationServices", kind = "framework")]
    unsafe extern "C" {
        fn AXIsProcessTrusted() -> Boolean;
        fn AXIsProcessTrustedWithOptions(options: *const std::ffi::c_void) -> Boolean;
        static kAXTrustedCheckOptionPrompt: *const std::ffi::c_void;
    }

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        fn CFDictionaryCreate(
            allocator: *const std::ffi::c_void,
            keys: *const *const std::ffi::c_void,
            values: *const *const std::ffi::c_void,
            num_values: isize,
            key_callbacks: *const std::ffi::c_void,
            value_callbacks: *const std::ffi::c_void,
        ) -> *const std::ffi::c_void;
        fn CFRelease(cf: *const std::ffi::c_void);
        static kCFBooleanTrue: *const std::ffi::c_void;
        static kCFTypeDictionaryKeyCallBacks: std::ffi::c_void;
        static kCFTypeDictionaryValueCallBacks: std::ffi::c_void;
    }

    /// Geometry of the main display.
    ///
    /// `CGDisplayPixelsWide` returns the *point* width in HiDPI modes, not the
    /// pixel width — the name leads you astray. The real pixel size is only in
    /// the DisplayMode. Whoever does not make that distinction gets a factor of
    /// 1.0 instead of 2.0 on a Retina Mac and clicks beside the target later.
    pub fn display_info() -> Option<DisplayInfo> {
        // SAFETY: all calls have existed since macOS 10.0 or 10.15, get a
        // valid display handle and only fill return values. `mode` is released
        // after use.
        unsafe {
            let id = CGMainDisplayID();
            let bounds = CGDisplayBounds(id);
            let logical_w = bounds.size.width;
            if logical_w <= 0.0 {
                return None;
            }

            let mode = CGDisplayCopyDisplayMode(id);
            let (pw, ph) = if mode.is_null() {
                (CGDisplayPixelsWide(id), CGDisplayPixelsHigh(id))
            } else {
                let w = CGDisplayModeGetPixelWidth(mode);
                let h = CGDisplayModeGetPixelHeight(mode);
                CGDisplayModeRelease(mode);
                (w, h)
            };
            if pw == 0 || ph == 0 {
                return None;
            }

            Some(DisplayInfo {
                physical_w: pw as u32,
                physical_h: ph as u32,
                scale: Scale::new(pw as f64 / logical_w),
            })
        }
    }

    /// Asks the system for Screen Recording and shows the dialog while doing
    /// it.
    ///
    /// The same distinction as with Accessibility: `Preflight` only answers,
    /// `Request` asks. Without `Request` the program never appears in the list,
    /// and the user searches in vain for an entry that does not exist.
    pub fn request_screen_capture() -> bool {
        // SAFETY: a pure query with a dialog; no pointer, no ownership.
        unsafe { CGRequestScreenCaptureAccess() != 0 }
    }

    /// Asks the system for the Accessibility permission and shows the dialog
    /// while doing it.
    ///
    /// The difference from `tcc_status` is the whole point:
    /// `AXIsProcessTrusted` only *answers*, it never *asks*. A program that
    /// calls only that waits for a permission that was never requested — and
    /// the user sees nowhere that something is missing.
    /// `AXIsProcessTrustedWithOptions` with `kAXTrustedCheckOptionPrompt` shows
    /// the system dialog, and that one has the button that opens the right page
    /// of System Settings.
    ///
    /// Returns whether the right already existed at the moment of the call.
    /// `false` here does not mean "denied" but "not granted yet" — the decision
    /// is made in the dialog, not in this function.
    pub fn request_accessibility() -> bool {
        // SAFETY: the identifier `kAXTrustedCheckOptionPrompt` and
        // `kCFBooleanTrue` are valid objects exported by the framework. The
        // dictionary is created with one entry and released after use;
        // `CFRelease` on it is the only ownership that arises.
        unsafe {
            let keys = [kAXTrustedCheckOptionPrompt];
            let values = [kCFBooleanTrue];
            let options = CFDictionaryCreate(
                std::ptr::null(),
                keys.as_ptr(),
                values.as_ptr(),
                1,
                &kCFTypeDictionaryKeyCallBacks as *const std::ffi::c_void,
                &kCFTypeDictionaryValueCallBacks as *const std::ffi::c_void,
            );
            if options.is_null() {
                return AXIsProcessTrusted() != 0;
            }
            let trusted = AXIsProcessTrustedWithOptions(options) != 0;
            CFRelease(options);
            trusted
        }
    }

    pub fn tcc_status() -> TccStatus {
        // SAFETY: both functions are pure status queries without a side effect.
        unsafe {
            TccStatus {
                accessibility: AXIsProcessTrusted() != 0,
                screen_recording: CGPreflightScreenCaptureAccess() != 0,
            }
        }
    }
}

#[cfg(not(target_os = "macos"))]
mod imp {
    use super::TccStatus;
    use rustdive_core::DisplayInfo;

    pub fn display_info() -> Option<DisplayInfo> {
        None
    }

    // A second copy of both permission functions used to stand here, and it
    // called CGRequestScreenCaptureAccess and AXIsProcessTrustedWithOptions —
    // macOS symbols inside a module that only compiles where they do not
    // exist. The module was never built on its target, so nobody noticed that
    // it could not have compiled at all. The working pair is below.
    pub fn tcc_status() -> TccStatus {
        TccStatus::default()
    }

    /// On systems without Accessibility there is nothing to ask for.
    pub fn request_accessibility() -> bool {
        true
    }

    pub fn request_screen_capture() -> bool {
        true
    }
}
