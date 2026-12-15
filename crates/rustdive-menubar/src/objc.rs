//! AppKit ueber die Objective-C-Laufzeit, ohne Fremd-Crate.
//!
//! Das Projekt hat kein Fremd-Crate, und ein Binding-Crate waere der teuerste
//! Einkauf fuer vier Objekte. Die Laufzeit ist eine C-Bibliothek: Klassen und
//! Selektoren sind Zeiger, jeder Aufruf geht durch `objc_msgSend`. Es gibt
//! genau diesen einen Einstiegspunkt und damit ein Problem, das `ax.rs` nicht
//! hat: **die Signatur muss an der Aufrufstelle stehen.** Auf arm64 liegen
//! Gleitkommazahlen in anderen Registern als Ganzzahlen; ein falsch
//! deklarierter `objc_msgSend` scheitert nicht, er liefert Unsinn.
//!
//! Drei Dinge, die hier bewusst so stehen:
//!
//! **Feste Breite.** Ein Text im Statusitem aendert bei jedem Poll die Breite,
//! und alles rechts davon springt. Deshalb `squareLength` und ein Bild.
//!
//! **Eine zur Laufzeit erzeugte Klasse.** Ein Menuepunkt mit Wirkung braucht ein
//! Ziel, und ein Ziel braucht eine Methode — die kann nur eine Klasse haben.
//! Zwei Methoden reichen: eine oeffnet eine URL, eine setzt ein Flag.
//!
//! **Alles ist `enabled`.** Was nicht waehlbar ist, zeichnet macOS grau, und
//! grau heisst im System "geht nicht". Ein Menue voller Zustandszeilen saehe
//! dann kaputt aus, obwohl es genau das sagt, was es sagen soll.

use std::ffi::{CString, c_char, c_void};
use std::sync::atomic::{AtomicBool, AtomicPtr, Ordering};

use crate::status::{Form, Zeile};

/// Ein Objekt der Objective-C-Laufzeit.
pub type Id = *const c_void;
/// Ein Selektor.
pub type Sel = *const c_void;

/// kCFStringEncodingUTF8, wie in `ax.rs`. NSString und CFString sind
/// toll-free bridged, deshalb reicht CoreFoundation fuer beide.
const UTF8: u32 = 0x0800_0100;

/// NSApplicationActivationPolicyAccessory: kein Dock-Symbol, kein Fenster,
/// aber ein Menueleisten-Eintrag.
const ACCESSORY: i64 = 1;

/// NSStatusItem.squareLength. Feste Breite, damit rechts nichts springt.
const QUADRAT: f64 = -2.0;

/// Wurde "Anhalten" gedrueckt? Wird im Menuehandler gesetzt und im Takt
/// abgeholt. Ein Atomar statt einer Sperre: der Handler laeuft im Hauptfaden,
/// aber ein Flag ist billiger zu lesen als zu sperren.
static STOP: AtomicBool = AtomicBool::new(false);

/// Wurde der Nutzer wegen der Bildschirmaufnahme in die Einstellungen
/// geschickt? Erst danach ist "Neustart" eine begruendete Vermutung.
static GEBETEN: AtomicBool = AtomicBool::new(false);

/// Die URL des Bildschirmaufnahme-Punkts. Zeigergleichheit statt
/// Zeichenkettenvergleich: die Nummer wird beim Bauen gesetzt und im Handler
/// nur verglichen.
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
    /// Der Modus, in dem ein Menueleisten-Programm auf Ereignisse wartet.
    static NSDefaultRunLoopMode: Id;
}

/// Ein Aufruf von `objc_msgSend` mit fester Signatur.
///
/// # Safety
/// Der Aufrufer muss einen Zeiger auf ein lebendes Objekt uebergeben, dessen
/// Klasse den Selektor kennt, und die Argumente muessen zu den Typen passen.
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
msg!(s_void, () -> ());
msg!(s_id_id, (a: Id) -> Id);
msg!(s_id_id_id, (a: Id, b: Id) -> Id);
msg!(s_void_id, (a: Id) -> ());
msg!(s_void_bool, (a: bool) -> ());
msg!(s_id_f64, (a: f64) -> Id);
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

/// Eine Zeichenkette, die sich beim Verlassen des Blocks selbst freigibt.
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

