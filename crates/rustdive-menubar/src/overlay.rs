//! The overlay: a click-through window that draws the ring around the next
//! press, a mark somebody published for a person to look at, and the agent
//! cursor that says where the agent is working and what it is doing.
//!
//! `target.json` is the only input. The service writes it beside the brake;
//! this process reads it ten times a second and paints only when something
//! changed — a screen-sized window repainted per tick would be a full-screen
//! repaint ten times a second for nothing. The window sits at status-bar level,
//! joins every space and ignores the mouse: a marker that blocks the thing it
//! marks is the wrong tool.
//!
//! The file is written by another program, so every field is read defensively:
//! a missing `kind` is a ring (what this overlay drew before marks existed), a
//! missing `shape` is a rectangle, a missing `color` is the kind's own colour,
//! a missing `status` is no status label.

use std::sync::Mutex;

use serde_json::Value;

/// What `target.json` says.
#[derive(Debug, Clone, PartialEq)]
pub struct Target {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
    pub at: f64,
    pub label: String,
    pub kind: String,
    pub hold: f64,
    pub shape: String,
    pub color: String,
    /// What the agent is doing, drawn under a cursor ("Thinking…",
    /// "Working…"). Empty for a ring or a mark.
    pub status: String,
}

impl Target {
    pub fn is_mark(&self) -> bool {
        self.kind == "mark"
    }

    pub fn is_cursor(&self) -> bool {
        self.kind == "cursor"
    }
}

/// Parses the body of `target.json`. A file from before `kind`/`hold` existed
/// has neither and still draws as a ring — that is what the defaults are for.
pub fn parse_target(raw: &str) -> Option<Target> {
    let v: Value = serde_json::from_str(raw).ok()?;
    let f = |k: &str| v.get(k).and_then(Value::as_f64);
    let s = |k: &str| v.get(k).and_then(Value::as_str).unwrap_or("").to_string();
    let t = Target {
        x: f("x")?,
        y: f("y")?,
        w: f("w")?,
        h: f("h")?,
        at: f("at").unwrap_or(0.0),
        label: s("label"),
        kind: match s("kind").as_str() {
            "" => "ring".into(),
            k => k.to_string(),
        },
        hold: f("hold").unwrap_or(0.0),
        shape: s("shape"),
        color: s("color"),
        status: s("status"),
    };
    Some(t)
}

/// How long a mark takes to fade out after its hold, in seconds.
pub const FADE_SECONDS: f64 = 0.6;
/// How long a ring lives after the last resolution, in seconds.
pub const RING_SECONDS: f64 = 3.0;
/// How long a cursor lives after the last publish, in seconds.
///
/// Longer than a ring on purpose: a cursor is published once before a model
/// round trip — measured at 902 ms median, but a cold model load measured at
/// ~13 s — and a cursor that vanished mid-think would say the agent stopped
/// when it did not. Bounded all the same: a cursor from a dead service is
/// gone after this many seconds, not never, and the next publish (the action,
/// the next step) brings it back.
pub const CURSOR_SECONDS: f64 = 10.0;

/// What the overlay should paint right now: the fade and the lifetime rule.
/// `None` means clean the screen (stale, future, or empty rectangle).
#[derive(Debug, Clone, PartialEq)]
pub struct Paint {
    pub alpha: f64,
    pub is_mark: bool,
    pub is_cursor: bool,
}

pub fn paint_for(t: &Target, now: f64) -> Option<Paint> {
    let age = now - t.at;
    if !(t.w > 0.0 && t.h > 0.0) || !age.is_finite() || age < 0.0 {
        return None;
    }
    let is_mark = t.is_mark();
    let is_cursor = t.is_cursor();
    let hold = if is_mark { t.hold.max(0.2) } else { 0.0 };
    let lifetime = if is_mark {
        hold + FADE_SECONDS
    } else if is_cursor {
        CURSOR_SECONDS
    } else {
        RING_SECONDS
    };
    if age >= lifetime {
        return None;
    }
    let alpha = if is_mark && age > hold {
        (1.0 - (age - hold) / FADE_SECONDS).clamp(0.0, 1.0)
    } else {
        1.0
    };
    Some(Paint {
        alpha,
        is_mark,
        is_cursor,
    })
}

