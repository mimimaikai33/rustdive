//! Accessibility-Tree lesen.
//!
//! Der AX-Baum ist der Primaerkanal von fastdive. Ein Knoten kostet das Modell
//! rund 20 Tokens, ein Bildschirmframe rund 1200 — deshalb wird hier gelesen
//! und nicht gestreamt.
//!
//! Alle Aufrufe sind C-FFI gegen ApplicationServices und CoreFoundation. Die
//! Regeln, die hier gelten: jeder zurueckgegebene `CFTypeRef` wird genau
//! einmal freigegeben, jeder Typ wird vor dem Cast geprueft, und der Walk hat
//! harte Grenzen fuer Tiefe und Knotenzahl — ein rekursiver Walk in einen
//! 50.000-Knoten-Baum mit Zyklen wuerde sonst den Prozess umbringen.

use std::collections::HashMap;

use fastdive_core::{Node, NodeId, Rect, Scale, SourceError};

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

/// Harte Grenzen. Ein AX-Baum kann zyklisch oder riesig sein; ohne Deckel
/// haengt der Prozess an einer einzigen App.
const MAX_DEPTH: usize = 24;
const MAX_NODES: usize = 3000;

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
    fn AXUIElementCreateSystemWide() -> AXUIElementRef;
    fn AXUIElementCreateApplication(pid: Pid) -> AXUIElementRef;
    fn AXUIElementCopyAttributeValue(
        element: AXUIElementRef,
        attribute: CFStringRef,
        value: *mut CFTypeRef,
    ) -> AXError;
    fn AXUIElementCopyActionNames(element: AXUIElementRef, names: *mut CFArrayRef) -> AXError;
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
    fn CFNullGetTypeID() -> CFTypeID;
    fn CFArrayCreate(
        alloc: CFTypeRef,
        values: *const CFTypeRef,
        num: CFIndex,
        callbacks: *const std::ffi::c_void,
    ) -> CFArrayRef;
    fn CFArrayGetCount(arr: CFArrayRef) -> CFIndex;
    fn CFArrayGetValueAtIndex(arr: CFArrayRef, idx: CFIndex) -> *const std::ffi::c_void;
    fn CFDictionaryGetValue(dict: CFTypeRef, key: CFTypeRef) -> *const std::ffi::c_void;
    fn CFNumberGetValue(num: CFTypeRef, kind: i32, out: *mut std::ffi::c_void) -> u8;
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

/// Ein CFTypeRef, der beim Drop freigegeben wird.
struct Cf(CFTypeRef);

impl Cf {
    fn new(p: CFTypeRef) -> Option<Self> {
        if p.is_null() { None } else { Some(Cf(p)) }
    }

