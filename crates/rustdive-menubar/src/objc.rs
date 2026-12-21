//! AppKit through the Objective-C runtime, without a foreign crate.
//!
//! The project has no foreign crate, and a binding crate would be the most
//! expensive purchase for four objects. The runtime is a C library: classes
//! and selectors are pointers, every call goes through `objc_msgSend`. There
//! is exactly this one entry point and therefore a problem `ax.rs` does not
//! have: **the signature has to stand at the call site.** On arm64 floating
//! point goes in different registers than integers; a wrongly declared
//! `objc_msgSend` does not fail, it returns nonsense.
//!
//! Three things deliberately stay the way they are here:
//!
//! **Fixed width.** Text in a status item changes width on every poll, and
//! everything to its right jumps. Hence `squareLength` and an image.
//!
//! **A class created at runtime.** A menu item with an effect needs a target,
//! and a target needs a method — only a class can have one. Two methods are
//! enough: one opens a URL, one sets a flag.
//!
//! **Everything is `enabled`.** What is not selectable is drawn grey by macOS,
//! and grey means "does not work" in the system. A menu full of state lines
//! would then look broken although it says exactly what it is meant to say.

use std::ffi::{CString, c_char, c_void};
use std::sync::atomic::{AtomicBool, AtomicPtr, Ordering};

use crate::status::{Form, Zeile};

/// An object of the Objective-C runtime.
pub type Id = *const c_void;
/// A selector.
pub type Sel = *const c_void;

/// kCFStringEncodingUTF8, as in `ax.rs`. NSString and CFString are toll-free
/// bridged, so CoreFoundation is enough for both.
const UTF8: u32 = 0x0800_0100;

/// NSApplicationActivationPolicyAccessory: no Dock icon, no window, but a
/// menu bar entry.
const ACCESSORY: i64 = 1;

/// NSStatusItem.squareLength. Fixed width so nothing to the right jumps.
const QUADRAT: f64 = -2.0;

/// Was "Pause" pressed? Set in the menu handler and picked up by the tick. An
/// atomic instead of a lock: the handler runs on the main thread, but a flag
/// is cheaper to read than to lock.
static STOP: AtomicBool = AtomicBool::new(false);

/// Was "Open Dashboard" pressed?
static DASHBOARD: AtomicBool = AtomicBool::new(false);

/// Was the user sent to the settings because of screen recording? Only after
/// that is "restart" a reasoned guess.
static GEBETEN: AtomicBool = AtomicBool::new(false);

/// Was "Quit" pressed? The hand-driven event loop must consume this itself;
/// `-[NSApplication terminate:]` does not end a loop that never calls `[NSApp run]`.
static QUIT: AtomicBool = AtomicBool::new(false);

/// Was "Stop/Start screen recording" pressed? Set in the menu handler and
/// picked up by the tick, like Pause.
static AUFNAHME: AtomicBool = AtomicBool::new(false);

/// The URL of the screen recording item. Pointer equality instead of string
/// comparison: the number is set while building and only compared in the
/// handler.
static BILDSCHIRM_URL: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());

#[link(name = "objc")]
unsafe extern "C" {
    fn objc_getClass(name: *const c_char) -> Id;
    fn sel_registerName(name: *const c_char) -> Sel;
    fn objc_msgSend();
    fn objc_autoreleasePoolPush() -> *mut c_void;
    fn objc_autoreleasePoolPop(pool: *mut c_void);
    fn objc_allocateClassPair(klasse: Id, name: *const c_char, extra: usize) -> Id;
    fn objc_registerClassPair(klasse: Id);
    fn class_addMethod(klasse: Id, name: Sel, imp: *const c_void, typen: *const c_char) -> i8;
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFStringCreateWithCString(alloc: *const c_void, cstr: *const c_char, encoding: u32) -> Id;
    fn CFRelease(cf: *const c_void);
}

