//! Was in der Menueleiste steht — als reine Funktion auf den Zahlen.
//!
//! Hier gibt es kein AppKit und keinen Socket. Der Grund ist nicht Ordnung,
//! sondern Pruefbarkeit: die Frage "steht der richtige Zustand da" laesst sich
//! ohne Fenster beantworten, die Frage "sieht es richtig aus" nicht.
//!
//! Zwei Entscheidungen praegen diese Datei:
//!
//! **Das Symbol traegt keine Zahl.** Ein Text-Statusitem aendert bei jedem Poll
//! seine Breite, und alles rechts davon springt — die Uhr, jedes andere Symbol.
//! Eine Anzeige, die den Bildschirm des Nutzers bewegt, wird abgeschaltet, egal
//! wie genau sie ist. Zahlen stehen im aufgeklappten Menue.
//!
//! **Jeder Zustand hat eine eigene Form.** Bei 16 px im Augenwinkel ist ein
//! anderer Text kein Unterschied. Wer "aus", "startet" und "keine Antwort" mit
//! demselben Punkt zeigt, zeigt in Wahrheit einen Zustand.

use serde_json::Value;

/// Ein Menuepunkt. Der Trenner ist keine leere Zeile: er hat eine eigene
/// Darstellung, und eine Zeile mit Deep-Link ist eine Aktion, kein Text.
#[derive(Debug, Clone, PartialEq)]
pub enum Zeile {
    Text(String),
    Trenner,
    /// Ein fehlender Zugriff. Waehlbar, weil er etwas oeffnet — deshalb ist er
    /// keine Textzeile.
    Freigabe {
        name: &'static str,
        url: &'static str,
    },
    /// Anhalten oder Weiter. Das Wort kommt von hier, nicht aus dem Renderer.
    Stop(String),
    Beenden,
}

/// Die Zustaende, die das Symbol kennt.
///
/// Die Reihenfolge ist die der Pruefung, nicht die der Wichtigkeit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Form {
    /// Kein Socket, kein Dienst.
    KeinDienst,
    /// Noch keine Antwort, aber auch noch kein Fehlschlag.
    Startet,
    /// Antwortet, alles in Ordnung, nichts zu tun.
    Bereit,
    /// Antwortet und hat seit dem letzten Takt einen Zugriff gemacht.
    Laeuft,
    /// Antwortet, aber es fehlt eine Freigabe. Wartet auf den Menschen.
    Wartet,
    /// Der Nutzer hat angehalten, oder der Dienst antwortet nicht mehr.
    Angehalten,
    /// Bildschirmaufnahme soll erteilt sein, der Dienst sieht sie aber nicht:
    /// der haeufigste Fall ist ein Prozess, der vor der Freigabe gestartet ist.
    Neustart,
}

impl Form {
    /// SF-Symbolname. `nil` heisst: dieses macOS kennt den Namen nicht.
    pub fn symbol(self) -> &'static str {
        match self {
            Form::KeinDienst => "circle.slash",
            Form::Startet => "circle.dotted",
            Form::Bereit => "circle",
            Form::Laeuft => "circle.inset.filled",
            Form::Wartet => "pause.circle",
            Form::Angehalten => "exclamationmark.circle",
            // Sieben Zustaende, sechs Namen aus der Vorgabe. Der siebte ist
            // kein Fehler, sondern ein Neustart — und bekommt deshalb den
            // Pfeil im Kreis statt eines zweiten Ausrufezeichens.
            Form::Neustart => "arrow.clockwise.circle",
        }
    }

    /// Das Zustandswort im Menue.
    pub fn wort(self) -> &'static str {
        match self {
            Form::KeinDienst => "kein Dienst",
            Form::Startet => "startet",
            Form::Bereit => "bereit",
            Form::Laeuft => "laeuft",
            Form::Wartet => "wartet auf dich",
            Form::Angehalten => "angehalten",
            Form::Neustart => "Freigabe erteilt? Neustart noetig",
        }
    }

    /// Der Titel, wenn das System das Symbol nicht kennt.
    ///
    /// Er wird im Quadrat beschnitten und ist damit eine Verschlechterung, keine
    /// Loesung. Aber ein leeres Quadrat ist die Behauptung "nichts", und das ist
    /// bei einem Zustand, den es gibt, falsch.
    pub fn ersatz(self) -> &'static str {
        match self {
            Form::KeinDienst => "aus",
            Form::Startet => "…",
            Form::Bereit => "ok",
            Form::Laeuft => "an",
            Form::Wartet => "du",
            Form::Angehalten => "!",
            Form::Neustart => "neu",
        }
    }

    /// Der Satz, der den Zustand erklaert.
    ///
    /// Zwei Zustaende brauchen mehr als ein Symbol: "wartet" und "Neustart"
    /// sagen nicht, worauf gewartet wird oder was neu zu starten ist. Bei einem
    /// Sechzehn-Punkt-Symbol ist ein Tooltip die einzige Erklaerung, die man
    /// ohne Klick bekommt — und dieselbe Zeile ist die Beschriftung, die
    /// VoiceOver vorliest. Ohne sie liest es "Schaltflaeche".
    ///
    /// Immer ein ganzer Satz, immer mit demselben Anfang: so ist in einem
    /// Protokoll auf einen Blick zu sehen, wer spricht.
    pub fn hinweis(self) -> &'static str {
        match self {
            Form::KeinDienst => "RustDive · kein Dienst — starten mit: rustdive serve",
            Form::Startet => "RustDive · startet den Dienst",
            Form::Bereit => "RustDive · bereit, nichts zu tun",
            Form::Laeuft => "RustDive · arbeitet gerade",
            Form::Wartet => "RustDive · wartet auf dich: eine Freigabe fehlt",
            Form::Angehalten => "RustDive · angehalten",
            Form::Neustart => "RustDive · Freigabe erteilt, Neustart des Dienstes noetig",
        }
    }
}

