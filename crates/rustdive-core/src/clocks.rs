//! Sechs Uhren je Aktion, als Dauern — und das Urteil, das daraus eine Sperre macht.
//!
//! Freefall misst sechs Phasen je Aktion (`src/freefall/clock.py`) und druckt sie
//! als Tabelle (`freefall replay`, `brain/loop.py::timing_table`). Das ist die
//! halbe Kette: es zeigt, wie lange etwas gedauert hat, und entscheidet nichts.
//! Ein Lauf gilt hier erst als fertig, wenn er (a) die aufgezeichnete Wirkung
//! reproduziert und (b) nicht langsamer ist. Dieses Modul liefert (b): Dauern,
//! Anteile, eine Zeile JSONL je Aktion und ein benanntes Urteil gegen ein
//! vorher deklariertes Budget.
//!
//! Vier Entscheidungen, die den Rest erklaeren:
//!
//! 1. **Dauern, keine Zeitstempel.** Freefall speichert Marks (Sekunden seit
//!    Sitzungsstart) und rechnet daraus. Wir speichern die Differenz in
//!    Mikrosekunden: sie ist ohne die Uhr des Erzeugers addierbar und ueberlebt
//!    dessen Prozessende. Eine Zahl, die man nur mit dem Nullpunkt ihres
//!    Erzeugers lesen kann, ist keine Messung, sondern ein Verweis.
//! 2. **Ein Budget wird nicht geraten, sondern deklariert.** [`Budget`] hat
//!    bewusst kein `Default`. Das Budget kommt aus dem Pfad, den der Lauf
//!    *vorher* angemeldet hat, nicht aus dem Pfad, den hinterher die Messung
//!    zeigt — sonst waere jede Ueberschreitung im Nachhinein wegerklaert
//!    ("das war ja der VLM-Pfad").
//! 3. **`sum_us` ist nicht die TTFA.** Freefall definiert seine Gesamtzeit als
//!    `frame_t -> dispatched_t`; `app_response` und `feedback` liegen dahinter
//!    und zaehlen dort nicht hinein. [`Clocks::to_dispatch_us`] bildet genau
//!    dieses Praefix ab, damit zwei Tabellen ueberhaupt vergleichbar sind.
//!    Eine Stelle weicht ab und muss beim Vergleich bekannt sein: Freefalls
//!    `inference` endet beim ersten Token, ihre Zeile `line` laeuft bis zum
//!    Ende des Kommandos und steckt in keinem ihrer sechs Werte. Unser
//!    `inference_us` umfasst die ganze Modellstufe (erste Antwort bis
//!    Kommandozeile fertig), also `inference + line` dort. Wer die Spalten
//!    nebeneinander legt, muss diese zwei addieren — sonst sieht unser Wert
//!    groesser aus als er ist.
//! 4. **Eine Phase gehoert nicht uns.** `app_response_us` ist die Zeit, die
//!    eine fremde App zum Zeichnen braucht. Ihr Budget ist absichtlich weit und
//!    wird berichtet, nicht optimiert. Ein enges Budget auf einer Groesse, die
//!    man nicht beeinflussen kann, erzeugt Fehlalarme, und ein Gate, das oft
//!    falsch anschlaegt, wird abgeschaltet — dann ist es weg.
//!
//! Zwei Gates, zwei Aufgaben, nicht verwechseln: die drei `Budget`-Konstanten
//! fangen einen **Pfadwechsel** (der Tiny-Pfad ist heimlich der VLM-Pfad
//! geworden). [`Budget::from_records`] faengt eine **Verschlechterung** gegen
//! den aufgezeichneten Lauf. Ein Budget, das genau auf der Obergrenze des
//! eigenen Pfades sitzt, kann von Natur aus nicht anspringen — das ist kein
//! Fehler, sondern der Unterschied zwischen Plausibilitaets- und Regressionsgate.
//!
//! Die JSONL-Zeile wird handgeschrieben statt ueber `serde` abgeleitet: sie
//! entsteht im heissen Pfad (eine je Aktion), und eine Ableitung waere die
//! einzige Stelle, an der ein Feldname unbemerkt wandern kann. Die
//! Feldreihenfolge ist fest, damit `diff` zweier Laeufe zeilenweise lesbar
//! bleibt; `diff` ist der Schritt zwischen `record` und `gate`. `serde_json`
//! prueft im Test gegen, dass die Zeile gueltiges JSON ist — dieselbe Rolle,
//! die in Freefall das JSON Schema in `protocol/` fuer jede Implementierung
//! spielt.

