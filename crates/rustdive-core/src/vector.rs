//! Aehnlichkeit und Konfidenz fuer Pfad 2.
//!
//! Die Messung, die diesen Pfad begruendet: ein 300-Millionen-Parameter-
//! Embedding-Modell beantwortet die Frage "welcher Knoten passt zum Ziel"
//! mit 10 von 10 Treffern, waehrend ein 1,7-Milliarden-Generierungsmodell
//! 6 bis 7 von 10 schafft. Der Grund ist die Aufgabenart: die Frage ist
//! Retrieval, nicht Generierung. Es gibt nichts zu formulieren, nur zu
//! vergleichen — und Vergleichen kostet keinen Dekodierschritt.
//!
//! Deshalb steht hier bewusst keine Arithmetik, die ein Modell braucht,
//! sondern nur das, was unabhaengig davon richtig bleibt: Cosinus, Rangfolge
//! und die Entscheidung, wann ein Ergebnis zu knapp ist, um zu handeln.
//!
//! Zahlformate: gerechnet wird in `f64`, gespeichert in `f32`. Ein Skalar-
//! produkt ueber 768 Dimensionen in `f32` verliert genug Stellen, dass zwei
//! fast gleiche Kandidaten die Reihenfolge tauschen — und dann klickt der
//! Agent daneben.

use serde::{Deserialize, Serialize};

/// Ein Vektor mit Kosinus-Aehnlichkeit.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Embedding(pub Vec<f32>);

impl Embedding {
    pub fn dim(&self) -> usize {
        self.0.len()
    }

    /// Cosinus gegen einen anderen Vektor.
    ///
    /// Rueckgabe 0.0 statt NaN, wenn ein Vektor leer ist, die Dimensionen
    /// nicht passen oder einer der beiden die Laenge 0 hat. Ein NaN wuerde
    /// jede Sortierung unvorhersagbar machen — und ein unvorhersagbarer
    /// Agent ist schlimmer als einer, der sagt "ich weiss es nicht".
    pub fn cosine(&self, other: &Embedding) -> f32 {
        cosine(&self.0, &other.0)
    }
}

/// Cosinus zweier Vektoren, in `f64` gerechnet.
pub fn cosine(a: &[f32], b: &[f32]) -> f32 {
    if a.len() != b.len() || a.is_empty() {
        return 0.0;
    }

    let mut dot = 0.0f64;
    let mut na = 0.0f64;
    let mut nb = 0.0f64;

    for i in 0..a.len() {
        let x = a[i] as f64;
        let y = b[i] as f64;
        dot += x * y;
        na += x * x;
        nb += y * y;
    }

    let denom = na.sqrt() * nb.sqrt();
    if !denom.is_finite() || denom <= f64::EPSILON {
        return 0.0;
    }

    let c = dot / denom;
    if c.is_finite() { c as f32 } else { 0.0 }
}

/// Ein Kandidat mit Aehnlichkeitswert.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Scored {
    pub index: usize,
    pub score: f32,
}

/// Rangfolge der Kandidaten gegen ein Ziel.
///
/// Absteigend nach Aehnlichkeit, bei Gleichstand nach Index. Die feste
/// Zweitordnung ist kein Zierrat: ohne sie haengt die Reihenfolge zweier
/// gleich bewerteter Knoten von der Sortierimplementierung ab, und ein
/// Replay waere nicht mehr reproduzierbar.
pub fn rank(goal: &[f32], candidates: &[&[f32]]) -> Vec<Scored> {
    let mut out: Vec<Scored> = candidates
        .iter()
        .enumerate()
        .map(|(index, c)| Scored {
            index,
            score: cosine(goal, c),
        })
        .collect();

    out.sort_by(|a, b| {
        b.score
            .partial_cmp(&a.score)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then(a.index.cmp(&b.index))
    });
    out
}

