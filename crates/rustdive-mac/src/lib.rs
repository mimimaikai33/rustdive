//! macOS-Backend.
//!
//! Heute: Display-Geometrie, TCC-Status und der Accessibility-Tree. Alles per
//! C-FFI gegen CoreGraphics und ApplicationServices — kein ObjC-Runtime,
//! deshalb bleibt der Kern plattformfrei.

use rustdive_core::{DisplayInfo, Platform, SceneSnapshot, SnapshotSource, SourceError, Scale};

#[cfg(target_os = "macos")]
pub mod ax;
pub mod input;
pub mod notify;

pub use imp::*;

/// Liest den Zustand ueber den Accessibility-Tree.
pub struct MacSource {
    pub scale: Scale,
}

impl MacSource {
    pub fn new(scale: Scale) -> Self {
        Self { scale }
    }

    /// Nimmt die Skalierung vom Hauptdisplay, wenn keine gesetzt ist.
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
            Err(SourceError::Unsupported("AX-Snapshot gibt es nur auf macOS"))
        }
    }
}

/// Was der Nutzer rustdive erlaubt hat.
///
/// Beide Rechte sind Pflicht. Bildschirmaufnahme brauchen wir fuer die
/// Verifikation (hat der Klick gelandet?), Bedienungshilfen fuer den
/// Accessibility-Tree und die Injektion.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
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
            out.push("Bildschirmaufnahme");
        }
        if !self.accessibility {
            out.push("Bedienungshilfen");
        }
        out
    }
}

impl Default for TccStatus {
    fn default() -> Self {
        Self {
            accessibility: false,
            screen_recording: false,
        }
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

    /// Geometrie des Hauptdisplays.
    ///
    /// `CGDisplayPixelsWide` liefert bei HiDPI-Modi die *Punkt*-Breite, nicht
    /// die Pixelbreite — der Name fuehrt in die Irre. Die echte Pixelgroesse
    /// steht nur im DisplayMode. Wer den Unterschied nicht macht, bekommt auf
    /// einem Retina-Mac Faktor 1.0 statt 2.0 und klickt spaeter daneben.
    pub fn display_info() -> Option<DisplayInfo> {
        // SAFETY: alle Aufrufe sind seit macOS 10.0 bzw. 10.15 vorhanden,
        // bekommen einen gueltigen Display-Handle und fuellen nur
        // Rueckgabewerte. `mode` wird nach Gebrauch freigegeben.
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

    /// Fragt das System nach der Bildschirmaufnahme und zeigt dabei den Dialog.
    ///
    /// Dieselbe Unterscheidung wie bei den Bedienungshilfen: `Preflight`
    /// antwortet nur, `Request` fragt. Ohne `Request` erscheint das Programm
    /// nie in der Liste, und der Nutzer sucht vergeblich einen Eintrag, den
    /// es nicht gibt.
    pub fn request_screen_capture() -> bool {
        // SAFETY: reine Abfrage mit Dialog; kein Zeiger, kein Besitz.
        unsafe { CGRequestScreenCaptureAccess() != 0 }
    }

    /// Fragt das System nach der Bedienungshilfen-Freigabe und zeigt dabei den
    /// Dialog.
    ///
    /// Der Unterschied zu `tcc_status` ist der ganze Punkt: `AXIsProcessTrusted`
    /// *antwortet* nur, es *fragt* nie. Ein Programm, das ausschliesslich das
    /// aufruft, wartet auf eine Freigabe, die nie erfragt wurde — und der
    /// Nutzer sieht nirgends, dass etwas fehlt. `AXIsProcessTrustedWithOptions`
    /// mit `kAXTrustedCheckOptionPrompt` zeigt den Systemdialog, und der hat
    /// den Knopf, der die richtige Seite der Systemeinstellungen oeffnet.
    ///
    /// Gibt zurueck, ob das Recht im Augenblick des Aufrufs schon bestand.
    /// `false` heisst hier nicht "abgelehnt", sondern "noch nicht erteilt" —
    /// die Entscheidung faellt im Dialog, nicht in dieser Funktion.
    pub fn request_accessibility() -> bool {
        // SAFETY: die Kennung `kAXTrustedCheckOptionPrompt` und
        // `kCFBooleanTrue` sind gueltige, vom Framework exportierte Objekte.
        // Das Woerterbuch wird mit einem Eintrag angelegt und nach Gebrauch
        // freigegeben; `CFRelease` darauf ist die einzige Eigentuemerschaft,
        // die entsteht.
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
        // SAFETY: beide Funktionen sind reine Statusabfragen ohne Seiteneffekt.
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

    /// Fragt das System nach der Bildschirmaufnahme und zeigt dabei den Dialog.
    ///
    /// Dieselbe Unterscheidung wie bei den Bedienungshilfen: `Preflight`
    /// antwortet nur, `Request` fragt. Ohne `Request` erscheint das Programm
    /// nie in der Liste, und der Nutzer sucht vergeblich einen Eintrag, den
    /// es nicht gibt.
    pub fn request_screen_capture() -> bool {
        // SAFETY: reine Abfrage mit Dialog; kein Zeiger, kein Besitz.
        unsafe { CGRequestScreenCaptureAccess() != 0 }
    }

    /// Fragt das System nach der Bedienungshilfen-Freigabe und zeigt dabei den
    /// Dialog.
    ///
    /// Der Unterschied zu `tcc_status` ist der ganze Punkt: `AXIsProcessTrusted`
    /// *antwortet* nur, es *fragt* nie. Ein Programm, das ausschliesslich das
    /// aufruft, wartet auf eine Freigabe, die nie erfragt wurde — und der
    /// Nutzer sieht nirgends, dass etwas fehlt. `AXIsProcessTrustedWithOptions`
    /// mit `kAXTrustedCheckOptionPrompt` zeigt den Systemdialog, und der hat
    /// den Knopf, der die richtige Seite der Systemeinstellungen oeffnet.
    ///
    /// Gibt zurueck, ob das Recht im Augenblick des Aufrufs schon bestand.
    /// `false` heisst hier nicht "abgelehnt", sondern "noch nicht erteilt" —
    /// die Entscheidung faellt im Dialog, nicht in dieser Funktion.
    pub fn request_accessibility() -> bool {
        // SAFETY: die Kennung `kAXTrustedCheckOptionPrompt` und
        // `kCFBooleanTrue` sind gueltige, vom Framework exportierte Objekte.
        // Das Woerterbuch wird mit einem Eintrag angelegt und nach Gebrauch
        // freigegeben; `CFRelease` darauf ist die einzige Eigentuemerschaft,
        // die entsteht.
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
        TccStatus::default()
    }

    /// Auf Systemen ohne Bedienungshilfen gibt es nichts zu erfragen.
    pub fn request_accessibility() -> bool {
        true
    }

    pub fn request_screen_capture() -> bool {
        true
    }
}