/// Der Handler fuer die Freigabe-Zeilen.
///
/// # Safety
/// Wird von AppKit mit (self, _cmd, sender) aufgerufen.
unsafe extern "C" fn oeffne(_selbst: Id, _cmd: Sel, sender: Id) {
    // SAFETY: sender ist der Menuepunkt, den AppKit uebergibt.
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

/// Der Handler fuer "Anhalten". Setzt nur ein Flag; die Arbeit macht der Takt,
/// weil ein Menuehandler nichts blockieren darf.
unsafe extern "C" fn stoppe(_selbst: Id, _cmd: Sel, _sender: Id) {
    STOP.store(true, Ordering::Release);
}

/// Die Zielklasse. Wird einmal erzeugt und fuer den Rest des Prozesses
/// behalten: ein zweites `objc_registerClassPair` mit demselben Namen ist ein
/// Fehler, deshalb die Abfrage davor.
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
        // "v@:@" — void, self, _cmd, ein id-Argument. Ohne diesen String
        // weiss die Laufzeit nicht, wie sie den Aufruf weitergeben soll.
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
        objc_registerClassPair(k);
        k
    }
}

/// Wurde "Anhalten" gedrueckt? Holt das Flag ab und loescht es.
pub fn nimm_stop() -> bool {
    STOP.swap(false, Ordering::AcqRel)
}

/// Wurde der Nutzer wegen der Bildschirmaufnahme weggeschickt?
pub fn nimm_gebeten() -> bool {
    GEBETEN.swap(false, Ordering::AcqRel)
}

/// Die Menueleiste.
pub struct Menubar {
    app: Id,
    knopf: Id,
    menue: Id,
    ziel: Id,
    /// Zuletzt gesetztes Bild oder, im Ersatzfall, dessen Text.
    form: Option<Form>,
    /// Die zuletzt gebauten Zeilen, als Vergleichswert.
    zeilen: Vec<String>,
}