use std::fmt::Write as _;

use crate::gate::Decision;

/// Die sechs Phasen einer Aktion, in der Reihenfolge des Ablaufs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Phase {
    /// Neuesten Zustand lesen (bei uns: AX-Knoten, kein Bild).
    Observation,
    /// Anfrage auf den Weg bringen. Im Prozess, also nahe null.
    Transport,
    /// Modellstufe: erste Antwort bis Kommandozeile fertig. Ohne Modellaufruf
    /// nur die Entscheidungszeit des Gates.
    Inference,
    /// Ereignis posten, inklusive Gate und Risikoentscheidung.
    Dispatch,
    /// Die fremde App hat sichtbar reagiert.
    AppResponse,
    /// Neuer Zustand gelesen, Nachbedingung geprueft.
    Feedback,
}

impl Phase {
    /// Alle sechs, in Ablaufreihenfolge.
    pub const ALL: [Phase; 6] = [
        Phase::Observation,
        Phase::Transport,
        Phase::Inference,
        Phase::Dispatch,
        Phase::AppResponse,
        Phase::Feedback,
    ];

    pub const fn index(self) -> usize {
        match self {
            Phase::Observation => 0,
            Phase::Transport => 1,
            Phase::Inference => 2,
            Phase::Dispatch => 3,
            Phase::AppResponse => 4,
            Phase::Feedback => 5,
        }
    }

    /// Der Name, unter dem ein Befund gemeldet wird. Stabil, ASCII, greppbar.
    ///
    /// Ein Befund ohne Namen ist ein stiller Wert; deshalb steht dieser Name
    /// sowohl im Urteil als auch in der JSONL-Zeile.
    pub const fn name(self) -> &'static str {
        match self {
            Phase::Observation => "beobachtung",
            Phase::Transport => "transport",
            Phase::Inference => "modell",
            Phase::Dispatch => "absenden",
            Phase::AppResponse => "app-reaktion",
            Phase::Feedback => "rueckmeldung",
        }
    }

    /// Kurzform fuer die Tabelle. Dieselben Kuerzel wie in Freefalls `replay`
    /// (obs, net, inf, disp, app, fb), damit zwei Tabellen nebeneinander lesbar
    /// sind, ohne dass jemand eine Spalte umdenken muss.
    pub const fn short(self) -> &'static str {
        match self {
            Phase::Observation => "obs",
            Phase::Transport => "net",
            Phase::Inference => "inf",
            Phase::Dispatch => "disp",
            Phase::AppResponse => "app",
            Phase::Feedback => "fb",
        }
    }
}

/// Die sechs Dauern einer Aktion, in Mikrosekunden.
///
/// `u64` und nicht `u64`-Sekunden, weil die Phasen, um die es hier geht,
/// zwischen 200 us und 1 s liegen; in Millisekunden waere der Makro-Pfad
/// durchgehend 0.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Clocks {
    pub observation_us: u64,
    pub transport_us: u64,
    pub inference_us: u64,
    pub dispatch_us: u64,
    pub app_response_us: u64,
    pub feedback_us: u64,
}

impl Clocks {
    /// Alle sechs auf null. Ein vollstaendig nulliger Satz ist ein gueltiger
    /// Satz: er entsteht, wenn eine Aktion im Trockenlauf nichts angefasst hat.
    pub const ZERO: Clocks = Clocks {
        observation_us: 0,
        transport_us: 0,
        inference_us: 0,
        dispatch_us: 0,
        app_response_us: 0,
        feedback_us: 0,
    };

