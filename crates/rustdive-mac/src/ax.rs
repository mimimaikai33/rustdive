//! Accessibility-Tree lesen.
//!
//! Der AX-Baum ist der Primaerkanal von rustdive. Ein Knoten kostet das Modell
//! rund 20 Tokens, ein Bildschirmframe rund 1200 — deshalb wird hier gelesen
//! und nicht gestreamt.
//!
//! Alle Aufrufe sind C-FFI gegen ApplicationServices und CoreFoundation. Die
//! Regeln, die hier gelten:
//!
//! - Jeder zurueckgegebene `CFTypeRef` wird genau einmal freigegeben. Wer ein
//!   Objekt ueber einen Scope hinaus traegt, retained es vorher.
//! - Jeder Typ wird vor dem Cast geprueft, und die Laenge eines
//!   Rueckgabe-Arrays wird gegen die Anfrage geprueft — sonst rutscht die
//!   Rolle in den Slot der Position.
//! - Es gibt einen Zeitdeckel pro Walk. Eine haengende App blockiert sonst
//!   jeden Aufruf mehrere Sekunden, und der Agent stirbt an einer fremden
//!   Anwendung.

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

/// Deckel fuer einen einzelnen Baum. Ein AX-Baum kann zyklisch oder riesig
/// sein; ohne Grenze haengt der Prozess an einer einzigen App.
const MAX_DEPTH: usize = 24;
const MAX_NODES: usize = 3000;

/// Zeitbudget pro XPC-Aufruf, in Sekunden. Der Systemstandard liegt bei
/// mehreren Sekunden — eine App, die gerade nicht antwortet, wuerde damit
/// jeden Snapshot unbrauchbar machen.
const MESSAGING_TIMEOUT: f32 = 0.25;

/// Rollen, bei denen sich ein Blick auf die Aktionen nicht lohnt. Bewusst
/// kurz: `AXGroup` und `AXImage` gehoeren **nicht** dazu — auf dem Finder
/// sind 22 von 25 Knoten Bilder mit Klickaktion (die Schreibtischsymbole).
fn never_actionable(role: &str) -> bool {
    matches!(role, "AXStaticText" | "AXSeparator" | "AXUnknown")
}

/// Die Menueleiste einer App ist bei einem normalen Task nie das Ziel und
/// dominiert den Baum (Notes: 368 von 413 Knoten). Sie wird uebersprungen,
/// kostet also nichts — ausser man fragt ausdruecklich danach.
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

// ---------------------------------------------------------------- CF-Besitz

/// Ein CFTypeRef, der beim Drop freigegeben wird.
pub struct Cf(CFTypeRef);

// SAFETY: Ein CFTypeRef ist ein referenzgezaehlter, unveraenderlicher Handle.
// Die Accessibility-Funktionen, die wir darauf aufrufen, sind laut Apples
// Dokumentation von jedem Thread aus erlaubt; sie verlangen keinen
// Hauptthread wie AppKit-Oberflaechenklassen. Der Dienst, der diese Handles
// teilt, haelt sie hinter einem Mutex und laesst damit hoechstens einen
// Thread gleichzeitig zugreifen. Ohne diese Zusicherung waere der Daemon
// entweder einzeln blockierend (ein stiller Client legt ihn zwei Minuten
// still) oder muesste bei jeder Anfrage neu verbinden — also genau den
// Aufwand zahlen, den er vermeiden soll.
unsafe impl Send for Cf {}

impl Cf {
    fn new(p: CFTypeRef) -> Option<Self> {
        if p.is_null() { None } else { Some(Cf(p)) }
    }

    /// Eine zweite Referenz auf dasselbe Objekt.
    ///
    /// Fuer Griffe, die der Aufrufer halten darf, waehrend der Baum, aus dem
    /// sie stammen, schon wieder weg ist.
    pub(crate) fn retained(&self) -> Cf {
        // SAFETY: self haelt eine Referenz; CFRetain erhoeht den Zaehler.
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
        // SAFETY: self.0 ist ein gueltiger, gehaltener CFTypeRef.
        unsafe { CFGetTypeID(self.0) }
    }

