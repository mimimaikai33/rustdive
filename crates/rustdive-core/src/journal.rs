//! Journal: was der Agent getan hat, in einer pruefbaren Kette.
//!
//! Der Zweck ist nicht Protokollierung im üblichen Sinn. Ein Protokoll
//! schreibt auf, was passiert ist; eine Kette beweist, dass niemand es
//! nachtraeglich geaendert hat. Das ist der Unterschied zwischen "laut Log
//! habe ich X gedrueckt" und "hier ist eine Folge von Eintraegen, deren
//! letzter Hash sich aus allen vorherigen ergibt".
//!
//! Warum das fuer ein Computer-Use-Werkzeug zaehlt: es handelt auf einem
//! fremden Schreibtisch mit den Rechten des Benutzers. Wer hinterher fragt
//! "warum liegt dieser Ordner im Papierkorb", soll eine Antwort bekommen,
//! die sich pruefen laesst — und nicht eine Textdatei, die jeder Bearbeiter
//! umschreiben kann, ohne dass es auffaellt.
//!
//! Aufbau:
//!
//! ```text
//! Eintrag (n):  seq | kind | payload | prev | hash
//! hash (n)  =  BLAKE3("entry.v1" || seq || kind || payload || prev)
//! prev (n)  =  hash (n-1),  prev(0) = [0; 32]
//! ```
//!
//! Eine Aenderung an Eintrag k bricht den Hash von k und damit alle folgenden.
//! Ein Entfernen von k bricht die Kette an k+1, weil dessen `prev` nicht mehr
//! passt. Ein Umsortieren bricht ebenfalls, weil `seq` mitgeht.
//!
//! Bewusst nicht hier: Schluessel und Signaturen. Eine Signatur beweist, wer
//! geschrieben hat; sie braucht einen Schluessel, den jemand verwahren muss.
//! Die Kette beweist, dass nach dem Schreiben nichts geaendert wurde. Das ist
//! die billigere und fuer diesen Zweck ausreichende Aussage — aber man sollte
//! sie nicht mit der anderen verwechseln.

use serde::{Deserialize, Serialize};

/// Was fuer ein Ereignis ein Eintrag festhaelt.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Kind {
    /// Eine Momentaufnahme wurde gelesen.
    Capture,
    /// Eine Entscheidung wurde getroffen.
    Decide,
    /// Eine Aktion wurde gesendet.
    Act,
    /// Die Nachbedingung wurde geprueft.
    Verify,
}

impl Kind {
    pub const fn tag(self) -> &'static str {
        match self {
            Kind::Capture => "capture",
            Kind::Decide => "decide",
            Kind::Act => "act",
            Kind::Verify => "verify",
        }
    }

    fn from_tag(s: &str) -> Option<Kind> {
        match s {
            "capture" => Some(Kind::Capture),
            "decide" => Some(Kind::Decide),
            "act" => Some(Kind::Act),
            "verify" => Some(Kind::Verify),
            _ => None,
        }
    }
}

/// Ein Eintrag der Kette.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    pub seq: u64,
    pub kind: String,
    /// Was passiert ist. Freie Form, weil ein Capture etwas anderes traegt als
    /// eine Aktion — aber immer deterministisch serialisiert, sonst waere der
    /// Hash nicht reproduzierbar.
    pub payload: String,
    /// Hash des vorherigen Eintrags, hexadezimal.
    pub prev: String,
    /// Hash dieses Eintrags, hexadezimal.
    pub hash: String,
}

impl Entry {
    pub fn kind_enum(&self) -> Option<Kind> {
        Kind::from_tag(&self.kind)
    }
}

/// Der Anfang der Kette: 32 Nullbytes.
pub fn root() -> String {
    hex(&[0u8; 32])
}

fn hex(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push_str(&format!("{b:02x}"));
    }
    s
}

/// Berechnet den Hash eines Eintrags.
///
/// Der Tag `entry.v1` ist Absicht: ohne ihn koennte ein spaeterer Umbau des
/// Formulars einen alten Eintrag zufaellig als gueltig erscheinen lassen.
pub fn entry_hash(seq: u64, kind: &str, payload: &str, prev: &str) -> String {
    let mut h = blake3::Hasher::new();
    h.update(b"entry.v1\0");
    h.update(&seq.to_le_bytes());
    h.update(b"\0");
    h.update(kind.as_bytes());
    h.update(b"\0");
    h.update(payload.as_bytes());
    h.update(b"\0");
    h.update(prev.as_bytes());
    hex(h.finalize().as_bytes())
}