    pub const fn get(&self, phase: Phase) -> u64 {
        match phase {
            Phase::Observation => self.observation_us,
            Phase::Transport => self.transport_us,
            Phase::Inference => self.inference_us,
            Phase::Dispatch => self.dispatch_us,
            Phase::AppResponse => self.app_response_us,
            Phase::Feedback => self.feedback_us,
        }
    }

    /// Die ganze Schleife: Beobachtung bis Rueckmeldung.
    ///
    /// Nicht die Zahl, gegen die ein Fremdsystem verglichen wird — dafuer ist
    /// [`Clocks::to_dispatch_us`] da. Diese Summe beantwortet die andere
    /// Frage: wie viel Zeit der Durchlauf insgesamt gebunden hat.
    pub const fn sum_us(&self) -> u64 {
        self.observation_us
            + self.transport_us
            + self.inference_us
            + self.dispatch_us
            + self.app_response_us
            + self.feedback_us
    }

    /// Das Praefix, das als Reaktionszeit zaehlt: bis das Ereignis beim System
    /// ist. Entspricht Freefalls `total` (`frame_t -> dispatched_t`).
    ///
    /// `app_response` und `feedback` fehlen hier absichtlich: sie messen, ob
    /// die Wirkung eingetreten ist, nicht wie schnell reagiert wurde. Wer sie
    /// mitzaehlt, vergleicht eine andere Groesse und nennt sie gleich.
    pub const fn to_dispatch_us(&self) -> u64 {
        self.observation_us + self.transport_us + self.inference_us + self.dispatch_us
    }

    /// Anteil einer Phase in Prozent, als Fliesskomma.
    ///
    /// Ein leerer Satz ergibt 0.0 und nicht `NaN`: die Summe ist dann null,
    /// und eine Division durch null ist hier kein Sonderfall, den man dem
    /// Aufrufer ueberlaesst.
    pub fn share(&self, phase: Phase) -> f64 {
        let total = self.sum_us();
        if total == 0 {
            return 0.0;
        }
        self.get(phase) as f64 * 100.0 / total as f64
    }

    /// Anteile als ganze Prozent, die **exakt** auf 100 summieren.
    ///
    /// Gerundete Anteile, die 101 ergeben, sind kein Schoenheitsfehler: sie
    /// sind der Beweis, dass die Anzeige nicht die Messung ist. Hier wird
    /// deshalb mit dem Restverfahren verteilt (groesste Reste zuerst, bei
    /// Gleichstand niedrigerer Index), rein ganzzahlig, ohne Fliesskomma.
    pub fn shares_whole(&self) -> [u8; 6] {
        let total = self.sum_us();
        let mut out = [0u8; 6];
        if total == 0 {
            return out;
        }
        let total = u128::from(total);
        let mut rest = [0u128; 6];
        let mut given: u32 = 0;
        for (i, phase) in Phase::ALL.iter().enumerate() {
            let scaled = u128::from(self.get(*phase)) * 100;
            out[i] = (scaled / total) as u8;
            rest[i] = scaled % total;
            given += u32::from(out[i]);
        }
        let mut order = [0usize, 1, 2, 3, 4, 5];
        order.sort_by(|a, b| rest[*b].cmp(&rest[*a]).then(a.cmp(b)));
        for i in order.iter().take(100u32.saturating_sub(given) as usize) {
            out[*i] = out[*i].saturating_add(1);
        }
        out
    }

    /// Urteil gegen ein deklariertes Budget. Eine Ueberschreitung ist ein
    /// Befund mit Namen, kein stiller Wert.
    pub fn verdict(&self, budget: &Budget) -> Verdict {
        let mut findings = Vec::new();
        for phase in Phase::ALL {
            let actual_us = self.get(phase);
            let budget_us = budget.get(phase);
            // Gleichstand ist im Budget. Ein Budget ist eine Grenze, keine
            // Zielmarke; wer `>=` schreibt, meldet jede Messung als Befund,
            // die genau die Grenze trifft, und das ist Willkuer.
            if actual_us > budget_us {
                findings.push(Finding {
                    phase,
                    budget_us,
                    actual_us,
                });
            }
        }
        Verdict { findings }
    }
}

