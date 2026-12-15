//! Notbremse und Eingabe-Arbitrierung.
//!
//! Zwei Fragen, die nichts miteinander zu tun haben und deshalb getrennt
//! beantwortet werden:
//!
//! 1. "Soll alles anhalten?" — `KillSwitch`: zweimal Escape innerhalb eines
//!    Fensters. Der Grund wird gemerkt und nicht ueberschrieben: wer den Stopp
//!    ausgeloest hat, bleibt die Antwort, auch wenn danach noch dreimal Escape
//!    kommt.
//! 2. "Hat der Mensch gerade selbst etwas getan?" — `InputArbiter`: ein
//!    Ereignis ohne unsere Markierung ist menschlich, eines mit unserer
//!    Markierung ist unser eigenes.
//!
//! Beide bekommen die Zeit als Parameter und lesen keine Uhr. Nicht aus
//! Sparsamkeit: eine Notbremse, die an `SystemTime` haengt, ist bei einer
//! Zeitumstellung oder einem NTP-Sprung nicht reproduzierbar testbar und im
//! Zweifel genau dann blind, wenn sie gebraucht wird. Der Aufrufer uebergibt
//! monotone Sekunden. Ein Rueckschritt in der Zeit wird als solcher behandelt
//! und loest nicht aus — "Abstand nicht messbar" darf nicht "innerhalb des
//! Fensters" heissen.
//!
//! Kein `serde`: hier steht kein Datensatz, sondern der Zustand zwischen zwei
//! Tastenanschlaegen. Wer ihn ins Journal schreibt, schreibt `tag()`.

/// Die Markierung auf jedem synthetischen Eingabeereignis des Agenten.
///
/// Warum ein eigener Wert und nicht 0:
///
/// Das Feld, in dem der Wert steht (`kCGEventSourceUserData`), gibt es auf
/// jedem Ereignis — auch auf denen, deren Quelle es nie gesetzt hat. Dort
/// steht 0. Die Null ist also nicht "unmarkiert", sondern "unbekannt", und sie
/// ist der haeufigste Wert im System: Tastaturen, Treiber und fremde
/// Programme hinterlassen sie. Waere unsere Markierung 0, koennten wir unser
/// eigenes Ereignis nicht von einem nicht zuordenbaren unterscheiden — und
/// genau diese Unterscheidung ist die ganze Funktion.
///
/// Ein eigener Wert erlaubt die positive Probe ("das sind wir") statt der
/// negativen ("das sind wir nicht"), und er ist in einem Ereignis-Log mit
/// einem Blick pruefbar.
///
/// Grenze, offen benannt: der Wert steht im Quelltext und ist damit
/// oeffentlich. Wer als derselbe Benutzer Ereignisse faelscht, kann ihn
/// setzen. Deshalb nimmt [`InputArbiter::with_tag`] einen abweichenden Wert je
/// Sitzung an; diese Konstante ist die Vorgabe, nicht die Wahrheit.
///
/// Der Wert passt in beide Vorzeichenbreiten (`0x05C7D1FE < 2^31`), damit der
/// Guss nach `i64` fuer CoreGraphics verlustfrei bleibt.
pub const EVENT_TAG: u64 = 0x05C7_D1FE;

/// Standardfenster fuer zwei Escape, in Sekunden.
pub const ESCAPE_WINDOW: f64 = 1.0;

/// Warum der Agent angehalten wurde.
///
/// Ein Aufzaehlungstyp und kein String: der Grund wird verglichen, im Journal
/// abgelegt und in Tests geprueft. Zwei Aufrufstellen, die denselben Grund
/// verschieden buchstabieren, sind ein Fehler, den ein String nicht meldet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StopReason {
    /// Zweimal Escape innerhalb des Fensters.
    EscapeTwice,
    /// Der Mensch hat selbst eingegriffen.
    HumanInput,
    /// Ausdruecklich von aussen angefordert.
    Explicit,
}

impl StopReason {
    pub const fn tag(self) -> &'static str {
        match self {
            StopReason::EscapeTwice => "escape-twice",
            StopReason::HumanInput => "human-input",
            StopReason::Explicit => "explicit",
        }
    }

    pub fn from_tag(s: &str) -> Option<StopReason> {
        match s {
            "escape-twice" => Some(StopReason::EscapeTwice),
            "human-input" => Some(StopReason::HumanInput),
            "explicit" => Some(StopReason::Explicit),
            _ => None,
        }
    }
}