/// Wie sicher ist die Spitze der Rangfolge.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Confidence {
    /// Aehnlichkeit des besten Kandidaten.
    pub best: f32,
    /// Abstand zum zweitbesten. Bei nur einem Kandidaten: `best` selbst.
    pub margin: f32,
    /// Ob der Abstand gross genug ist, um ohne Nachfrage zu handeln.
    pub confident: bool,
}

/// Schwellen, ab wann ein semantisches Ergebnis als tragfaehig gilt.
///
/// Diese Zahlen sind bewusst hoch, und der Grund ist eine unangenehme
/// Messung: auf einem echten Finder-Schirm lagen richtige Treffer bei 0,45
/// bis 0,66 und die zwei falschen bei 0,40 und 0,45. Die Bereiche
/// ueberlappen sich. Der Aehnlichkeitswert allein sagt also nicht, ob die
/// Antwort stimmt — er sagt nur, wie nah das Modell die beiden Texte sieht.
///
/// Die Folge ist eine Entscheidung, keine Zahl: lieber nicht handeln als
/// falsch handeln. Bei 0,50 und 0,10 Abstand bleiben von acht gemessenen
/// Faellen vier sicher richtig und keiner falsch. Ohne die Schwelle waeren es
/// sechs richtig und einer falsch. Ein Agent, der zu 75 Prozent recht hat und
/// in einem von vier Faellen den falschen Knopf drueckt, ist schlechter als
/// einer, der die Haelfte der Faelle weitergibt.
///
/// Das ist eine Vorgabe aus acht Faellen, keine Statistik. Sie steht hier
/// zentral, damit sie mit mehr Daten an genau einer Stelle korrigiert wird.
#[derive(Debug, Clone, Copy)]
pub struct Thresholds {
    /// Unterhalb dieser Aehnlichkeit ist der Treffer bedeutungslos.
    pub min_best: f32,
    /// Unterhalb dieses Abstands sind Platz 1 und 2 nicht unterscheidbar.
    pub min_margin: f32,
}

impl Default for Thresholds {
    fn default() -> Self {
        Thresholds {
            min_best: 0.50,
            min_margin: 0.10,
        }
    }
}