/// Ein deklariertes Budget je Phase, in Mikrosekunden.
///
/// Kein `Default` mit Absicht: ein Budget, das man nicht hinschreiben muss,
/// wird nicht gewaehlt, sondern geerbt — und dann weiss niemand, gegen was
/// gemessen wurde.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Budget {
    pub observation_us: u64,
    pub transport_us: u64,
    pub inference_us: u64,
    pub dispatch_us: u64,
    pub app_response_us: u64,
    pub feedback_us: u64,
}

impl Budget {
    /// Pfad ohne Modellaufruf: Makro-Treffer oder AX-Heuristik.
    ///
    /// `dispatch_us` ist nicht frei gewaehlt: `InputSink::cancel` verspricht in
    /// `seam.rs`, in unter 10 ms zu greifen. Kostet das Absenden allein schon
    /// mehr als die Haelfte davon, ist das Versprechen nicht mehr haltbar.
    pub const LOCAL: Budget = Budget {
        observation_us: 10_000,
        transport_us: 2_000,
        inference_us: 200,
        dispatch_us: 5_000,
        app_response_us: 120_000,
        feedback_us: 20_000,
    };

    /// Tiny-LM-Pfad.
    pub const TINY: Budget = Budget {
        inference_us: 300_000,
        ..Budget::LOCAL
    };

    /// VLM-Pfad.
    pub const VLM: Budget = Budget {
        inference_us: 1_200_000,
        ..Budget::LOCAL
    };

    pub const fn get(&self, phase: Phase) -> u64 {
        match phase {
            Phase::Observation => self.observation_us,
            Phase::Transport => self.transport_us,
            Phase::Inference => self.inference_us,
            Phase::Dispatch => self.dispatch_us,
            Phase::AppResponse => self.app_response_us,
            Phase::Feedback => self.feedback_us,
        }
    }

    /// Budget aus aufgezeichneten Laeufen: p95 je Phase plus Zuschlag.
    ///
    /// Das ist das Regressionsgate der Kette `profile -> record -> diff ->
    /// bench -> gate`: der naechste Lauf darf nicht langsamer sein als der
    /// aufgezeichnete, plus eine benannte Toleranz. `slack_permille` ist die
    /// Toleranz in Promille (100 = zehn Prozent).
    ///
    /// Verfahren: Nearest-Rank-p95, also der kleinste aufgezeichnete Wert,
    /// unter dem mindestens 95 Prozent der Laeufe liegen. Bei weniger als 20
    /// Laeufen *ist* dieser Wert das Maximum — das ist keine Eigenschaft des
    /// Verfahrens, sondern eine Eigenschaft der Stichprobe, und deshalb steht
    /// es hier und nicht im Kopf des Lesers.
    ///
    /// `None` bei leerer Aufzeichnung: aus null Messungen laesst sich kein
    /// Budget ableiten, und ein Budget von null wuerde jede Aktion als Befund
    /// melden.
    pub fn from_records(runs: &[Clocks], slack_permille: u32) -> Option<Budget> {
        if runs.is_empty() {
            return None;
        }
        let pick = |f: fn(&Clocks) -> u64| -> u64 {
            let mut values: Vec<u64> = runs.iter().map(f).collect();
            values.sort_unstable();
            let rank = (95 * values.len()).div_ceil(100);
            let base = values[rank.saturating_sub(1)];
            let slack = 1000 + u64::from(slack_permille);
            (u128::from(base) * u128::from(slack) / 1000) as u64
        };
        Some(Budget {
            observation_us: pick(|c| c.observation_us),
            transport_us: pick(|c| c.transport_us),
            inference_us: pick(|c| c.inference_us),
            dispatch_us: pick(|c| c.dispatch_us),
            app_response_us: pick(|c| c.app_response_us),
            feedback_us: pick(|c| c.feedback_us),
        })
    }
}