/// Die Notbremse.
///
/// Latch: einmal ausgeloest, bleibt sie stehen, bis ein Mensch sie
/// zuruecknimmt. Kein Zeitablauf, kein automatisches Wiedereinschalten — eine
/// Bremse, die sich selbst loest, ist keine.
#[derive(Debug, Clone)]
pub struct KillSwitch {
    window: f64,
    last_escape: Option<f64>,
    reason: Option<StopReason>,
    stopped_at: Option<f64>,
}

impl KillSwitch {
    /// Vorgabe: ein Fenster von einer Sekunde.
    pub fn new() -> Self {
        Self::with_window(ESCAPE_WINDOW)
    }

    /// Ein anderes Fenster. Negative und nicht endliche Werte werden
    /// abgefangen.
    ///
    /// Ein negatives Fenster waere kein engeres Fenster, sondern ein
    /// abgeschaltetes: `dt <= window` traefe nie zu, die Bremse loeste nie
    /// aus, und niemand saehe einen Fehler. Deshalb wird auf 0 gezogen; ein
    /// nicht endlicher Wert faellt auf die Vorgabe zurueck.
    pub fn with_window(window: f64) -> Self {
        let window = if window.is_finite() {
            window.max(0.0)
        } else {
            ESCAPE_WINDOW
        };
        KillSwitch {
            window,
            last_escape: None,
            reason: None,
            stopped_at: None,
        }
    }

    pub fn window(&self) -> f64 {
        self.window
    }

    pub fn is_stopped(&self) -> bool {
        self.reason.is_some()
    }

    /// Der Grund des Stopps. Der erste gewinnt und wird nicht ueberschrieben.
    pub fn reason(&self) -> Option<StopReason> {
        self.reason
    }

    /// Wann der Stopp ausgeloest wurde, in der Zeit des Aufrufers.
    ///
    /// Ohne diesen Punkt laesst sich ein Stopp spaeter nicht dem Schritt
    /// zuordnen, den er unterbrochen hat.
    pub fn stopped_at(&self) -> Option<f64> {
        self.stopped_at
    }

    /// Ein Escape. Gibt `true` zurueck, wenn danach angehalten ist.
    ///
    /// Das Fenster schliesst die Kante ein: genau eine Sekunde Abstand zaehlt
    /// noch. Ein Rueckschritt in der Zeit zaehlt nicht und setzt den
    /// Bezugspunkt neu.
    pub fn on_escape(&mut self, t: f64) -> bool {
        if self.is_stopped() {
            return true;
        }

        let Some(last) = self.last_escape else {
            self.last_escape = Some(t);
            return false;
        };

        let dt = t - last;
        if dt < 0.0 {
            // Keine monotone Uhr. Der Abstand ist nicht messbar, also wird
            // nicht ausgeloest; der neue Punkt wird der Bezugspunkt.
            self.last_escape = Some(t);
            return false;
        }

        if dt <= self.window {
            self.last_escape = Some(t);
            self.stop(StopReason::EscapeTwice, t);
            return true;
        }

        self.last_escape = Some(t);
        false
    }

    /// Haelt an, wenn nicht schon angehalten ist.
    ///
    /// Der erste Grund bleibt stehen. Ein spaeterer Stopp durch eine andere
    /// Ursache aendert weder den Grund noch den Zeitpunkt — sonst wuerde aus
    /// "der Mensch hat abgebrochen" ein "Escape zweimal" werden, sobald
    /// jemand danach noch auf die Taste kommt.
    pub fn stop(&mut self, reason: StopReason, t: f64) {
        if self.reason.is_some() {
            return;
        }
        self.reason = Some(reason);
        self.stopped_at = Some(t);
    }

    /// Nimmt die Bremse zurueck. Gibt `true` zurueck, wenn sie angezogen war.
    ///
    /// Der Name ist die Zusicherung: aufrufen darf sie nur die Stelle, die
    /// eine menschliche Geste verarbeitet. Ein `reset()` ohne diesen Beinamen
    /// haette jede Aufrufstelle eingeladen, sich als Mensch auszugeben.
    ///
    /// Ein halb gemerktes Escape wird mit entwertet. Ohne das wuerde ein
    /// einzelnes Escape nach dem Zuruecksetzen mit dem alten vor dem Stopp
    /// paaren, und zwei Tastendruecke mit beliebigem Abstand haetten die
    /// Bremse erneut angezogen.
    pub fn reset_by_human(&mut self) -> bool {
        let was_stopped = self.reason.is_some();
        self.reason = None;
        self.stopped_at = None;
        self.last_escape = None;
        was_stopped
    }
}

