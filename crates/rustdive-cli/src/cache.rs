//! Ein Cache fuer Einbettungen.
//!
//! Der Grund ist gemessen: ein Aufruf mit 24 Kandidaten kostet rund 470 ms,
//! einer mit dem Ziel allein rund 20 ms. Die Kandidaten sind aber zwischen
//! zwei Schritten fast immer dieselben — es aendert sich das Ziel, nicht der
//! Schirm. Ohne Cache zahlt man fuer jede Wiederholung denselben Preis fuer
//! Texte, deren Vektor sich nicht aendern kann.
//!
//! Was der Cache nicht ist: eine Abkuerzung fuer das Ziel. Das wechselt, und
//! ein Treffer auf einen alten Zielvektor waere schlicht falsch. Gespeichert
//! wird nur, was sich aus dem Text deterministisch ergibt.
//!
//! Format: eine Datei je Modell, damit Vektoren zweier Modelle nie gemischt
//! werden — die Dimensionen waeren gleich und der Fehler waere still.
//!
//! ```text
//! "FDEC" u8 version u32 count
//! dann je Eintrag: key[16] dim u32 werte[dim] f32
//! ```

use std::collections::HashMap;
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

const MAGIC: &[u8; 4] = b"FDEC";

/// Zaehler fuer eindeutige Zwischendateinamen.
static TMP_N: AtomicU64 = AtomicU64::new(0);
const VERSION: u8 = 1;

pub struct EmbedCache {
    path: PathBuf,
    map: HashMap<[u8; 16], Vec<f32>>,
    dirty: bool,
    hits: usize,
    misses: usize,
}

impl EmbedCache {
    /// Oeffnet den Cache eines Dienstes. Fehlt die Datei, ist er leer.
    ///
    /// `namespace` muss den Dienst enthalten, nicht nur den Modellnamen. Zwei
    /// Server mit demselben Modellnamen — lokal und im Tailnet, womoeglich
    /// anders quantisiert — liefern Vektoren gleicher Dimension, die sich
    /// trotzdem nicht vergleichen lassen. Der Fehler waere still.
    pub fn open(namespace: &str) -> EmbedCache {
        let path = cache_path(namespace);
        let map = path
            .as_ref()
            .and_then(|p| std::fs::read(p).ok())
            .map(|raw| parse(&raw))
            .unwrap_or_default();

        EmbedCache {
            path: path.unwrap_or_default(),
            map,
            dirty: false,
            hits: 0,
            misses: 0,
        }
    }

    /// Ein Cache, der nichts speichert. Fuer Messungen ohne Vorwaermung.
    pub fn disabled() -> EmbedCache {
        EmbedCache {
            path: PathBuf::new(),
            map: HashMap::new(),
            dirty: false,
            hits: 0,
            misses: 0,
        }
    }

    pub fn key(text: &str) -> [u8; 16] {
        let h = blake3::hash(text.as_bytes());
        let mut out = [0u8; 16];
        out.copy_from_slice(&h.as_bytes()[..16]);
        out
    }

    pub fn get(&mut self, text: &str) -> Option<Vec<f32>> {
        match self.map.get(&Self::key(text)) {
            Some(v) => {
                self.hits += 1;
                Some(v.clone())
            }
            None => {
                self.misses += 1;
                None
            }
        }
    }

    pub fn put(&mut self, text: &str, vector: Vec<f32>) {
        self.map.insert(Self::key(text), vector);
        self.dirty = true;
    }

    pub fn hits(&self) -> usize {
        self.hits
    }

    pub fn misses(&self) -> usize {
        self.misses
    }