impl Menubar {
    /// Baut das Symbol. Muss auf dem Hauptfaden laufen.
    ///
    /// # Safety
    /// Nur aus `main` heraus aufrufen, bevor Ereignisse verarbeitet werden.
    pub unsafe fn neu() -> Menubar {
        let app = unsafe { s_id(klasse("NSApplication"), "sharedApplication") };
        unsafe { s_bool_i64(app, "setActivationPolicy:", ACCESSORY) };
        unsafe { s_void(app, "finishLaunching") };

        let leiste = unsafe { s_id(klasse("NSStatusBar"), "systemStatusBar") };
        let eintrag = unsafe { s_id_f64(leiste, "statusItemWithLength:", QUADRAT) };
        // +statusItemWithLength: liefert ein autoreleased Objekt. Der Eintrag
        // lebt so lange wie der Prozess, also wird er hier festgehalten.
        let eintrag = unsafe { s_id(eintrag, "retain") };
        let knopf = unsafe { s_id(eintrag, "button") };

        let titel = text("RustDive");
        let menue = unsafe { s_id_id(s_id(klasse("NSMenu"), "alloc"), "initWithTitle:", titel.0) };
        // Ohne das entscheidet AppKit selbst, ob ein Punkt waehlbar ist, und
        // schaltet alles ohne Ziel auf grau. Genau das soll hier nicht passieren.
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
        }
    }

    /// Setzt das Symbol fuer einen Zustand.
    ///
    /// Ein Bild, kein Text: die Breite bleibt. Kennt das System den Namen
    /// nicht, bleibt der Titel — beschnitten und schlechter lesbar, aber nicht
    /// leer.
    ///
    /// # Safety
    /// Nur auf dem Hauptfaden.
    pub unsafe fn form(&mut self, form: Form) {
        if self.form == Some(form) {
            return;
        }
        let name = text(form.symbol());
        // Die Beschreibung geht an das Bild, nicht ans Nichts. Sie ist der
        // Text, den VoiceOver fuer das Symbol liest, bevor es die Schaltflaeche
        // beschreibt — ohne sie steht dort nur der Name des Symbols.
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
            // Template: das System faerbt das Symbol, damit es im hellen und im
            // dunklen Modus und im hervorgehobenen Zustand stimmt. Eine eigene
            // Farbe waere der naechste Fehler.
            unsafe { s_void_bool(bild, "setTemplate:", true) };
            unsafe { s_void_id(self.knopf, "setImage:", bild) };
            unsafe { s_void_id(self.knopf, "setTitle:", leer.0) };
        } else {
            // Ersatzfall. `squareLength` beschneidet den Text; das ist eine
            // Verschlechterung, keine Loesung — aber ein leeres Quadrat waere
            // die Behauptung, es gaebe keinen Zustand.
            unsafe { s_void_id(self.knopf, "setImage:", std::ptr::null()) };
            let t = text(form.ersatz());
            unsafe { s_void_id(self.knopf, "setTitle:", t.0) };
        }

        // Tooltip und Beschriftung, beide aus demselben Satz. Zwei Texte
        // koennten auseinanderlaufen; einer kann es nicht.
        unsafe { s_void_id(self.knopf, "setToolTip:", beschreibung.0) };
        unsafe { s_void_id(self.knopf, "setAccessibilityLabel:", beschreibung.0) };

        self.form = Some(form);
    }

    /// Baut das Menue neu, wenn sich der Inhalt geaendert hat.
    ///
    /// # Safety
    /// Nur auf dem Hauptfaden und nicht waehrend das Menue offen ist. Letzteres
    /// haelt von selbst, weil ein offenes Menue in der Ereignisschleife haengt.
    pub unsafe fn zeilen(&mut self, zeilen: &[Zeile]) {
        let schluessel: Vec<String> = zeilen
            .iter()
            .map(|z| match z {
                Zeile::Text(t) => format!("t{t}"),
                Zeile::Freigabe { name, .. } => format!("f{name}"),
                Zeile::Stop(t) => format!("s{t}"),
                Zeile::Beenden => "b".to_string(),
                Zeile::Trenner => "-".to_string(),
            })
            .collect();
        if schluessel == self.zeilen {
            return;
        }

        unsafe { s_void(self.menue, "removeAllItems") };
        BILDSCHIRM_URL.store(std::ptr::null_mut(), Ordering::Relaxed);

        // Die leere Tastenkuerzel-Zeichenkette, einmal fuer den ganzen Aufbau.
        // Sie darf nicht `nil` sein: `NSMenuItem` prueft das und wirft eine
        // Ausnahme, und eine Ausnahme aus Objective-C durch einen Rust-Rahmen
        // beendet den Prozess mit "Rust cannot catch foreign exceptions" --
        // ohne Absturzbericht und ohne Zeile, an der man es sieht.
        let leer = text("");

        for z in zeilen {
            let (eintrag, unser) = match z {
                // +separatorItem ist autoreleased: der Pool gibt ihn frei,
                // das Menue haelt ihn. Hier darf nicht freigegeben werden.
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
                                // Kein Ziel und keine Aktion: das ist ein Wert,
                                // kein Knopf. `enabled` bleibt trotzdem an,
                                // damit er nicht grau wird — grau hiesse, dass
                                // etwas nicht geht, und das waere hier falsch.
                                std::ptr::null(),
                                leer.0,
                            )
                        },
                        true,
                    )
                }
                Zeile::Freigabe { name, url } => {
                    let titel = text(&format!("{name} erteilen …"));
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
                // Der letzte Punkt. Explizites Ziel statt Responder-Kette: die
                // Kette endet hier ohnehin bei NSApp, aber sie zu befragen
                // kostet einen Validierungslauf fuer jeden Punkt.
                Zeile::Beenden => {
                    let titel = text("Beenden");
                    let eintrag = unsafe {
                        s_id_id_sel_id(
                            s_id(klasse("NSMenuItem"), "alloc"),
                            "initWithTitle:action:keyEquivalent:",
                            titel.0,
                            sel("terminate:"),
                            leer.0,
                        )
                    };
                    if !eintrag.is_null() {
                        unsafe { s_void_id(eintrag, "setTarget:", self.app) };
                    }
                    (eintrag, true)
                }
            };

            if !eintrag.is_null() {
                // Zustandszeilen ausdruecklich einschalten. Ohne
                // `setAutoenablesItems:NO` wuerde AppKit sie grau zeichnen.
                unsafe { s_void_bool(eintrag, "setEnabled:", true) };
                unsafe { s_void_id(self.menue, "addItem:", eintrag) };
                if unser {
                    unsafe { CFRelease(eintrag) };
                }
            }
        }

        self.zeilen = schluessel;
    }

    /// Wartet bis zu `sekunden` auf ein Ereignis und verarbeitet es.
    ///
    /// Ein handgefuehrter Umlauf statt `[app run]`: so gibt es kein Timerobjekt
    /// und keine Block-ABI. Waehrend ein Menue offen ist, blockiert der Aufruf
    /// in der Menueverfolgung — richtig so, denn ein Menue, das sich unter dem
    /// Zeiger neu aufbaut, ist unbenutzbar.
    ///
    /// # Safety
    /// Nur auf dem Hauptfaden.
    pub unsafe fn takt(&self, sekunden: f64) {
        let pool = unsafe { objc_autoreleasePoolPush() };
        let bis = unsafe { s_id_f64(klasse("NSDate"), "dateWithTimeIntervalSinceNow:", sekunden) };
        // NSEventMaskAny ist NSUIntegerMax.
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
            unsafe { s_void_id(self.app, "sendEvent:", ereignis) };
        }
        unsafe { s_void(self.app, "updateWindows") };
        unsafe { objc_autoreleasePoolPop(pool) };
    }
}
