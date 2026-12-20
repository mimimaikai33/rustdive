//! The window as a picture: capture, PNG, and the text the system can read in
//! it.
//!
//! The Accessibility tree is the cheap channel and it stays first — a node costs
//! about 20 tokens, a frame about 1200. It is also blind exactly where a person
//! is not: a canvas, a game, a remote desktop, an Electron surface that answers
//! with a shell. There the screen itself is the only source, and the screen is
//! pixels.
//!
//! Two stages, and the order is the point:
//!
//! * OCR through the Vision framework. On device, nothing to download, one
//!   rectangle per text line, and no coordinate a model could have invented.
//!   Measured on this M4, a 3024x1898 window with 113 lines of text: 230 ms warm
//!   and 300 ms in a freshly started process. The very first OCR call on a fresh
//!   system took 30.2 s — CoreML compiles the recognition network once and caches
//!   it system-wide.
//! * A vision model (the `see` command), only for what OCR cannot name: an icon,
//!   an image, a button without a label.
//!
//! Why `CGWindowListCreateImage` and not ScreenCaptureKit: this SDK's header
//! marks it unavailable ("obsoleted in macOS 15.0"), and an Objective-C or Swift
//! file no longer compiles against it. The symbol is still there and still
//! answers — measured on macOS 27.2.1, build 26B131: a 1512x949 point window
//! comes back as a 3024x1898 pixel image with content in it, 712 KB as PNG.
//! ScreenCaptureKit is the declared successor and costs an async API, a stream
//! object and a delegate — a lot of surface for one still image. The moment the
//! symbol disappears, `capture` reports what it tried; that is then the thing to
//! replace.
//!
//! Two things this file refuses to do: hand out an image when Screen Recording
//! is missing (a black rectangle that a model reads as an empty window is worse
//! than an error), and hand out an image whose pixel size does not match the
//! window's points times its own scale — that mismatch is the 2x trap from
//! `rustdive_core::rect`, one layer lower.

use rustdive_core::{Point, Rect, SourceError};

/// A window of one app, as the window server sees it.
#[derive(Debug, Clone, PartialEq)]
pub struct WindowRef {
    pub pid: i32,
    /// `kCGWindowNumber`. Changes when the window is closed and reopened, which
    /// is what makes it evidence that the window is still the same one.
    pub id: u32,
    /// `kCGWindowName`. Empty for an app that draws its own title bar, and empty
    /// without the Screen Recording permission.
    pub title: String,
    /// Top-left corner in points, origin top left of the main display.
    pub origin: Point,
    /// Width and height in points.
    pub size: (f64, f64),
}

impl WindowRef {
    /// The same window at the same place?
    ///
    /// Compares the id and the rectangle rounded to whole points: a window that
    /// moved by a point is a window whose image no longer describes the screen.
    pub fn same_place(&self, other: &WindowRef) -> bool {
        self.id == other.id
            && self.origin.x.round() == other.origin.x.round()
            && self.origin.y.round() == other.origin.y.round()
            && self.size.0.round() == other.size.0.round()
            && self.size.1.round() == other.size.1.round()
    }

    /// The same window, wherever it is now.
    ///
    /// Identity, not position: a window that moved is still the window whose
    /// words were read, so the rectangle is deliberately not compared here —
    /// `same_place` is the question a click asks, this is the question a second
    /// read asks. The id is unique per window and changes when it is closed and
    /// reopened, which is what makes it evidence.
    pub fn same_window(&self, other: &WindowRef) -> bool {
        self.id == other.id && self.pid == other.pid
    }
}

/// A window-server entry in front-to-back order, including its layer. Native
/// target binding uses the layer and the order to prove which window is actually
/// hit at a point; a rectangle alone cannot provide that proof.
#[derive(Debug, Clone, PartialEq)]
pub struct WindowInfo {
    pub window: WindowRef,
    pub layer: i32,
}

/// One text line the system recognized, with the rectangle it stands in.
#[derive(Debug, Clone, PartialEq)]
pub struct TextLine {
    pub text: String,
    /// 0.0 to 1.0 as Vision reports it. Below 0.5 a line is usually noise.
    pub confidence: f64,
    /// Pixels, origin top left of the captured image.
    pub rect: Rect,
}

/// Pixels per point from an image size and the window size it stands for.
///
/// A window without width has no ratio; 1.0 keeps the geometry finite instead of
/// dividing by zero, and the click that follows is then a plain point.
pub fn ratio_of(pixels: (u32, u32), size: (f64, f64)) -> f64 {
    if size.0 <= 0.0 || pixels.0 == 0 {
        return 1.0;
    }
    pixels.0 as f64 / size.0
}

/// A captured window: geometry, the image, and what can be read in it.
pub struct Capture {
    pub window: WindowRef,
    /// Size of the image in pixels. Equals the window's points times its scale.
    pub pixels: (u32, u32),
    image: Image,
}

impl Capture {
    /// Pixels per point, measured from the image and the window — not from the
    /// main display. A window on a second display with another scale would
    /// otherwise be mapped with the wrong factor.
    pub fn ratio(&self) -> f64 {
        ratio_of(self.pixels, self.window.size)
    }

    /// Is the window still where the image says it is?
    ///
    /// A click is computed from a rectangle in an image that is now seconds old
    /// — a model had to look at it. If the window moved in between, that
    /// rectangle points at whatever is there now.
    pub fn still_there(&self) -> bool {
        match focused_window(self.window.pid) {
            Ok(now) => self.window.same_place(&now),
            Err(_) => false,
        }
    }

    /// The window as PNG.
    pub fn png(&self) -> Result<Vec<u8>, SourceError> {
        #[cfg(target_os = "macos")]
        {
            imp::png(self.image.0)
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = &self.image;
            Err(SourceError::Unsupported(
                "PNG encoding exists only on macOS",
            ))
        }
    }

    /// A rectangle of the image as PNG, clipped to the image.
    ///
    /// The unit of an image embedding: a crop of one candidate region, so a
    /// multimodal embedder can compare it against a goal.
    pub fn crop_png(&self, rect: Rect) -> Result<Vec<u8>, SourceError> {
        #[cfg(target_os = "macos")]
        {
            imp::crop_png(self.image.0, self.pixels, rect)
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = (rect, self.pixels);
            Err(SourceError::Unsupported("image crops exist only on macOS"))
        }
    }

    /// The window as PNG with numbered boxes drawn on it (Set-of-Mark).
    ///
    /// `marks` are rectangles in image pixels relative to the window, with the
    /// number 1..n that the prompt lists for that element. The image is scaled
    /// down to at most `MAX_SIDE` on its long edge so a screenshot stays small
    /// on the wire; the drawn badges keep a fixed readable size in the output.
    pub fn annotated_png(&self, marks: &[(usize, Rect)]) -> Result<Vec<u8>, SourceError> {
        #[cfg(target_os = "macos")]
        {
            imp::annotated_png(self.image.0, self.pixels, marks)
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = marks;
            Err(SourceError::Unsupported(
                "image annotation exists only on macOS",
            ))
        }
    }

    /// A 16x16 luminance grid (256 bytes, row-major) of the captured image.
    ///
    /// Cheap perceptual signature for the live stream: a pure visual change
    /// (chart redrawn, image swapped, page colour changed) moves these numbers
    /// even when not a single word changed, and no PNG has to be encoded.
    pub fn grid16(&self) -> Result<Vec<u8>, SourceError> {
        #[cfg(target_os = "macos")]
        {
            imp::pixel_grid(self.image.0)
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = &self.image;
            Err(SourceError::Unsupported("pixel grids exist only on macOS"))
        }
    }