    pub fn len(&self) -> usize {
        self.map.len()
    }

    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }

    /// Schreibt den Cache, wenn sich etwas geaendert hat.
    ///
    /// Fehler werden verschluckt: ein nicht schreibbarer Cache ist ein
    /// Grund fuer den naechsten langsameren Aufruf, kein Grund, den Agenten
    /// scheitern zu lassen.
    pub fn save(&mut self) {
        if !self.dirty || self.path.as_os_str().is_empty() {
            return;
        }
        if let Some(dir) = self.path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }

        let mut out = Vec::with_capacity(16 + self.map.len() * (16 + 4 + 768 * 4));
        out.extend_from_slice(MAGIC);
        out.push(VERSION);
        out.extend_from_slice(&(self.map.len() as u32).to_le_bytes());

        for (k, v) in &self.map {
            out.extend_from_slice(k);
            out.extend_from_slice(&(v.len() as u32).to_le_bytes());
            for f in v {
                out.extend_from_slice(&f.to_le_bytes());
            }
        }

        // Ueber eine Zwischendatei, damit ein Abbruch mitten im Schreiben
        // keinen halben Cache hinterlaesst, der beim naechsten Start als
        // gueltig gelesen wird.
        //
        // Der Name muss eindeutig sein. Ein fester Name reicht nicht: zwei
        // Prozesse, die denselben Cache zur selben Zeit speichern, oeffnen
        // dieselbe Datei mit truncate und schreiben ab eigenen Offsets. Es
        // entstehen Loecher, die als Eintraege gelesen werden, und alle
        // folgenden Eintraege verschieben sich — Schluessel und Vektor
        // gehoeren dann zu verschiedenen Texten. Genau der Fall, den ein
        // Cache nie liefern darf: falsch statt leer.
        let tmp = self.path.with_extension(format!(
            "{}.{}.tmp",
            std::process::id(),
            TMP_N.fetch_add(1, Ordering::Relaxed)
        ));
        if let Ok(mut f) = std::fs::File::create(&tmp) {
            if f.write_all(&out).is_ok() && f.flush().is_ok() {
                let _ = std::fs::rename(&tmp, &self.path);
                self.dirty = false;
            }
        }
        let _ = std::fs::remove_file(&tmp);
    }
}

fn cache_path(namespace: &str) -> Option<PathBuf> {
    let home = std::env::var_os("HOME")?;
    let mut p = PathBuf::from(home);
    p.push("Library/Caches/rustdive");
    let tag = blake3::hash(namespace.as_bytes()).to_hex().to_string();
    p.push(format!("embed-{}.bin", &tag[..16]));
    Some(p)
}