#[link(name = "AppKit", kind = "framework")]
unsafe extern "C" {
    /// The mode in which a menu bar program waits for events.
    static NSDefaultRunLoopMode: Id;
}

/// A call of `objc_msgSend` with a fixed signature.
///
/// # Safety
/// The caller must pass a pointer to a live object whose class knows the
/// selector, and the arguments must match the types.
macro_rules! msg {
    ($name:ident, ($($a:ident : $t:ty),*) -> $r:ty) => {
        unsafe fn $name(obj: Id, selektor: &str $(, $a: $t)*) -> $r {
            let f: unsafe extern "C" fn(Id, Sel $(, $t)*) -> $r =
                unsafe { std::mem::transmute(objc_msgSend as unsafe extern "C" fn()) };
            unsafe { f(obj, sel(selektor) $(, $a)*) }
        }
    };
}

msg!(s_id, () -> Id);
msg!(s_usize, () -> usize);
msg!(s_ptr, () -> *const c_char);
msg!(s_void, () -> ());
msg!(s_id_id, (a: Id) -> Id);
msg!(s_id_id_id, (a: Id, b: Id) -> Id);
msg!(s_void_id, (a: Id) -> ());
msg!(s_void_bool, (a: bool) -> ());
msg!(s_void_usize, (a: usize) -> ());
msg!(s_id_f64, (a: f64) -> Id);
msg!(s_void_f64_f64, (a: f64, b: f64) -> ());
msg!(s_id_ptr_usize, (p: *const u8, n: usize) -> Id);
msg!(s_bool_i64, (a: i64) -> i8);
msg!(s_bool_id, (a: Id) -> i8);
msg!(s_id_id_sel_id, (a: Id, b: Sel, c: Id) -> Id);
msg!(s_ereignis, (maske: u64, bis: Id, modus: Id, holen: bool) -> Id);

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

/// A string that releases itself when the block is left.
pub struct Text(Id);

impl Drop for Text {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { CFRelease(self.0) };
        }
    }
}

fn text(s: &str) -> Text {
    let Ok(c) = CString::new(s) else {
        return Text(std::ptr::null());
    };
    Text(unsafe { CFStringCreateWithCString(std::ptr::null(), c.as_ptr(), UTF8) })
}

/// An `NSImage` from PNG bytes. Owns its one reference (alloc/init); the
/// caller keeps it for as long as the image is needed.
///
/// The PNG route rather than an SF Symbol: a template symbol is tinted by the
/// system, and the recording dot has to stay red in light and dark mode alike.
///
/// # Safety
/// Called on the main thread with bytes that live through the call; the data
/// object copies them.
unsafe fn bild_aus_png(png: &[u8]) -> Id {
    if png.is_empty() {
        return std::ptr::null();
    }
    // SAFETY: the byte pointer and length belong together and are copied by
    // +dataWithBytes:length: before this call returns.
    let daten = unsafe {
        s_id_ptr_usize(
            klasse("NSData"),
            "dataWithBytes:length:",
            png.as_ptr(),
            png.len(),
        )
    };
    if daten.is_null() {
        return std::ptr::null();
    }
    // SAFETY: alloc/init on a class the runtime handed out; the result is
    // checked by the caller.
    unsafe { s_id_id(s_id(klasse("NSImage"), "alloc"), "initWithData:", daten) }
}

/// The handler for the permission lines.
///
/// # Safety
/// Called by AppKit with (self, _cmd, sender).
unsafe extern "C" fn oeffne(_selbst: Id, _cmd: Sel, sender: Id) {
    // SAFETY: sender is the menu item AppKit hands over.
    unsafe {
        let url = s_id(sender, "representedObject");
        if url.is_null() {
            return;
        }
        let eigener = BILDSCHIRM_URL.load(Ordering::Relaxed) as Id;
        if !eigener.is_null() && std::ptr::eq(url, eigener) {
            GEBETEN.store(true, Ordering::Release);
        }
        let ws = s_id(klasse("NSWorkspace"), "sharedWorkspace");
        s_bool_id(ws, "openURL:", url);
    }
}