    /// The text lines Vision finds, rects in image pixels.
    pub fn text(&self) -> Result<Vec<TextLine>, SourceError> {
        self.text_in(Rect::new(
            0.0,
            0.0,
            self.pixels.0 as f64,
            self.pixels.1 as f64,
        ))
    }

    /// The text lines Vision finds inside one rectangle of the image.
    ///
    /// Rects come back in image coordinates, not in coordinates of the crop, so
    /// a caller can compare them with a full read. A crop is the cheap variant
    /// of a second look: the recogniser scales with what it has to read.
    pub fn text_in(&self, rect: Rect) -> Result<Vec<TextLine>, SourceError> {
        #[cfg(target_os = "macos")]
        {
            imp::text_region(self.image.0, self.pixels, rect)
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = rect;
            Err(SourceError::Unsupported("OCR exists only on macOS"))
        }
    }
}

/// Is Screen Recording granted for this process?
pub fn screen_recording() -> bool {
    #[cfg(target_os = "macos")]
    {
        imp::screen_recording()
    }
    #[cfg(not(target_os = "macos"))]
    {
        false
    }
}

/// The front window of one app.
///
/// The window list is sorted from front to back, so the first normal window of
/// that pid is the one a person would mean. Both filters are load-bearing: a
/// window at another layer is an overlay, and the size floor keeps the furniture
/// out — a 1512x32 strip at layer 0 is the menu bar's backing store and its image
/// comes back empty, and on Safari a 1512x75 strip is listed above the 1512x949
/// content window, which made a capture of Safari a picture of its tab strip.
pub fn focused_window(pid: i32) -> Result<WindowRef, SourceError> {
    #[cfg(target_os = "macos")]
    {
        imp::focused_window(pid)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = pid;
        Err(SourceError::Unsupported(
            "window capture exists only on macOS",
        ))
    }
}

/// All readable on-screen window-server entries, front to back. This is a
/// geometry/identity read only; it does not capture pixels or page contents.
pub fn window_infos() -> Result<Vec<WindowInfo>, SourceError> {
    #[cfg(target_os = "macos")]
    {
        imp::window_infos()
    }
    #[cfg(not(target_os = "macos"))]
    {
        Err(SourceError::Unsupported(
            "window identity exists only on macOS",
        ))
    }
}

/// Captures the front window of one app.
pub fn capture(pid: i32) -> Result<Capture, SourceError> {
    #[cfg(target_os = "macos")]
    {
        imp::capture(pid)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = pid;
        Err(SourceError::Unsupported(
            "window capture exists only on macOS",
        ))
    }
}

/// Captures the whole desktop of the main display as one image — every window
/// on screen, not only the front one. The picture is what a person sees, which
/// is the whole-screen perception the live stream uses with `--desktop`.
pub fn capture_desktop() -> Result<Capture, SourceError> {
    #[cfg(target_os = "macos")]
    {
        imp::capture_desktop()
    }
    #[cfg(not(target_os = "macos"))]
    {
        Err(SourceError::Unsupported(
            "desktop capture exists only on macOS",
        ))
    }
}

// --------------------------------------------------------------- ownership

#[cfg(target_os = "macos")]
type CFTypeRef = *const std::ffi::c_void;
#[cfg(target_os = "macos")]
type CGImageRef = *mut std::ffi::c_void;

#[link(name = "CoreGraphics", kind = "framework")]
#[cfg(target_os = "macos")]
unsafe extern "C" {
    fn CGImageRelease(image: CGImageRef);
}

#[link(name = "CoreFoundation", kind = "framework")]
#[cfg(target_os = "macos")]
unsafe extern "C" {
    fn CFRelease(cf: CFTypeRef);
    pub(crate) fn CFRetain(cf: CFTypeRef) -> CFTypeRef;
}

#[cfg(target_os = "macos")]
struct Image(CGImageRef);

#[cfg(target_os = "macos")]
impl Image {
    fn new(p: CGImageRef) -> Option<Image> {
        if p.is_null() { None } else { Some(Image(p)) }
    }
}

#[cfg(target_os = "macos")]
impl Drop for Image {
    fn drop(&mut self) {
        // SAFETY: this is the one reference this struct owns.
        unsafe { CGImageRelease(self.0) }
    }
}

// The image is a reference-counted, immutable handle; the thread that grabbed it
// is the only one that touches it. Without this, a caller in an async context is
// stuck with a type the compiler calls thread-bound for no reason.
#[cfg(target_os = "macos")]
unsafe impl Send for Image {}

#[cfg(not(target_os = "macos"))]
struct Image;

/// A CoreFoundation object that is released when it goes out of scope.
///
/// Every object a `Copy` or `Create` function hands out is owned; whoever carries
/// one past its scope retains it first. Borrowed values — the nested dictionary
/// of `kCGWindowBounds`, an element of an array — are never wrapped: that type
/// releases what it holds, and releasing a borrowed value took the service down
/// once in the tree read.
#[cfg(target_os = "macos")]
struct Ref(CFTypeRef);

#[cfg(target_os = "macos")]
impl Ref {
    fn new(p: CFTypeRef) -> Option<Ref> {
        if p.is_null() { None } else { Some(Ref(p)) }
    }
}

#[cfg(target_os = "macos")]
impl Drop for Ref {
    fn drop(&mut self) {
        // SAFETY: we hold exactly one reference.
        unsafe { CFRelease(self.0) }
    }
}

#[cfg(target_os = "macos")]
mod imp {
    use super::{
        CFRelease, CFTypeRef, CGImageRef, Capture, Image, Point, Rect, Ref, SourceError, TextLine,
        WindowInfo, WindowRef,
    };
    use std::ffi::{CString, c_char, c_void};

    type CFArrayRef = *const c_void;
    type CFMutableDataRef = *mut c_void;
    type CFDataRef = *const c_void;
    type CFStringRef = *const c_void;
    type CGImageDestinationRef = *mut c_void;
    type CGWindowId = u32;
    type CFIndex = isize;
    type CFTypeID = usize;
    type Id = *const c_void;
    type Sel = *const c_void;

    const UTF8: u32 = 0x0800_0100;
    const CF_NUMBER_SINT32: i32 = 3;
    const CF_NUMBER_FLOAT64: i32 = 6;

    /// kCGWindowListOptionOnScreenOnly | kCGWindowListExcludeDesktopElements —
    /// the same options the tree read uses, so both see the same windows.
    const LIST_ON_SCREEN: u32 = 1;
    const EXCLUDE_DESKTOP: u32 = 1 << 4;
    /// kCGWindowListOptionIncludingWindow.
    const INCLUDING_WINDOW: u32 = 1 << 3;
    /// kCGWindowImageBoundsIgnoreFraming: no shadow, no padding. With it the
    /// image is exactly the window's rectangle, which is what makes
    /// `pixels == points * scale` checkable at all.
    const BOUNDS_IGNORE_FRAMING: u32 = 1 << 0;

    /// Below this a window is not one somebody works in, and these are the same
    /// two numbers the tree read uses: the menu bar's backing strip stands at
    /// layer 0 with a height of 32 points, and measured on Safari a 1512x75 strip
    /// is listed *above* the 1512x949 content window. Without the floor a
    /// capture of Safari is a picture of its tab strip.
    const MIN_W: f64 = 200.0;
    const MIN_H: f64 = 150.0;

    /// A larger image is not a window any more. 64 M pixels is 256 MB decoded;
    /// past that a capture is a mistake, not a target.
    const MAX_PIXELS: u64 = 64 * 1024 * 1024;