/// Eine Phase, die ihr Budget ueberschritten hat.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Finding {
    pub phase: Phase,
    pub budget_us: u64,
    pub actual_us: u64,
}

impl Finding {
    /// Wird nur fuer tatsaechliche Ueberschreitungen gebaut, deshalb genuegt
    /// die Differenz ohne Vorzeichenpruefung.
    pub const fn overrun_us(&self) -> u64 {
        self.actual_us - self.budget_us
    }

    /// Der Satz, den ein Mensch liest. Enthaelt den Namen der Phase, den
    /// gemessenen Wert, das Budget und die Differenz — vier Zahlen, damit
    /// niemand nachrechnen muss, ob es knapp war.
    pub fn describe(&self) -> String {
        format!(
            "{}: {} us > {} us (ueberzogen um {} us)",
            self.phase.name(),
            self.actual_us,
            self.budget_us,
            self.overrun_us()
        )
    }
}

/// Das Urteil ueber einen Satz Dauern.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Verdict {
    findings: Vec<Finding>,
}

impl Verdict {
    pub fn is_ok(&self) -> bool {
        self.findings.is_empty()
    }

    pub fn findings(&self) -> &[Finding] {
        &self.findings
    }

    /// Die Namen der ueberschrittenen Phasen, in Ablaufreihenfolge.
    pub fn names(&self) -> Vec<&'static str> {
        self.findings.iter().map(|f| f.phase.name()).collect()
    }

    /// Ein Satz fuer die Anzeige. Leer heisst nicht "gut", sondern "kein
    /// Befund" — der Unterschied steht im Aufrufer, nicht hier.
    pub fn summary(&self) -> String {
        if self.findings.is_empty() {
            return "im Budget".to_string();
        }
        self.findings
            .iter()
            .map(Finding::describe)
            .collect::<Vec<_>>()
            .join("; ")
    }
}

/// Was nach der Aktion herauskam.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// Nachbedingung erfuellt.
    Ok,
    /// Nachbedingung verletzt. Ein Befund, kein Absturz.
    Failed,
    /// Abgebrochen, etwa durch den Menschen ueber den KillSwitch.
    Aborted,
}

impl Outcome {
    pub const fn tag(self) -> &'static str {
        match self {
            Outcome::Ok => "ok",
            Outcome::Failed => "fehlgeschlagen",
            Outcome::Aborted => "abgebrochen",
        }
    }
}

/// Eine Aktion, wie sie in die Aufzeichnung geht.
///
/// Geliehen statt besessen: die Zeile wird geschrieben und vergessen, und eine
/// Kopie je Aktion waere Rauschen im Speicherprofil eines Werkzeugs, das mit
/// 8,9 MB RSS antritt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Record<'a> {
    pub action: &'a str,
    pub target: &'a str,
    /// Die Entscheidung des Gates, nicht ihr Text: eine neue Variante dort
    /// bricht hier die Uebersetzung, statt still eine unbekannte Zeichenkette
    /// in die Aufzeichnung zu schreiben.
    pub decision: Decision,
    pub clocks: Clocks,
    pub outcome: Outcome,
}