    fn as_string(&self) -> Option<String> {
        // SAFETY: Typ wird vor dem Cast geprueft.
        unsafe {
            if CFGetTypeID(self.0) != CFStringGetTypeID() {
                return None;
            }
            cfstring_to_rust(self.0)
        }
    }

    fn as_bool(&self) -> Option<bool> {
        // SAFETY: Typ wird vor dem Cast geprueft.
        unsafe {
            if CFGetTypeID(self.0) != CFBooleanGetTypeID() {
                return None;
            }
            Some(CFBooleanGetValue(self.0) != 0)
        }
    }

    /// Elemente werden retained und einzeln freigegeben. Pflicht, sobald sie
    /// das Array ueberleben sollen: `CFArrayGetValueAtIndex` gibt unowned
    /// Zeiger, und ein Array, das den Scope verlaesst, gibt seinen Inhalt mit
    /// frei.
    fn as_array_owned(&self) -> Option<Vec<Cf>> {
        // SAFETY: Typcheck vor dem Cast, je Element genau ein CFRetain und
        // ueber `Cf` genau ein CFRelease.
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
        // SAFETY: wir halten genau eine Referenz auf dieses Objekt.
        unsafe { CFRelease(self.0) }
    }
}

pub(crate) unsafe fn cfstring_to_rust(s: CFStringRef) -> Option<String> {
    // SAFETY: s ist ein gueltiger CFString; die Puffergroesse wird aus der
    // tatsaechlichen Laenge berechnet, nicht geraten.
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
    // SAFETY: CString ist nullterminiert, der String wird kopiert.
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

/// Liest mehrere Attribute in EINEM XPC-Rundlauf.
///
/// Jeder einzelne `AXUIElementCopyAttributeValue` ist ein Mach-Roundtrip zur
/// anderen App. Bei sechs Attributen und 400 Knoten sind das 2400 Roundtrips
/// statt 400 — auf einem Notes-Fenster gemessen 400 ms gegen 32 ms.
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

        // Null-Callbacks heisst: das Array haelt seine Elemente nicht. Das ist
        // hier richtig, weil `owned` sie fuer die Dauer des Aufrufs haelt.
        let arr = CFArrayCreate(
            std::ptr::null(),
            keys.as_ptr(),
            keys.len() as CFIndex,
            std::ptr::null(),
        );
        let Some(arr) = Cf::new(arr) else {
            return blank(names.len());
        };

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

        // Weniger Werte als Attribute: dann sind die Slots verschoben und
        // eine Rolle stuende dort, wo eine Position erwartet wird. Lieber
        // nichts liefern als falsche Typen.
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
        items.into_iter().filter_map(|c| c.as_string()).collect()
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
    // SAFETY: Puffer und Laenge passen zusammen.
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

// ---------------------------------------------------------------- Fensterliste

const KCG_WINDOW_LAYER: &str = "kCGWindowLayer";
const KCG_WINDOW_OWNER_PID: &str = "kCGWindowOwnerPID";
const KCG_WINDOW_OWNER_NAME: &str = "kCGWindowOwnerName";
const CG_WINDOW_LIST_ON_SCREEN_ONLY: u32 = 1;
const CG_WINDOW_LIST_EXCLUDE_DESKTOP: u32 = 1 << 4;
const CF_NUMBER_SINT32: i32 = 3;

/// Die vorderste Anwendung, ermittelt ueber die Fensterliste.
///
/// Der direkte Weg — `AXFocusedApplication` auf dem Systemwide-Element —
/// meldet auf diesem System kAXErrorAttributeUnsupported. Die Fensterliste
/// ist ohnehin der bessere Anker: sie ist von vorne nach hinten sortiert, und
/// das erste normale Fenster (Layer 0) gehoert der App, die der Nutzer sieht.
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

unsafe fn dict_string(dict: &Cf, key: &str) -> Option<String> {
    unsafe {
        let v = dict_value(dict, key)?;
        if CFGetTypeID(v) != CFStringGetTypeID() {
            return None;
        }
        cfstring_to_rust(v as CFStringRef)
    }
}

// ---------------------------------------------------------------- Walk

/// Wo die Zeit hingeht. Ohne diese Aufteilung optimiert man den Walk,
/// obwohl die Fixkosten das Budget fressen.
#[derive(Debug, Clone, Copy, Default)]
pub struct Timings {
    pub frontmost_ms: f64,
    pub create_ms: f64,
    pub windows_ms: f64,
    pub walk_ms: f64,
}

/// Ergebnis eines Walks.
pub struct AxTree {
    pub app_id: String,
    pub pid: Pid,
    pub nodes: Vec<Node>,
    /// Wurde durch Tiefen- oder Knotendeckel abgeschnitten?
    pub truncated: bool,
    /// Ist waehrend des Walks ein Element gestorben oder hat nicht geantwortet?
    /// Ein unvollstaendiger Baum darf nicht als vollstaendiger gelten — sonst
    /// hashed man eine halbe Oberflaeche und meldet gruen.
    pub degraded: bool,
    pub depth_reached: usize,
    pub windows: usize,
    /// Knoten ohne Rolle und ohne Flaeche: reine Logikknoten, kein Defekt.
    pub blank: usize,
    pub timings: Timings,
}

const ATTRS: [&str; 10] = [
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

pub fn capture_tree(scale: Scale) -> Result<AxTree, SourceError> {
    let t0 = std::time::Instant::now();
    // SAFETY: reine Abfrage der Fensterliste.
    let (pid, _) = unsafe { frontmost_app() }
        .ok_or_else(|| SourceError::Os("kein Fenster in der Vordergrundliste lesbar".into()))?;
    let frontmost_ms = t0.elapsed().as_secs_f64() * 1000.0;

    let mut tree = capture_tree_for_pid(pid, scale)?;
    tree.timings.frontmost_ms = frontmost_ms;
    Ok(tree)
}

/// Liest den Baum einer bestimmten Anwendung.
///
/// Fuer Tests der einzige brauchbare Weg: ein Test, der die App in den
/// Vordergrund holt, veraendert den Zustand, den er messen will.
pub fn capture_tree_for_pid(pid: Pid, scale: Scale) -> Result<AxTree, SourceError> {
    capture_with_options(pid, scale, false)
}

/// Eine geoeffnete Verbindung zu einer Anwendung.
///
/// Der Grund, warum rustdive ein Dienst sein muss und kein CLI: der erste
/// AX-Aufruf an eine App baut eine Mach-Verbindung auf und kostet gemessen
/// ~34 ms. Jeder weitere Aufruf im selben Prozess kostet 0,3 ms. Im CLI
/// zahlt man den Aufbau bei jedem Start, im Daemon einmal pro App.
/// Ein festgehaltener AX-Griff samt der Beschreibung, wen er meinte.
///
/// Der Griff allein genuegt nicht: macOS vergibt die Kennung eines
/// verschwundenen Elements neu, und derselbe Zeiger nennt danach ein anderes
/// Element. Gemessen an einem Finder-Fenster mit 2157 Knoten: direkt nach dem
/// Capture stimmten 697 von 697 Griffen mit ihrem Knoten ueberein, wenige
/// hundert Millisekunden spaeter nannte der Griff zur Radio-Schaltflaeche ein
/// `AXOutline`. Rolle und Beschriftung sind der billigste Beleg, dass der
/// Griff noch denselben Knoten meint.
struct Held {
    el: Cf,
    role: String,
    label: String,
}

/// Meint dieser Griff noch den Knoten mit dieser Rolle und Beschriftung?
fn meint_noch(el: &Cf, role: &str, label: &str) -> bool {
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
    /// Die Elemente des letzten Walks, nach Node-ID.
    ///
    /// Sie hier zu halten ist der ganze Punkt: ein Druck, der den Knoten schon
    /// kennt, findet ihn im Baum sonst ein zweites Mal — gemessen 85 ms bei
    /// 124 Knoten, fuer einen Griff, den der erste Walk schon in der Hand
    /// hatte.
    ///
    /// Die Karte wird bei jedem Walk ersetzt, nicht ergaenzt: ein Element aus
    /// einem alten Zustand zeigt auf etwas, das der Aufrufer nicht mehr meint.
    /// Ein `RefCell`, weil `capture` mit `&self` arbeitet und die Aufrufer
    /// einen geteilten Handle halten.
    last_elements: RefCell<HashMap<u64, Held>>,
}

impl AppHandle {
    /// Oeffnet die Verbindung. Das ist der teure Teil.
    pub fn attach(pid: Pid, scale: Scale) -> Result<Self, SourceError> {
        // SAFETY: reine Konstruktion plus Timeout-Setzen.
        unsafe {
            let app_id = app_path(pid);
            let app = Cf::new(AXUIElementCreateApplication(pid))
                .ok_or_else(|| SourceError::Os("App-Element nicht erzeugbar".into()))?;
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

    /// Liest den Baum ueber die bestehende Verbindung.
    pub fn capture(&self) -> Result<AxTree, SourceError> {
        self.capture_with_options(false)
    }

    pub fn capture_with_options(&self, include_menus: bool) -> Result<AxTree, SourceError> {
        let mut timings = Timings::default();
        let mut elements = HashMap::new();
        // SAFETY: das Handle haelt die App-Verbindung fuer seine Lebensdauer.
        let tree = unsafe {
            read_windows(
                self,
                include_menus,
                &mut timings,
                None,
                &mut None,
                &mut elements,
            )
        };

        // Der letzte Walk ist der einzige, dessen Griffe gelten. Nach einem
        // Fehlschlag bleibt nichts stehen: halbe Baeume sind keine Grundlage.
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

/// Wie `capture_tree_for_pid`, aber mit Schaltern fuer Sonderfaelle.
pub fn capture_with_options(
    pid: Pid,
    scale: Scale,
    include_menus: bool,
) -> Result<AxTree, SourceError> {
    AppHandle::attach(pid, scale)?.capture_with_options(include_menus)
}

unsafe fn read_windows(
    handle: &AppHandle,
    include_menus: bool,
    timings: &mut Timings,
    want: Option<NodeId>,
    found: &mut Option<Cf>,
    elements: &mut HashMap<u64, Held>,
) -> Result<AxTree, SourceError> {
    let app = &handle.app;
    let app_id = handle.app_id.clone();
    let scale = handle.scale;
    let pid = handle.pid;

    // SAFETY: alle Zeiger stammen aus ApplicationServices und werden ueber
    // `Cf` genau einmal freigegeben oder sind retained.
    unsafe {
        // Fenster sind der Scope: eine Node-ID gilt nur innerhalb eines
        // Fensters, sonst kollidieren gleiche Buttons in zwei Fenstern.
        let t_windows = std::time::Instant::now();
        let windows = attr(app.raw(), "AXWindows")
            .and_then(|v| v.as_array_owned())
            .unwrap_or_default();
        timings.windows_ms = t_windows.elapsed().as_secs_f64() * 1000.0;
        let windows_len = windows.len();

        // Keine Fenster ist kein Defekt: das Dock und Menueleisten-Apps
        // haben schlicht keine.
        let roots: Vec<(String, Cf)> = if windows.is_empty() {
            vec![(
                "app".to_string(),
                Cf::new({
                    CFRetain(app.raw());
                    app.raw()
                })
                .expect("app ist retained"),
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
                "{app_id} ({pid}) liefert keinen Baum; AXWindows={window_count}",
            )));
        }

        Ok(AxTree {
            app_id,
            pid,
            nodes,
            truncated,
            // Ein abgeschnittener Baum ist unvollstaendig. Knoten ohne Rolle
            // und ohne Flaeche sind dagegen normal und werden nur gezaehlt.
            degraded: truncated,
            depth_reached,
            windows: window_count,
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

    // SAFETY: element kam aus einem gehaltenen Array oder ist die retained
    // Wurzel.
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
            // Reiner Logikknoten. Nicht ausgeben, aber absteigen — sonst
            // verliert man den Teilbaum darunter.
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

            // Jedes Element, das eine Aktion traegt, wird mitgenommen — der
            // Griff ist hier in der Hand, und ihn spaeter ueber die Node-ID
            // wiederzufinden waere ein zweiter Walk (gemessen 85 ms bei 124
            // Knoten). Ein CFRetain je Knoten kostet dagegen nichts.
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

            // Wenn ein Ziel gesucht ist: das Element zusaetzlich hier
            // festhalten. `press_dry` und `element_for` brauchen nur eines.
            if let Some(goal) = want
                && found.is_none()
                && id == goal
            {
                CFRetain(element);
                *found = Cf::new(element);
            }
        }

        let kids = children(element);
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

/// Schaltet den vollen Accessibility-Baum einer Chromium/Electron-App ein.
///
/// Electron-Apps liefern ohne dieses Attribut nur eine Schale — bei Vibe
/// gemessen: ein einziger Knoten, obwohl die App ein Fenster mit Inhalt zeigt.
/// Das Attribut ist von aussen setzbar; die App muss nichts dafuer tun.
pub fn enable_manual_accessibility(pid: Pid) -> bool {
    // SAFETY: app ist retained, das Attribut ist ein bekannter Schalter.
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

/// Die PID der vordersten Anwendung. Fuer Nachbedingungen, die nicht im
/// Baum der Ziel-App sichtbar werden — ein Dock-Klick aendert den Fokus,
/// nicht das Dock.
pub fn frontmost_pid() -> Option<Pid> {
    // SAFETY: reine Abfrage der Fensterliste.
    unsafe { frontmost_app().map(|(pid, _)| pid) }
}

/// Nur fuer Diagnose: gibt es ueberhaupt eine AX-Verbindung?
pub fn has_accessibility() -> bool {
    // SAFETY: reine Statusabfrage ueber die Fensterliste, nicht ueber
    // AXFocusedApplication (das auf diesem System nicht unterstuetzt wird).
    unsafe { frontmost_app().is_some() }
}

/// Ergebnis eines Press-Versuchs.
pub struct PressOutcome {
    pub node: Option<Node>,
    pub nodes_seen: usize,
    pub action: String,
    pub performed: bool,
    pub elapsed_ms: f64,
    /// Kontext des Baums, aus dem der Knoten stammt: offener Dialog, Undo.
    ///
    /// Wird hier mitgeliefert, weil der Baum ohnehin gelesen wurde. Ihn im
    /// Aufrufer zu raten war der Fehler, den `risk_input` jetzt unmoeglich
    /// macht.
    pub context: rustdive_core::TreeContext,
}

impl AppHandle {
    /// Sucht den Knoten und entscheidet, welche Aktion passen wuerde — ohne
    /// etwas auszufuehren. Grundlage fuer Vorschau und Gate.
    pub fn press_dry(&self, target: NodeId) -> Result<PressOutcome, SourceError> {
        let t0 = std::time::Instant::now();
        let mut timings = Timings::default();
        let mut found: Option<Cf> = None;

        // SAFETY: das Handle haelt die Verbindung; `found` uebernimmt Besitz
        // per CFRetain.
        let tree = unsafe {
            read_windows(
                self,
                false,
                &mut timings,
                Some(target),
                &mut found,
                &mut HashMap::new(),
            )
        }?;
        let node = tree.nodes.iter().find(|n| n.id == target).cloned();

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

    /// Das Element zu einer Node-ID.
    ///
    /// Wird fuer Anmeldungen am Element gebraucht: `AXObserver` meldet
    /// element-eigene Ereignisse nur dem, der sich *an diesem Element*
    /// angemeldet hat. Am Programm-Root angemeldet kommt
    /// `AXSelectedChildrenChanged` nie an, und das sieht dann aus wie
    /// "dieses Programm meldet nichts".
    pub fn element_for(&self, target: NodeId) -> Option<Cf> {
        let mut timings = Timings::default();
        let mut found: Option<Cf> = None;
        // SAFETY: wie in `press`; der Baum wird nur gelesen.
        unsafe {
            read_windows(
                self,
                false,
                &mut timings,
                Some(target),
                &mut found,
                &mut HashMap::new(),
            )
        }
        .ok()?;
        found
    }

    /// Die erste Aktion, die das Element wirklich anbietet.
    ///
    /// `AXPress` ist nicht ueberall vorhanden. Schreibtisch-Symbole bieten
    /// `AXOpen` und `AXShowMenu`, Textfelder `AXConfirm`. Wer blind `AXPress`
    /// sendet, bekommt einen Fehlercode — oder, schlimmer, ein Programm, das
    /// den Aufruf mit Erfolg quittiert und nichts tut. Danach wartet man auf
    /// eine Aenderung, die nie kommen kann, und haelt das fuer Latenz.
    pub fn usable_action(&self, element: &Cf, preference: &[&str]) -> Option<String> {
        let actions = unsafe { actions_of(element.raw()) };
        for wanted in preference {
            if actions.iter().any(|a| a == wanted) {
                return Some((*wanted).to_string());
            }
        }
        None
    }

    /// Fuehrt eine Aktion auf einem bereits aufgeloesten Element aus.
    ///
    /// Der Unterschied zu `press` ist die Messung: `press` sucht das Element
    /// erst im Baum und drueckt dann, und das Baumlesen dauert laenger als
    /// alles andere. Wer damit die Latenz der Benachrichtigung misst, misst
    /// sein eigenes Suchen mit und bekommt Zahlen, die um Faktor zwanzig zu
    /// hoch sind. Hier ist nur die Aktion zwischen den Zeitmarken.
    pub fn perform(&self, element: &Cf, action: &str) -> bool {
        // SAFETY: element ist retained, action ist eine bekannte Konstante.
        unsafe {
            match cfstring(action) {
                Some(a) => AXUIElementPerformAction(element.raw(), a.raw()) == 0,
                None => false,
            }
        }
    }

    /// Der Griff zu einem Knoten aus dem letzten Walk.
    ///
    /// Liest nur die Menueleiste: ihre Eintraege und deren Punkte.
    ///
    /// Die Leiste haengt an der App, nicht an einem Fenster. Der normale Walk
    /// beginnt bei den Fenstern und sieht sie deshalb nie — auch dann nicht,
    /// wenn `include_menus` gesetzt ist. Sie immer mitzulesen ist keine
    /// Option: sie bringt 116 (TextEdit) bis 176 (Finder) Punkte mit, die
    /// fast nie das Ziel sind. Gemessen an einem Finder-Fenster mit 2157
    /// Knoten: Capture ohne Menue 3093 ms, mit eingeschaltetem `include_menus`
    /// 3020 ms — die Leiste kam dabei gar nicht mit, das Flag allein aendert
    /// nichts.
    ///
    /// Deshalb dieser eigene, gezielte Zugriff: vier Attribute je Punkt statt
    /// acht, und nur wenn jemand danach fragt. Ein reiner Titel-Scan ueber die
    /// Leiste kostet warm 7 bis 10 ms.
    ///
    /// Untermenues (ein Punkt, der selbst ein Menue oeffnet) werden nicht
    /// mitgelesen: ihre Punkte entstehen erst beim Aufklappen. Wer "Sortieren
    /// nach Name" will, oeffnet erst "Sortieren nach" — das ist ein Schritt
    /// wie jeder andere und keine Ausnahme im Leser.
    pub fn menu_nodes(&self) -> Result<Vec<Node>, SourceError> {
        let mut out = Vec::new();
        // SAFETY: das Handle haelt die App-Verbindung; alle Zeiger stammen aus
        // ApplicationServices und werden ueber `Cf` genau einmal freigegeben.
        unsafe {
            let Some(bar) = attr(self.app.raw(), "AXMenuBar") else {
                // Dock und Hintergrunddienste haben keine Menueleiste. Das ist
                // kein Defekt und deshalb kein Fehler.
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
                            // Trenner und Unsichtbares: keine Ziele.
                            continue;
                        }
                        let enabled = attr(punkt.raw(), "AXEnabled")
                            .and_then(|c| c.as_bool())
                            .unwrap_or(true);
                        let actions = actions_of(punkt.raw());

                        // Der Pfad ist die Lage in der Leiste, nicht die
                        // Beschriftung: zwei Menues duerfen denselben Punkt
                        // heissen, und "Sichern" bleibt "Sichern", auch wenn
                        // daneben "Sichern unter …" steht.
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
                            // Ein Menuepunkt hat keine Flaeche auf dem Schirm,
                            // die man zeigen koennte, solange das Menue zu ist.
                            bounds: Rect::new(0.0, 0.0, 0.0, 0.0),
                            actions,
                            enabled,
                            focused: false,
                        });
                    }
                }
            }
            // Die Griffe kommen dazu, sie ersetzen nichts: nach einem
            // Menue-Zugriff muss der Knopf im Fenster weiter drueckbar sein.
            self.last_elements.borrow_mut().extend(elements);
        }
        Ok(out)
    }

    /// Gibt einen eigenen Griff zurueck (retained), damit der Aufrufer ihn
    /// halten kann, ohne den Baum zu halten.
    ///
    /// Geprueft wird vor der Rueckgabe. Ein Griff, der nicht mehr denselben
    /// Knoten meint, ist kein Griff, sondern eine Falle: der Aufrufer bekommt
    /// `None` und liest den Baum neu, statt auf gut Glueck daneben zu druecken.
    /// Der Eintrag fliegt dabei raus, damit die Pruefung nicht bei jedem
    /// weiteren Zugriff dieselben zwei Attribute liest.
    pub fn element(&self, target: NodeId) -> Option<Cf> {
        let mut map = self.last_elements.borrow_mut();
        let passt = {
            let h = map.get(&target.0)?;
            meint_noch(&h.el, &h.role, &h.label)
        };
        if !passt {
            map.remove(&target.0);
            return None;
        }
        map.get(&target.0).map(|h| h.el.retained())
    }

    /// Fuehrt eine Aktion aus und meldet, warum sie nicht ging.
    ///
    /// `perform` beantwortet nur "ja oder nein". Hier ist der Code wichtig:
    /// ein Element, das zwischen Aufloesung und Druck verschwunden ist,
    /// antwortet mit `kAXErrorInvalidUIElement` — und das ist ein anderer
    /// Befund als eine App, die die Aktion ablehnt.
    fn perform_checked(&self, element: &Cf, action: &str) -> Result<(), SourceError> {
        // SAFETY: element ist retained, action ist eine bekannte Konstante,
        // und der CFString lebt bis zum Ende des Aufrufs.
        let code = unsafe {
            match cfstring(action) {
                Some(a) => AXUIElementPerformAction(element.raw(), a.raw()),
                None => return Err(SourceError::Os("Aktion nicht darstellbar".into())),
            }
        };
        if code == 0 {
            Ok(())
        } else {
            Err(perform_failure(code))
        }
    }

    /// Drueckt einen Knoten, dessen Element schon vorliegt.
    ///
    /// Der Unterschied zu `press` ist die Suche: es gibt keine. Wer den Knoten
    /// gerade aufgeloest hat, hat das Element aus demselben Walk — ein zweiter
    /// waere 85 ms fuer nichts.
    ///
    /// Das Element kann zwischen Aufloesung und Druck verschwinden (Fenster
    /// zu, App beendet, Dialog bestaetigt). Dann kommt hier ein `Err` zurueck
    /// und kein `performed: false`: der Unterschied zwischen "hat nicht
    /// gewirkt" und "war nicht mehr da" ist der Unterschied zwischen einem
    /// stillen No-Op und einem Befund.
    pub fn press_resolved(
        &self,
        nodes: &[Node],
        node: &Node,
        element: &Cf,
    ) -> Result<PressOutcome, SourceError> {
        let t0 = std::time::Instant::now();

        // Der Griff kommt von aussen, aus einem Baum, der schon ein paar
        // Millisekunden alt ist. Meint er den Knoten noch nicht einmal der
        // Rolle nach, wird nicht gedrueckt: ein Fehlschlag ist eine Auskunft,
        // ein Druck auf ein fremdes Element ist ein Schaden.
        if !meint_noch(element, &node.role, &node.label) {
            return Err(perform_failure(-25202));
        }

        // Ein deaktiviertes Element ist ein stiller No-Op: `AXPress` quittiert
        // ihn mit Erfolg und tut nichts (gemessen an einem ausgegrauten
        // Menuepunkt: Code 0 in 0,1 ms, keine Wirkung). Wer das als Erfolg
        // nimmt, meldet eine Handlung, die nie stattgefunden hat.
        if !node.enabled {
            return Err(SourceError::Os(format!(
                "Element {:?} ist deaktiviert — erreichbar, aber nicht ausloesbar; nichts gedrueckt",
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

    /// Loest `AXPress` auf einem Knoten aus — ohne Maus, ohne Koordinaten.
    ///
    /// Das ist der Unterschied zwischen einem Klick und einer Absicht: eine
    /// Koordinate kann um Faktor zwei danebenliegen (Retina) oder auf einem
    /// inzwischen anderen Fenster landen. Eine Node-ID zeigt auf das Element.
    /// Nebenbei funktioniert es auch im Hintergrundfenster.
    pub fn press(&self, target: NodeId) -> Result<PressOutcome, SourceError> {
        // Der letzte Walk hat die Elemente behalten. Sie zu nehmen ist
        // derselbe Druck ohne zweiten Baumlauf — bei 124 Knoten sind das die
        // gemessenen 85 ms, fuer einen Griff, den der erste Walk schon hatte.
        //
        // Bei einem Fehlschlag wird NICHT gewalkt und nachgedrueckt: ein
        // zweiter Versuch auf einem toten Element waere ein Druck auf gut
        // Glueck. Nur wenn der Griff fehlt oder das Element keine passende
        // Aktion nennt, wird gelesen wie vorher.
        if let Some(element) = self.element(target)
            && let Some(action) = self.usable_action(&element, &["AXPress", "AXConfirm"])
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

        // SAFETY: wie oben.
        let tree = unsafe {
            read_windows(
                self,
                false,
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

        // SAFETY: element ist retained, action ist eine bekannte Konstante.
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

/// Welche Aktion ein Knoten anbietet, in der Reihenfolge, in der wir sie
/// versuchen.
///
/// `AXConfirm` ist der zweite Griff: Textfelder und manche Dialoge bieten
/// kein `AXPress` an, und wer nur danach fragt, bekommt eine Aktion, die es
/// nicht gibt.
fn pick_action(actions: &[String]) -> &'static str {
    if actions.iter().any(|a| a == "AXPress") {
        "AXPress"
    } else if actions.iter().any(|a| a == "AXConfirm") {
        "AXConfirm"
    } else {
        ""
    }
}

/// Was ein fehlgeschlagenes `AXUIElementPerformAction` bedeutet.
///
/// Die Codes stehen in `AXError.h`; die drei, die im Betrieb vorkommen,
/// bekommen einen Satz, der ohne Header lesbar ist. Alles andere behaelt
/// seine Nummer — eine erfundene Erklaerung waere schlimmer als eine Zahl.
fn perform_failure(code: i32) -> SourceError {
    let text = match code {
        // -25202: das Element existiert nicht mehr. Der haeufigste Grund ist,
        // dass es zwischen Aufloesung und Druck verschwunden ist.
        -25202 => "Element ist zwischen Aufloesung und Druck verschwunden".to_string(),
        -25206 => "das Element bietet diese Aktion nicht an".to_string(),
        -25204 => "die App hat nicht rechtzeitig geantwortet".to_string(),
        other => format!("AXUIElementPerformAction scheiterte mit {other}"),
    };
    SourceError::Os(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Der haeufigste Grund fuer einen Fehlschlag ist ein Element, das
    /// zwischen Aufloesung und Druck verschwunden ist. Der Text muss das
    /// sagen — der Nutzer liest ihn, und "scheiterte mit -25202" sagt ihm
    /// nichts.
    #[test]
    fn verschwundenes_element_hat_einen_satz_und_keine_nummer() {
        let e = perform_failure(-25202);
        let text = e.to_string();
        assert!(text.contains("verschwunden"), "{text}");
        assert!(!text.contains("-25202"), "keine Nummer im Satz: {text}");
    }

    /// Unbekannte Codes behalten ihre Nummer: die ist die einzige Auskunft,
    /// die man einem Fehlerbericht noch entnehmen kann.
    #[test]
    fn unbekannter_code_behaelt_die_nummer() {
        let e = perform_failure(-25299);
        assert!(e.to_string().contains("-25299"), "{e}");
    }

    /// Die Reihenfolge ist eine Entscheidung, kein Zufall: `AXPress` ist der
    /// Knopf, `AXConfirm` nur der Notnagel.
    #[test]
    fn press_geht_vor_confirm() {
        let beide = vec!["AXConfirm".to_string(), "AXPress".to_string()];
        assert_eq!(pick_action(&beide), "AXPress");

        let nur_confirm = vec!["AXConfirm".to_string()];
        assert_eq!(pick_action(&nur_confirm), "AXConfirm");

        let nichts = vec!["AXShowMenu".to_string()];
        assert_eq!(pick_action(&nichts), "", "sonst wird blind gedrueckt");
    }
}
