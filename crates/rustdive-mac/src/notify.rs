//! Benachrichtigungen aus einem anderen Programm.
//!
//! Bis hierher galt fuer jede Nachbedingung dasselbe Muster: handeln, dann
//! warten. `sleep(180)` steht an den Stellen, an denen die Oberflaeche
//! nachziehen muss, und diese 180 ms sind Zeit, die niemand braucht — sie
//! stehen da, weil es keinen Weg gab, zu *wissen*, wann es so weit ist. Eine
//! Wartezeit ist immer die Obergrenze des Moeglichen, nie die Wirklichkeit.
//!
//! `AXObserver` schliesst diese Luecke. Das System meldet, sobald sich etwas
//! aendert, und dann ist es schon passiert. Kein Raten, kein Warten auf
//! Vorrat, und keine Nachbedingung, die zufaellig stimmt, weil 180 ms
//! ausreichten.
//!
//! Der Beobachter laeuft in einem eigenen Run-Loop. Die Frist ist exakt:
//! `CFRunLoopRunInMode` blockiert bis zum Ereignis oder bis die Frist um ist
//! und kehrt beim ersten Ereignis zurueck. Es wird nicht abgefragt — ein
//! Abfrageintervall waere wieder eine Wartezeit, nur kleinere.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use crate::ax::{cfstring, cfstring_to_rust, AXUIElementCreateApplication};

type AXObserverRef = *mut std::ffi::c_void;
// `*const`, nicht `*mut`: AXUIElementRef ist ein CFTypeRef, und der ist
// const. Hier stand `*mut`, waehrend ax.rs dieselbe Funktion mit `*const`
// deklariert — zwei Signaturen fuer ein Symbol. Auf der ABI-Ebene gleich,
// aber der Compiler warnt zu Recht, und wer eine davon aendert, aendert
// spaeter nur eine. Die Deklaration kommt jetzt aus ax.rs.
type AXUIElementRef = *const std::ffi::c_void;
type CFStringRef = *const std::ffi::c_void;
type CFRunLoopRef = *mut std::ffi::c_void;
type CFRunLoopSourceRef = *mut std::ffi::c_void;
type Void = std::ffi::c_void;

type ObserverCallback = extern "C" fn(AXObserverRef, AXUIElementRef, CFStringRef, *mut Void);

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn AXObserverCreate(pid: i32, callback: ObserverCallback, out: *mut AXObserverRef) -> i32;
    fn AXObserverAddNotification(
        observer: AXObserverRef,
        element: AXUIElementRef,
        notification: CFStringRef,
        refcon: *mut Void,
    ) -> i32;
    fn AXObserverGetRunLoopSource(observer: AXObserverRef) -> CFRunLoopSourceRef;
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFRunLoopGetCurrent() -> CFRunLoopRef;
    fn CFRunLoopAddSource(rl: CFRunLoopRef, source: CFRunLoopSourceRef, mode: CFStringRef);
    fn CFRunLoopRunInMode(mode: CFStringRef, seconds: f64, return_after_source: u8) -> i32;
    fn CFRelease(cf: *const Void);
    static kCFRunLoopDefaultMode: CFStringRef;
}

/// Was passiert ist, und wann.
#[derive(Clone, Debug)]
pub struct Event {
    pub name: String,
    pub at: Instant,
}

/// Der Puffer zwischen Callback und Messendem.
///
/// Ein `static` und kein Zeiger durch `refcon`, weil der Callback aus C kommt
/// und keine Panik ueberspringen darf: `Mutex::lock` gibt ein `Result`
/// zurueck, das hier geprueft wird. Der Run-Loop laeuft auf demselben Thread
/// wie der Wartende, deshalb gibt es keinen Wettlauf — aber ein `static` ist
/// trotzdem die ehrlichere Form, weil der C-Callback keinen Besitz kennt.
static EVENTS: Mutex<Vec<Event>> = Mutex::new(Vec::new());

extern "C" fn record(_obs: AXObserverRef, _el: AXUIElementRef, name: CFStringRef, _ctx: *mut Void) {
    // SAFETY: `name` ist ein gueltiger CFStringRef, den das System fuer die
    // Dauer des Callbacks haelt. Er wird hier nur gelesen.
    let label = unsafe { cfstring_to_rust(name) }.unwrap_or_default();
    let at = Instant::now();
    if let Ok(mut v) = EVENTS.lock() {
        v.push(Event { name: label, at });
    }
}

/// Ein Beobachter an einem Programm.
pub struct Observer {
    observer: AXObserverRef,
    pid: i32,
}

// SAFETY: der Beobachter ist ein CF-Objekt mit interner Sperre; er wird nur
// von dem Thread benutzt, der ihn angelegt hat, und `record` schreibt in einen
// gesperrten Puffer.
unsafe impl Send for Observer {}

impl Observer {
    /// Meldet sich bei einem Programm an.
    ///
    /// Nicht jede Benachrichtigung gibt es an jedem Element — ein Programm
    /// ohne Textfeld kennt `AXValueChanged` nicht. Was nicht angenommen wird,
    /// wird uebergangen; der Rest bleibt nutzbar. Gibt `None` zurueck, wenn
    /// das Programm gar nicht antwortet.
    pub fn attach(pid: i32, notifications: &[&str]) -> Option<Self> {
        Self::create(pid, &[], notifications)
    }