/// The handler for "Pause". Sets a flag only; the tick does the work, because
/// a menu handler must not block.
unsafe extern "C" fn stoppe(_selbst: Id, _cmd: Sel, _sender: Id) {
    STOP.store(true, Ordering::Release);
}

/// The handler for "Open Dashboard". Sets a flag only, like Pause.
unsafe extern "C" fn dashboard(_selbst: Id, _cmd: Sel, _sender: Id) {
    DASHBOARD.store(true, Ordering::Release);
}

/// The handler for "Quit". It only sets a flag; session cleanup runs in the
/// main loop, where errors can be reported and the caller can return.
unsafe extern "C" fn beenden(_selbst: Id, _cmd: Sel, _sender: Id) {
    QUIT.store(true, Ordering::Release);
}

/// The handler for the recording toggle. Sets a flag only; the tick does the
/// work, because a menu handler must not block.
unsafe extern "C" fn aufnahme(_selbst: Id, _cmd: Sel, _sender: Id) {
    AUFNAHME.store(true, Ordering::Release);
}

/// Is this Command-Q? The menu loop is hand-driven and must consume the key
/// itself rather than waiting for `[NSApp run]` to process `terminate:`.
fn is_cmd_q(event: Id) -> bool {
    if event.is_null() {
        return false;
    }
    unsafe {
        if s_usize(event, "type") != 10 || s_usize(event, "modifierFlags") & (1 << 20) == 0 {
            return false;
        }
        let characters = s_id(event, "charactersIgnoringModifiers");
        let raw = s_ptr(characters, "UTF8String");
        !raw.is_null()
            && std::ffi::CStr::from_ptr(raw)
                .to_string_lossy()
                .eq_ignore_ascii_case("q")
    }
}

/// The target class. Created once and kept for the rest of the process: a
/// second `objc_registerClassPair` with the same name is an error, hence the
/// lookup before it.
unsafe fn zielklasse() -> Id {
    unsafe {
        let vorhanden = klasse("RustDiveZiel");
        if !vorhanden.is_null() {
            return vorhanden;
        }
        let k = objc_allocateClassPair(klasse("NSObject"), c"RustDiveZiel".as_ptr(), 0);
        if k.is_null() {
            return std::ptr::null();
        }
        // "v@:@" — void, self, _cmd, one id argument. Without this string the
        // runtime does not know how to pass the call on.
        class_addMethod(
            k,
            sel("oeffne:"),
            oeffne as *const () as *const c_void,
            c"v@:@".as_ptr(),
        );
        class_addMethod(
            k,
            sel("stopp:"),
            stoppe as *const () as *const c_void,
            c"v@:@".as_ptr(),
        );
        class_addMethod(
            k,
            sel("dashboard:"),
            dashboard as *const () as *const c_void,
            c"v@:@".as_ptr(),
        );
        class_addMethod(
            k,
            sel("beenden:"),
            beenden as *const () as *const c_void,
            c"v@:@".as_ptr(),
        );
        class_addMethod(
            k,
            sel("aufnahme:"),
            aufnahme as *const () as *const c_void,
            c"v@:@".as_ptr(),
        );
        objc_registerClassPair(k);
        k
    }
}

/// Was "Pause" pressed? Takes the flag and clears it.
pub fn nimm_stop() -> bool {
    STOP.swap(false, Ordering::AcqRel)
}

/// Was "Open Dashboard" pressed? Takes the flag and clears it.
pub fn nimm_dashboard() -> bool {
    DASHBOARD.swap(false, Ordering::AcqRel)
}

/// Was "Quit" pressed? Takes the flag and clears it.
pub fn nimm_quit() -> bool {
    QUIT.swap(false, Ordering::AcqRel)
}

/// Was the recording toggle pressed? Takes the flag and clears it.
pub fn nimm_aufnahme() -> bool {
    AUFNAHME.swap(false, Ordering::AcqRel)
}