impl Record<'_> {
    /// Eine Zeile JSONL, ohne Zeilenumbruch — den setzt der Aufrufer.
    ///
    /// Sie traegt neben den sechs Dauern auch das Budget und das Urteil. Das
    /// ist Absicht: nur so kann ein Dritter das Gate auf der Aufzeichnung
    /// erneut laufen lassen, ohne unsere Konstanten zu kennen. Eine
    /// Aufzeichnung, die sich nur mit dem Code ihres Erzeugers pruefen laesst,
    /// ist ein Log.
    pub fn to_jsonl(&self, budget: &Budget) -> String {
        let verdict = self.clocks.verdict(budget);
        let mut s = String::with_capacity(320);

        s.push_str("{\"v\":1,\"action\":");
        push_json_str(&mut s, self.action);
        s.push_str(",\"target\":");
        push_json_str(&mut s, self.target);
        s.push_str(",\"decision\":");
        push_json_str(&mut s, self.decision.tag());

        // Feste Reihenfolge, siehe Modulkopf: `diff` zwischen zwei Laeufen
        // soll zeilenweise lesbar bleiben.
        for phase in Phase::ALL {
            let _ = write!(s, ",\"{}_us\":{}", phase.short(), self.clocks.get(phase));
        }
        let _ = write!(s, ",\"sum_us\":{}", self.clocks.sum_us());
        let _ = write!(s, ",\"to_dispatch_us\":{}", self.clocks.to_dispatch_us());

        s.push_str(",\"outcome\":");
        push_json_str(&mut s, self.outcome.tag());

        s.push_str(",\"budget\":");
        push_json_str(&mut s, if verdict.is_ok() { "ok" } else { "ueberzogen" });

        s.push_str(",\"findings\":[");
        for (i, name) in verdict.names().iter().enumerate() {
            if i > 0 {
                s.push(',');
            }
            push_json_str(&mut s, name);
        }
        s.push(']');

        s.push_str(",\"budget_us\":{");
        for (i, phase) in Phase::ALL.iter().enumerate() {
            if i > 0 {
                s.push(',');
            }
            let _ = write!(s, "\"{}\":{}", phase.short(), budget.get(*phase));
        }
        s.push_str("}}");
        s
    }
}