    /// Meldet sich zusaetzlich an einem bestimmten Element an.
    ///
    /// Beides ist noetig, nicht entweder-oder: element-eigene Ereignisse
    /// (`AXSelectedChildrenChanged`, `AXValueChanged`) kommen nur dem, der am
    /// Element horcht, und Fenster-Ereignisse (`AXWindowCreated`) kommen am
    /// Programm-Root. Wer nur eine der beiden Adressen anmeldet, verliert die
    /// Haelfte und haelt das fuer Stille.
    pub fn attach_at(pid: i32, element: &crate::ax::Cf, notifications: &[&str]) -> Option<Self> {
        Self::create(pid, &[element.raw()], notifications)
    }

    /// Meldet sich an mehreren Elementen zugleich an.
    ///
    /// Fuer die Messung noetig, nicht fuer den Betrieb: derselbe Druck auf
    /// dasselbe Element aendert beim zweiten Mal nichts mehr, und dann meldet
    /// das System auch nichts. Wer nur einen Knoten drueckt, misst einmal und
    /// danach Stille — und haelt die Stille fuer Latenz.
    pub fn attach_at_many(
        pid: i32,
        elements: &[&crate::ax::Cf],
        notifications: &[&str],
    ) -> Option<Self> {
        let refs: Vec<*const Void> = elements.iter().map(|e| e.raw()).collect();
        Self::create(pid, &refs, notifications)
    }

    fn create(pid: i32, extra: &[*const Void], notifications: &[&str]) -> Option<Self> {
        let mut observer: AXObserverRef = std::ptr::null_mut();
        // SAFETY: `record` hat die von AXObserverCreate erwartete Signatur und
        // lebt laenger als der Beobachter (es ist eine Funktion, kein Wert).
        let rc = unsafe { AXObserverCreate(pid, record, &mut observer as *mut _) };
        if rc != 0 || observer.is_null() {
            return None;
        }

        let element = unsafe { AXUIElementCreateApplication(pid) };
        if element.is_null() {
            unsafe { CFRelease(observer) };
            return None;
        }

        let mut targets: Vec<AXUIElementRef> = vec![element];
        for e in extra {
            targets.push(*e as AXUIElementRef);
        }

        for target in &targets {
            for name in notifications {
                if let Some(cf) = unsafe { cfstring(name) } {
                    unsafe {
                        AXObserverAddNotification(
                            observer,
                            *target,
                            cf.raw() as CFStringRef,
                            std::ptr::null_mut(),
                        );
                    }
                }
            }
        }
        unsafe { CFRelease(element) };

        let source = unsafe { AXObserverGetRunLoopSource(observer) };
        if source.is_null() {
            unsafe { CFRelease(observer) };
            return None;
        }
        // SAFETY: der Run-Loop des aktuellen Threads lebt bis zum Ende des
        // Threads, also laenger als dieser Beobachter.
        unsafe {
            CFRunLoopAddSource(CFRunLoopGetCurrent(), source, kCFRunLoopDefaultMode);
        }

        Some(Observer { observer, pid })
    }

    pub fn pid(&self) -> i32 {
        self.pid
    }

    /// Vergisst alles, was bisher angekommen ist.
    ///
    /// Muss *vor* der Handlung stehen und nicht danach. Wer erst nach der
    /// Handlung leert, wirft genau die Meldung weg, auf die er wartet, und
    /// bekommt beim naechsten Pumpen eine alte aus der Warteschlange — mit
    /// einem Zeitstempel, der dann zur neuen Handlung zu passen scheint.
    pub fn clear(&self) {
        if let Ok(mut v) = EVENTS.lock() {
            v.clear();
        }
    }

    /// Wartet bis zur ersten Benachrichtigung oder bis die Frist um ist.
    ///
    /// Die Frist ist exakt und nicht abgefragt: `CFRunLoopRunInMode` kehrt
    /// zurueck, sobald eine Quelle bedient wurde. `None` heisst, dass in der
    /// ganzen Frist nichts gemeldet wurde — was selbst eine Messung ist.
    ///
    /// Der Zeitstempel des Ereignisses ist der Augenblick, in dem der
    /// Run-Loop es abholt — nicht der, in dem das System es abgeschickt hat.
    /// Das ist keine Ungenauigkeit, sondern die Groesse, die zaehlt: frueher
    /// kann niemand davon wissen. Wer die beiden verwechselt, misst eine
    /// Latenz, die es nicht gibt.
    pub fn wait(&self, budget: Duration) -> Option<Event> {
        // SAFETY: der Modus ist eine vom Framework exportierte Kennung und
        // gilt fuer die Dauer des Aufrufs.
        unsafe {
            CFRunLoopRunInMode(kCFRunLoopDefaultMode, budget.as_secs_f64(), 1);
        }
        EVENTS.lock().ok().and_then(|mut v| {
            if v.is_empty() {
                None
            } else {
                Some(v.remove(0))
            }
        })
    }
}

impl Drop for Observer {
    fn drop(&mut self) {
        // SAFETY: der Beobachter wurde in `attach` erzeugt und ist bis hier
        // gehalten; er wird genau einmal freigegeben.
        unsafe { CFRelease(self.observer) };
    }
}

/// Die Benachrichtigungen, die fuer eine Nachbedingung in Frage kommen.
///
/// Bewusst breit: welche davon ein Programm tatsaechlich sendet, weiss man
/// erst, wenn man zugehoert hat. Eine zu enge Liste misst null Ereignisse und
/// sieht dabei aus wie "das System meldet nichts".
pub const ALL: &[&str] = &[
    "AXFocusedUIElementChanged",
    "AXFocusedWindowChanged",
    "AXWindowCreated",
    "AXWindowMoved",
    "AXWindowResized",
    "AXSelectedChildrenChanged",
    "AXValueChanged",
    "AXLayoutChanged",
    "AXTitleChanged",
    "AXUIElementDestroyed",
    "AXMenuOpened",
    "AXMenuClosed",
];