/// Bewertet die Spitze einer Rangfolge gegen die Schwellen.
///
/// Eine leere Rangfolge ist nie sicher. Ein einzelner Kandidat hat keinen
/// Abstand, den man messen koennte — er gilt nur dann, wenn er absolut
/// deutlich trifft, sonst waere "es gibt nur einen Knopf" ein Freibrief.
pub fn assess(ranked: &[Scored], t: Thresholds) -> Confidence {
    let Some(first) = ranked.first() else {
        return Confidence {
            best: 0.0,
            margin: 0.0,
            confident: false,
        };
    };

    let margin = match ranked.get(1) {
        Some(second) => first.score - second.score,
        None => first.score,
    };

    Confidence {
        best: first.score,
        margin,
        confident: first.score >= t.min_best && margin >= t.min_margin,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gleiche_vektoren_sind_eins() {
        let v = Embedding(vec![0.3, -0.1, 0.9, 0.0]);
        assert!((v.cosine(&v) - 1.0).abs() < 1e-6);
    }

    #[test]
    fn rechtwinklige_vektoren_sind_null() {
        assert!(cosine(&[1.0, 0.0], &[0.0, 1.0]).abs() < 1e-6);
    }

    #[test]
    fn gegenvektoren_sind_minus_eins() {
        assert!((cosine(&[1.0, 2.0, 3.0], &[-1.0, -2.0, -3.0]) + 1.0).abs() < 1e-6);
    }

    #[test]
    fn betrag_ist_egal_nur_richtung_zaehlt() {
        let a = cosine(&[1.0, 1.0], &[1.0, 1.0]);
        let b = cosine(&[7.5, 7.5], &[0.2, 0.2]);
        assert!((a - b).abs() < 1e-6);
    }

    #[test]
    fn nullvektor_ergibt_null_und_kein_nan() {
        let c = cosine(&[0.0, 0.0, 0.0], &[1.0, 2.0, 3.0]);
        assert_eq!(c, 0.0);
        assert!(c.is_finite());
    }

    #[test]
    fn verschiedene_dimensionen_ergeben_null_statt_panik() {
        assert_eq!(cosine(&[1.0, 2.0], &[1.0, 2.0, 3.0]), 0.0);
        assert_eq!(cosine(&[], &[]), 0.0);
    }

    #[test]
    fn unendliche_werte_ergeben_null() {
        let c = cosine(&[f32::INFINITY, 1.0], &[1.0, 1.0]);
        assert_eq!(c, 0.0);
    }

    #[test]
    fn rangfolge_ist_absteigend() {
        let goal = [1.0f32, 0.0];
        let a = [0.9f32, 0.1];
        let b = [0.0f32, 1.0];
        let c = [0.5f32, 0.5];
        let r = rank(&goal, &[&b, &a, &c]);
        assert_eq!(r.iter().map(|s| s.index).collect::<Vec<_>>(), vec![1, 2, 0]);
    }

    #[test]
    fn gleichstand_bleibt_reproduzierbar() {
        // Zwei identische Kandidaten muessen immer dieselbe Reihenfolge
        // ergeben, sonst ist ein Replay nicht nachvollziehbar.
        let goal = [1.0f32, 0.0];
        let x = [0.7f32, 0.7];
        let r1 = rank(&goal, &[&x, &x, &x]);
        let r2 = rank(&goal, &[&x, &x, &x]);
        assert_eq!(
            r1.iter().map(|s| s.index).collect::<Vec<_>>(),
            r2.iter().map(|s| s.index).collect::<Vec<_>>()
        );
        assert_eq!(
            r1.iter().map(|s| s.index).collect::<Vec<_>>(),
            vec![0, 1, 2]
        );
    }

    #[test]
    fn klarer_treffer_gilt_als_sicher() {
        let goal = [1.0f32, 0.0];
        let gut = [0.78f32, 0.4];
        let schlecht = [0.5f32, 0.7];
        let r = rank(&goal, &[&gut, &schlecht]);
        let c = assess(&r, Thresholds::default());
        assert!(c.confident, "{c:?}");
    }

    #[test]
    fn knapper_abstand_gilt_als_unsicher() {
        let goal = [1.0f32, 0.0];
        let a = [0.70f32, 0.71];
        let b = [0.71f32, 0.70];
        let r = rank(&goal, &[&a, &b]);
        let c = assess(&r, Thresholds::default());
        assert!(!c.confident, "{c:?}");
    }

    #[test]
    fn schwacher_treffer_gilt_als_unsicher_auch_ohne_konkurrenz() {
        let goal = [1.0f32, 0.0];
        let nur_einer = [0.2f32, 0.98];
        let r = rank(&goal, &[&nur_einer]);
        let c = assess(&r, Thresholds::default());
        assert!(
            !c.confident,
            "ein einzelner schwacher Kandidat ist kein Freibrief: {c:?}"
        );
    }

    #[test]
    fn starker_einzeltreffer_gilt_als_sicher() {
        let goal = [1.0f32, 0.0];
        let nur_einer = [0.95f32, 0.3];
        let r = rank(&goal, &[&nur_einer]);
        let c = assess(&r, Thresholds::default());
        assert!(c.confident, "{c:?}");
    }

    #[test]
    fn leere_rangfolge_ist_nie_sicher() {
        let c = assess(&[], Thresholds::default());
        assert!(!c.confident);
        assert_eq!(c.best, 0.0);
    }

    #[test]
    fn dreihundert_achtundsechzig_dimensionen_bleiben_stabil() {
        // Die reale Dimension von nomic-embed-text ist 768; hier 368, um
        // sicherzustellen, dass die Schleife nicht auf runde Werte baut.
        let mut a = vec![0.0f32; 368];
        for (i, x) in a.iter_mut().enumerate() {
            *x = ((i as f32) * 0.01).sin();
        }
        let b = a.clone();
        assert!((cosine(&a, &b) - 1.0).abs() < 1e-5);
    }
}