/// Was the user sent away because of screen recording?
pub fn nimm_gebeten() -> bool {
    GEBETEN.swap(false, Ordering::AcqRel)
}

/// The menu bar.
pub struct Menubar {
    app: Id,
    knopf: Id,
    menue: Id,
    ziel: Id,
    /// Last image set, or in the fallback case its text.
    form: Option<Form>,
    /// The lines built last, as a comparison value.
    zeilen: Vec<String>,
    /// The recording dot's own status item, present exactly while frames are
    /// flowing. `None` means the bar carries no dot — which is the honest
    /// state whenever nothing is captured.
    punkt: Option<Id>,
    /// The dot image, built once from the PNG and kept for the process
    /// lifetime so a toggle does not leak one image per flip.
    punkt_bild: Id,
    /// The last dot state rendered, so a tick that changes nothing does
    /// nothing.
    punkt_an: bool,
}

impl Menubar {
    /// Builds the symbol. Has to run on the main thread.
    ///
    /// # Safety
    /// Call only from `main`, before any event is processed.
    pub unsafe fn neu() -> Menubar {
        let app = unsafe { s_id(klasse("NSApplication"), "sharedApplication") };
        if app.is_null() {
            // A message to nil is a silent no-op in Objective-C: without this
            // check a broken AppKit would leave a running process with no
            // status item and no way to see why.
            eprintln!("menu bar: NSApplication is unavailable — no status item will appear");
        }
        unsafe { s_bool_i64(app, "setActivationPolicy:", ACCESSORY) };
        unsafe { s_void(app, "finishLaunching") };

        let leiste = unsafe { s_id(klasse("NSStatusBar"), "systemStatusBar") };
        if leiste.is_null() {
            eprintln!("menu bar: NSStatusBar is unavailable — no status item will appear");
        }
        let eintrag = unsafe { s_id_f64(leiste, "statusItemWithLength:", QUADRAT) };
        // +statusItemWithLength: returns an autoreleased object. The entry
        // lives as long as the process, so it is held here.
        let eintrag = unsafe { s_id(eintrag, "retain") };
        if eintrag.is_null() {
            eprintln!("menu bar: the status item could not be created — nothing will appear");
        }
        let knopf = unsafe { s_id(eintrag, "button") };

        let titel = text("RustDive");
        let menue = unsafe { s_id_id(s_id(klasse("NSMenu"), "alloc"), "initWithTitle:", titel.0) };
        // Without this AppKit decides by itself whether an item is
        // selectable, and turns everything without a target grey. Exactly
        // that must not happen here.
        unsafe { s_void_bool(menue, "setAutoenablesItems:", false) };
        unsafe { s_void_id(eintrag, "setMenu:", menue) };

        let ziel = unsafe {
            let k = zielklasse();
            if k.is_null() {
                std::ptr::null()
            } else {
                s_id(s_id(k, "alloc"), "init")
            }
        };

        Menubar {
            app,
            knopf,
            menue,
            ziel,
            form: None,
            zeilen: Vec::new(),
            punkt: None,
            punkt_bild: std::ptr::null(),
            punkt_an: false,
        }
    }