/// Warum eine Kette nicht mehr stimmt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Broken {
    /// Die Folgenummer passt nicht zur Position.
    Sequence {
        position: usize,
        expected: u64,
        found: u64,
    },
    /// Der Eintrag verweist nicht auf seinen Vorgaenger.
    Link {
        position: usize,
        expected: String,
        found: String,
    },
    /// Der Hash des Eintrags passt nicht zu seinem Inhalt.
    Content { position: usize },
    /// Ein Eintrag hat eine unbekannte Art.
    UnknownKind { position: usize, found: String },
}

impl std::fmt::Display for Broken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Broken::Sequence {
                position,
                expected,
                found,
            } => write!(
                f,
                "Eintrag {position}: Folgenummer {found} statt {expected} — es fehlt einer oder die Reihenfolge wurde geaendert"
            ),
            Broken::Link {
                position,
                expected,
                found,
            } => write!(
                f,
                "Eintrag {position}: verweist auf {found} statt auf {expected} — ein Eintrag davor wurde entfernt oder ersetzt"
            ),
            Broken::Content { position } => write!(
                f,
                "Eintrag {position}: Inhalt passt nicht zu seinem Hash — er wurde nachtraeglich geaendert"
            ),
            Broken::UnknownKind { position, found } => {
                write!(f, "Eintrag {position}: unbekannte Art {found:?}")
            }
        }
    }
}

/// Eine Kette von Eintraegen.
#[derive(Debug, Clone, Default)]
pub struct Journal {
    entries: Vec<Entry>,
}

impl Journal {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    /// Der Hash des letzten Eintrags, oder der Anfangswert.
    pub fn head(&self) -> String {
        self.entries
            .last()
            .map(|e| e.hash.clone())
            .unwrap_or_else(root)
    }

    /// Haengt einen Eintrag an und gibt ihn zurueck.
    ///
    /// Verweigert, wenn die bisherige Kette schon gebrochen ist: ein Eintrag
    /// an eine kaputte Kette zu haengen wuerde die Kaputtheit mit einem
    /// gueltig aussehenden Hash ueberdecken.
    pub fn append(&mut self, kind: Kind, payload: impl Into<String>) -> Result<Entry, Broken> {
        if let Err(b) = self.verify() {
            return Err(b);
        }

        let seq = self.entries.len() as u64;
        let payload = payload.into();
        let prev = self.head();
        let hash = entry_hash(seq, kind.tag(), &payload, &prev);

        let entry = Entry {
            seq,
            kind: kind.tag().to_string(),
            payload,
            prev,
            hash,
        };
        self.entries.push(entry.clone());
        Ok(entry)
    }

    /// Prueft die ganze Kette.
    pub fn verify(&self) -> Result<(), Broken> {
        let mut prev = root();

        for (position, e) in self.entries.iter().enumerate() {
            let expected = position as u64;

            if e.seq != expected {
                return Err(Broken::Sequence {
                    position,
                    expected,
                    found: e.seq,
                });
            }
            if e.prev != prev {
                return Err(Broken::Link {
                    position,
                    expected: prev,
                    found: e.prev.clone(),
                });
            }
            if Kind::from_tag(&e.kind).is_none() {
                return Err(Broken::UnknownKind {
                    position,
                    found: e.kind.clone(),
                });
            }
            if entry_hash(e.seq, &e.kind, &e.payload, &e.prev) != e.hash {
                return Err(Broken::Content { position });
            }

            prev = e.hash.clone();
        }

        Ok(())
    }

    /// Liest eine Kette aus JSONL.
    ///
    /// Eine kaputte Zeile ist ein Fehler und wird nicht uebersprungen: wer
    /// eine Zeile nicht lesen kann, kann nicht behaupten, die Kette sei heil.
    pub fn from_jsonl(text: &str) -> Result<Journal, String> {
        let mut journal = Journal::new();

        for (i, line) in text.lines().enumerate() {
            let line = line.trim();
            if line.is_empty() {
                continue;
            }
            let entry: Entry = serde_json::from_str(line)
                .map_err(|e| format!("Zeile {}: {e}", i + 1))?;
            journal.entries.push(entry);
        }

        Ok(journal)
    }

