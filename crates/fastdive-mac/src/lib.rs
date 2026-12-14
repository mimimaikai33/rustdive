//! macOS-Backend.
//!
//! Heute: Display-Geometrie, TCC-Status und der Accessibility-Tree. Alles per
//! C-FFI gegen CoreGraphics und ApplicationServices — kein ObjC-Runtime,
//! deshalb bleibt der Kern plattformfrei.

use fastdive_core::{DisplayInfo, Platform, SceneSnapshot, SnapshotSource, SourceError, Scale};

#[cfg(target_os = "macos")]
pub mod ax;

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

/// Was der Nutzer fastdive erlaubt hat.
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
    use fastdive_core::Scale;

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
    }

    #[link(name = "ApplicationServices", kind = "framework")]
    unsafe extern "C" {
        fn AXIsProcessTrusted() -> Boolean;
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
    use fastdive_core::DisplayInfo;

    pub fn display_info() -> Option<DisplayInfo> {
        None
    }

    pub fn tcc_status() -> TccStatus {
        TccStatus::default()
    }
}