/// Schreibt einen String als JSON-String, maskiert.
///
/// Handgeschrieben heisst nicht naiv: ein AX-Label ist Text aus einer fremden
/// App und enthaelt Anfuehrungszeichen, Backslashes und Zeilenumbrueche. Eine
/// Zeile, die daran zerbricht, faellt nicht auf — sie ist einfach eine Zeile
/// weniger, und die Aufzeichnung ist still kuerzer.
fn push_json_str(out: &mut String, value: &str) {
    out.push('"');
    for c in value.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            // Alles unter 0x20 ist in JSON nicht erlaubt, roh schon gar nicht.
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

#[cfg(test)]
mod tests {
    use super::*;

    fn local() -> Budget {
        Budget::LOCAL
    }

    fn sample() -> Clocks {
        Clocks {
            observation_us: 3_000,
            transport_us: 200,
            inference_us: 0,
            dispatch_us: 1_800,
            app_response_us: 25_000,
            feedback_us: 4_000,
        }
    }

    fn record() -> Record<'static> {
        Record {
            action: "click",
            target: "AXButton#4711",
            decision: Decision::Allow,
            clocks: sample(),
            outcome: Outcome::Ok,
        }
    }

    #[test]
    fn summe_ist_die_summe_der_sechs() {
        let c = sample();
        assert_eq!(c.sum_us(), (3_000 + 200) + 1_800 + 25_000 + 4_000);
        assert_eq!(c.sum_us(), 34_000);
    }

    #[test]
    fn anteile_summe_auf_hundert() {
        let c = sample();
        let total: f64 = Phase::ALL.iter().map(|p| c.share(*p)).sum();
        assert!(
            (total - 100.0).abs() < 1e-6,
            "Anteile summieren auf {total}, nicht auf 100"
        );
    }

    #[test]
    fn ganze_anteile_summe_genau_auf_hundert() {
        // Drei gleiche Phasen: 33,33 Prozent je Phase summieren sich als
        // gerundete Zahlen auf 99. Das Restverfahren muss die fehlende
        // Einheit genau einmal vergeben.
        let c = Clocks {
            observation_us: 1,
            transport_us: 1,
            inference_us: 1,
            ..Clocks::ZERO
        };
        let whole = c.shares_whole();
        assert_eq!(whole.iter().map(|v| u32::from(*v)).sum::<u32>(), 100);
        assert_eq!(whole, [34, 33, 33, 0, 0, 0]);

        // Und mit ungleichen Werten, die keine glatten Prozent ergeben.
        let c = sample();
        let whole = c.shares_whole();
        assert_eq!(whole.iter().map(|v| u32::from(*v)).sum::<u32>(), 100);
    }

    #[test]
    fn nullwerte_ergeben_keine_division_durch_null() {
        let c = Clocks::ZERO;
        assert_eq!(c.sum_us(), 0);
        assert_eq!(c.share(Phase::Observation), 0.0);
        assert!(!c.share(Phase::Feedback).is_nan());
        assert!(!c.share(Phase::Inference).is_infinite());
        assert_eq!(c.shares_whole(), [0; 6]);
        assert!(c.verdict(&local()).is_ok(), "null ist im Budget");
    }

    #[test]
    fn ueberschreitung_wird_mit_namen_gemeldet() {
        let c = Clocks {
            dispatch_us: 9_000,
            ..Clocks::ZERO
        };
        let v = c.verdict(&local());
        assert!(!v.is_ok());
        assert_eq!(v.names(), vec!["absenden"]);
        assert_eq!(v.findings()[0].overrun_us(), 4_000);
        assert!(v.summary().contains("absenden"), "{}", v.summary());
        assert!(v.summary().contains("ueberzogen"), "{}", v.summary());
    }

    #[test]
    fn genau_am_budget_ist_kein_befund() {
        let c = Clocks {
            dispatch_us: Budget::LOCAL.dispatch_us,
            ..Clocks::ZERO
        };
        assert!(c.verdict(&local()).is_ok(), "die Grenze ist im Budget");
        let c = Clocks {
            dispatch_us: Budget::LOCAL.dispatch_us + 1,
            ..Clocks::ZERO
        };
        assert!(
            !c.verdict(&local()).is_ok(),
            "ein us darueber ist ein Befund"
        );
    }

    #[test]
    fn gleichstand_bleibt_im_budget_und_mehrere_befunde_kommen_in_ablaufreihenfolge() {
        let c = Clocks {
            inference_us: 500,
            dispatch_us: 6_000,
            feedback_us: 30_000,
            ..Clocks::ZERO
        };
        let v = c.verdict(&local());
        assert_eq!(v.names(), vec!["modell", "absenden", "rueckmeldung"]);
    }

    #[test]
    fn gleiche_summe_verschiedene_phasen_verschiedenes_urteil() {
        // Der Kern des Ganzen: zwei Aktionen mit identischer Gesamtdauer sind
        // nicht gleich gut. Wer nur die Summe prueft, sieht hier zweimal 6 ms;
        // wer die Phasen prueft, sieht einmal ein Problem beim Absenden und
        // einmal beim Modell.
        let im_budget = Clocks {
            observation_us: 3_000,
            dispatch_us: 3_000,
            ..Clocks::ZERO
        };
        let zu_langsam = Clocks {
            observation_us: 1_000,
            inference_us: 5_000,
            ..Clocks::ZERO
        };
        assert_eq!(im_budget.sum_us(), zu_langsam.sum_us());
        assert!(im_budget.verdict(&local()).is_ok());
        let v = zu_langsam.verdict(&local());
        assert!(!v.is_ok());
        assert_eq!(v.names(), vec!["modell"]);
    }

    #[test]
    fn ttfa_endet_am_absenden() {
        let c = sample();
        assert_eq!(c.to_dispatch_us(), 5_000);
        // Die beiden nachgelagerten Phasen duerfen die Reaktionszeit nicht
        // aufblaehen, sonst vergleichen wir eine andere Groesse.
        assert!(c.sum_us() > c.to_dispatch_us());
        let langsam_gezeichnet = Clocks {
            app_response_us: 900_000,
            ..c
        };
        assert_eq!(langsam_gezeichnet.to_dispatch_us(), c.to_dispatch_us());
    }

    #[test]
    fn jsonl_ist_gueltiges_json_mit_allen_feldern() {
        let line = record().to_jsonl(&local());
        assert!(!line.contains('\n'), "eine Zeile ist eine Zeile");
        let v: serde_json::Value = serde_json::from_str(&line).expect("gueltiges JSON");
        assert_eq!(v["v"], 1);
        assert_eq!(v["action"], "click");
        assert_eq!(v["target"], "AXButton#4711");
        assert_eq!(v["decision"], Decision::Allow.tag());
        assert_eq!(v["obs_us"], 3_000);
        assert_eq!(v["net_us"], 200);
        assert_eq!(v["inf_us"], 0);
        assert_eq!(v["disp_us"], 1_800);
        assert_eq!(v["app_us"], 25_000);
        assert_eq!(v["fb_us"], 4_000);
        assert_eq!(v["sum_us"], 34_000);
        assert_eq!(v["to_dispatch_us"], 5_000);
        assert_eq!(v["outcome"], "ok");
        assert_eq!(v["budget"], "ok");
        assert_eq!(v["findings"].as_array().expect("Feld").len(), 0);
        for phase in Phase::ALL {
            assert_eq!(v["budget_us"][phase.short()], Budget::LOCAL.get(phase));
        }
    }

    #[test]
    fn jsonl_maskiert_zeichen_im_ziel() {
        // Ein Label aus einer fremden App: Anfuehrungszeichen, Backslash,
        // Zeilenumbruch, Umlaut. Alle vier muessen die Zeile ueberleben.
        let label = "Speichern \"unter\" \\ neu\nZeile\u{0007}ä";
        let r = Record {
            target: label,
            ..record()
        };
        let line = r.to_jsonl(&local());
        let v: serde_json::Value = serde_json::from_str(&line).expect("gueltiges JSON");
        assert_eq!(v["target"], label, "Ziel muss unveraendert zurueckkommen");
        assert!(
            !line.contains('\n'),
            "der Umbruch darf nicht roh drinstehen"
        );
    }

    #[test]
    fn jsonl_nennt_die_ueberzogene_phase() {
        let r = Record {
            clocks: Clocks {
                dispatch_us: 9_000,
                ..Clocks::ZERO
            },
            outcome: Outcome::Failed,
            ..record()
        };
        let line = r.to_jsonl(&local());
        let v: serde_json::Value = serde_json::from_str(&line).expect("gueltiges JSON");
        assert_eq!(v["budget"], "ueberzogen");
        assert_eq!(v["outcome"], "fehlgeschlagen");
        let names: Vec<&str> = v["findings"]
            .as_array()
            .expect("Feld")
            .iter()
            .map(|n| n.as_str().expect("Name"))
            .collect();
        assert_eq!(names, vec!["absenden"]);
        assert!(
            line.contains("\"disp_us\":9000"),
            "die Zahl steht in der Zeile"
        );
    }

    #[test]
    fn budget_aus_aufzeichnung_ist_p95_plus_zuschlag() {
        let runs: Vec<Clocks> = (1..=20)
            .map(|i| Clocks {
                dispatch_us: i * 1_000,
                ..Clocks::ZERO
            })
            .collect();
        // p95 von 1..20 (ms 1000..20000) ist 19000; zehn Prozent Zuschlag
        // ergeben 20900 us.
        let b = Budget::from_records(&runs, 100).expect("Budget");
        assert_eq!(b.dispatch_us, 20_900);
        assert_eq!(b.observation_us, 0, "eine Phase ohne Messung bleibt null");
    }

    #[test]
    fn leere_aufzeichnung_hat_kein_budget() {
        assert!(Budget::from_records(&[], 100).is_none());
    }

    #[test]
    fn budget_aus_aufzeichnung_faengt_eine_verschlechterung() {
        let alt: Vec<Clocks> = (0..20)
            .map(|_| Clocks {
                dispatch_us: 2_000,
                ..Clocks::ZERO
            })
            .collect();
        let b = Budget::from_records(&alt, 100).expect("Budget");
        assert!(alt[0].verdict(&b).is_ok());
        let neu = Clocks {
            dispatch_us: 2_500,
            ..Clocks::ZERO
        };
        assert!(
            !neu.verdict(&b).is_ok(),
            "25 Prozent langsamer ist ein Befund"
        );
    }
}