    /// Schreibt die Kette als JSONL, eine Zeile je Eintrag.
    pub fn to_jsonl(&self) -> String {
        let mut out = String::new();
        for e in &self.entries {
            out.push_str(&serde_json::to_string(e).unwrap_or_default());
            out.push('\n');
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kette(n: usize) -> Journal {
        let mut j = Journal::new();
        for i in 0..n {
            j.append(Kind::Capture, format!("knoten {i}")).unwrap();
        }
        j
    }

    #[test]
    fn leere_kette_ist_gueltig_und_hat_den_anfangswert() {
        let j = Journal::new();
        assert!(j.verify().is_ok());
        assert_eq!(j.head(), root());
        assert!(j.is_empty());
    }

    #[test]
    fn eintraege_haengen_sich_richtig_aneinander() {
        let j = kette(3);
        assert!(j.verify().is_ok());
        assert_eq!(j.entries()[0].prev, root());
        assert_eq!(j.entries()[1].prev, j.entries()[0].hash);
        assert_eq!(j.entries()[2].prev, j.entries()[1].hash);
        assert_eq!(j.head(), j.entries()[2].hash);
    }

    #[test]
    fn gleicher_inhalt_ergibt_gleiche_kette() {
        // Sonst waere ein Replay nicht vergleichbar.
        assert_eq!(kette(4).to_jsonl(), kette(4).to_jsonl());
    }

    #[test]
    fn geaenderter_inhalt_wird_erkannt() {
        let mut j = kette(3);
        // Der Eintrag behaelt Folgenummer und Vorgaenger, nur der Inhalt
        // weicht ab. Genau so sieht eine nachtraegliche Aenderung aus, die
        // niemand bemerken soll.
        j.entries[1].payload = "etwas anderes".into();
        assert_eq!(j.verify(), Err(Broken::Content { position: 1 }));
    }

    #[test]
    fn entfernter_eintrag_wird_erkannt() {
        let mut j = kette(3);
        j.entries.remove(1);
        let r = j.verify();
        assert!(r.is_err());
        // Entweder Folgenummer oder Verweis — beides ist ein Bruch.
        match r.unwrap_err() {
            Broken::Sequence { .. } | Broken::Link { .. } => {}
            other => panic!("falscher Bruch: {other}"),
        }
    }

    #[test]
    fn umsortieren_wird_erkannt() {
        let mut j = kette(3);
        j.entries.swap(0, 2);
        assert!(j.verify().is_err());
    }

    #[test]
    fn unbekannte_art_wird_erkannt() {
        let mut j = kette(1);
        j.entries[0].kind = "zauberei".into();
        assert!(matches!(
            j.verify(),
            Err(Broken::UnknownKind { .. })
        ));
    }

    #[test]
    fn an_eine_kaputte_kette_wird_nicht_angehaengt() {
        let mut j = kette(2);
        j.entries[0].payload = "geaendert".into();
        assert!(j.append(Kind::Act, "sollte nicht gehen").is_err());
        assert_eq!(j.len(), 2, "kein Eintrag darf dazugekommen sein");
    }

    #[test]
    fn jsonl_erhaelt_die_kette() {
        let j = kette(3);
        let text = j.to_jsonl();
        let back = Journal::from_jsonl(&text).expect("lesbar");
        assert_eq!(back.len(), 3);
        assert!(back.verify().is_ok());
        assert_eq!(back.head(), j.head());
        assert_eq!(back.to_jsonl(), text);
    }

    #[test]
    fn eine_kaputte_zeile_ist_ein_fehler_und_wird_nicht_uebersprungen() {
        assert!(Journal::from_jsonl("{\"seq\":0}\nunsinn\n").is_err());
    }

    #[test]
    fn leere_zeilen_stoeren_nicht() {
        let j = Journal::from_jsonl("\n\n").expect("leer");
        assert!(j.is_empty());
    }

    #[test]
    fn eine_zeile_mit_gueltigem_json_aber_falschem_hash_wird_erkannt() {
        let j = kette(2);
        let mut text = j.to_jsonl();
        text = text.replace("\"knoten 0\"", "\"knoten X\"");
        let back = Journal::from_jsonl(&text).expect("lesbar");
        assert!(back.verify().is_err(), "geaenderter Inhalt muss auffallen");
    }

    #[test]
    fn verschiedene_arten_brechen_die_kette_nicht() {
        let mut j = Journal::new();
        j.append(Kind::Capture, "a").unwrap();
        j.append(Kind::Decide, "b").unwrap();
        j.append(Kind::Act, "c").unwrap();
        j.append(Kind::Verify, "d").unwrap();
        assert!(j.verify().is_ok());
        assert_eq!(j.entries()[2].kind_enum(), Some(Kind::Act));
    }

    #[test]
    fn die_folgenummer_geht_in_den_hash_ein() {
        // Zwei Eintraege mit gleichem Inhalt an verschiedener Stelle duerfen
        // nicht denselben Hash haben, sonst liesse sich einer durch den
        // anderen ersetzen.
        let h0 = entry_hash(0, "capture", "x", &root());
        let h1 = entry_hash(1, "capture", "x", &root());
        assert_ne!(h0, h1);
    }
}