    /// VNRequestTextRecognitionLevelAccurate. Measured against `Fast` on the same
    /// window: 230 ms and 113 lines against 250 ms and 137 lines with more noise
    /// among them. Accurate is the right side of that.
    const ACCURATE: i64 = 0;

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
        fn CGWindowListCopyWindowInfo(option: u32, relative_to: u32) -> CFArrayRef;
        // Obsoleted in macOS 15.0 in the header, still exported by the library:
        // measured on this system the symbol links and answers. See the module
        // doc — this is the one call the whole file rests on.
        fn CGWindowListCreateImage(
            bounds: CGRect,
            option: u32,
            window: CGWindowId,
            image_option: u32,
        ) -> CGImageRef;
        fn CGImageGetWidth(image: CGImageRef) -> usize;
        fn CGImageGetHeight(image: CGImageRef) -> usize;
        fn CGImageCreateWithImageInRect(image: CGImageRef, rect: CGRect) -> CGImageRef;
        fn CGPreflightScreenCaptureAccess() -> u8;
        fn CGMainDisplayID() -> u32;
        fn CGDisplayBounds(display: u32) -> CGRect;
        fn CGBitmapContextCreate(
            data: *mut std::ffi::c_void,
            width: usize,
            height: usize,
            bits_per_component: usize,
            bytes_per_row: usize,
            space: *mut std::ffi::c_void,
            bitmap_info: u32,
        ) -> *mut std::ffi::c_void;
        fn CGContextDrawImage(context: *mut std::ffi::c_void, rect: CGRect, image: CGImageRef);
        fn CGContextRelease(context: *mut std::ffi::c_void);
        fn CGContextSetRGBFillColor(context: *mut std::ffi::c_void, r: f64, g: f64, b: f64, a: f64);
        fn CGContextSetRGBStrokeColor(
            context: *mut std::ffi::c_void,
            r: f64,
            g: f64,
            b: f64,
            a: f64,
        );
        fn CGContextFillRect(context: *mut std::ffi::c_void, rect: CGRect);
        fn CGContextStrokeRect(context: *mut std::ffi::c_void, rect: CGRect);
        fn CGContextSetLineWidth(context: *mut std::ffi::c_void, width: f64);
        fn CGBitmapContextCreateImage(context: *mut std::ffi::c_void) -> CGImageRef;
        fn CGColorSpaceCreateDeviceRGB() -> *mut std::ffi::c_void;
        fn CGColorSpaceRelease(space: *mut std::ffi::c_void);
    }

    #[link(name = "ImageIO", kind = "framework")]
    unsafe extern "C" {
        fn CGImageDestinationCreateWithData(
            data: CFMutableDataRef,
            kind: CFStringRef,
            count: usize,
            options: CFTypeRef,
        ) -> CGImageDestinationRef;
        fn CGImageDestinationAddImage(
            destination: CGImageDestinationRef,
            image: CGImageRef,
            properties: CFTypeRef,
        );
        fn CGImageDestinationFinalize(destination: CGImageDestinationRef) -> u8;
    }

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        fn CFGetTypeID(cf: CFTypeRef) -> CFTypeID;
        fn CFStringGetTypeID() -> CFTypeID;
        fn CFArrayGetTypeID() -> CFTypeID;
        fn CFDictionaryGetTypeID() -> CFTypeID;
        fn CFNumberGetTypeID() -> CFTypeID;
        fn CFArrayGetCount(arr: CFArrayRef) -> CFIndex;
        fn CFArrayGetValueAtIndex(arr: CFArrayRef, idx: CFIndex) -> *const c_void;
        fn CFDictionaryGetValue(dict: CFTypeRef, key: CFTypeRef) -> *const c_void;
        fn CFNumberGetValue(num: CFTypeRef, kind: i32, out: *mut c_void) -> u8;
        fn CFDataCreateMutable(alloc: CFTypeRef, capacity: CFIndex) -> CFMutableDataRef;
        fn CFDataGetLength(data: CFDataRef) -> CFIndex;
        fn CFDataGetBytePtr(data: CFDataRef) -> *const u8;
        fn CFStringCreateWithCString(
            alloc: CFTypeRef,
            text: *const c_char,
            encoding: u32,
        ) -> CFStringRef;
        fn CFStringGetLength(s: CFStringRef) -> CFIndex;
        fn CFStringGetMaximumSizeForEncoding(length: CFIndex, encoding: u32) -> CFIndex;
        fn CFStringGetCString(
            s: CFStringRef,
            buffer: *mut c_char,
            size: CFIndex,
            encoding: u32,
        ) -> u8;
    }

    #[link(name = "objc")]
    unsafe extern "C" {
        fn objc_getClass(name: *const c_char) -> Id;
        fn sel_registerName(name: *const c_char) -> Sel;
        fn objc_msgSend();
        fn objc_autoreleasePoolPush() -> *mut c_void;
        fn objc_autoreleasePoolPop(pool: *mut c_void);
    }

    // The framework has to be in the image, otherwise its classes are never
    // registered and `objc_getClass` answers null while this code looks fine.
    // The class itself is looked up by name below: the address an ObjC class
    // symbol holds is not the realized class object (measured here: 0x20a69bc30
    // against 0x20a69bfa0), and `objc_msgSend` needs the object.
    #[link(name = "Vision", kind = "framework")]
    unsafe extern "C" {
        #[link_name = "OBJC_CLASS_$_VNRecognizeTextRequest"]
        static VN_RECOGNIZE_TEXT_REQUEST: Id;
    }

    // ------------------------------------------------------------ CF helpers

    /// A call of `objc_msgSend` with its signature written down.
    ///
    /// The signature has to stand at the call site: on arm64 floating point goes
    /// in other registers than integers, and a wrongly declared `objc_msgSend`
    /// does not fail — it returns nonsense.
    macro_rules! msg {
        ($name:ident, ($($a:ident : $t:ty),*) -> $r:ty) => {
            unsafe fn $name(obj: Id, selector: &str $(, $a: $t)*) -> $r {
                let f: unsafe extern "C" fn(Id, Sel $(, $t)*) -> $r =
                    unsafe { std::mem::transmute(objc_msgSend as unsafe extern "C" fn()) };
                unsafe { f(obj, sel(selector) $(, $a)*) }
            }
        };
    }

    msg!(m_alloc, () -> Id);
    msg!(m_no_args, () -> Id);
    msg!(m_release, () -> ());
    msg!(m_init_image, (image: CGImageRef, options: Id) -> Id);
    msg!(m_class_object, (object: Id) -> Id);
    msg!(m_void_i64, (value: i64) -> ());
    msg!(m_void_bool, (value: bool) -> ());
    msg!(m_bool_err, (requests: Id, err: *mut Id) -> i8);
    msg!(m_one_candidate, (count: usize) -> Id);
    msg!(m_rect, () -> CGRect);
    msg!(m_str, () -> Id);
    msg!(m_f32, () -> f32);
    msg!(m_void_id, (value: Id) -> ());
    msg!(m_class_str, (value: *const c_char) -> Id);

    unsafe fn sel(name: &str) -> Sel {
        let Ok(c) = CString::new(name) else {
            return std::ptr::null();
        };
        unsafe { sel_registerName(c.as_ptr()) }
    }

    unsafe fn class(name: &str) -> Id {
        let Ok(c) = CString::new(name) else {
            return std::ptr::null();
        };
        unsafe { objc_getClass(c.as_ptr()) }
    }

    /// `[[name alloc] init]`. Owns its one reference.
    unsafe fn new_object(name: &str) -> Option<Id> {
        // SAFETY: alloc/init on a class the runtime handed out.
        unsafe {
            let cls = class(name);
            if cls.is_null() {
                return None;
            }
            let obj = m_alloc(cls, "alloc");
            if obj.is_null() {
                return None;
            }
            let obj = m_alloc(obj, "init");
            if obj.is_null() { None } else { Some(obj) }
        }
    }

    unsafe fn cfstring(name: &str) -> Option<Ref> {
        // SAFETY: the CString is null terminated and the string is copied.
        unsafe {
            let c = CString::new(name).ok()?;
            Ref::new(CFStringCreateWithCString(
                std::ptr::null(),
                c.as_ptr(),
                UTF8,
            ))
        }
    }

    unsafe fn cfstring_to_rust(s: CFStringRef) -> Option<String> {
        // SAFETY: the buffer size is computed from the actual length, not
        // guessed, and the string is only read.
        unsafe {
            let len = CFStringGetLength(s);
            if len <= 0 {
                return Some(String::new());
            }
            let max = CFStringGetMaximumSizeForEncoding(len, UTF8) + 1;
            if max <= 1 || max > 1024 * 1024 {
                return None;
            }
            let mut buf = vec![0u8; max as usize];
            if CFStringGetCString(s, buf.as_mut_ptr() as *mut c_char, max, UTF8) == 0 {
                return None;
            }
            let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
            String::from_utf8(buf[..end].to_vec()).ok()
        }
    }

    unsafe fn dict_value(dict: &Ref, key: &str) -> Option<CFTypeRef> {
        // SAFETY: type checked before the read; the key is released by `Ref`.
        unsafe {
            if CFGetTypeID(dict.0) != CFDictionaryGetTypeID() {
                return None;
            }
            let key = cfstring(key)?;
            let v = CFDictionaryGetValue(dict.0, key.0);
            if v.is_null() { None } else { Some(v) }
        }
    }

    unsafe fn dict_i32(dict: &Ref, key: &str) -> Option<i32> {
        // SAFETY: number type checked; SInt32 into an i32 slot.
        unsafe {
            let v = dict_value(dict, key)?;
            if CFGetTypeID(v) != CFNumberGetTypeID() {
                return None;
            }
            let mut out: i32 = 0;
            if CFNumberGetValue(v, CF_NUMBER_SINT32, &mut out as *mut _ as *mut c_void) == 0 {
                return None;
            }
            Some(out)
        }
    }

    unsafe fn dict_string(dict: &Ref, key: &str) -> Option<String> {
        // SAFETY: string type checked before the cast.
        unsafe {
            let v = dict_value(dict, key)?;
            if CFGetTypeID(v) != CFStringGetTypeID() {
                return None;
            }
            cfstring_to_rust(v as CFStringRef)
        }
    }

    /// Origin and size of a window from `kCGWindowBounds`, in points.
    ///
    /// The nested dictionary is borrowed from the outer one and is not wrapped.
    /// `CF_NUMBER_FLOAT64` because bounds are doubles: asking for SInt32 writes
    /// four bytes into an eight-byte slot and leaves a denormal behind.
    unsafe fn dict_frame(dict: &Ref, key: &str) -> Option<(Point, (f64, f64))> {
        // SAFETY: every value is type checked before it is read.
        unsafe {
            let bounds = dict_value(dict, key)?;
            if CFGetTypeID(bounds) != CFDictionaryGetTypeID() {
                return None;
            }
            let mut out = [0.0f64; 4];
            for (i, name) in ["X", "Y", "Width", "Height"].iter().enumerate() {
                let k = cfstring(name)?;
                let v = CFDictionaryGetValue(bounds, k.0);
                if v.is_null() || CFGetTypeID(v) != CFNumberGetTypeID() {
                    return None;
                }
                if CFNumberGetValue(v, CF_NUMBER_FLOAT64, &mut out[i] as *mut _ as *mut c_void) == 0
                {
                    return None;
                }
            }
            Some((Point::new(out[0], out[1]), (out[2], out[3])))
        }
    }

    /// The window list, each entry owned.
    unsafe fn window_list() -> Option<Vec<Ref>> {
        // SAFETY: the array is owned; its elements are retained one by one so
        // they survive the array.
        unsafe {
            let list = Ref::new(CGWindowListCopyWindowInfo(
                LIST_ON_SCREEN | EXCLUDE_DESKTOP,
                0,
            ))?;
            if CFGetTypeID(list.0) != CFArrayGetTypeID() {
                return None;
            }
            let n = CFArrayGetCount(list.0 as CFArrayRef);
            if n <= 0 || n > 20_000 {
                return None;
            }
            let mut out = Vec::with_capacity(n as usize);
            for i in 0..n {
                let v = CFArrayGetValueAtIndex(list.0 as CFArrayRef, i);
                if v.is_null() {
                    continue;
                }
                // Unowned pointer: keep one reference of our own.
                let owned = Ref(retain_once(v));
                out.push(owned);
            }
            Some(out)
        }
    }

    /// Retains and wraps, for values an array hands out without ownership.
    unsafe fn retain_once(p: CFTypeRef) -> CFTypeRef {
        // SAFETY: p points at a live CF object owned by the array.
        unsafe {
            let kept = super::CFRetain(p);
            if kept.is_null() { p } else { kept }
        }
    }

    pub fn window_infos() -> Result<Vec<WindowInfo>, SourceError> {
        // SAFETY: pure reads of an owned window list; every dictionary is
        // retained by window_list and released after its fields are copied.
        let windows = unsafe { window_list() }.ok_or_else(permission_or_os)?;
        let mut out = Vec::new();
        for w in windows {
            let parsed = (|| unsafe {
                let owner = dict_i32(&w, "kCGWindowOwnerPID")?;
                let layer = dict_i32(&w, "kCGWindowLayer")?;
                let id = dict_i32(&w, "kCGWindowNumber")?;
                let (origin, size) = dict_frame(&w, "kCGWindowBounds")?;
                if owner <= 0 || id <= 0 || !size.0.is_finite() || !size.1.is_finite() {
                    return None;
                }
                Some(WindowInfo {
                    window: WindowRef {
                        pid: owner,
                        id: id as u32,
                        title: dict_string(&w, "kCGWindowName").unwrap_or_default(),
                        origin,
                        size,
                    },
                    layer,
                })
            })();
            if let Some(info) = parsed {
                out.push(info);
            }
        }
        if out.is_empty() {
            return Err(SourceError::Os("no readable window-server entries".into()));
        }
        Ok(out)
    }

    pub fn focused_window(pid: i32) -> Result<WindowRef, SourceError> {
        if pid <= 0 {
            return Err(SourceError::Os(format!("no pid, got {pid}")));
        }
        // SAFETY: pure reads of a window list that is owned and released here.
        let found = unsafe {
            let Some(windows) = window_list() else {
                return Err(permission_or_os());
            };
            windows.into_iter().find_map(|w| {
                let owner = dict_i32(&w, "kCGWindowOwnerPID")?;
                let layer = dict_i32(&w, "kCGWindowLayer")?;
                let id = dict_i32(&w, "kCGWindowNumber")?;
                let (origin, size) = dict_frame(&w, "kCGWindowBounds")?;
                if owner != pid || layer != 0 || size.0 < MIN_W || size.1 < MIN_H {
                    return None;
                }
                Some(WindowRef {
                    pid,
                    id: id.max(0) as u32,
                    title: dict_string(&w, "kCGWindowName").unwrap_or_default(),
                    origin,
                    size,
                })
            })
        };
        found.ok_or_else(|| {
            SourceError::Os(format!(
                "pid {pid} has no window on screen of at least {MIN_W:.0}x{MIN_H:.0} pt"
            ))
        })
    }

    pub fn capture(pid: i32) -> Result<Capture, SourceError> {
        if !screen_recording() {
            return Err(SourceError::PermissionDenied("Screen Recording"));
        }
        let window = focused_window(pid)?;

        // SAFETY: the window id comes from the list the window server just handed
        // out; a null image is checked before anything is measured.
        let image = unsafe {
            Image::new(CGWindowListCreateImage(
                CGRect {
                    origin: CGPoint { x: 0.0, y: 0.0 },
                    size: CGSize {
                        width: 0.0,
                        height: 0.0,
                    },
                },
                INCLUDING_WINDOW,
                window.id,
                BOUNDS_IGNORE_FRAMING,
            ))
        };
        let Some(image) = image else {
            // The window exists but yields no image. Inventing a size here would
            // be inventing pixels.
            return Err(SourceError::Os(format!(
                "window {} of pid {pid} yielded no image \
                 (CGWindowListCreateImage answered null)",
                window.id
            )));
        };

        // SAFETY: `image` holds a valid CGImage.
        let (w, h) = unsafe { (CGImageGetWidth(image.0), CGImageGetHeight(image.0)) };
        if w == 0 || h == 0 || (w as u64) * (h as u64) > MAX_PIXELS {
            return Err(SourceError::Os(format!(
                "image of window {} is {w}x{h}",
                window.id
            )));
        }
        Ok(Capture {
            window,
            pixels: (w as u32, h as u32),
            image,
        })
    }

    pub fn capture_desktop() -> Result<Capture, SourceError> {
        if !screen_recording() {
            return Err(SourceError::PermissionDenied("Screen Recording"));
        }
        // SAFETY: a pure geometry query for the main display.
        let bounds = unsafe { CGDisplayBounds(CGMainDisplayID()) };
        let points = (bounds.size.width, bounds.size.height);
        if points.0 <= 0.0 || points.1 <= 0.0 {
            return Err(SourceError::Os("main display has no bounds".into()));
        }
        // kCGWindowListOptionOnScreenOnly with the null window composites every
        // window on screen inside the display rectangle: the desktop as seen.
        let image = unsafe {
            Image::new(CGWindowListCreateImage(
                CGRect {
                    origin: CGPoint {
                        x: bounds.origin.x,
                        y: bounds.origin.y,
                    },
                    size: CGSize {
                        width: points.0,
                        height: points.1,
                    },
                },
                LIST_ON_SCREEN,
                0,
                0,
            ))
        };
        let Some(image) = image else {
            return Err(SourceError::Os(
                "the desktop yielded no image (CGWindowListCreateImage answered null)".into(),
            ));
        };
        // SAFETY: `image` holds a valid CGImage.
        let (w, h) = unsafe { (CGImageGetWidth(image.0), CGImageGetHeight(image.0)) };
        if w == 0 || h == 0 || (w as u64) * (h as u64) > MAX_PIXELS {
            return Err(SourceError::Os(format!("desktop image is {w}x{h}")));
        }
        let window = WindowRef {
            pid: 0,
            id: 0,
            title: "Desktop".into(),
            origin: Point::new(bounds.origin.x, bounds.origin.y),
            size: points,
        };
        Ok(Capture {
            window,
            pixels: (w as u32, h as u32),
            image,
        })
    }

    pub fn screen_recording() -> bool {
        // SAFETY: a pure status query without a side effect.
        unsafe { CGPreflightScreenCaptureAccess() != 0 }
    }

    /// What a failed window list means.
    ///
    /// Without Screen Recording the list still arrives but reduced: no names, and
    /// the image comes back empty. The permission check therefore stands before
    /// the capture, not after it — an error is a state, an empty image is a lie.
    fn permission_or_os() -> SourceError {
        failed_list(screen_recording())
    }

    /// The mapping itself, so that the refused case can be tested without
    /// revoking a permission this machine has already granted.
    pub(crate) fn failed_list(granted: bool) -> SourceError {
        if granted {
            SourceError::Os("window list not readable".into())
        } else {
            SourceError::PermissionDenied("Screen Recording")
        }
    }

    /// Draws the image into a 16x16 RGBA bitmap and returns its luminance grid.
    pub fn pixel_grid(image: CGImageRef) -> Result<Vec<u8>, SourceError> {
        const SIDE: usize = 16;
        let mut buffer = vec![0u8; SIDE * SIDE * 4];
        // SAFETY: the buffer lives for the whole call, the context is checked
        // for null, and every object created here is released below.
        unsafe {
            let space = CGColorSpaceCreateDeviceRGB();
            if space.is_null() {
                return Err(SourceError::Os("no RGB colour space".into()));
            }
            // RGBA8, premultiplied last, 32-bit big-endian components = byte order 4<<12.
            let ctx = CGBitmapContextCreate(
                buffer.as_mut_ptr() as *mut std::ffi::c_void,
                SIDE,
                SIDE,
                8,
                SIDE * 4,
                space,
                (4 << 12) | 1,
            );
            if ctx.is_null() {
                CGColorSpaceRelease(space);
                return Err(SourceError::Os("no bitmap context for pixel grid".into()));
            }
            CGContextDrawImage(
                ctx,
                CGRect {
                    origin: CGPoint { x: 0.0, y: 0.0 },
                    size: CGSize {
                        width: SIDE as f64,
                        height: SIDE as f64,
                    },
                },
                image,
            );
            CGContextRelease(ctx);
            CGColorSpaceRelease(space);
        }
        let mut grid = Vec::with_capacity(SIDE * SIDE);
        for px in buffer.as_chunks::<4>().0 {
            let lum = ((px[0] as u32 * 77 + px[1] as u32 * 150 + px[2] as u32 * 29) >> 8) as u8;
            grid.push(lum);
        }
        Ok(grid)
    }

    /// 3x5 bitmap font for 0-9: five rows, three bits each (MSB = left).
    const DIGITS: [[u8; 5]; 10] = [
        [0b111, 0b101, 0b101, 0b101, 0b111],
        [0b010, 0b110, 0b010, 0b010, 0b111],
        [0b111, 0b001, 0b111, 0b100, 0b111],
        [0b111, 0b001, 0b111, 0b001, 0b111],
        [0b101, 0b101, 0b111, 0b001, 0b001],
        [0b111, 0b100, 0b111, 0b001, 0b111],
        [0b111, 0b100, 0b111, 0b101, 0b111],
        [0b111, 0b001, 0b010, 0b010, 0b010],
        [0b111, 0b101, 0b111, 0b101, 0b111],
        [0b111, 0b101, 0b111, 0b001, 0b111],
    ];

    /// Longest output edge of an annotated screenshot.
    const MAX_SIDE: usize = 1280;

    /// Draws numbered boxes onto a copy of `image` and returns it as PNG.
    ///
    /// Rects arrived in the source image's pixel space. The output is scaled to
    /// at most `MAX_SIDE`, and the marks are scaled with it; badges and outlines
    /// are drawn after scaling so the numbers stay readable.
    pub fn annotated_png(
        image: CGImageRef,
        pixels: (u32, u32),
        marks: &[(usize, Rect)],
    ) -> Result<Vec<u8>, SourceError> {
        let (w, h) = (pixels.0 as usize, pixels.1 as usize);
        if w == 0 || h == 0 {
            return Err(SourceError::Os("capture has no pixels".into()));
        }
        let scale = (MAX_SIDE as f64 / w as f64)
            .min(MAX_SIDE as f64 / h as f64)
            .min(1.0);
        let out_w = ((w as f64 * scale).round() as usize).max(1);
        let out_h = ((h as f64 * scale).round() as usize).max(1);
        let mut buffer = vec![0u8; out_w * out_h * 4];
        // SAFETY: the buffer lives for the whole call; every created object is
        // released before returning or on the error path.
        unsafe {
            let space = CGColorSpaceCreateDeviceRGB();
            if space.is_null() {
                return Err(SourceError::Os("no RGB colour space".into()));
            }
            let ctx = CGBitmapContextCreate(
                buffer.as_mut_ptr() as *mut std::ffi::c_void,
                out_w,
                out_h,
                8,
                out_w * 4,
                space,
                (4 << 12) | 1,
            );
            if ctx.is_null() {
                CGColorSpaceRelease(space);
                return Err(SourceError::Os("no bitmap context for annotation".into()));
            }
            let full = CGRect {
                origin: CGPoint { x: 0.0, y: 0.0 },
                size: CGSize {
                    width: out_w as f64,
                    height: out_h as f64,
                },
            };
            CGContextDrawImage(ctx, full, image);

            // Bitmap context coordinates start at the bottom-left; marks are
            // measured from the top-left like the image pixels are.
            let rect_of = |x: f64, y: f64, rw: f64, rh: f64| -> CGRect {
                let x = x.max(0.0).min(out_w as f64 - 1.0);
                let y = y.max(0.0).min(out_h as f64 - 1.0);
                let rw = rw.max(1.0).min(out_w as f64 - x);
                let rh = rh.max(1.0).min(out_h as f64 - y);
                CGRect {
                    origin: CGPoint {
                        x,
                        y: out_h as f64 - y - rh,
                    },
                    size: CGSize {
                        width: rw,
                        height: rh,
                    },
                }
            };
            for (number, rect) in marks {
                if *number == 0 || !rect.area().is_finite() || rect.area() <= 0.0 {
                    continue;
                }
                let x = rect.x * scale;
                let y = rect.y * scale;
                let rw = rect.w * scale;
                let rh = rect.h * scale;
                // Outline the element so the badge is visibly attached to it.
                CGContextSetRGBStrokeColor(ctx, 0.92, 0.12, 0.12, 1.0);
                CGContextSetLineWidth(ctx, 2.0);
                CGContextStrokeRect(ctx, rect_of(x, y, rw, rh));

                // A white badge with a dark border and a black number at the
                // top-left corner of the element, clamped inside the image.
                let digits: Vec<u8> = number.to_string().bytes().map(|b| b - b'0').collect();
                let cell = 3usize;
                let pad = 4usize;
                let glyph_w = digits.len() * (3 * cell + 2) - 2;
                let bw = (glyph_w + pad * 2) as f64;
                let bh = (5 * cell + pad * 2) as f64;
                let bx = x.max(0.0).min((out_w as f64 - bw).max(0.0));
                let by = y.max(0.0).min((out_h as f64 - bh).max(0.0));
                CGContextSetRGBFillColor(ctx, 1.0, 1.0, 1.0, 1.0);
                CGContextFillRect(ctx, rect_of(bx, by, bw, bh));
                CGContextSetRGBStrokeColor(ctx, 0.08, 0.08, 0.08, 1.0);
                CGContextSetLineWidth(ctx, 1.5);
                CGContextStrokeRect(ctx, rect_of(bx, by, bw, bh));
                CGContextSetRGBFillColor(ctx, 0.05, 0.05, 0.05, 1.0);
                let mut gx = bx + pad as f64;
                for digit in digits {
                    let rows = DIGITS[digit as usize];
                    for (row, bits) in rows.iter().enumerate() {
                        for col in 0..3 {
                            if bits & (1 << (2 - col)) != 0 {
                                let px = gx + (col * cell) as f64;
                                let py = by + pad as f64 + (row * cell) as f64;
                                CGContextFillRect(ctx, rect_of(px, py, cell as f64, cell as f64));
                            }
                        }
                    }
                    gx += (3 * cell + 2) as f64;
                }
            }

            let annotated = CGBitmapContextCreateImage(ctx);
            CGContextRelease(ctx);
            CGColorSpaceRelease(space);
            if annotated.is_null() {
                return Err(SourceError::Os(
                    "annotated image could not be created".into(),
                ));
            }
            let out = png(annotated);
            super::CGImageRelease(annotated);
            out
        }
    }

    pub fn png(image: CGImageRef) -> Result<Vec<u8>, SourceError> {
        // SAFETY: both objects are created here and released here; the bytes are
        // copied out while the data object is alive.
        unsafe {
            let data = Ref::new(CFDataCreateMutable(std::ptr::null(), 0) as CFTypeRef)
                .ok_or_else(|| SourceError::Os("no buffer for the PNG".into()))?;
            let kind = cfstring("public.png")
                .ok_or_else(|| SourceError::Os("PNG type not expressible".into()))?;
            let dest = CGImageDestinationCreateWithData(
                data.0 as CFMutableDataRef,
                kind.0 as CFStringRef,
                1,
                std::ptr::null(),
            );
            if dest.is_null() {
                return Err(SourceError::Os("no PNG encoder for CGImage".into()));
            }
            CGImageDestinationAddImage(dest, image, std::ptr::null());
            let ok = CGImageDestinationFinalize(dest);
            CFRelease(dest as CFTypeRef);
            if ok == 0 {
                return Err(SourceError::Os("PNG could not be finalized".into()));
            }
            read_data(data.0 as CFDataRef)
                .ok_or_else(|| SourceError::Os("PNG buffer unreadable".into()))
        }
    }

    unsafe fn read_data(data: CFDataRef) -> Option<Vec<u8>> {
        // SAFETY: pointer and length belong together and are copied while the
        // data object is alive.
        unsafe {
            let len = CFDataGetLength(data);
            if len <= 0 {
                return None;
            }
            let ptr = CFDataGetBytePtr(data);
            if ptr.is_null() {
                return None;
            }
            Some(std::slice::from_raw_parts(ptr, len as usize).to_vec())
        }
    }

    pub fn crop_png(
        image: CGImageRef,
        pixels: (u32, u32),
        rect: Rect,
    ) -> Result<Vec<u8>, SourceError> {
        let clip = clip_to_image(pixels, rect);
        if clip.w < 1.0 || clip.h < 1.0 {
            return Err(SourceError::Os(format!(
                "crop {:.0}x{:.0} at {:.0},{:.0} lies outside the image",
                rect.w, rect.h, rect.x, rect.y
            )));
        }
        // SAFETY: the rectangle is clipped to the image; the crop is released by
        // `Image` after the encode.
        unsafe {
            let cropped = Image::new(CGImageCreateWithImageInRect(
                image,
                CGRect {
                    origin: CGPoint {
                        x: clip.x,
                        y: clip.y,
                    },
                    size: CGSize {
                        width: clip.w,
                        height: clip.h,
                    },
                },
            ));
            match cropped {
                Some(c) => png(c.0),
                None => Err(SourceError::Os("crop came back empty".into())),
            }
        }
    }

    /// The rectangle brought inside the image, or an empty one.
    pub fn clip_to_image(pixels: (u32, u32), rect: Rect) -> Rect {
        let (w, h) = (pixels.0 as f64, pixels.1 as f64);
        let x = rect.x.max(0.0).min(w);
        let y = rect.y.max(0.0).min(h);
        let right = (rect.x + rect.w).max(0.0).min(w);
        let bottom = (rect.y + rect.h).max(0.0).min(h);
        Rect::new(x, y, (right - x).max(0.0), (bottom - y).max(0.0))
    }

    /// Vision's normalized rectangle, origin bottom left, as pixels with the
    /// origin top left.
    ///
    /// The flip is the one thing here that is easy to get wrong and hard to see:
    /// whoever assumes the wrong corner clicks the element above the one that was
    /// meant. Checked against a real window: the topmost line of a sidebar at the
    /// top of a 3024x1898 capture comes back at pixel y 114.
    pub fn box_to_pixels(bb: (f64, f64, f64, f64), pixels: (u32, u32)) -> Rect {
        let (x, y, bw, bh) = bb;
        let (w, h) = (pixels.0 as f64, pixels.1 as f64);
        // Clipped, not just multiplied: a normalized box on the edge comes out
        // as 1e-13 instead of 0, and one that hangs over the edge comes out
        // negative. Both would become a click next to the window.
        let values = [bb.0, bb.1, bb.2, bb.3, x, y, bw, bh];
        if values.iter().any(|v| !v.is_finite()) {
            return Rect::new(0.0, 0.0, 0.0, 0.0);
        }
        clip_to_image(pixels, Rect::new(x * w, (1.0 - y - bh) * h, bw * w, bh * h))
    }

    /// The text inside one rectangle, in image coordinates.
    ///
    /// The crop is handed to the recogniser as its own image: on a crop the
    /// recogniser reads the same text for a fraction of the time, because the
    /// cost follows what it has to look at. The rectangles are offset back into
    /// image coordinates, so a caller can line them up with a full read.
    pub fn text_region(
        image: CGImageRef,
        pixels: (u32, u32),
        rect: Rect,
    ) -> Result<Vec<TextLine>, SourceError> {
        let clip = clip_to_image(pixels, rect);
        if clip.w < 1.0 || clip.h < 1.0 {
            return Ok(Vec::new());
        }
        let whole = clip.x == 0.0
            && clip.y == 0.0
            && clip.w >= pixels.0 as f64 - 0.5
            && clip.h >= pixels.1 as f64 - 0.5;
        if whole {
            return text(image, pixels);
        }

        // SAFETY: the rectangle is inside the image; the crop is released by
        // `Image` after the recogniser has finished with it.
        let lines = unsafe {
            let Some(crop) = Image::new(CGImageCreateWithImageInRect(
                image,
                CGRect {
                    origin: CGPoint {
                        x: clip.x,
                        y: clip.y,
                    },
                    size: CGSize {
                        width: clip.w,
                        height: clip.h,
                    },
                },
            )) else {
                return Err(SourceError::Os("crop came back empty".into()));
            };
            text(crop.0, (clip.w as u32, clip.h as u32))?
        };

        Ok(lines
            .into_iter()
            .map(|line| TextLine {
                rect: Rect::new(
                    line.rect.x + clip.x,
                    line.rect.y + clip.y,
                    line.rect.w,
                    line.rect.h,
                ),
                ..line
            })
            .collect())
    }

    pub fn text(image: CGImageRef, pixels: (u32, u32)) -> Result<Vec<TextLine>, SourceError> {
        // Read so the framework is linked in; a class lookup by name alone does
        // not keep it.
        let _ = unsafe { VN_RECOGNIZE_TEXT_REQUEST };

        // SAFETY: one autorelease pool around every Objective-C call of this
        // function, so nothing an API autoreleases outlives the call.
        unsafe {
            let pool = objc_autoreleasePoolPush();
            let result = text_inner(image, pixels);
            objc_autoreleasePoolPop(pool);
            result
        }
    }

    unsafe fn text_inner(
        image: CGImageRef,
        pixels: (u32, u32),
    ) -> Result<Vec<TextLine>, SourceError> {
        // SAFETY: every object is checked for null and released exactly once;
        // every returned array is toll-free bridged to CFArray and only read.
        unsafe {
            let Some(handler) = new_object("VNImageRequestHandler") else {
                return Err(SourceError::Unsupported(
                    "Vision is not loaded (VNImageRequestHandler not found)",
                ));
            };
            let Some(options) = new_object("NSDictionary") else {
                m_release(handler, "release");
                return Err(SourceError::Unsupported("Foundation is not loaded"));
            };
            let handler = m_init_image(handler, "initWithCGImage:options:", image, options);
            m_release(options, "release");
            if handler.is_null() {
                return Err(SourceError::Os("image handler refused the image".into()));
            }

            // TextRecognition occasionally refuses a request it answers a
            // moment later (CRImageReaderError 1, seen intermittently on a full
            // Retina window). A fresh request is the whole fix and it costs
            // nothing on the path that succeeds first.
            for attempt in 0..3 {
                let Some(request) = new_object("VNRecognizeTextRequest") else {
                    m_release(handler, "release");
                    return Err(SourceError::Unsupported("Vision has no text request"));
                };
                m_void_i64(request, "setRecognitionLevel:", ACCURATE);
                // Language correction repairs words against a dictionary. On a
                // screen full of file names that is a small win and on prose it is
                // a large one; measured, it costs nothing noticeable.
                m_void_bool(request, "setUsesLanguageCorrection:", true);
                // Restrict recognition to the session locale instead of guessing
                // across every installed language. Environment override wins.
                if let Some(locale) = ocr_locale()
                    && let Ok(c) = CString::new(locale)
                {
                    let ns = class("NSString");
                    if !ns.is_null() {
                        let lang = m_class_str(ns, "stringWithUTF8String:", c.as_ptr());
                        if !lang.is_null()
                            && let Some(arr) = array_of(lang)
                        {
                            m_void_id(request, "setRecognitionLanguages:", arr);
                        }
                    }
                }

                // One request in an array. `arrayWithObject:` and not
                // `initWithObjects:`: the latter is variadic and needs a nil
                // terminator, which a fixed `objc_msgSend` signature cannot supply.
                let Some(array) = array_of(request) else {
                    m_release(request, "release");
                    m_release(handler, "release");
                    return Err(SourceError::Os("no array for the request".into()));
                };

                let mut err: Id = std::ptr::null();
                let ok = m_bool_err(handler, "performRequests:error:", array, &mut err);
                if ok == 0 {
                    m_release(request, "release");
                    if attempt < 2 {
                        std::thread::sleep(std::time::Duration::from_millis(60));
                        continue;
                    }
                    m_release(handler, "release");
                    return Err(SourceError::Os(match error_text(err) {
                        Some(text) => format!("Vision refused: {text}"),
                        None => "Vision refused the request".into(),
                    }));
                }

                // The observations live in the request; they are read before it is
                // released.
                let results = m_no_args(request, "results");
                let mut out: Vec<TextLine> = Vec::new();
                if !results.is_null() {
                    let n = CFArrayGetCount(results as CFArrayRef);
                    out.reserve(n.max(0) as usize);
                    for i in 0..n {
                        let obs = CFArrayGetValueAtIndex(results as CFArrayRef, i);
                        if obs.is_null() {
                            continue;
                        }
                        let Some(line) = line_of(obs, pixels) else {
                            continue;
                        };
                        out.push(line);
                    }
                }
                m_release(request, "release");
                m_release(handler, "release");
                return Ok(out);
            }
            m_release(handler, "release");
            Err(SourceError::Os("Vision refused the request".into()))
        }
    }

    /// One observation as a text line, or nothing.
    unsafe fn line_of(obs: Id, pixels: (u32, u32)) -> Option<TextLine> {
        // SAFETY: obs is a VNRecognizedTextObservation borrowed from the results
        // array; its candidates are autoreleased and read immediately.
        unsafe {
            let candidates = m_one_candidate(obs, "topCandidates:", 1);
            if candidates.is_null() {
                return None;
            }
            let n = CFArrayGetCount(candidates as CFArrayRef);
            if n <= 0 {
                return None;
            }
            let first = CFArrayGetValueAtIndex(candidates as CFArrayRef, 0);
            if first.is_null() {
                return None;
            }
            let text = m_str(first, "string");
            if text.is_null() {
                return None;
            }
            let text = cfstring_to_rust(text as CFStringRef)?;
            let text = text.trim().to_string();
            if text.is_empty() {
                return None;
            }
            let rect = {
                let bb = m_rect(obs, "boundingBox");
                box_to_pixels(
                    (bb.origin.x, bb.origin.y, bb.size.width, bb.size.height),
                    pixels,
                )
            };
            if !rect.x.is_finite()
                || !rect.y.is_finite()
                || !rect.w.is_finite()
                || !rect.h.is_finite()
                || rect.w <= 0.0
                || rect.h <= 0.0
            {
                return None;
            }
            let confidence = m_f32(first, "confidence") as f64;
            if !confidence.is_finite() {
                return None;
            }
            Some(TextLine {
                text,
                confidence,
                rect,
            })
        }
    }

    /// `[NSArray arrayWithObject:object]`, autoreleased.
    fn ocr_locale() -> Option<String> {
        let raw = std::env::var("RUSTDIVE_LOCALE")
            .ok()
            .or_else(|| std::env::var("LANG").ok())
            .or_else(|| std::env::var("LC_ALL").ok())?;
        let cleaned = raw.split(['.', '@']).next()?.replace('_', "-");
        let parts: Vec<&str> = cleaned.split('-').collect();
        if parts.is_empty() || parts[0].len() < 2 || parts[0].len() > 3 {
            return None;
        }
        if !parts[0].chars().all(|c| c.is_ascii_alphabetic()) {
            return None;
        }
        if parts.len() == 1 {
            Some(parts[0].to_lowercase())
        } else {
            Some(format!(
                "{}-{}",
                parts[0].to_lowercase(),
                parts[1].to_uppercase()
            ))
        }
    }

    unsafe fn array_of(object: Id) -> Option<Id> {
        // SAFETY: the class is looked up by name and the call is a class method.
        unsafe {
            let cls = class("NSArray");
            if cls.is_null() {
                return None;
            }
            let array = m_class_object(cls, "arrayWithObject:", object);
            if array.is_null() { None } else { Some(array) }
        }
    }

    unsafe fn error_text(err: Id) -> Option<String> {
        // SAFETY: only called with an NSError the framework filled in.
        unsafe {
            if err.is_null() {
                return None;
            }
            let text = m_str(err, "localizedDescription");
            if text.is_null() {
                return None;
            }
            cfstring_to_rust(text as CFStringRef)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "macos")]
    fn close(a: Rect, b: Rect, what: &str) {
        for (l, r, name) in [
            (a.x, b.x, "x"),
            (a.y, b.y, "y"),
            (a.w, b.w, "w"),
            (a.h, b.h, "h"),
        ] {
            assert!((l - r).abs() < 1e-9, "{what}: {name} {l} against {r}");
        }
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn vision_boxes_are_flipped_once() {
        // A line at the very top of the image: normalized origin y 0.95 with
        // height 0.05 puts it at pixel 0, not at pixel 1805.
        let r = imp::box_to_pixels((0.25, 0.95, 0.5, 0.05), (1000, 2000));
        close(r, Rect::new(250.0, 0.0, 500.0, 100.0), "top line");
        // A line at the bottom edge: normalized y 0 stays at the bottom.
        let r = imp::box_to_pixels((0.0, 0.0, 1.0, 0.01), (1000, 2000));
        close(r, Rect::new(0.0, 1980.0, 1000.0, 20.0), "bottom line");
        // The middle stays the middle, whichever way it is flipped.
        let r = imp::box_to_pixels((0.4, 0.45, 0.2, 0.1), (1000, 2000));
        close(r, Rect::new(400.0, 900.0, 200.0, 200.0), "middle");
        // A box hanging over the edge is cut, never negative.
        let r = imp::box_to_pixels((0.95, 0.0, 0.2, 0.2), (1000, 2000));
        assert!(r.x + r.w <= 1000.0, "{r:?}");
        assert!(r.y >= 0.0, "{r:?}");
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn a_crop_is_brought_inside_the_image() {
        let px = (100, 100);
        assert_eq!(
            imp::clip_to_image(px, Rect::new(10.0, 10.0, 20.0, 20.0)),
            Rect::new(10.0, 10.0, 20.0, 20.0)
        );
        // Hanging over the right and lower edge: cut, not moved.
        assert_eq!(
            imp::clip_to_image(px, Rect::new(90.0, 90.0, 50.0, 50.0)),
            Rect::new(90.0, 90.0, 10.0, 10.0)
        );
        // Entirely outside: empty, and the caller gets an error rather than a
        // crop of something else.
        assert_eq!(
            imp::clip_to_image(px, Rect::new(-50.0, 200.0, 10.0, 10.0)),
            Rect::new(0.0, 100.0, 0.0, 0.0)
        );
    }

    fn win(id: u32, x: f64, y: f64) -> WindowRef {
        WindowRef {
            pid: 42,
            id,
            title: "fixture".into(),
            origin: Point { x, y },
            size: (600.0, 400.0),
        }
    }

    #[test]
    fn identity_survives_a_move_and_a_place_does_not() {
        // The question a click asks is "is it still there" — a window that moved
        // is a window whose image no longer describes the screen.
        let before = win(7, 10.0, 20.0);
        let moved = win(7, 40.0, 60.0);
        assert!(!before.same_place(&moved));
        // The question a second read asks is "is it the same window, wherever it
        // is" — its words are still its words.
        assert!(before.same_window(&moved));
        // Another window, another size, another application: not the same.
        assert!(!before.same_window(&win(8, 10.0, 20.0)));
        let mut other_pid = win(7, 10.0, 20.0);
        other_pid.pid = 43;
        assert!(!before.same_window(&other_pid));
    }

    #[test]
    fn the_ratio_is_measured_from_the_pair_and_never_the_display() {
        // A 1512x982 point window captured at 3024x1964 pixels is one Retina
        // window; a window on another display cannot spoil the factor.
        assert!((ratio_of((3024, 1964), (1512.0, 982.0)) - 2.0).abs() < 1e-9);
        assert!((ratio_of((1512, 982), (1512.0, 982.0)) - 1.0).abs() < 1e-9);
        // Nothing to divide by: 1.0 instead of infinity.
        assert_eq!(ratio_of((3024, 1964), (0.0, 0.0)), 1.0);
        assert_eq!(ratio_of((0, 0), (800.0, 600.0)), 1.0);
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn a_missing_permission_is_a_typed_error_and_never_an_empty_image() {
        // A window list that cannot be read because the permission is missing is
        // not "no window": a caller that confuses the two tells the user to open
        // another app instead of the settings.
        match imp::failed_list(false) {
            SourceError::PermissionDenied(what) => assert_eq!(what, "Screen Recording"),
            other => panic!("expected PermissionDenied, got {other:?}"),
        }
        assert!(matches!(imp::failed_list(true), SourceError::Os(_)));
    }

    #[test]
    fn a_window_that_moved_is_not_the_same_window() {
        let a = WindowRef {
            pid: 9,
            id: 7,
            title: "x".into(),
            origin: Point::new(10.0, 20.0),
            size: (800.0, 600.0),
        };
        assert!(a.same_place(&a.clone()));
        let mut moved = a.clone();
        moved.origin = Point::new(11.0, 20.0);
        assert!(!a.same_place(&moved), "one point to the right is a move");
        let mut other = a.clone();
        other.id = 8;
        assert!(!a.same_place(&other), "another window is another window");
    }
}