/// Die Freigaben, die der Dienst meldet, mit ihrem Ort in den Einstellungen.
pub const FREIGABEN: [(&str, &str, &str); 2] = [
    (
        "accessibility",
        "Bedienungshilfen",
        "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility",
    ),
    (
        "screen_recording",
        "Bildschirmaufnahme",
        "x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture",
    ),
];

/// Der Zustand des Dienstes, so wie ihn die Menueleiste braucht.
#[derive(Debug, Clone, PartialEq)]
pub struct Blick {
    pub erreichbar: bool,
    pub rundreise_ms: f64,
    pub ping: Option<Value>,
    pub freigabe: Option<Value>,
    /// Wo der Socket liegt — damit "kein Dienst" eine Adresse hat.
    pub ort: String,
    /// Kam jemals eine Antwort? Unterscheidet "startet" von "kein Dienst".
    pub erste_antwort: bool,
    /// Vom Nutzer angehalten.
    pub angehalten: bool,
    /// Der Dienst hat seit dem letzten Takt einen Zugriff gemacht.
    pub laeuft: bool,
    /// Wir haben den Nutzer wegen der Bildschirmaufnahme in die Einstellungen
    /// geschickt. Erst danach ist "Neustart" eine begruendete Vermutung.
    pub gebeten: bool,
}

impl Blick {
    /// Die fehlenden Freigaben, in der Reihenfolge der Liste oben.
    pub fn fehlend(&self) -> Vec<(&'static str, &'static str)> {
        let Some(f) = &self.freigabe else {
            return Vec::new();
        };
        FREIGABEN
            .iter()
            .filter(|(key, _, _)| f.get(*key).and_then(Value::as_bool) != Some(true))
            .map(|(_, name, url)| (*name, *url))
            .collect()
    }

    /// Hat der Dienst die Bildschirmaufnahme verneint?
    fn bildschirm_nein(&self) -> bool {
        self.freigabe
            .as_ref()
            .and_then(|f| f.get("screen_recording"))
            .and_then(Value::as_bool)
            != Some(true)
    }
}

/// Welcher Zustand gilt.
pub fn form(b: &Blick) -> Form {
    if b.angehalten {
        return Form::Angehalten;
    }
    if !b.erreichbar {
        // Ein Dienst, der noch nie geantwortet hat, ist nicht weg — er startet.
        // Das ist der Unterschied, der beim ersten Blick ueber das Symbol
        // entscheidet, ob der Nutzer es gleich wieder loescht.
        return if b.erste_antwort {
            Form::KeinDienst
        } else {
            Form::Startet
        };
    }
    if b.ping
        .as_ref()
        .and_then(|p| p.get("ok"))
        .and_then(Value::as_bool)
        != Some(true)
    {
        return Form::Angehalten;
    }
    if b.gebeten && b.bildschirm_nein() {
        return Form::Neustart;
    }
    if !b.fehlend().is_empty() {
        return Form::Wartet;
    }
    if b.laeuft {
        return Form::Laeuft;
    }
    Form::Bereit
}