    /// Sets the symbol for a state.
    ///
    /// An image, not text: the width stays. If the system does not know the
    /// name, the title stays — truncated and harder to read, but not empty.
    ///
    /// # Safety
    /// Main thread only.
    pub unsafe fn form(&mut self, form: Form) {
        if self.form == Some(form) {
            return;
        }
        let name = text(form.symbol());
        // The description goes to the image, not to nothing. It is the text
        // VoiceOver reads for the symbol before it describes the button —
        // without it only the symbol's name is there.
        let beschreibung = text(form.hinweis());
        let bild = unsafe {
            s_id_id_id(
                klasse("NSImage"),
                "imageWithSystemSymbolName:accessibilityDescription:",
                name.0,
                beschreibung.0,
            )
        };

        let leer = text("");
        if !bild.is_null() {
            // Template: the system tints the symbol so it is right in light
            // and dark mode and in the highlighted state. A color of our own
            // would be the next mistake.
            unsafe { s_void_bool(bild, "setTemplate:", true) };
            unsafe { s_void_id(self.knopf, "setImage:", bild) };
            unsafe { s_void_id(self.knopf, "setTitle:", leer.0) };
        } else {
            // Fallback. `squareLength` truncates the text; that is a
            // degradation, not a solution — but an empty square would claim
            // there is no state at all.
            unsafe { s_void_id(self.knopf, "setImage:", std::ptr::null()) };
            let t = text(form.ersatz());
            unsafe { s_void_id(self.knopf, "setTitle:", t.0) };
        }

        // Tooltip and label, both from the same sentence. Two texts could
        // drift apart; one cannot.
        unsafe { s_void_id(self.knopf, "setToolTip:", beschreibung.0) };
        unsafe { s_void_id(self.knopf, "setAccessibilityLabel:", beschreibung.0) };

        self.form = Some(form);
    }

    /// Shows or removes the recording dot: a second status item carrying a red
    /// point, present exactly while `an` is true.
    ///
    /// A second item and not a second image on the first: the first item's
    /// symbol carries the service state, and one image cannot carry two
    /// states without one of them becoming a lie. macOS indicates its own
    /// screen recording the same way — a coloured point in the bar. The item
    /// is added on the transition to `an` and removed on the transition away,
    /// so "no dot" always means "no capture", never a greyed-out claim.
    ///
    /// The image is rendered at twice its point size and set to
    /// `SIZE_PT` points, so it stays crisp on Retina. Not a template image:
    /// the dot keeps its red in both appearances.
    ///
    /// # Safety
    /// Main thread only.
    pub unsafe fn aufnahme_punkt(&mut self, an: bool, hinweis: &str) {
        if an == self.punkt_an {
            return;
        }
        if an {
            if self.punkt.is_some() {
                // Defensive: the item exists but the flag says otherwise.
                // Adopt the reality instead of stacking a second item.
                self.punkt_an = true;
                return;
            }
            let leiste = unsafe { s_id(klasse("NSStatusBar"), "systemStatusBar") };
            let eintrag = unsafe { s_id_f64(leiste, "statusItemWithLength:", QUADRAT) };
            // +statusItemWithLength: returns an autoreleased object; the item
            // lives until it is removed, so it is held here and released when
            // it leaves the bar.
            let eintrag = unsafe { s_id(eintrag, "retain") };
            if eintrag.is_null() {
                // Leave punkt_an false: the next tick tries again rather than
                // claiming a dot that was never added.
                return;
            }
            let knopf = unsafe { s_id(eintrag, "button") };
            if self.punkt_bild.is_null() {
                let png = crate::dot::rot_punkt_png();
                self.punkt_bild = unsafe { bild_aus_png(&png) };
                if self.punkt_bild.is_null() {
                    eprintln!("menu bar: the recording dot image could not be built from its PNG");
                } else {
                    // NSSize is a homogeneous pair of doubles and travels in
                    // the floating-point registers, like the CGRect arguments
                    // in rustdive-mac.
                    unsafe {
                        s_void_f64_f64(
                            self.punkt_bild,
                            "setSize:",
                            crate::dot::SIZE_PT,
                            crate::dot::SIZE_PT,
                        )
                    };
                }
            }
            if !self.punkt_bild.is_null() {
                let leer = text("");
                unsafe {
                    s_void_bool(self.punkt_bild, "setTemplate:", false);
                    s_void_id(knopf, "setImage:", self.punkt_bild);
                    s_void_id(knopf, "setTitle:", leer.0);
                }
            }
            let beschreibung = text(hinweis);
            unsafe {
                s_void_id(knopf, "setToolTip:", beschreibung.0);
                s_void_id(knopf, "setAccessibilityLabel:", beschreibung.0);
            }
            self.punkt = Some(eintrag);
            self.punkt_an = true;
        } else {
            if let Some(eintrag) = self.punkt.take() {
                let leiste = unsafe { s_id(klasse("NSStatusBar"), "systemStatusBar") };
                unsafe {
                    s_void_id(leiste, "removeStatusItem:", eintrag);
                    // Balance the retain above; the bar released its own
                    // reference when the item was removed.
                    s_void(eintrag, "release");
                }
            }
            self.punkt_an = false;
        }
    }