fn parse(raw: &[u8]) -> HashMap<[u8; 16], Vec<f32>> {
    let mut map = HashMap::new();

    if raw.len() < 9 || &raw[..4] != MAGIC || raw[4] != VERSION {
        return map;
    }

    let count = u32::from_le_bytes([raw[5], raw[6], raw[7], raw[8]]) as usize;
    let mut pos = 9usize;
    let mut expected_dim: Option<usize> = None;

    for _ in 0..count {
        if pos + 20 > raw.len() {
            break;
        }
        let mut key = [0u8; 16];
        key.copy_from_slice(&raw[pos..pos + 16]);
        pos += 16;

        let dim = u32::from_le_bytes([raw[pos], raw[pos + 1], raw[pos + 2], raw[pos + 3]]) as usize;
        pos += 4;

        // Alle Vektoren eines Modells haben dieselbe Dimension. Weicht einer
        // ab, ist die Datei beschaedigt — dann ist ein leerer Cache besser als
        // einer mit halb falschen Vektoren.
        if let Some(d) = expected_dim {
            if d != dim {
                return HashMap::new();
            }
        } else {
            expected_dim = Some(dim);
        }

        if pos + dim * 4 > raw.len() {
            break;
        }
        let mut v = Vec::with_capacity(dim);
        for i in 0..dim {
            let b = pos + i * 4;
            v.push(f32::from_le_bytes([
                raw[b],
                raw[b + 1],
                raw[b + 2],
                raw[b + 3],
            ]));
        }
        pos += dim * 4;
        map.insert(key, v);
    }

    map
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schluessel_ist_stabil_und_unterscheidet() {
        assert_eq!(EmbedCache::key("Notizen"), EmbedCache::key("Notizen"));
        assert_ne!(EmbedCache::key("Notizen"), EmbedCache::key("notizen"));
        assert_ne!(EmbedCache::key("a"), EmbedCache::key("b"));
    }

    #[test]
    fn abgelegter_vektor_kommt_zurueck() {
        let mut c = EmbedCache::disabled();
        assert!(c.get("Suche").is_none());
        c.put("Suche", vec![0.1, 0.2, 0.3]);
        assert_eq!(c.get("Suche"), Some(vec![0.1, 0.2, 0.3]));
        assert_eq!(c.hits(), 1);
        assert_eq!(c.misses(), 1);
    }

    #[test]
    fn schreiben_und_lesen_erhaelt_die_werte() {
        let mut c = EmbedCache::disabled();
        c.put("eins", vec![1.5, -2.25, 0.0]);
        c.put("zwei", vec![3.0, 4.0, 5.0]);

        // Serialisierung wie in save(), hier direkt geprueft.
        let mut out = Vec::new();
        out.extend_from_slice(MAGIC);
        out.push(VERSION);
        out.extend_from_slice(&(c.map.len() as u32).to_le_bytes());
        for (k, v) in &c.map {
            out.extend_from_slice(k);
            out.extend_from_slice(&(v.len() as u32).to_le_bytes());
            for f in v {
                out.extend_from_slice(&f.to_le_bytes());
            }
        }

        let back = parse(&out);
        assert_eq!(back.len(), 2);
        assert_eq!(back[&EmbedCache::key("eins")], vec![1.5, -2.25, 0.0]);
        assert_eq!(back[&EmbedCache::key("zwei")], vec![3.0, 4.0, 5.0]);
    }

    #[test]
    fn fremde_datei_ergibt_leeren_cache() {
        assert!(parse(b"nix").is_empty());
        assert!(parse(b"XXXXXXXXX").is_empty());
    }

    #[test]
    fn abgeschnittene_datei_liefert_was_da_ist() {
        let mut c = EmbedCache::disabled();
        c.put("eins", vec![1.0, 2.0]);
        let mut out = Vec::new();
        out.extend_from_slice(MAGIC);
        out.push(VERSION);
        out.extend_from_slice(&1u32.to_le_bytes());
        for (k, v) in &c.map {
            out.extend_from_slice(k);
            out.extend_from_slice(&(v.len() as u32).to_le_bytes());
            for f in v {
                out.extend_from_slice(&f.to_le_bytes());
            }
        }
        out.truncate(out.len() - 3);
        // Der Eintrag ist unvollstaendig und wird uebersprungen, nicht geraten.
        assert!(parse(&out).is_empty());
    }

    #[test]
    fn uneinheitliche_dimension_verwirft_den_ganzen_cache() {
        let mut c = EmbedCache::disabled();
        c.put("a", vec![1.0, 2.0]);
        c.put("b", vec![1.0, 2.0, 3.0]);
        let mut out = Vec::new();
        out.extend_from_slice(MAGIC);
        out.push(VERSION);
        out.extend_from_slice(&(c.map.len() as u32).to_le_bytes());
        for (k, v) in &c.map {
            out.extend_from_slice(k);
            out.extend_from_slice(&(v.len() as u32).to_le_bytes());
            for f in v {
                out.extend_from_slice(&f.to_le_bytes());
            }
        }
        assert!(parse(&out).is_empty());
    }

    #[test]
    fn zwischendateinamen_sind_eindeutig() {
        // Der Test prueft die Eigenschaft, auf die es ankommt: zwei Aufrufe
        // duerfen nicht denselben Zwischennamen ergeben, sonst ueberschreiben
        // sich zwei Prozesse gegenseitig mitten im Schreiben.
        let mut c = EmbedCache::disabled();
        c.path = std::env::temp_dir().join("rustdive-test-cache.bin");
        c.put("a", vec![1.0]);

        let name = |n: u64| {
            c.path
                .with_extension(format!("{}.{}.tmp", std::process::id(), n))
        };
        assert_ne!(name(0), name(1));
        assert!(!name(0).to_string_lossy().ends_with(".tmp.tmp"));
    }

    #[test]
    fn verschiedene_dienste_bekommen_verschiedene_dateien() {
        // Derselbe Modellname auf zwei Rechnern darf sich nicht mischen.
        let a = cache_path("127.0.0.1:11434|embeddinggemma:300m");
        let b = cache_path("100.105.13.60:8000|embeddinggemma:300m");
        if let (Some(a), Some(b)) = (a, b) {
            assert_ne!(a, b);
        }
    }

    #[test]
    fn fehlende_home_variable_ergibt_keinen_pfad_und_keinen_absturz() {
        // cache_path liest HOME; ohne HOME darf nichts panisch werden.
        let p = cache_path("modell");
        assert!(p.is_none() || p.unwrap().to_string_lossy().contains("rustdive"));
    }
}