    fn raw(&self) -> CFTypeRef {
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

    fn as_array(&self) -> Option<Vec<CFTypeRef>> {
        // SAFETY: Typ wird vor dem Cast geprueft; die Elemente werden nicht
        // behalten, sondern nur waehrend der Lebensdauer des Arrays gelesen.
        unsafe {
            if CFGetTypeID(self.0) != CFArrayGetTypeID() {
                return None;
            }
            let arr = self.0 as CFArrayRef;
            let n = CFArrayGetCount(arr);
            let mut out = Vec::with_capacity(n.max(0) as usize);
            for i in 0..n {
                out.push(CFArrayGetValueAtIndex(arr, i));
            }
            Some(out)
        }
    }

    /// Wie `as_array`, aber jedes Element wird retained und einzeln
    /// freigegeben. Pflicht, sobald die Elemente das Array ueberleben sollen:
    /// die Zeiger aus `CFArrayGetValueAtIndex` sind unowned, und ein Array,
    /// das den Scope verlaesst, gibt seinen Inhalt mit frei.
    fn as_array_owned(&self) -> Option<Vec<Cf>> {
        // SAFETY: CFGetTypeID vor dem Cast, jedes Element genau einmal
        // retained und ueber `Cf` genau einmal freigegeben.
        unsafe {
            if CFGetTypeID(self.0) != CFArrayGetTypeID() {
                return None;
            }
            let arr = self.0 as CFArrayRef;
            let n = CFArrayGetCount(arr);
            let mut out = Vec::with_capacity(n.max(0) as usize);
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

unsafe fn cfstring_to_rust(s: CFStringRef) -> Option<String> {
    unsafe {
        let max = CFStringGetMaximumSizeForEncoding(256, UTF8).max(256) + 1;
        let mut buf = vec![0u8; max as usize];
        let ok = CFStringGetCString(s, buf.as_mut_ptr() as *mut _, max, UTF8);
        if ok == 0 {
            return None;
        }
        let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
        String::from_utf8(buf[..end].to_vec()).ok()
    }
}

unsafe fn attr(element: AXUIElementRef, name: &str) -> Option<Cf> {
    unsafe { attr_with_code(element, name).0 }
}

/// Wie `attr`, gibt aber den AXError mit zurueck. Beim Debuggen von
/// Berechtigungsproblemen ist der Code die einzige belastbare Information.
unsafe fn attr_with_code(element: AXUIElementRef, name: &str) -> (Option<Cf>, AXError) {
    unsafe {
        let Ok(cname) = std::ffi::CString::new(name) else {
            return (None, -1);
        };
        let Some(key) = Cf::new(CFStringCreateWithCString(
            std::ptr::null(),
            cname.as_ptr(),
            UTF8,
        )) else {
            return (None, -1);
        };
        let mut value: CFTypeRef = std::ptr::null();
        let err = AXUIElementCopyAttributeValue(element, key.raw(), &mut value);
        if err != 0 {
            return (None, err);
        }
        (Cf::new(value), err)
    }
}

/// Liest mehrere Attribute in EINEM IPC-Rundlauf.
///
/// Der Unterschied ist nicht kosmetisch: jeder einzelne
/// `AXUIElementCopyAttributeValue` ist ein Mach-Roundtrip zur anderen App.
/// Bei sechs Attributen und 400 Knoten sind das 2400 Roundtrips — auf einer
/// Antwort pro Knoten sind es 400. Auf einem Notes-Fenster waren das gemessen
/// 400 ms gegen 70 ms.
fn blank(n: usize) -> Vec<Option<Cf>> {
    (0..n).map(|_| None).collect()
}

unsafe fn attr_bulk(element: AXUIElementRef, names: &[&str]) -> Vec<Option<Cf>> {
    unsafe {
        let mut keys: Vec<CFTypeRef> = Vec::with_capacity(names.len());
        let mut owned: Vec<Cf> = Vec::with_capacity(names.len());

        for name in names {
            let Ok(cname) = std::ffi::CString::new(*name) else {
                continue;
            };
            let s = CFStringCreateWithCString(std::ptr::null(), cname.as_ptr(), UTF8);
            if let Some(c) = Cf::new(s) {
                keys.push(c.raw());
                owned.push(c);
            }
        }

        let arr = CFArrayCreate(std::ptr::null(), keys.as_ptr(), keys.len() as CFIndex, std::ptr::null());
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

        // kCFNull bedeutet "Attribut nicht unterstuetzt" und ist kein Wert.
        // Der Besitz wird aus `items` uebernommen: ein zweites `Cf` auf
        // dasselbe Objekt ohne `CFRetain` waere ein Doppel-Release.
        let mut out = blank(names.len());
        for (i, item) in items.into_iter().enumerate() {
            if i >= names.len() {
                break;
            }
            if item.type_id() != CFNullGetTypeID() {
                out[i] = Some(item);
            }
        }
        out
    }
}

/// Kinder eines Elements, jeweils retained. Der Aufrufer haelt sie und
/// gibt sie beim Drop frei — ohne das zeigt der Baum auf freigegebenen
/// Speicher.
unsafe fn children(element: AXUIElementRef) -> Vec<Cf> {
    unsafe {
        match attr(element, "AXChildren").and_then(|v| v.as_array_owned()) {
            Some(list) => list,
            None => Vec::new(),
        }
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
        let Some(items) = arr.as_array() else {
            return Vec::new();
        };
        items
            .into_iter()
            .filter_map(|p| cfstring_to_rust(p as CFStringRef))
            .collect()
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

const KCG_WINDOW_LAYER: &str = "kCGWindowLayer";
const KCG_WINDOW_OWNER_PID: &str = "kCGWindowOwnerPID";
const KCG_WINDOW_OWNER_NAME: &str = "kCGWindowOwnerName";
const CG_WINDOW_LIST_ON_SCREEN_ONLY: u32 = 1;
const CG_WINDOW_LIST_EXCLUDE_DESKTOP: u32 = 1 << 4;
const CF_NUMBER_SINT32: i32 = 3;

/// Die vorderste Anwendung, ermittelt ueber die Fensterliste.
///
/// Der direkte Weg (`AXFocusedApplication` auf dem Systemwide-Element) meldet
/// auf diesem System kAXErrorAttributeUnsupported. Die Fensterliste ist
/// ohnehin der bessere Anker: sie ist von vorne nach hinten sortiert, und das
/// erste normale Fenster (Layer 0) gehoert der App, die der Nutzer sieht.
unsafe fn frontmost_app() -> Option<(Pid, String)> {
    unsafe {
        let list = Cf::new(CGWindowListCopyWindowInfo(
            CG_WINDOW_LIST_ON_SCREEN_ONLY | CG_WINDOW_LIST_EXCLUDE_DESKTOP,
            0,
        ))?;

        let windows = list.as_array()?;
        for w in windows {
            let (Some(layer), Some(pid)) = (dict_i32(w, KCG_WINDOW_LAYER), dict_i32(w, KCG_WINDOW_OWNER_PID))
            else {
                continue;
            };
            if layer != 0 || pid <= 0 || pid == std::process::id() as Pid {
                continue;
            }
            let name = dict_string(w, KCG_WINDOW_OWNER_NAME).unwrap_or_default();
            return Some((pid, name));
        }
        None
    }
}

unsafe fn dict_value(dict: CFTypeRef, key: &str) -> Option<CFTypeRef> {
    unsafe {
        if CFGetTypeID(dict) != CFDictionaryGetTypeID() {
            return None;
        }
        let ckey = std::ffi::CString::new(key).ok()?;
        let key_ref = CFStringCreateWithCString(std::ptr::null(), ckey.as_ptr(), UTF8);
        if key_ref.is_null() {
            return None;
        }
        let key_owned = Cf::new(key_ref)?;
        let v = CFDictionaryGetValue(dict, key_owned.raw());
        if v.is_null() { None } else { Some(v) }
    }
}

unsafe fn dict_i32(dict: CFTypeRef, key: &str) -> Option<i32> {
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

unsafe fn dict_string(dict: CFTypeRef, key: &str) -> Option<String> {
    unsafe {
        let v = dict_value(dict, key)?;
        if CFGetTypeID(v) != CFStringGetTypeID() {
            return None;
        }
        cfstring_to_rust(v as CFStringRef)
    }
}

/// Ergebnis eines Walks.
pub struct AxTree {
    pub app_id: String,
    pub pid: Pid,
    pub nodes: Vec<Node>,
    /// Wurde der Walk durch eine Grenze abgeschnitten?
    pub truncated: bool,
    pub depth_reached: usize,
}

/// Liest den Baum der vordersten Anwendung.
///
/// `scale` wandelt die Punkte der AX-API in physische Pixel. Das ist die
/// 2x-Falle: AX liefert Punkte, injiziert wird in Pixeln.
pub fn capture_tree(scale: Scale) -> Result<AxTree, SourceError> {
    // SAFETY: reine Abfrage der Fensterliste.
    let (pid, _) = unsafe { frontmost_app() }
        .ok_or_else(|| SourceError::Os("kein Fenster in der Vordergrundliste lesbar".into()))?;
    capture_tree_for_pid(pid, scale)
}

/// Liest den Baum einer bestimmten Anwendung.
///
/// Fuer Tests der einzige brauchbare Weg: ein Test, der die App in den
/// Vordergrund holt, veraendert den Zustand, den er messen will.
pub fn capture_tree_for_pid(pid: Pid, scale: Scale) -> Result<AxTree, SourceError> {
    // SAFETY: alle Zeiger stammen aus ApplicationServices und werden ueber
    // `Cf` genau einmal freigegeben oder sind unowned (Array-Elemente).
    unsafe {
        let app_name = app_path(pid);

        let app = Cf::new(AXUIElementCreateApplication(pid))
            .ok_or_else(|| SourceError::Os("App-Element nicht erzeugbar".into()))?;
        let app_el = app.raw();

        let app_id = app_path(pid);

        // Bevorzugt Fenster, sonst die App selbst: die App-Ebene hat oft
        // Menuleisten und Overlays, die fuer Aktionen nur Rauschen sind.
        // Fenster retained halten; sonst zeigen die Wurzeln ins Leere.
        let windows = attr(app_el, "AXWindows").and_then(|v| v.as_array_owned());
        let roots: Vec<Cf> = match windows {
            Some(w) if !w.is_empty() => w,
            _ => {
                let mut v = Vec::new();
                CFRetain(app_el);
                if let Some(c) = Cf::new(app_el) {
                    v.push(c);
                }
                v
            }
        };

        let mut nodes = Vec::new();
        let mut seen: HashMap<(String, String), u32> = HashMap::new();
        let mut truncated = false;
        let mut depth_reached = 0usize;

        for root in &roots {
            walk(
                root.raw(),
                1,
                &app_id,
                scale,
                &mut nodes,
                &mut seen,
                &mut truncated,
                &mut depth_reached,
            );
            if nodes.len() >= MAX_NODES {
                truncated = true;
                break;
            }
        }

        if nodes.is_empty() {
            let (_, code) = attr_with_code(app_el, "AXWindows");
            return Err(SourceError::Os(format!(
                "{app_name} ({pid}) liefert keinen Baum (AXWindows: AXError {code})",
            )));
        }

        Ok(AxTree {
            app_id,
            pid,
            nodes,
            truncated,
            depth_reached,
        })
    }
}

/// Menueleisten dominieren den Baum (Notes: 368 von 413 Knoten) und sind
/// praktisch nie das Ziel einer Aktion. Ohne diesen Ausschluss zahlt jeder
/// Snapshot fast ausschliesslich fuer Menuepunkte.
fn is_menu_noise(role: &str) -> bool {
    matches!(role, "AXMenuBar")
}

/// Rollen, bei denen ein Blick auf die Aktionen lohnt. Ein AXStaticText hat
/// nie welche, und die Abfrage kostet einen eigenen Roundtrip.
fn may_have_actions(role: &str) -> bool {
    !matches!(
        role,
        "AXStaticText" | "AXImage" | "AXGroup" | "AXUnknown" | "AXSeparator" | ""
    )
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
        if ok == 0 { None } else { Some((s.width, s.height)) }
    }
}

const ATTRS: [&str; 6] = [
    "AXRole",
    "AXTitle",
    "AXDescription",
    "AXValue",
    "AXPosition",
    "AXSize",
];

#[allow(clippy::too_many_arguments)]
unsafe fn walk(
    element: AXUIElementRef,
    depth: usize,
    app_id: &str,
    scale: Scale,
    out: &mut Vec<Node>,
    seen: &mut HashMap<(String, String), u32>,
    truncated: &mut bool,
    depth_reached: &mut usize,
) {
    if depth > MAX_DEPTH || out.len() >= MAX_NODES {
        *truncated = true;
        return;
    }
    *depth_reached = (*depth_reached).max(depth);

    // SAFETY: element stammt aus einem gehaltenen Array oder ist die Wurzel.
    unsafe {
        let vals = attr_bulk(element, &ATTRS);
        let role = vals[0]
            .as_ref()
            .and_then(|c| c.as_string())
            .unwrap_or_default();

        if is_menu_noise(&role) {
            return;
        }

        let title = vals[1].as_ref().and_then(|c| c.as_string());
        let desc = vals[2].as_ref().and_then(|c| c.as_string());
        let value = vals[3].as_ref().and_then(|c| c.as_string());

        let label = title
            .filter(|s| !s.is_empty())
            .or_else(|| desc.filter(|s| !s.is_empty()))
            .unwrap_or_default();

        let bounds = match (
            vals[4].as_ref().and_then(|c| axvalue_point(c)),
            vals[5].as_ref().and_then(|c| axvalue_size(c)),
        ) {
            (Some((x, y)), Some((w, h))) => Some(Rect::new(x, y, w, h).from_logical(scale)),
            _ => None,
        };

        // Knoten ohne Rolle, ohne Flaeche und ohne Aktionen tragen nichts bei.
        let has_frame = bounds.is_some();
        if !role.is_empty() || has_frame {
            let actions = if may_have_actions(&role) {
                actions_of(element)
            } else {
                Vec::new()
            };

            let key = (role.clone(), label.clone());
            let counter = seen.entry(key).or_insert(0);
            let path = *counter;
            *counter += 1;

            out.push(Node {
                id: NodeId::derive(app_id, &role, &label, path),
                role,
                label,
                value: value.unwrap_or_default(),
                bounds: bounds.unwrap_or_else(|| Rect::new(0.0, 0.0, 0.0, 0.0)),
                actions,
            });
        }

        let kids = children(element);
        for kid in &kids {
            if out.len() >= MAX_NODES {
                *truncated = true;
                return;
            }
            walk(
                kid.raw(),
                depth + 1,
                app_id,
                scale,
                out,
                seen,
                truncated,
                depth_reached,
            );
        }
    }
}

/// Nur fuer Diagnose: gibt es ueberhaupt eine AX-Verbindung?
pub fn has_accessibility() -> bool {
    // SAFETY: reine Statusabfrage.
    unsafe {
        let Some(systemwide) = Cf::new(AXUIElementCreateSystemWide()) else {
            return false;
        };
        attr(systemwide.raw(), "AXFocusedApplication").is_some()
    }
}