fn zahl(v: &Value, key: &str) -> u64 {
    v.get(key).and_then(Value::as_u64).unwrap_or(0)
}

/// Das aufgeklappte Menue, von oben nach unten.
///
/// Die Vorderkante ist der Zustand, nicht das Beenden. Ein Menue, dessen
/// wichtigster Punkt "Beenden" ist, sagt dem Nutzer, was er mit dem Werkzeug
/// tun kann: weggehen.
pub fn menue(b: &Blick) -> Vec<Zeile> {
    let f = form(b);
    let mut zeilen = vec![Zeile::Text(f.wort().to_string())];

    // Fehlende Freigaben stehen oben, weil sie der Grund sind, warum nichts
    // passiert. Der Zaehler nennt nur, was der Dienst wirklich meldet: heute
    // zwei Freigaben, nicht vier. Eine 4 waere eine Zahl, die niemand misst.
    let fehlend = b.fehlend();
    if !fehlend.is_empty() {
        zeilen.push(Zeile::Text(format!(
            "Freigaben {} von {} fehlt",
            fehlend.len(),
            FREIGABEN.len()
        )));
        for (name, url) in fehlend {
            zeilen.push(Zeile::Freigabe { name, url });
        }
    }

    if !b.erreichbar {
        zeilen.push(Zeile::Trenner);
        zeilen.push(Zeile::Text(b.ort.clone()));
        zeilen.push(Zeile::Text("Starten: rustdive serve".into()));
        zeilen.push(Zeile::Trenner);
        zeilen.push(stop_zeile(b));
        zeilen.push(Zeile::Trenner);
        zeilen.push(Zeile::Beenden);
        return zeilen;
    }

    if let Some(p) = &b.ping {
        zeilen.push(Zeile::Trenner);
        let version = p.get("version").and_then(Value::as_str).unwrap_or("?");
        zeilen.push(Zeile::Text(format!(
            "Rundreise {:.1} ms · Version {version}",
            b.rundreise_ms
        )));
        zeilen.push(Zeile::Text(format!(
            "{} Apps · {} Zugriffe",
            zahl(p, "apps"),
            zahl(p, "captures")
        )));

        // Pfad 2 ist ein Zustand, keine Erfolgsmeldung: "waermt noch" ist
        // etwas anderes als "warm" und beides etwas anderes als "kein Modell".
        let warm = p.get("warm").and_then(Value::as_str).unwrap_or("");
        let modell = p.get("model").and_then(Value::as_str);
        match (modell, warm.is_empty()) {
            (Some(m), true) => zeilen.push(Zeile::Text(format!("Pfad 2 waermt · {m}"))),
            (Some(m), false) => zeilen.push(Zeile::Text(format!("Pfad 2 {warm} · {m}"))),
            (None, _) => zeilen.push(Zeile::Text("Pfad 2 kein Modell geladen".into())),
        }

        if let Some(c) = p.get("cache") {
            zeilen.push(Zeile::Text(format!(
                "Cache {} Treffer · {} Fehlgriffe",
                zahl(c, "hits"),
                zahl(c, "misses")
            )));
        }

        // Der Journalkopf steht erst im `ping`, wenn der Dienst ihn liefert.
        // Bis dahin wird hier nichts erfunden — eine Zeile, die immer "0"
        // sagt, ist schlimmer als keine Zeile.
        if let Some(j) = p.get("journal") {
            let kopf = j.get("head").and_then(Value::as_str).unwrap_or("?");
            zeilen.push(Zeile::Text(format!(
                "Journal {kopf} · {} Eintraege",
                zahl(j, "entries")
            )));
        }
    }

    zeilen.push(Zeile::Trenner);
    zeilen.push(stop_zeile(b));
    zeilen.push(Zeile::Trenner);
    zeilen.push(Zeile::Beenden);
    zeilen
}

/// Der Stop-Punkt heisst anders, wenn schon angehalten ist. Ein Punkt, der
/// "Anhalten" sagt und weiterlaeuft, ist ein Fehler, den man erst bemerkt,
/// wenn man ihn braucht.
fn stop_zeile(b: &Blick) -> Zeile {
    Zeile::Stop(if b.angehalten { "Weiter" } else { "Anhalten" }.to_string())
}

