//! Tastatur: Text und einzelne Tasten.
//!
//! Bis hierher konnte rustdive klicken und sonst nichts. Ohne Tippen gibt es
//! kein "speichere unter", kein Umbenennen, kein Ausfuellen eines Dialogs —
//! also keine Aufgabe, die den Namen verdient.
//!
//! Getippt wird mit `CGEvent`, nicht mit `AXUIElementSetAttributeValue`. Der
//! Unterschied ist nicht der Weg, sondern das Ergebnis: SetAttributeValue
//! schreibt den Wert in den Knoten, ohne dass die Anwendung davon erfaehrt.
//! Das Feld zeigt den Text, aber sein Delegate hat nie `textDidChange`
//! gesehen — Vorschlaege bleiben aus, "Speichern" bleibt grau, Undo hat
//! nichts zu wiederholen. Electron-Anwendungen ignorieren den Aufruf
//! vollstaendig, und wer darauf baut, wartet auf eine Aenderung, die nie
//! kommt. Ein getipptes Zeichen ist dagegen ein Ereignis wie vom Menschen:
//! die Anwendung hoert es, verarbeitet es und kann es zuruecknehmen.
//!
//! Getippt wird mit `CGEventKeyboardSetUnicodeString`, also mit dem Text im
//! Ereignis und nicht mit einem Keycode aus einer Tabelle. Eine Keycode-Tabelle
//! bildet physische Tasten ab; welches Zeichen dabei herauskommt, entscheidet
//! die Belegung des Nutzers. Auf einem US-Layout gibt es keinen Umlaut als
//! eigene Taste, und wer die Tabelle hart kodiert, tippt auf dem Rechner des
//! Nachbarn etwas anderes, als er meint.
//!
//! Was hier bewusst nicht passiert: kein globaler Event-Tap, kein Mitlesen,
//! kein Protokoll, keine Zwischenablage. Getippt wird ausschliesslich in das
//! Element, das den Fokus hat — das ist der Unterschied zwischen einem
//! Werkzeug und einem Keylogger.

/// Eine einzelne Taste, kein Text.
///
/// Der Unterschied ist nicht kosmetisch: im Kern traegt `Action::Key` eine
/// Zeichenkette ("cmd+delete"), weil ein Modell so schreibt. Hier steht der
/// Keycode, weil das Betriebssystem ihn will — und weil Return, Tab und Escape
/// keine Zeichen sind: als Text getippt werden sie ein Zeilenumbruch im Feld
/// oder gar nichts.
///
/// Die Codes stehen in der Variante selbst und nicht in einer zweiten Tabelle
/// daneben; zwei Tabellen fuer eine Wahrheit driften, sobald jemand eine Zeile
/// nachzieht.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u16)]
pub enum Key {
    Return = 0x24,
    Tab = 0x30,
    /// Die Taste, die auf einer Mac-Tastatur "delete" heisst. Nicht Forward
    /// Delete (fn+delete, 0x75) — die braucht niemand, um ein Feld zu leeren.
    Backspace = 0x33,
    Escape = 0x35,
    Left = 0x7B,
    Right = 0x7C,
    Down = 0x7D,
    Up = 0x7E,
}

/// Andere Schreibweisen, die Modelle und Kommandozeilen benutzen.
///
/// Bewusst wenige: jedes Alias ist eine zweite Schreibweise, die jemand
/// falsch findet, und eine dritte, die dann auch noch fehlt.
const ALIASES: &[(&str, Key)] = &[
    ("enter", Key::Return),
    ("esc", Key::Escape),
    ("delete", Key::Backspace),
];

impl Key {
    /// Alle Tasten, in der Reihenfolge der Aufzaehlung.
    pub const ALL: [Key; 8] = [
        Key::Return,
        Key::Tab,
        Key::Backspace,
        Key::Escape,
        Key::Left,
        Key::Right,
        Key::Down,
        Key::Up,
    ];