impl Default for KillSwitch {
    /// Von Hand und nicht abgeleitet.
    ///
    /// Abgeleitet waere `window = 0.0`: eine Notbremse, deren Fenster null
    /// ist, loest im Betrieb nie aus und im Test nur bei gleichem Zeitpunkt.
    /// Der Fehler faellt bei keiner Uebersetzung auf.
    fn default() -> Self {
        KillSwitch::new()
    }
}

/// Woher ein Eingabeereignis kommt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Origin {
    /// Von uns gesetzt, mit [`EVENT_TAG`] oder der Markierung dieser Sitzung.
    Agent,
    /// Alles andere, einschliesslich Ereignissen, deren Herkunft wir nicht
    /// kennen. Unbekannt gilt als Mensch.
    Human,
}

impl Origin {
    pub const fn tag(self) -> &'static str {
        match self {
            Origin::Agent => "agent",
            Origin::Human => "human",
        }
    }
}

/// Trennt Agenten-Eingabe von Menschen-Eingabe.
///
/// Die Regel ist eine Richtung, keine Liste: nur was unsere Markierung traegt,
/// ist von uns. Alles andere ist ein Mensch — auch ein Ereignis einer fremden
/// Automatisierung, auch ein Ereignis ohne Markierung. Die umgekehrte Regel
/// ("markiert ist verdaechtig") wuerde den Menschen aussperren und den Agenten
/// durchlassen.
///
/// Die zweite Aufgabe ist die, die im Betrieb zaehlt: nicht "war das eben ein
/// Mensch", sondern "hat der Mensch gehandelt, seit ich zuletzt nachgesehen
/// habe". Die Frage wird beim Aussenden gestellt, nicht beim Eintreffen —
/// zwischen beiden liegt die Zeit, in der ein Schritt fertig gerechnet wird.
#[derive(Debug, Clone)]
pub struct InputArbiter {
    tag: u64,
    human_events: u64,
    last_human: Option<f64>,
    pending: Option<f64>,
}

impl InputArbiter {
    pub fn new() -> Self {
        Self::with_tag(EVENT_TAG)
    }

    /// Eine eigene Markierung fuer diese Sitzung.
    ///
    /// Die Konstante ist oeffentlich; wer sie kennt, kann sie setzen. Ein je
    /// Sitzung wechselnder Wert macht das Nachstellen teurer, ohne die
    /// Schnittstelle zu aendern.
    pub fn with_tag(tag: u64) -> Self {
        InputArbiter {
            tag,
            human_events: 0,
            last_human: None,
            pending: None,
        }
    }

    pub fn tag(&self) -> u64 {
        self.tag
    }

    /// Nur die Einordnung, ohne Gedaechtnis.
    pub fn classify(&self, tag: u64) -> Origin {
        if tag == self.tag {
            Origin::Agent
        } else {
            Origin::Human
        }
    }

    /// Ein Ereignis einordnen und, wenn es menschlich ist, merken.
    ///
    /// Gemerkt wird jedes menschliche Ereignis, auch wenn der Agent gerade
    /// nichts tut. Wer nur waehrend einer Aktion mitschreibt, verliert genau
    /// den Griff, der zwischen zwei Schritten passiert — und das ist der
    /// haeufigste.
    pub fn observe(&mut self, tag: u64, t: f64) -> Origin {
        let origin = self.classify(tag);
        if origin == Origin::Human {
            self.human_events += 1;
            self.last_human = Some(t);
            self.pending = Some(t);
        }
        origin
    }

    /// Wann der Mensch zuletzt selbst etwas getan hat.
    pub fn last_human(&self) -> Option<f64> {
        self.last_human
    }

    /// Wie viele menschliche Ereignisse seit dem letzten `clear` gesehen
    /// wurden.
    pub fn human_events(&self) -> u64 {
        self.human_events
    }

    /// Hat der Mensch seit `t` selbst etwas getan?
    ///
    /// Die Kante gehoert dazu (`>=`): faellt ein menschliches Ereignis auf
    /// denselben Zeitpunkt wie der Schrittbeginn, gilt es als davor. Die
    /// Richtung des Irrtums ist Absicht — lieber einmal zu viel anhalten.
    pub fn human_since(&self, t: f64) -> bool {
        match self.last_human {
            Some(h) => h >= t,
            None => false,
        }
    }