/// A CSS-ish colour as RGB in 0..=1.
pub fn parse_color(raw: &str) -> Option<(f64, f64, f64)> {
    let s = raw.trim().to_ascii_lowercase();
    if s.is_empty() {
        return None;
    }
    if let Some(hex) = s.strip_prefix('#')
        && hex.len() == 6
    {
        let byte = |i: usize| u8::from_str_radix(&hex[i..i + 2], 16).ok();
        if let (Some(r), Some(g), Some(b)) = (byte(0), byte(2), byte(4)) {
            return Some((r as f64 / 255.0, g as f64 / 255.0, b as f64 / 255.0));
        }
        return None;
    }
    let rgb = match s.as_str() {
        "blue" | "blau" => (0.0, 0.478, 1.0),
        "yellow" | "gelb" => (1.0, 0.8, 0.0),
        "red" | "rot" => (1.0, 0.23, 0.19),
        "green" | "grün" | "gruen" => (0.2, 0.78, 0.35),
        "white" | "weiß" | "weiss" => (1.0, 1.0, 1.0),
        "black" | "schwarz" => (0.05, 0.05, 0.08),
        "orange" => (1.0, 0.58, 0.0),
        "purple" | "lila" | "violett" => (0.58, 0.4, 0.83),
        "pink" | "rosa" => (1.0, 0.4, 0.7),
        "teal" | "türkis" | "tuerkis" | "cyan" => (0.2, 0.78, 0.78),
        "gray" | "grey" | "grau" => (0.5, 0.5, 0.55),
        _ => return None,
    };
    Some(rgb)
}

/// The two default colours, from the design this overlay has always had.
pub const RING_BLUE: (f64, f64, f64) = (0.0, 0.478, 1.0);
pub const MARK_YELLOW: (f64, f64, f64) = (1.0, 0.8, 0.0);
/// The agent cursor's own colour: Rust orange, #e0793a.
pub const CURSOR_ORANGE: (f64, f64, f64) = (224.0 / 255.0, 121.0 / 255.0, 58.0 / 255.0);

// ------------------------------------------------------------ AppKit painting

#[cfg(target_os = "macos")]
mod sys {
    use super::*;
    use std::ffi::{CString, c_char, c_void};

    type Id = *const c_void;
    type Sel = *const c_void;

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

    fn rect(x: f64, y: f64, w: f64, h: f64) -> CGRect {
        CGRect {
            origin: CGPoint { x, y },
            size: CGSize {
                width: w,
                height: h,
            },
        }
    }
    fn inset(r: CGRect, d: f64) -> CGRect {
        rect(
            r.origin.x - d,
            r.origin.y - d,
            r.size.width + 2.0 * d,
            r.size.height + 2.0 * d,
        )
    }

    #[link(name = "objc")]
    unsafe extern "C" {
        fn objc_getClass(name: *const c_char) -> Id;
        fn sel_registerName(name: *const c_char) -> Sel;
        fn objc_msgSend();
        fn objc_allocateClassPair(klasse: Id, name: *const c_char, extra: usize) -> Id;
        fn objc_registerClassPair(klasse: Id);
        fn class_addMethod(klasse: Id, name: Sel, imp: *const c_void, typen: *const c_char) -> i8;
    }