    /// Der Name, den ein Modell schreibt.
    ///
    /// Ein `match` und keine Tabelle: wer eine Variante hinzufuegt, bekommt
    /// hier einen Compilerfehler statt eines leeren Namens.
    pub fn name(self) -> &'static str {
        match self {
            Key::Return => "return",
            Key::Tab => "tab",
            Key::Backspace => "backspace",
            Key::Escape => "escape",
            Key::Left => "left",
            Key::Right => "right",
            Key::Down => "down",
            Key::Up => "up",
        }
    }

    /// Der virtuelle Keycode, den `CGEventCreateKeyboardEvent` erwartet.
    pub fn code(self) -> u16 {
        self as u16
    }

    /// Name zu Taste. Gross und klein, mit und ohne Leerzeichen aussen.
    pub fn from_name(name: &str) -> Option<Key> {
        let name = name.trim();
        if let Some(key) = Key::ALL
            .iter()
            .find(|k| k.name().eq_ignore_ascii_case(name))
        {
            return Some(*key);
        }
        ALIASES
            .iter()
            .find(|(alias, _)| alias.eq_ignore_ascii_case(name))
            .map(|(_, key)| *key)
    }
}

/// Name zu Keycode — die einzige Stelle, an der aus einem Wort eine Taste wird.
///
/// Rein und ohne Rechner: kein Aufruf, kein Zustand, keine Freigabe. Wer das
/// im Test prueft, prueft die Zuordnung und nicht das Betriebssystem.
pub fn keycode(name: &str) -> Option<u16> {
    Key::from_name(name).map(Key::code)
}

/// Teilt Text in Stuecke, die in ein Ereignis passen.
///
/// Der Unicode-Puffer eines `CGEvent` ist kurz (20 UTF-16-Einheiten); was
/// darueber hinausgeht, wird ohne Fehler abgeschnitten. Also mehrere Ereignisse
/// statt eines, von dem nur der Anfang ankommt. Geschnitten wird nur zwischen
/// Zeichen: ein Schnitt mitten in einem Surrogatpaar macht aus einem Zeichen
/// zwei kaputte.
fn chunks(text: &str, max_units: usize) -> Vec<&str> {
    // Ein einzelnes Zeichen muss immer Platz haben, sonst dreht die Schleife
    // ohne Fortschritt.
    let max = max_units.max(2);
    let mut out = Vec::new();
    let mut start = 0;
    let mut used = 0;

    for (i, ch) in text.char_indices() {
        let width = ch.len_utf16();
        if used + width > max && i > start {
            out.push(&text[start..i]);
            start = i;
            used = 0;
        }
        used += width;
    }
    if start < text.len() {
        out.push(&text[start..]);
    }
    out
}

/// Tippt `text` in das Element, das den Fokus hat.
///
/// Gibt zurueck, ob die Ereignisse abgesetzt wurden. `false` heisst: beim Ziel
/// ist nichts angekommen. `CGEventPost` meldet naemlich nichts — es quittiert
/// auch dann, wenn die Bedienungshilfen-Freigabe fehlt und das Ereignis im
/// Nichts landet. Deshalb steht die Freigabepruefung davor; sie ist die einzige
/// Stelle, an der man den Unterschied vorher sehen kann.
///
/// Pausen zwischen den Zeichen gibt es hier keine. Warten gehoert zum Aufrufer,
/// der weiss, ob die Anwendung nachzieht; diese Funktion stellt nur zu.
///
/// Ein "\\n" im Text ist ein Zeilenumbruch im Text, kein Return. Wer einen
/// Dialog abschicken will, drueckt `Key::Return`.
pub fn type_text(text: &str) -> bool {
    #[cfg(target_os = "macos")]
    {
        sys::type_text(text)
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = text;
        false
    }
}

/// Drueckt eine einzelne Taste — runter und wieder hoch.
///
/// Nur runter waere ein halber Anschlag: die Taste bliebe im System gedrueckt,
/// und das naechste, was der Nutzer tippt, traefe eine Anwendung, die mit einem
/// gehaltenen Escape nichts anfangen kann.
pub fn press_key(key: Key) -> bool {
    #[cfg(target_os = "macos")]
    {
        sys::press(key.code())
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = key;
        false
    }
}

#[cfg(target_os = "macos")]
mod sys {
    use super::chunks;
    use std::ffi::c_void;

