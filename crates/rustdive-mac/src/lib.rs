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
pub mod screen;

pub use imp::*;

/// Validate an already-read display generation without replacing missing or
/// invalid geometry with a guessed 1x scale.
pub fn checked_display_scale(display: Option<DisplayInfo>) -> Result<Scale, String> {
    let scale = display
        .ok_or_else(|| {
            "display geometry is unavailable — no native coordinates guessed".to_string()
        })?
        .scale;
    scale
        .validate()
        .map_err(|error| format!("{error} — no native coordinates guessed"))
}

/// Read and validate the current main-display scale as one generation.
pub fn display_scale_checked() -> Result<Scale, String> {
    checked_display_scale(display_info())
}

/// Reads the state through the Accessibility tree.
pub struct MacSource {
    pub scale: Scale,
}

impl MacSource {
    pub fn new(scale: Scale) -> Self {
        Self { scale }
    }

    /// Takes the scale from the main display, or refuses if it cannot be read.
    pub fn detect() -> Result<Self, String> {
        Ok(Self {
            scale: display_scale_checked()?,
        })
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
    /// Voice is optional, so this is a tri-state and not a boolean: "not asked
    /// yet" is not "denied", and a panel that shows the second when the first is
    /// true sends people to a settings pane where nothing was ever refused.
    pub microphone: Consent,
    pub speech: Consent,
}

/// An optional right, with the difference that matters to a person.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Consent {
    #[default]
    NotAsked,
    Granted,
    /// Refused, or restricted by a policy the user cannot change here.
    Denied,
    /// The framework or class is not there — an older system, or a build that
    /// never asked.
    Unavailable,
}

impl Consent {
    pub fn tag(self) -> &'static str {
        match self {
            Consent::NotAsked => "not asked",
            Consent::Granted => "granted",
            Consent::Denied => "denied",
            Consent::Unavailable => "unavailable",
        }
    }

    /// The three codes both frameworks use: 0 not determined, 1 restricted,
    /// 2 denied, 3 authorized.
    pub fn from_code(code: i64) -> Consent {
        match code {
            0 => Consent::NotAsked,
            1 | 2 => Consent::Denied,
            3 => Consent::Granted,
            _ => Consent::Unavailable,
        }
    }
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
    use super::Consent;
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
        fn CGDisplayBounds(display: CGDirectDisplayID) -> CGRect;
        fn CGDisplayCopyDisplayMode(display: CGDirectDisplayID) -> CGDisplayModeRef;
        fn CGDisplayModeGetPixelWidth(mode: CGDisplayModeRef) -> usize;
        fn CGDisplayModeGetPixelHeight(mode: CGDisplayModeRef) -> usize;
        fn CGDisplayModeRelease(mode: CGDisplayModeRef);
        fn CGPreflightScreenCaptureAccess() -> Boolean;
        fn CGRequestScreenCaptureAccess() -> Boolean;
    }

    // AVFoundation and Speech, for the two optional rights. The statics are read
    // for the linker's sake: a framework nothing references is dropped, its
    // classes are never registered, and `objc_getClass` returns null while the
    // code looks fine — the same trap WebKit set in the window crate.
    #[link(name = "AVFoundation", kind = "framework")]
    unsafe extern "C" {
        static AVMediaTypeAudio: *const std::ffi::c_void;
    }

    #[link(name = "Speech", kind = "framework")]
    unsafe extern "C" {
        static SFSpeechErrorDomain: *const std::ffi::c_void;
    }

    #[link(name = "objc")]
    unsafe extern "C" {
        fn objc_getClass(name: *const std::os::raw::c_char) -> *const std::ffi::c_void;
        fn sel_registerName(name: *const std::os::raw::c_char) -> *const std::ffi::c_void;
        fn objc_msgSend();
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
            let logical_h = bounds.size.height;
            if logical_w <= 0.0 || logical_h <= 0.0 {
                return None;
            }

            let mode = CGDisplayCopyDisplayMode(id);
            if mode.is_null() {
                // CGDisplayPixelsWide/High are point-sized in HiDPI modes and
                // would silently forge an accepted 1x geometry on Retina.
                return None;
            }
            let pw = CGDisplayModeGetPixelWidth(mode);
            let ph = CGDisplayModeGetPixelHeight(mode);
            CGDisplayModeRelease(mode);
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

    /// Asks a class method that answers with one of the three TCC codes.
    ///
    /// `media` is the media-type string the class expects, for the microphone;
    /// `None` asks the argument-less variant, which is what the speech recognizer
    /// offers. Both are class methods, so the receiver is the class object.
    unsafe fn consent_of(
        cls: &str,
        selector: &str,
        media: Option<*const std::ffi::c_void>,
    ) -> Consent {
        unsafe {
            let Ok(name) = std::ffi::CString::new(cls) else {
                return Consent::Unavailable;
            };
            let class = objc_getClass(name.as_ptr());
            if class.is_null() {
                // The framework is not loaded, or the class does not exist on this
                // system. Saying "denied" here would be a lie about the user.
                return Consent::Unavailable;
            }
            let Ok(sel_name) = std::ffi::CString::new(selector) else {
                return Consent::Unavailable;
            };
            let sel = sel_registerName(sel_name.as_ptr());
            let code: i64 = match media {
                Some(m) => {
                    let f: unsafe extern "C" fn(
                        *const std::ffi::c_void,
                        *const std::ffi::c_void,
                        *const std::ffi::c_void,
                    ) -> i64 = std::mem::transmute(objc_msgSend as *const ());
                    f(class, sel, m)
                }
                None => {
                    let f: unsafe extern "C" fn(
                        *const std::ffi::c_void,
                        *const std::ffi::c_void,
                    ) -> i64 = std::mem::transmute(objc_msgSend as *const ());
                    f(class, sel)
                }
            };
            Consent::from_code(code)
        }
    }

    pub fn tcc_status() -> TccStatus {
        // SAFETY: both functions are pure status queries without a side effect.
        unsafe {
            // Read so the frameworks are linked in; the class lookup alone does
            // not keep them.
            let _ = (AVMediaTypeAudio, SFSpeechErrorDomain);
            TccStatus {
                accessibility: AXIsProcessTrusted() != 0,
                screen_recording: CGPreflightScreenCaptureAccess() != 0,
                microphone: consent_of(
                    "AVCaptureDevice",
                    "authorizationStatusForMediaType:",
                    Some(AVMediaTypeAudio),
                ),
                speech: consent_of("SFSpeechRecognizer", "authorizationStatus", None),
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_scale_never_defaults_when_geometry_is_missing_or_invalid() {
        assert!(checked_display_scale(None).is_err());
        for factor in [0.0, -2.0, f64::NAN, f64::INFINITY] {
            let display = DisplayInfo {
                physical_w: 100,
                physical_h: 100,
                scale: Scale::new(factor),
            };
            assert!(checked_display_scale(Some(display)).is_err());
        }
        let display = DisplayInfo {
            physical_w: 200,
            physical_h: 100,
            scale: Scale::new(2.0),
        };
        assert_eq!(checked_display_scale(Some(display)), Ok(Scale::new(2.0)));
    }
}