    #[link(name = "AppKit", kind = "framework")]
    unsafe extern "C" {
        static NSFontAttributeName: Id;
        static NSForegroundColorAttributeName: Id;
    }

    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        fn CGContextSetRGBFillColor(ctx: *mut c_void, r: f64, g: f64, b: f64, a: f64);
        fn CGContextSetRGBStrokeColor(ctx: *mut c_void, r: f64, g: f64, b: f64, a: f64);
        fn CGContextSetLineWidth(ctx: *mut c_void, w: f64);
        fn CGContextAddPath(ctx: *mut c_void, path: *mut c_void);
        fn CGContextMoveToPoint(ctx: *mut c_void, x: f64, y: f64);
        fn CGContextAddLineToPoint(ctx: *mut c_void, x: f64, y: f64);
        fn CGContextClosePath(ctx: *mut c_void);
        fn CGContextSetLineCap(ctx: *mut c_void, cap: i32);
        fn CGContextSetLineJoin(ctx: *mut c_void, join: i32);
        fn CGContextFillPath(ctx: *mut c_void);
        fn CGContextStrokePath(ctx: *mut c_void);
        fn CGPathCreateWithRoundedRect(
            rect: CGRect,
            corner_w: f64,
            corner_h: f64,
            transform: *const c_void,
        ) -> *mut c_void;
        fn CGPathCreateWithEllipseInRect(rect: CGRect, transform: *const c_void) -> *mut c_void;
        fn CGPathRelease(path: *mut c_void);
    }

    unsafe fn klasse(name: &str) -> Id {
        let Ok(c) = CString::new(name) else {
            return std::ptr::null();
        };
        unsafe { objc_getClass(c.as_ptr()) }
    }
    unsafe fn sel(name: &str) -> Sel {
        let Ok(c) = CString::new(name) else {
            return std::ptr::null();
        };
        unsafe { sel_registerName(c.as_ptr()) }
    }
    fn nsstring(s: &str) -> Id {
        let Ok(c) = CString::new(s) else {
            return std::ptr::null();
        };
        // SAFETY: a class method returning an autoreleased NSString.
        unsafe { send_id_cstr(klasse("NSString"), "stringWithUTF8String:", c.as_ptr()) }
    }

    macro_rules! msg {
        ($name:ident, ($($a:ident : $t:ty),*) -> $r:ty) => {
            unsafe fn $name(obj: Id, selektor: &str $(, $a: $t)*) -> $r {
                let f: unsafe extern "C" fn(Id, Sel $(, $t)*) -> $r =
                    unsafe { std::mem::transmute(objc_msgSend as unsafe extern "C" fn()) };
                unsafe { f(obj, sel(selektor) $(, $a)*) }
            }
        };
    }
    msg!(send_id, () -> Id);
    msg!(send_void, () -> ());
    msg!(send_void_id, (a: Id) -> ());
    msg!(send_void_bool, (a: bool) -> ());
    msg!(send_void_i64, (a: i64) -> ());
    msg!(send_id_f64, (a: f64) -> Id);
    msg!(send_id_f64_f64, (a: f64, b: f64) -> Id);
    msg!(send_id_cstr, (a: *const c_char) -> Id);
    msg!(send_id_cgres, (a: CGRect, b: usize, c: usize, d: i8) -> Id);
    msg!(send_id_cgrect, (a: CGRect) -> Id);
    msg!(send_void_id_id, (a: Id, b: Id) -> ());
    msg!(send_void_cgpoint_id, (a: CGPoint, b: Id) -> ());
    msg!(send_cgsize_id, (a: Id) -> CGSize);
    msg!(send_cgrect, () -> CGRect);

    /// What the drawRect: callback paints. One painter on the main thread, so a
    /// plain mutex is enough; the redraw itself happens only when a field here
    /// moved.
    #[derive(Clone, Default)]
    struct Canvas {
        frame: Option<CGRect>,
        is_mark: bool,
        is_cursor: bool,
        shape: String,
        rgb: (f64, f64, f64),
        alpha: f64,
        label: String,
    }

    static CANVAS: Mutex<Option<Canvas>> = Mutex::new(None);

    unsafe extern "C" fn draw_rect(_view: Id, _cmd: Sel, _dirty: CGRect) {
        let Some(c) = CANVAS.lock().unwrap_or_else(|e| e.into_inner()).clone() else {
            return;
        };
        let Some(box_) = c.frame else { return };
        let alpha = c.alpha.clamp(0.0, 1.0);
        if alpha <= 0.01 {
            return;
        }
        // SAFETY: called by AppKit inside drawRect: on the main thread.
        unsafe {
            let nsctx = send_id(klasse("NSGraphicsContext"), "currentContext");
            if nsctx.is_null() {
                return;
            }
            let ctx = send_id(nsctx, "CGContext") as *mut c_void;
            if ctx.is_null() {
                return;
            }
            let (r, g, b) = c.rgb;

            if c.is_cursor {
                // The agent cursor: an orange ring around the element the
                // agent is working on, a pointer whose tip sits at the centre
                // — the point the next click lands on — and the status label
                // under it. Rust orange, so it is never confused with the
                // blue ring of a plain resolution.
                let r_box = inset(box_, 7.0);
                fill_rounded(
                    ctx,
                    r_box,
                    9.0,
                    9.0,
                    (r, g, b),
                    0.10 * alpha,
                    (r, g, b),
                    0.95 * alpha,
                    2.5,
                );
                draw_pointer(ctx, box_, (r, g, b), alpha);
                if !c.label.is_empty() {
                    let view_bounds: CGRect = send_cgrect(_view, "bounds");
                    draw_label(ctx, box_, &c.label, alpha, view_bounds.size.height);
                }
                return;
            }

            if !c.is_mark {
                // The ring around the target of the next press: blue, rounded.
                let r_box = inset(box_, 7.0);
                fill_rounded(
                    ctx,
                    r_box,
                    9.0,
                    9.0,
                    RING_BLUE,
                    0.10 * alpha,
                    RING_BLUE,
                    0.95 * alpha,
                    2.5,
                );
                return;
            }

            // A mark says "look here": filled highlight, custom colour or the
            // system's yellow, rectangle, circle, arrow or line as asked.
            let m_box = inset(box_, 6.0);
            if c.shape == "arrow" || c.shape == "line" {
                draw_arrow_or_line(ctx, m_box, (r, g, b), alpha, c.shape == "arrow");
            } else if c.shape == "circle" || c.shape == "oval" || c.shape == "ellipse" {
                fill_ellipse(
                    ctx,
                    m_box,
                    (r, g, b),
                    0.16 * alpha,
                    (r, g, b),
                    0.8 * alpha,
                    2.0,
                );
            } else {
                fill_rounded(
                    ctx,
                    m_box,
                    12.0,
                    12.0,
                    (r, g, b),
                    0.16 * alpha,
                    (r, g, b),
                    0.8 * alpha,
                    2.0,
                );
            }

            if c.label.is_empty() {
                return;
            }
            let view_bounds: CGRect = send_cgrect(_view, "bounds");
            draw_label(ctx, m_box, &c.label, alpha, view_bounds.size.height);
        }
    }

    unsafe extern "C" fn is_flipped(_view: Id, _cmd: Sel) -> bool {
        true
    }

    /// A rounded rectangle: fill at `fill_alpha`, stroke at `stroke_alpha`.
    #[allow(clippy::too_many_arguments)]
    unsafe fn fill_rounded(
        ctx: *mut c_void,
        box_: CGRect,
        rx: f64,
        ry: f64,
        fill: (f64, f64, f64),
        fill_alpha: f64,
        stroke: (f64, f64, f64),
        stroke_alpha: f64,
        line: f64,
    ) {
        let rx = rx.min(box_.size.width / 2.0).max(0.0);
        let ry = ry.min(box_.size.height / 2.0).max(0.0);
        let path = unsafe { CGPathCreateWithRoundedRect(box_, rx, ry, std::ptr::null()) };
        if path.is_null() {
            return;
        }
        unsafe {
            CGContextSetRGBFillColor(ctx, fill.0, fill.1, fill.2, fill_alpha);
            CGContextSetRGBStrokeColor(ctx, stroke.0, stroke.1, stroke.2, stroke_alpha);
            CGContextSetLineWidth(ctx, line);
            CGContextAddPath(ctx, path);
            CGContextFillPath(ctx);
            CGContextAddPath(ctx, path);
            CGContextStrokePath(ctx);
            CGPathRelease(path);
        }
    }

    #[allow(clippy::too_many_arguments)]
    unsafe fn fill_ellipse(
        ctx: *mut c_void,
        box_: CGRect,
        fill: (f64, f64, f64),
        fill_alpha: f64,
        stroke: (f64, f64, f64),
        stroke_alpha: f64,
        line: f64,
    ) {
        let path = unsafe { CGPathCreateWithEllipseInRect(box_, std::ptr::null()) };
        if path.is_null() {
            return;
        }
        unsafe {
            CGContextSetRGBFillColor(ctx, fill.0, fill.1, fill.2, fill_alpha);
            CGContextSetRGBStrokeColor(ctx, stroke.0, stroke.1, stroke.2, stroke_alpha);
            CGContextSetLineWidth(ctx, line);
            CGContextAddPath(ctx, path);
            CGContextFillPath(ctx);
            CGContextAddPath(ctx, path);
            CGContextStrokePath(ctx);
            CGPathRelease(path);
        }
    }

    /// A diagonal line or arrow across the marked element, drawn over a dark
    /// underlay so it reads on light and dark windows. The arrowhead sits at
    /// the upper right end of the line.
    unsafe fn draw_arrow_or_line(
        ctx: *mut c_void,
        box_: CGRect,
        rgb: (f64, f64, f64),
        alpha: f64,
        arrow: bool,
    ) {
        let pad = 3.0;
        let x0 = box_.origin.x + pad;
        let y0 = box_.origin.y + box_.size.height - pad;
        let x1 = box_.origin.x + box_.size.width - pad;
        let y1 = box_.origin.y + pad;
        #[allow(clippy::too_many_arguments)]
        unsafe fn stroke(
            ctx: *mut c_void,
            x0: f64,
            y0: f64,
            x1: f64,
            y1: f64,
            width: f64,
            rgb: (f64, f64, f64),
            alpha: f64,
        ) {
            unsafe {
                CGContextSetRGBStrokeColor(ctx, rgb.0, rgb.1, rgb.2, alpha);
                CGContextSetLineWidth(ctx, width);
                CGContextSetLineCap(ctx, 1);
                CGContextMoveToPoint(ctx, x0, y0);
                CGContextAddLineToPoint(ctx, x1, y1);
                CGContextStrokePath(ctx);
            }
        }
        unsafe {
            stroke(ctx, x0, y0, x1, y1, 6.0, (0.05, 0.06, 0.08), 0.35 * alpha);
            stroke(ctx, x0, y0, x1, y1, 3.0, rgb, 0.9 * alpha);
            if !arrow {
                return;
            }
            let (dx, dy) = (x1 - x0, y1 - y0);
            let len = (dx * dx + dy * dy).sqrt();
            if len < 1.0 {
                return;
            }
            let (ux, uy) = (dx / len, dy / len);
            let size = 14.0_f64.min(len * 0.45);
            let half = size * 0.45;
            let bx = x1 - ux * size;
            let by = y1 - uy * size;
            let (px, py) = (-uy, ux);
            CGContextSetRGBFillColor(ctx, rgb.0, rgb.1, rgb.2, 0.9 * alpha);
            CGContextMoveToPoint(ctx, x1, y1);
            CGContextAddLineToPoint(ctx, bx + px * half, by + py * half);
            CGContextAddLineToPoint(ctx, bx - px * half, by - py * half);
            CGContextClosePath(ctx);
            CGContextFillPath(ctx);
        }
    }

    /// The pointer of the agent cursor: a classic arrow whose tip sits at the
    /// centre of the box — the point a click at this target lands on. A dark
    /// underlay is stroked first and a dark edge last, so the orange reads on
    /// light and dark windows alike.
    unsafe fn draw_pointer(ctx: *mut c_void, box_: CGRect, rgb: (f64, f64, f64), alpha: f64) {
        // The arrow in points relative to its tip, tall enough to see across
        // a room and small enough to leave the target readable.
        const ARROW: [(f64, f64); 7] = [
            (0.0, 0.0),
            (0.0, 17.0),
            (4.2, 13.2),
            (6.8, 19.2),
            (9.4, 18.1),
            (6.8, 12.2),
            (12.0, 12.2),
        ];
        let cx = box_.origin.x + box_.size.width / 2.0;
        let cy = box_.origin.y + box_.size.height / 2.0;
        // Each stroke or fill consumes the context path, so the arrow is
        // walked once per layer.
        unsafe fn walk(ctx: *mut c_void, cx: f64, cy: f64, arrow: &[(f64, f64)]) {
            unsafe {
                CGContextMoveToPoint(ctx, cx + arrow[0].0, cy + arrow[0].1);
                for (dx, dy) in &arrow[1..] {
                    CGContextAddLineToPoint(ctx, cx + dx, cy + dy);
                }
                CGContextClosePath(ctx);
            }
        }
        unsafe {
            CGContextSetLineJoin(ctx, 1); // round: no miter spikes on the halo
            CGContextSetRGBStrokeColor(ctx, 0.05, 0.06, 0.08, 0.45 * alpha);
            CGContextSetLineWidth(ctx, 4.0);
            walk(ctx, cx, cy, &ARROW);
            CGContextStrokePath(ctx);
            CGContextSetRGBFillColor(ctx, rgb.0, rgb.1, rgb.2, 0.95 * alpha);
            walk(ctx, cx, cy, &ARROW);
            CGContextFillPath(ctx);
            CGContextSetRGBStrokeColor(ctx, 0.05, 0.06, 0.08, 0.9 * alpha);
            CGContextSetLineWidth(ctx, 1.0);
            walk(ctx, cx, cy, &ARROW);
            CGContextStrokePath(ctx);
        }
    }

    /// The label under a mark or a cursor, with a plate behind it so it reads
    /// over any window. Flips above the box when the bottom of the screen has
    /// no room.
    unsafe fn draw_label(ctx: *mut c_void, box_: CGRect, label: &str, alpha: f64, view_h: f64) {
        let ns = nsstring(label);
        if ns.is_null() {
            return;
        }
        // SAFETY: AppKit class methods returning autoreleased objects.
        unsafe {
            let dict = send_id(klasse("NSMutableDictionary"), "dictionary");
            if dict.is_null() {
                return;
            }
            let font = send_id_f64_f64(klasse("NSFont"), "systemFontOfSize:weight:", 12.0, 0.3);
            let white = send_id(klasse("NSColor"), "whiteColor");
            let fg = send_id_f64(white, "colorWithAlphaComponent:", alpha);
            let k_font = NSFontAttributeName;
            let k_color = NSForegroundColorAttributeName;
            send_void_id_id(dict, "setObject:forKey:", font, k_font);
            send_void_id_id(dict, "setObject:forKey:", fg, k_color);

            let size = send_cgsize_id(ns, "sizeWithAttributes:", dict);
            let pad_x = 8.0;
            let pad_y = 4.0;
            let gap = 8.0;
            let x = box_.origin.x + box_.size.width / 2.0 - size.width / 2.0;
            // Flipped view: larger y is lower on screen. Below the box unless
            // that would leave the view; then above it.
            let mut y = box_.origin.y + box_.size.height + gap + pad_y;
            if y + size.height + pad_y > view_h {
                y = (box_.origin.y - gap - size.height - pad_y).max(0.0);
            }
            let plate = rect(
                x - pad_x,
                y - pad_y,
                size.width + 2.0 * pad_x,
                size.height + 2.0 * pad_y,
            );
            fill_rounded(
                ctx,
                plate,
                6.0,
                6.0,
                (0.09, 0.11, 0.15),
                0.85 * alpha,
                (0.09, 0.11, 0.15),
                0.0,
                0.0,
            );
            send_void_cgpoint_id(ns, "drawAtPoint:withAttributes:", CGPoint { x, y }, dict);
        }
    }

    type FileStamp = Option<(Option<std::time::SystemTime>, u64)>;

    fn file_stamp(path: &std::path::Path) -> FileStamp {
        std::fs::metadata(path)
            .ok()
            .map(|m| (m.modified().ok(), m.len()))
    }

    pub(super) fn refresh_cached(
        path: &std::path::Path,
        stamp: &mut FileStamp,
        cached: &mut Option<Target>,
    ) {
        let next = file_stamp(path);
        if *stamp == next {
            return;
        }
        *stamp = next;
        *cached = std::fs::read_to_string(path)
            .ok()
            .and_then(|raw| parse_target(&raw));
    }

    /// The click-through overlay window, one per menu-bar process.
    pub struct Overlay {
        window: Id,
        view: Id,
        last: Option<Target>,
        last_fade: f64,
        painted: bool,
        stamp: FileStamp,
        cached: Option<Target>,
    }

    impl Overlay {
        /// Builds the window and the view on the main thread. Returns `None`
        /// when a class or window could not be created — the menu bar keeps
        /// working without an overlay.
        pub unsafe fn neu() -> Option<Overlay> {
            let screen = unsafe { klasse("NSScreen") };
            if screen.is_null() {
                return None;
            }
            let main_screen = unsafe { send_id(screen, "mainScreen") };
            if main_screen.is_null() {
                return None;
            }
            let frame: CGRect = unsafe { send_cgrect(main_screen, "frame") };
            if frame.size.width <= 0.0 || frame.size.height <= 0.0 {
                return None;
            }

            let window = unsafe { send_id(klasse("NSWindow"), "alloc") };
            let window = unsafe {
                send_id_cgres(
                    window,
                    "initWithContentRect:styleMask:backing:defer:",
                    rect(0.0, 0.0, frame.size.width, frame.size.height),
                    0, // NSWindowStyleMaskBorderless
                    2, // NSBackingStoreBuffered
                    0,
                )
            };
            if window.is_null() {
                return None;
            }
            unsafe {
                send_void_bool(window, "setReleasedWhenClosed:", false);
                send_void_bool(window, "setOpaque:", false);
                let clear = send_id(klasse("NSColor"), "clearColor");
                send_void_id(window, "setBackgroundColor:", clear);
                send_void_bool(window, "setHasShadow:", false);
                send_void_i64(window, "setLevel:", 25); // NSStatusWindowLevel
                send_void_bool(window, "setIgnoresMouseEvents:", true);
                // canJoinAllSpaces | fullScreenAuxiliary | ignoresCycle
                send_void_i64(window, "setCollectionBehavior:", 1 | 128 | 64);
                send_void_bool(window, "setHidesOnDeactivate:", false);
            }

            // The view class, created once per process.
            let view_class = unsafe {
                let existing = klasse("RustDiveOverlayView");
                if !existing.is_null() {
                    existing
                } else {
                    let base = klasse("NSView");
                    let k = objc_allocateClassPair(base, c"RustDiveOverlayView".as_ptr(), 0);
                    if k.is_null() {
                        return None;
                    }
                    class_addMethod(
                        k,
                        sel("drawRect:"),
                        draw_rect as *const () as *const c_void,
                        c"v24@0:8{CGRect={CGPoint=dd}{CGSize=dd}}16".as_ptr(),
                    );
                    class_addMethod(
                        k,
                        sel("isFlipped"),
                        is_flipped as *const () as *const c_void,
                        c"B@:".as_ptr(),
                    );
                    objc_registerClassPair(k);
                    k
                }
            };
            let view = unsafe {
                send_id_cgrect(
                    send_id(view_class, "alloc"),
                    "initWithFrame:",
                    rect(0.0, 0.0, frame.size.width, frame.size.height),
                )
            };
            if view.is_null() {
                return None;
            }
            unsafe {
                send_void_id(window, "setContentView:", view);
                send_void(window, "orderFrontRegardless");
            }
            Some(Overlay {
                window,
                view,
                last: None,
                last_fade: 1.0,
                painted: false,
                stamp: None,
                cached: None,
            })
        }

        /// Reads `target.json` when its stamp changed and paints on every tick,
        /// so fading and staleness keep their existing timing.
        pub fn tick(&mut self, path: &std::path::Path) {
            refresh_cached(path, &mut self.stamp, &mut self.cached);
            let Some(t) = self.cached.clone() else {
                self.clear();
                return;
            };
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs_f64())
                .unwrap_or(0.0);
            let Some(paint) = paint_for(&t, now) else {
                self.clear();
                return;
            };
            // Repaint when anything the drawing reads moved — the moment, the
            // rectangle, the kind, the status — and not only when the
            // timestamp did: a status that changed under the same `at` would
            // otherwise stay invisible until the next publish.
            if self.last.as_ref() == Some(&t)
                && self.painted
                && (paint.alpha - self.last_fade).abs() < 0.05
            {
                return;
            }
            self.last = Some(t.clone());
            self.last_fade = paint.alpha;
            self.painted = true;
            let rgb = if paint.is_mark {
                parse_color(&t.color).unwrap_or(MARK_YELLOW)
            } else if paint.is_cursor {
                parse_color(&t.color).unwrap_or(CURSOR_ORANGE)
            } else {
                RING_BLUE
            };
            let mut guard = CANVAS.lock().unwrap_or_else(|e| e.into_inner());
            *guard = Some(Canvas {
                frame: Some(rect(t.x, t.y, t.w, t.h)),
                is_mark: paint.is_mark,
                is_cursor: paint.is_cursor,
                shape: t.shape.clone(),
                rgb,
                alpha: paint.alpha,
                label: if paint.is_mark {
                    t.label.clone()
                } else if paint.is_cursor {
                    t.status.clone()
                } else {
                    String::new()
                },
            });
            drop(guard);
            unsafe {
                send_void_bool(self.view, "setNeedsDisplay:", true);
                send_void(self.window, "displayIfNeeded");
            }
        }

        fn clear(&mut self) {
            if !self.painted {
                return;
            }
            self.painted = false;
            self.last = None;
            self.last_fade = 1.0;
            *CANVAS.lock().unwrap_or_else(|e| e.into_inner()) = None;
            unsafe {
                send_void_bool(self.view, "setNeedsDisplay:", true);
            }
        }
    }
}