    /// Wie viele UTF-16-Einheiten hoechstens in ein Ereignis passen. Der
    /// Puffer ist knapp; lieber ein Ereignis mehr als ein Zeichen weniger.
    const MAX_UNITS: usize = 20;

    /// kCGHIDEventTap. Dorthin gehen Ereignisse, die wie von der Tastatur
    /// kommen — also an das Fenster mit dem Fokus, nicht an eine Koordinate.
    const HID_TAP: u32 = 0;

    /// kCGEventSourceStateHIDSystemState. Die Quelle, die auch echte
    /// Hardware-Ereignisse tragen.
    const HID_STATE: i32 = 1;

    type CGEventRef = *mut c_void;
    type CGEventSourceRef = *mut c_void;

    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        fn CGEventCreateKeyboardEvent(source: CGEventSourceRef, key: u16, down: bool)
        -> CGEventRef;
        fn CGEventKeyboardSetUnicodeString(event: CGEventRef, length: usize, units: *const u16);
        fn CGEventPost(tap: u32, event: CGEventRef);
        fn CGEventSourceCreate(state: i32) -> CGEventSourceRef;
        fn CGEventSourceSetLocalEventsSuppressionInterval(source: CGEventSourceRef, seconds: f64);
    }

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        fn CFRelease(cf: *const c_void);
    }

    /// Setzt ein Tastenpaar ab. `text` nur beim Tippen, sonst `None`.
    ///
    /// Der Magic-Tag, an dem der Host spaeter eigene von menschlichen
    /// Ereignissen trennt, fehlt hier bewusst: er gehoert an eine Stelle,
    /// nicht an zwei.
    fn post_pair(source: CGEventSourceRef, key: u16, text: Option<&[u16]>) -> bool {
        // SAFETY: beide Ereignisse werden erzeugt und nach dem Absetzen genau
        // einmal freigegeben; `text` lebt fuer die Dauer des Aufrufs.
        unsafe {
            let down = CGEventCreateKeyboardEvent(source, key, true);
            let up = CGEventCreateKeyboardEvent(source, key, false);
            if down.is_null() || up.is_null() {
                if !down.is_null() {
                    CFRelease(down as *const c_void);
                }
                if !up.is_null() {
                    CFRelease(up as *const c_void);
                }
                return false;
            }
            if let Some(units) = text {
                // Beide Ereignisse tragen den Text: manche Anwendungen fuegen
                // beim Runterdruecken ein, andere beim Loslassen.
                CGEventKeyboardSetUnicodeString(down, units.len(), units.as_ptr());
                CGEventKeyboardSetUnicodeString(up, units.len(), units.as_ptr());
            }
            CGEventPost(HID_TAP, down);
            CGEventPost(HID_TAP, up);
            CFRelease(down as *const c_void);
            CFRelease(up as *const c_void);
            true
        }
    }

    /// Die Freigabe, ohne die jedes Ereignis im Nichts landet.
    fn allowed() -> bool {
        crate::tcc_status().accessibility
    }

    pub fn press(key: u16) -> bool {
        if !allowed() {
            return false;
        }
        // SAFETY: reine Ereigniserzeugung; die Quelle wird freigegeben.
        unsafe {
            let source = CGEventSourceCreate(HID_STATE);
            if !source.is_null() {
                // Der Systemstandard schluckt nach einem eigenen Ereignis
                // eine Viertelsekunde lang echte Eingaben. Fuer Text egal,
                // fuer "klicken, dann tippen" nicht.
                CGEventSourceSetLocalEventsSuppressionInterval(source, 0.0);
            }
            let ok = post_pair(source, key, None);
            if !source.is_null() {
                CFRelease(source as *const c_void);
            }
            ok
        }
    }

    pub fn type_text(text: &str) -> bool {
        // Leerer Text stellt nichts zu; das ist kein Erfolg.
        if text.is_empty() || !allowed() {
            return false;
        }
        // Der Keycode ist beim Tippen ohne Bedeutung — der Unicode-Puffer
        // traegt das Zeichen. 0 ist der Wert, den auch andere Werkzeuge
        // nehmen.
        let mut ok = true;
        // SAFETY: die Quelle lebt ueber alle Stuecke und wird am Ende einmal
        // freigegeben; jedes Stueck ist ein eigener, gueltiger Puffer.
        unsafe {
            let source = CGEventSourceCreate(HID_STATE);
            if !source.is_null() {
                CGEventSourceSetLocalEventsSuppressionInterval(source, 0.0);
            }
            for piece in chunks(text, MAX_UNITS) {
                let units: Vec<u16> = piece.encode_utf16().collect();
                if !post_pair(source, 0, Some(&units)) {
                    ok = false;
                    break;
                }
            }
            if !source.is_null() {
                CFRelease(source as *const c_void);
            }
        }
        ok
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keycodes_sind_die_des_systems() {
        // Zahlen aus <HIToolbox/Events.h>, absichtlich als Literal: der Test
        // soll die Aufzaehlung pruefen und nicht sich selbst.
        assert_eq!(keycode("return"), Some(0x24));
        assert_eq!(keycode("tab"), Some(0x30));
        assert_eq!(keycode("backspace"), Some(0x33));
        assert_eq!(keycode("escape"), Some(0x35));
        assert_eq!(keycode("left"), Some(0x7B));
        assert_eq!(keycode("right"), Some(0x7C));
        assert_eq!(keycode("down"), Some(0x7D));
        assert_eq!(keycode("up"), Some(0x7E));
    }

    #[test]
    fn namen_und_codes_passen_zusammen() {
        for key in Key::ALL {
            assert_eq!(Key::from_name(key.name()), Some(key));
            assert_eq!(keycode(key.name()), Some(key.code()));
        }
        // Kein Code doppelt: zwei Tasten mit demselben Code waeren eine Taste,
        // die etwas anderes tut als ihr Name sagt.
        for (i, a) in Key::ALL.iter().enumerate() {
            for b in &Key::ALL[i + 1..] {
                assert_ne!(a.code(), b.code(), "{} und {}", a.name(), b.name());
            }
        }
    }

    #[test]
    fn namen_kommen_auch_gross_und_mit_leerzeichen() {
        assert_eq!(keycode("  Return "), Some(0x24));
        assert_eq!(keycode("ESC"), Some(0x35));
        assert_eq!(keycode("Tab"), Some(0x30));
    }

    #[test]
    fn aliase_fuehren_auf_dieselbe_taste() {
        assert_eq!(keycode("enter"), keycode("return"));
        assert_eq!(keycode("delete"), keycode("backspace"));
    }

    #[test]
    fn unbekanntes_ist_keine_taste() {
        assert_eq!(keycode(""), None);
        assert_eq!(keycode("   "), None);
        assert_eq!(keycode("hyper"), None);
        // Ein einzelnes Zeichen ist Text, keine Taste — sonst tippt jemand "a"
        // und drueckt dabei die Taste A im fremden Fenster.
        assert_eq!(keycode("a"), None);
    }

    #[test]
    fn text_wird_an_zeichen_grenzen_geteilt() {
        assert!(chunks("", 20).is_empty());
        assert_eq!(chunks("hallo", 20), vec!["hallo"]);
        assert_eq!(chunks("abcdef", 4), vec!["abcd", "ef"]);
    }

    #[test]
    fn kein_zeichen_wird_zerrissen() {
        // Ein Umlaut ist eine UTF-16-Einheit, ein Emoji zwei. Ein Schnitt
        // mitten im Surrogatpaar macht aus einem Zeichen zwei kaputte.
        let parts = chunks("aä😀b", 2);
        assert_eq!(parts, vec!["aä", "😀", "b"]);
        for part in &parts {
            assert!(part.encode_utf16().count() <= 2);
        }
        // Zusammengesetzt ist es wieder der Text, der getippt werden sollte.
        assert_eq!(parts.concat(), "aä😀b");
    }

    #[test]
    fn deckel_kleiner_als_ein_zeichen_sprengt_nichts() {
        let parts = chunks("😀😀", 1);
        assert_eq!(parts.len(), 2);
        assert_eq!(parts.concat(), "😀😀");
    }
}