/// Die Menuezeilen als Text, fuer Tests. Trenner werden zu `None`, Aktionen
/// zu ihrem Wortlaut.
#[cfg(test)]
fn flach(z: &[Zeile]) -> Vec<Option<String>> {
    z.iter()
        .map(|x| match x {
            Zeile::Text(s) => Some(s.clone()),
            Zeile::Freigabe { name, .. } => Some(format!("{name} erteilen …")),
            Zeile::Stop(t) => Some(t.clone()),
            Zeile::Beenden => Some("Beenden".to_string()),
            Zeile::Trenner => None,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn hat(f: &[Option<String>], zeile: &str) -> bool {
        f.iter().any(|z| z.as_deref() == Some(zeile))
    }

    fn laeuft() -> Blick {
        Blick {
            erreichbar: true,
            rundreise_ms: 3.74,
            ping: Some(json!({
                "ok": true,
                "version": "0.0.1",
                "apps": 2,
                "captures": 27,
                "cache": {"hits": 14, "misses": 3},
                "model": "embeddinggemma:300m",
                "warm": "warm",
            })),
            freigabe: Some(json!({"accessibility": true, "screen_recording": true})),
            ort: "/var/folders/xy/rustdive.sock".into(),
            erste_antwort: true,
            angehalten: false,
            laeuft: false,
            gebeten: false,
        }
    }

    #[test]
    fn titel_traegt_keine_zahl_mehr() {
        // Das ist der ganze Punkt der Aenderung: kein Text, der die Breite
        // aendert. Was das Symbol zeigt, ist ein Bild, kein Messwert.
        for f in [Form::Bereit, Form::Laeuft, Form::Wartet, Form::Neustart] {
            assert!(!f.symbol().is_empty());
            assert!(f.ersatz().chars().count() <= 4);
        }
    }

    #[test]
    fn jeder_zustand_hat_eine_eigene_form() {
        let alle = [
            Form::KeinDienst,
            Form::Startet,
            Form::Bereit,
            Form::Laeuft,
            Form::Wartet,
            Form::Angehalten,
            Form::Neustart,
        ];
        let mut symbole: Vec<&str> = alle.iter().map(|f| f.symbol()).collect();
        let mut woerter: Vec<&str> = alle.iter().map(|f| f.wort()).collect();
        let mut ersatz: Vec<&str> = alle.iter().map(|f| f.ersatz()).collect();
        symbole.sort();
        symbole.dedup();
        woerter.sort();
        woerter.dedup();
        ersatz.sort();
        ersatz.dedup();
        assert_eq!(symbole.len(), 7, "zwei Zustaende teilen ein Symbol");
        assert_eq!(woerter.len(), 7, "zwei Zustaende teilen ein Wort");
        assert_eq!(ersatz.len(), 7, "zwei Zustaende teilen einen Ersatztext");
    }

    #[test]
    fn startet_ist_nicht_kein_dienst() {
        let mut b = laeuft();
        b.erreichbar = false;
        b.ping = None;
        b.erste_antwort = false;
        assert_eq!(form(&b), Form::Startet);

        b.erste_antwort = true;
        assert_eq!(form(&b), Form::KeinDienst);

        b.angehalten = true;
        assert_eq!(form(&b), Form::Angehalten);
    }

    #[test]
    fn fehlende_freigabe_ist_wartet_auf_dich() {
        let mut b = laeuft();
        b.freigabe = Some(json!({"accessibility": true, "screen_recording": false}));
        assert_eq!(form(&b), Form::Wartet);
    }

    #[test]
    fn nach_der_bitte_ist_es_ein_neustart_und_kein_nein() {
        // Der Fall, der den Nutzer zum ersten Mal pruefen laesst, ob er dem
        // Ding trauen kann: er hat die Freigabe erteilt, der Dienst sieht sie
        // nicht, weil er davor gestartet ist. "aus" waere hier eine Luege.
        let mut b = laeuft();
        b.freigabe = Some(json!({"accessibility": true, "screen_recording": false}));
        b.gebeten = true;
        assert_eq!(form(&b), Form::Neustart);
        assert!(form(&b).wort().contains("Neustart"));
    }

    #[test]
    fn ohne_bitte_bleibt_es_wartet() {
        let mut b = laeuft();
        b.freigabe = Some(json!({"accessibility": true, "screen_recording": false}));
        b.gebeten = false;
        assert_eq!(form(&b), Form::Wartet);
    }

    #[test]
    fn zugriff_seit_dem_letzten_takt_heisst_laeuft() {
        let mut b = laeuft();
        assert_eq!(form(&b), Form::Bereit);
        b.laeuft = true;
        assert_eq!(form(&b), Form::Laeuft);
    }

    #[test]
    fn menue_beginnt_mit_dem_zustandswort() {
        let f = flach(&menue(&laeuft()));
        assert_eq!(f.first(), Some(&Some("bereit".to_string())));
    }

    #[test]
    fn fehlende_freigaben_stehen_oben_und_zaehlen_ehrlich() {
        let mut b = laeuft();
        b.freigabe = Some(json!({"accessibility": false, "screen_recording": false}));
        let f = flach(&menue(&b));
        assert!(hat(&f, "Freigaben 2 von 2 fehlt"));
        assert!(hat(&f, "Bedienungshilfen erteilen …"));
        assert!(hat(&f, "Bildschirmaufnahme erteilen …"));
        // Vor den Werten, nicht dahinter.
        let i = f
            .iter()
            .position(|z| z.as_deref() == Some("Freigaben 2 von 2 fehlt"));
        let j = f
            .iter()
            .position(|z| z.as_deref().unwrap_or("").starts_with("Rundreise"));
        assert!(i < j);
    }

    #[test]
    fn stop_steht_vor_beenden() {
        // Beenden als Vorderkante sagt dem Nutzer, was er tun kann: weggehen.
        let z = menue(&laeuft());
        let stop = z.iter().position(|x| matches!(x, Zeile::Stop(_))).unwrap();
        let ende = z.iter().position(|x| *x == Zeile::Beenden).unwrap();
        assert!(stop < ende);
        assert_eq!(z.last(), Some(&Zeile::Beenden));
    }

    #[test]
    fn menue_ohne_dienst_nennt_den_weg_zurueck() {
        let mut b = laeuft();
        b.erreichbar = false;
        b.ping = None;
        b.freigabe = None;
        let f = flach(&menue(&b));
        assert!(hat(&f, "kein Dienst"));
        assert!(hat(&f, "/var/folders/xy/rustdive.sock"));
        assert!(hat(&f, "Starten: rustdive serve"));
    }

    #[test]
    fn waermen_ist_kein_warm() {
        let mut b = laeuft();
        if let Some(p) = b.ping.as_mut() {
            p["warm"] = json!("");
        }
        let f = flach(&menue(&b));
        assert!(hat(&f, "Pfad 2 waermt · embeddinggemma:300m"));
        assert!(!hat(&f, "Pfad 2  · embeddinggemma:300m"));
    }

    #[test]
    fn journal_erscheint_nur_wenn_der_dienst_ihn_liefert() {
        let ohne = flach(&menue(&laeuft()));
        assert!(
            !ohne
                .iter()
                .any(|z| z.as_deref().unwrap_or("").starts_with("Journal"))
        );

        let mut b = laeuft();
        if let Some(p) = b.ping.as_mut() {
            p["journal"] = json!({"head": "8f3a1c", "entries": 41});
        }
        let mit = flach(&menue(&b));
        assert!(hat(&mit, "Journal 8f3a1c · 41 Eintraege"));
    }

    #[test]
    fn jeder_zustand_erklaert_sich_selbst() {
        // Ohne diesen Satz liest VoiceOver bei einem Sechzehn-Punkt-Symbol nur
        // "Schaltflaeche", und ein Mensch ohne Klick gar nichts. Der Test haelt
        // fest, dass keiner der sieben Zustaende ohne Erklaerung bleibt und
        // dass alle mit demselben Wort anfangen — sonst ist im Protokoll nicht
        // zu erkennen, wer spricht.
        let alle = [
            Form::KeinDienst,
            Form::Startet,
            Form::Bereit,
            Form::Laeuft,
            Form::Wartet,
            Form::Angehalten,
            Form::Neustart,
        ];
        for f in alle {
            let h = f.hinweis();
            assert!(h.starts_with("RustDive · "), "Anfang fehlt: {h}");
            assert!(h.len() > 20, "zu knapp fuer eine Erklaerung: {h}");
        }
        // Die beiden Handlungszustaende muessen sagen, was zu tun ist.
        assert!(Form::Wartet.hinweis().contains("Freigabe"));
        assert!(Form::Neustart.hinweis().contains("Neustart"));
        // Und sie muessen sich voneinander unterscheiden, sonst ist einer
        // ueberfluessig.
        assert_ne!(Form::Wartet.hinweis(), Form::Neustart.hinweis());
    }
}