#[cfg(target_os = "macos")]
pub use sys::Overlay;

#[cfg(test)]
mod tests {
    use super::*;
    use super::sys::refresh_cached;

    fn json(extra: &str) -> String {
        format!(r#"{{"x":10.0,"y":20.0,"w":30.0,"h":40.0,"at":100.0{extra}}}"#)
    }

    #[test]
    fn an_old_file_without_kind_is_a_ring() {
        let t = parse_target(&json("")).expect("parses");
        assert_eq!(t.kind, "ring");
        assert!(!t.is_mark());
        assert!(!t.is_cursor());
        assert_eq!(t.shape, "");
        assert_eq!(t.hold, 0.0);
        assert_eq!(t.status, "");
    }

    #[test]
    fn a_cursor_carries_its_status_and_its_own_colour() {
        let t = parse_target(&json(r#","kind":"cursor","status":"Thinking…""#)).expect("parses");
        assert!(t.is_cursor());
        assert!(!t.is_mark());
        assert_eq!(t.status, "Thinking…");
        // The service writes no colour for a cursor; the overlay falls back to
        // its own orange, and an explicit one parses to the same value.
        assert_eq!(parse_color(""), None);
        assert_eq!(parse_color("#e0793a"), Some(CURSOR_ORANGE));
        assert_eq!(parse_color(&t.color).unwrap_or(CURSOR_ORANGE), CURSOR_ORANGE);
    }

    #[test]
    fn a_cursor_outlives_a_ring_but_not_forever() {
        let t = parse_target(&json(r#","kind":"cursor","status":"Working…""#)).unwrap();
        // Past the ring's lifetime the cursor is still there …
        let paint = paint_for(&t, 103.5).expect("a cursor lives past a ring");
        assert!(paint.is_cursor);
        assert!(!paint.is_mark);
        assert_eq!(paint.alpha, 1.0);
        // … and gone once its own lifetime has run out.
        assert!(paint_for(&t, 100.0 + CURSOR_SECONDS + 0.1).is_none());
        assert!(paint_for(&t, 100.0 + CURSOR_SECONDS - 0.1).is_some());
    }

    #[test]
    fn a_mark_carries_its_label_shape_and_color() {
        let t = parse_target(&json(
            r##","kind":"mark","label":"look here","hold":3.0,"shape":"circle","color":"#ff0000""##,
        ))
        .expect("parses");
        assert!(t.is_mark());
        assert_eq!(t.label, "look here");
        assert_eq!(t.shape, "circle");
        assert_eq!(t.hold, 3.0);
        assert_eq!(parse_color(&t.color), Some((1.0, 0.0, 0.0)));
    }

    #[test]
    fn a_ring_is_stale_after_three_seconds() {
        let t = parse_target(&json("")).unwrap();
        assert!(paint_for(&t, 100.5).is_some());
        assert!(paint_for(&t, 102.9).is_some());
        assert!(paint_for(&t, 103.1).is_none());
        assert_eq!(paint_for(&t, 100.5).unwrap().alpha, 1.0);
    }

    #[test]
    fn a_mark_holds_then_fades_out() {
        let t = parse_target(&json(r#","kind":"mark","hold":3.0"#)).unwrap();
        assert_eq!(paint_for(&t, 102.9).unwrap().alpha, 1.0);
        let mid = paint_for(&t, 103.3).expect("still fading").alpha;
        assert!(mid > 0.3 && mid < 0.7, "mid fade was {mid}");
        assert!(paint_for(&t, 103.61).is_none(), "gone after hold + fade");
    }

    #[test]
    fn future_or_empty_marks_do_not_paint() {
        let t = parse_target(&json("")).unwrap();
        assert!(paint_for(&t, 99.0).is_none(), "future timestamp");
        let empty = parse_target(r#"{"x":0,"y":0,"w":0,"h":0,"at":100}"#).unwrap();
        assert!(paint_for(&empty, 100.5).is_none());
    }

    #[test]
    fn unchanged_stamp_keeps_the_cache_and_delete_invalidates_it() {
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "rustdive-overlay-{}-{unique}.json",
            std::process::id()
        ));
        std::fs::write(&path, json(r#","kind":"cursor","status":"Thinking…""#)).unwrap();
        let mut stamp = None;
        let mut cached = None;
        refresh_cached(&path, &mut stamp, &mut cached);
        assert_eq!(cached.as_ref().unwrap().status, "Thinking…");

        // A sentinel proves that an unchanged stamp does not read the file again.
        cached = parse_target(&json(r#","kind":"cursor","status":"Working…""#));
        refresh_cached(&path, &mut stamp, &mut cached);
        assert_eq!(cached.as_ref().unwrap().status, "Working…");

        std::fs::remove_file(&path).unwrap();
        refresh_cached(&path, &mut stamp, &mut cached);
        assert!(cached.is_none());

        std::fs::write(&path, json(r#","kind":"cursor","status":"Thinking…""#)).unwrap();
        refresh_cached(&path, &mut stamp, &mut cached);
        assert_eq!(cached.as_ref().unwrap().status, "Thinking…");
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn colors_parse_words_and_hex() {
        assert_eq!(parse_color("blau"), Some((0.0, 0.478, 1.0)));
        assert_eq!(parse_color("Yellow"), Some((1.0, 0.8, 0.0)));
        assert_eq!(parse_color("#00ff00"), Some((0.0, 1.0, 0.0)));
        assert_eq!(parse_color("nonsense"), None);
        assert_eq!(parse_color(""), None);
    }
}