    /// Rebuilds the menu when the content has changed.
    ///
    /// # Safety
    /// Main thread only, and not while the menu is open. The latter holds by
    /// itself, because an open menu is stuck in the event loop.
    pub unsafe fn zeilen(&mut self, zeilen: &[Zeile]) {
        let schluessel: Vec<String> = zeilen
            .iter()
            .map(|z| match z {
                Zeile::Text(t) => format!("t{t}"),
                Zeile::Freigabe { name, .. } => format!("f{name}"),
                Zeile::Stop(t) => format!("s{t}"),
                Zeile::Aufnahme(t) => format!("a{t}"),
                Zeile::Dashboard => "o".to_string(),
                Zeile::Beenden => "b".to_string(),
                Zeile::Trenner => "-".to_string(),
            })
            .collect();
        if schluessel == self.zeilen {
            return;
        }

        unsafe { s_void(self.menue, "removeAllItems") };
        BILDSCHIRM_URL.store(std::ptr::null_mut(), Ordering::Relaxed);

        // The empty key equivalent string, once for the whole build. It must
        // not be `nil`: `NSMenuItem` checks that and throws, and an exception
        // out of Objective-C through a Rust frame ends the process with
        // "Rust cannot catch foreign exceptions" -- with no crash report and
        // no line where you would see it.
        let leer = text("");

        for z in zeilen {
            let (eintrag, unser) = match z {
                // +separatorItem is autoreleased: the pool releases it, the
                // menu holds it. It must not be released here.
                Zeile::Trenner => (
                    unsafe { s_id(klasse("NSMenuItem"), "separatorItem") },
                    false,
                ),
                Zeile::Text(t) => {
                    let titel = text(t);
                    (
                        unsafe {
                            s_id_id_sel_id(
                                s_id(klasse("NSMenuItem"), "alloc"),
                                "initWithTitle:action:keyEquivalent:",
                                titel.0,
                                // No target and no action: this is a value,
                                // not a button. `enabled` stays on anyway so
                                // it does not turn grey — grey would mean
                                // something does not work, and that would be
                                // wrong here.
                                std::ptr::null(),
                                leer.0,
                            )
                        },
                        true,
                    )
                }
                Zeile::Freigabe { name, url } => {
                    let titel = text(&format!("Grant {name}…"));
                    let u = text(url);
                    let eintrag = unsafe {
                        s_id_id_sel_id(
                            s_id(klasse("NSMenuItem"), "alloc"),
                            "initWithTitle:action:keyEquivalent:",
                            titel.0,
                            sel("oeffne:"),
                            leer.0,
                        )
                    };
                    if !eintrag.is_null() {
                        let nsurl = unsafe { s_id_id(klasse("NSURL"), "URLWithString:", u.0) };
                        unsafe {
                            s_void_id(eintrag, "setTarget:", self.ziel);
                            s_void_id(eintrag, "setRepresentedObject:", nsurl);
                        }
                        if *url == crate::status::FREIGABEN[1].2 {
                            BILDSCHIRM_URL.store(nsurl as *mut c_void, Ordering::Relaxed);
                        }
                    }
                    (eintrag, true)
                }
                Zeile::Stop(wort) => {
                    let titel = text(wort);
                    let eintrag = unsafe {
                        s_id_id_sel_id(
                            s_id(klasse("NSMenuItem"), "alloc"),
                            "initWithTitle:action:keyEquivalent:",
                            titel.0,
                            sel("stopp:"),
                            leer.0,
                        )
                    };
                    if !eintrag.is_null() {
                        unsafe { s_void_id(eintrag, "setTarget:", self.ziel) };
                    }
                    (eintrag, true)
                }
                Zeile::Aufnahme(wort) => {
                    let titel = text(wort);
                    let eintrag = unsafe {
                        s_id_id_sel_id(
                            s_id(klasse("NSMenuItem"), "alloc"),
                            "initWithTitle:action:keyEquivalent:",
                            titel.0,
                            sel("aufnahme:"),
                            leer.0,
                        )
                    };
                    if !eintrag.is_null() {
                        unsafe { s_void_id(eintrag, "setTarget:", self.ziel) };
                    }
                    (eintrag, true)
                }
                Zeile::Dashboard => {
                    let titel = text("Open Dashboard");
                    let eintrag = unsafe {
                        s_id_id_sel_id(
                            s_id(klasse("NSMenuItem"), "alloc"),
                            "initWithTitle:action:keyEquivalent:",
                            titel.0,
                            sel("dashboard:"),
                            leer.0,
                        )
                    };
                    if !eintrag.is_null() {
                        unsafe { s_void_id(eintrag, "setTarget:", self.ziel) };
                    }
                    (eintrag, true)
                }
                // The last item uses our own flag handler. `terminate:` on
                // NSApp does not end this hand-driven loop, which never calls
                // `[NSApp run]`.
                Zeile::Beenden => {
                    let titel = text("Quit");
                    let key = text("q");
                    let eintrag = unsafe {
                        s_id_id_sel_id(
                            s_id(klasse("NSMenuItem"), "alloc"),
                            "initWithTitle:action:keyEquivalent:",
                            titel.0,
                            sel("beenden:"),
                            key.0,
                        )
                    };
                    if !eintrag.is_null() {
                        unsafe {
                            s_void_id(eintrag, "setTarget:", self.ziel);
                            s_void_usize(eintrag, "setKeyEquivalentModifierMask:", 1 << 20);
                        }
                    }
                    (eintrag, true)
                }
            };

            if !eintrag.is_null() {
                // Switch state lines on explicitly. Without
                // `setAutoenablesItems:NO` AppKit would draw them grey.
                unsafe { s_void_bool(eintrag, "setEnabled:", true) };
                unsafe { s_void_id(self.menue, "addItem:", eintrag) };
                if unser {
                    unsafe { CFRelease(eintrag) };
                }
            }
        }

        self.zeilen = schluessel;
    }

    /// Waits up to `sekunden` for an event and processes it.
    ///
    /// A hand-driven loop instead of `[app run]`: that way there is no timer
    /// object and no block ABI. While a menu is open the call blocks in menu
    /// tracking — as it should, because a menu that rebuilds under the
    /// pointer is unusable.
    ///
    /// # Safety
    /// Main thread only.
    pub unsafe fn takt(&self, sekunden: f64) {
        let pool = unsafe { objc_autoreleasePoolPush() };
        let bis = unsafe { s_id_f64(klasse("NSDate"), "dateWithTimeIntervalSinceNow:", sekunden) };
        // NSEventMaskAny is NSUIntegerMax.
        let ereignis = unsafe {
            s_ereignis(
                self.app,
                "nextEventMatchingMask:untilDate:inMode:dequeue:",
                u64::MAX,
                bis,
                NSDefaultRunLoopMode,
                true,
            )
        };
        if !ereignis.is_null() {
            if is_cmd_q(ereignis) {
                QUIT.store(true, Ordering::Release);
            } else {
                unsafe { s_void_id(self.app, "sendEvent:", ereignis) };
            }
        }
        unsafe { s_void(self.app, "updateWindows") };
        unsafe { objc_autoreleasePoolPop(pool) };
    }
}