    /// Die Einmal-Abfrage fuer die Aussendestelle: gab es seit dem letzten
    /// Aufruf eine menschliche Eingabe, und wann war sie?
    ///
    /// Einmalig, weil ein gemerkter Zustand, den jeder beliebig oft liest,
    /// entweder dauerhaft blockiert oder mehrfach ausloest. Beides ist falsch,
    /// und beides faellt im Test nicht auf, wenn man nur einmal fragt.
    pub fn take_preemption(&mut self) -> Option<f64> {
        self.pending.take()
    }

    /// Vergisst alle gemerkten Ereignisse. Nur nach einem Stopp sinnvoll.
    pub fn clear(&mut self) {
        self.human_events = 0;
        self.last_human = None;
        self.pending = None;
    }
}

impl Default for InputArbiter {
    fn default() -> Self {
        InputArbiter::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // ---------------------------------------------------------- KillSwitch

    #[test]
    fn zwei_esc_in_einem_fenster_stoppen() {
        let mut k = KillSwitch::new();
        assert!(!k.on_escape(0.0));
        assert!(k.on_escape(0.5));
        assert!(k.is_stopped());
        assert_eq!(k.reason(), Some(StopReason::EscapeTwice));
        assert_eq!(k.stopped_at(), Some(0.5));
    }

    #[test]
    fn zwei_esc_in_zwei_sekunden_stoppen_nicht() {
        let mut k = KillSwitch::new();
        assert!(!k.on_escape(0.0));
        assert!(!k.on_escape(2.0));
        assert!(!k.is_stopped());
        assert_eq!(k.reason(), None);
    }

    #[test]
    fn esc_genau_auf_der_fensterkante_stoppt() {
        let mut k = KillSwitch::new();
        assert!(!k.on_escape(0.0));
        assert!(k.on_escape(ESCAPE_WINDOW), "die Kante gehoert dazu");
    }

    #[test]
    fn dritter_esc_nach_stopp_aendert_den_grund_nicht() {
        let mut k = KillSwitch::new();
        k.stop(StopReason::HumanInput, 1.0);
        assert!(k.on_escape(1.5));
        assert!(k.on_escape(1.6));
        assert_eq!(k.reason(), Some(StopReason::HumanInput));
        assert_eq!(
            k.stopped_at(),
            Some(1.0),
            "der erste Stopp bleibt der Stopp"
        );
    }

    #[test]
    fn zeit_rueckwaerts_loest_nicht_aus() {
        let mut k = KillSwitch::new();
        assert!(!k.on_escape(10.0));
        assert!(!k.on_escape(9.0), "ein Rueckschritt ist kein Abstand");
        assert!(!k.is_stopped());

        // Der Rueckschritt setzt den Bezugspunkt neu: 9.0 gilt jetzt als
        // erster Druck. Drei Sekunden spaeter ist es wieder ein erster.
        assert!(!k.on_escape(12.0), "zu weit weg vom neuen Bezugspunkt");
        assert!(!k.is_stopped());
    }

    #[test]
    fn default_hat_ein_fenster() {
        // Ein abgeleitetes Default waere window = 0.0 — eine Bremse, die nie
        // ausloest.
        assert_eq!(KillSwitch::default().window(), ESCAPE_WINDOW);
        assert!(!KillSwitch::default().is_stopped());
    }

    #[test]
    fn ein_kaputtes_fenster_schaltet_die_bremse_nicht_ab() {
        assert_eq!(KillSwitch::with_window(-1.0).window(), 0.0);
        assert_eq!(KillSwitch::with_window(f64::NAN).window(), ESCAPE_WINDOW);
        assert_eq!(
            KillSwitch::with_window(f64::INFINITY).window(),
            ESCAPE_WINDOW
        );

        // Fenster null heisst: nur zwei Escape im selben Augenblick.
        let mut k = KillSwitch::with_window(0.0);
        assert!(!k.on_escape(4.0));
        assert!(k.on_escape(4.0));
    }

    #[test]
    fn reset_gibt_die_bremse_frei_und_entwertet_das_alte_esc() {
        let mut k = KillSwitch::new();
        assert!(!k.on_escape(0.0));
        assert!(k.on_escape(0.5));
        assert!(k.reset_by_human());
        assert!(!k.is_stopped());
        assert_eq!(k.stopped_at(), None);
        assert!(!k.reset_by_human(), "nichts zu loesen heisst false");

        // Ein einzelnes Escape nach dem Zuruecksetzen paart nicht mit dem
        // alten vor dem Stopp.
        assert!(!k.on_escape(0.9));
        assert!(!k.is_stopped());
    }

    #[test]
    fn gruende_haben_stabile_kennungen() {
        assert_eq!(StopReason::EscapeTwice.tag(), "escape-twice");
        assert_eq!(StopReason::HumanInput.tag(), "human-input");
        assert_eq!(StopReason::Explicit.tag(), "explicit");
        assert_eq!(
            StopReason::from_tag("human-input"),
            Some(StopReason::HumanInput)
        );
        assert_eq!(StopReason::from_tag("gibtsnicht"), None);
    }

    // -------------------------------------------------------- InputArbiter

    #[test]
    fn menschliches_ereignis_ohne_markierung_unterbricht() {
        let mut a = InputArbiter::new();
        assert_eq!(a.observe(0, 1.0), Origin::Human);
        assert_eq!(a.last_human(), Some(1.0));
        assert!(a.human_since(0.5));
        assert_eq!(a.take_preemption(), Some(1.0));
    }

    #[test]
    fn eigenes_ereignis_mit_markierung_unterbricht_nicht() {
        let mut a = InputArbiter::new();
        assert_eq!(a.observe(EVENT_TAG, 1.0), Origin::Agent);
        assert_eq!(a.last_human(), None);
        assert!(!a.human_since(0.0));
        assert_eq!(a.take_preemption(), None);
        assert_eq!(a.human_events(), 0);
    }

    #[test]
    fn fremde_markierung_gilt_als_mensch() {
        // Nicht unsere Markierung ist nicht "unbekannt", sondern "jemand
        // anderes" — und das ist ein Mensch, bis das Gegenteil belegt ist.
        let mut a = InputArbiter::new();
        assert_eq!(a.observe(0xDEAD_BEEF, 1.0), Origin::Human);
        assert_eq!(a.observe(EVENT_TAG + 1, 2.0), Origin::Human);
        assert_eq!(a.human_events(), 2);
    }

    #[test]
    fn die_markierung_ist_je_sitzung_umstellbar() {
        let mut a = InputArbiter::with_tag(0xABCD_1234);
        assert_eq!(a.observe(0xABCD_1234, 1.0), Origin::Agent);
        assert_eq!(
            a.observe(EVENT_TAG, 2.0),
            Origin::Human,
            "die Vorgabe ist dann eine fremde Markierung"
        );
    }

    #[test]
    fn preemption_wird_genau_einmal_gemeldet() {
        let mut a = InputArbiter::new();
        a.observe(0, 1.0);
        assert_eq!(a.take_preemption(), Some(1.0));
        assert_eq!(a.take_preemption(), None, "kein zweites Mal");
        assert_eq!(a.human_events(), 1, "das Ereignis bleibt gezaehlt");
    }

    #[test]
    fn ereignis_auf_der_schrittgrenze_zaehlt_als_davor() {
        let mut a = InputArbiter::new();
        a.observe(0, 5.0);
        assert!(
            a.human_since(5.0),
            ">= ist Absicht: lieber zu viel anhalten"
        );
        assert!(!a.human_since(5.1));
    }

    #[test]
    fn ein_mensch_ereignis_zaehlt_auch_ohne_agentenarbeit() {
        // Wer nur waehrend einer Aktion mitschreibt, verliert den Griff
        // zwischen zwei Schritten. Der Arbiter unterscheidet nicht danach,
        // ob gerade etwas laeuft.
        let mut a = InputArbiter::new();
        assert_eq!(a.observe(0, 3.0), Origin::Human);
        assert_eq!(a.human_events(), 1);
        assert_eq!(a.observe(EVENT_TAG, 4.0), Origin::Agent);
        assert_eq!(a.human_events(), 1);
    }

    #[test]
    fn clear_vergisst_alles() {
        let mut a = InputArbiter::new();
        a.observe(0, 1.0);
        a.clear();
        assert_eq!(a.last_human(), None);
        assert_eq!(a.human_events(), 0);
        assert_eq!(a.take_preemption(), None);
    }

    #[test]
    fn die_markierung_ist_nicht_null_und_passt_in_i64() {
        // 0 ist der Wert jedes Ereignisses, dessen Quelle das Feld nie
        // gesetzt hat. Waere unsere Markierung 0, waere sie nicht pruefbar.
        assert_ne!(EVENT_TAG, 0);
        assert_eq!(EVENT_TAG, 0x05C7D1FE);
        assert!(
            EVENT_TAG <= i64::MAX as u64,
            "der Guss nach i64 bleibt verlustfrei"
        );
    }
}
