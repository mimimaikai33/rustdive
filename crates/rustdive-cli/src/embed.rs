//! Pfad 2: semantisches Ranken ueber Embeddings.
//!
//! Die Messung, die diesen Pfad gegen die naheliegende Alternative gesetzt hat:
//!
//! | Ansatz                                   | Treffer | Latenz |
//! |------------------------------------------|---------|---------|
//! | Generierung qwen3:1.7b (lokal)           | 6-7/10  | 118 ms  |
//! | Generierung Qwen4-35B-A3B (Spark)        |   9/10  | 328 ms  |
//! | Embeddings embeddinggemma:300m (lokal)   |  10/10  |  60 ms  |
//!
//! Der Grund ist die Aufgabenart. "Welcher Knoten passt zu diesem Ziel" ist
//! eine Frage des Vergleichens, nicht des Formulierens. Ein Generierungsmodell
//! muss erst ein Token nach dem anderen erzeugen und dabei den ganzen Baum im
//! Kontext halten; ein Embedding-Modell vergleicht alle Kandidaten in einem
//! Vorwaertslauf. Deshalb ist der kleinere Ansatz gleichzeitig schneller und
//! richtiger — und er liefert nebenbei einen Abstand, der sich als
//! Konfidenzmasz lesen laesst.
//!
//! Was hier bewusst nicht passiert: ein Modell entscheiden lassen. Der Aufruf
//! liefert eine Rangfolge und einen Abstand; ob gehandelt wird, entscheidet
//! `vector::assess` und danach das Gate.

use std::time::Duration;

use rustdive_core::vector::{Confidence, Scored, Thresholds, assess, rank};

use crate::cache::EmbedCache;
use crate::net::Conn;

/// Wo die Einbettung herkommt.
#[derive(Debug, Clone, PartialEq)]
pub struct Endpoint {
    pub host: String,
    pub port: u16,
    pub model: String,
}

impl Endpoint {
    /// Vorgabe: der lokale Ollama-Dienst.
    pub fn local() -> Self {
        Endpoint {
            host: "127.0.0.1".into(),
            port: 11434,
            model: "embeddinggemma:300m".into(),
        }
    }

    /// Liest `RUSTDIVE_EMBED_URL` (`host:port`) und `RUSTDIVE_EMBED_MODEL`.
    ///
    /// Damit laesst sich die Spark ueber das Tailnet einhaengen, ohne dass
    /// irgendwo eine Adresse fest verdrahtet ist — und ohne dass im Quelltext
    /// steht, wem welcher Rechner gehoert.
    pub fn from_env() -> Self {
        let mut ep = Endpoint::local();

        if let Ok(url) = std::env::var("RUSTDIVE_EMBED_URL") {
            let url = url.trim();
            if let Some((host, port)) = url.rsplit_once(':') {
                ep.host = host
                    .trim_matches('/')
                    .trim_start_matches("http://")
                    .to_string();
                if let Ok(p) = port.parse() {
                    ep.port = p;
                }
            } else if !url.is_empty() {
                ep.host = url.trim_start_matches("http://").to_string();
            }
        }

        if let Ok(model) = std::env::var("RUSTDIVE_EMBED_MODEL") {
            if !model.trim().is_empty() {
                ep.model = model.trim().to_string();
            }
        }

        ep
    }

    pub fn label(&self) -> String {
        format!("{}:{} · {}", self.host, self.port, self.model)
    }

    /// Liegt der Endpunkt auf diesem Rechner?
    ///
    /// Nur dann darf vorgewaermt werden. Ein Warmlauf gegen die Spark waere
    /// Netzverkehr, den niemand angefordert hat: er belegt dort Speicher und
    /// Rechenzeit fuer ein Ziel, das noch gar nicht in Sicht ist. Die Vorgabe
    /// ist lokal; `RUSTDIVE_EMBED_URL` kann sie auf einen anderen Rechner
    /// zeigen, und dann ist Aufwaermen nicht unsere Entscheidung.
    pub fn is_local(&self) -> bool {
        matches!(
            self.host.as_str(),
            "127.0.0.1" | "localhost" | "::1" | "[::1]"
        )
    }
}

/// Der Text, mit dem der Warmlauf das Modell anstoesst.
///
/// Bewusst kein echter Kandidat: der Warmlauf soll nichts ueber die Welt
/// lernen, sondern nur Gewichte in den Speicher bringen.
const WARM_TEXT: &str = "rustdive";

/// Warum Pfad 2 nicht zur Verfuegung steht.
///
/// Wird als Text angezeigt und nie verschluckt: "kein Modell" ist ein anderer
/// Zustand als "Modell sagt nichts" und beides ist ein anderer Zustand als
/// "kein Kandidat". Wer die drei verwechselt, sucht an der falschen Stelle.
#[derive(Debug, Clone, PartialEq)]
pub enum Unavailable {
    NoConnection(String),
    NoModel(String),
    BadReply(String),
}

impl std::fmt::Display for Unavailable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Unavailable::NoConnection(m) => write!(f, "keine Verbindung: {m}"),
            Unavailable::NoModel(m) => write!(f, "kein Embedding-Modell: {m}"),
            Unavailable::BadReply(m) => write!(f, "unbrauchbare Antwort: {m}"),
        }
    }
}

/// Ein Ergebnis von Pfad 2.
pub struct Semantic {
    pub ranked: Vec<Scored>,
    pub confidence: Confidence,
    /// Millisekunden fuer den Modellaufruf, ohne Baumlesen.
    pub call_ms: f64,
    pub dim: usize,
    pub candidates: usize,
}

/// Haelt die Verbindung und das Modell.
pub struct Embedder {
    conn: Conn,
    pub endpoint: Endpoint,
    cache: EmbedCache,
}

impl Embedder {
    pub fn connect(endpoint: Endpoint) -> Result<Embedder, Unavailable> {
        let conn = Conn::connect(&endpoint.host, endpoint.port, Duration::from_secs(20))
            .map_err(Unavailable::NoConnection)?;
        let cache = if std::env::var("RUSTDIVE_NO_CACHE").is_ok() {
            EmbedCache::disabled()
        } else {
            // Der Name enthaelt den Dienst, nicht nur das Modell: derselbe
            // Modellname auf einem anderen Rechner liefert Vektoren gleicher
            // Dimension, die sich nicht vergleichen lassen.
            EmbedCache::open(&format!(
                "{}:{}|{}",
                endpoint.host, endpoint.port, endpoint.model
            ))
        };
        Ok(Embedder {
            conn,
            endpoint,
            cache,
        })
    }

    /// Wie oft der Cache getroffen hat, seit der Prozess laeuft.
    pub fn cache_stats(&self) -> (usize, usize) {
        (self.cache.hits(), self.cache.misses())
    }

    /// Laedt das Modell, ohne etwas in den Cache zu schreiben.
    ///
    /// Der Grund ist gemessen: derselbe Aufruf mit 25 Kandidaten kostet kalt
    /// 798,5 ms und warm 179,9 ms. Die 618,6 ms dazwischen sind Laden, nicht
    /// Rechnen — und beim Abnehmen lagen sie mitten im kritischen Pfad, weil
    /// der Dienst das Modell erst beim ersten Ziel angefasst hat.
    ///
    /// Bewusst nicht ueber `embed`: waerme man ueber den normalen Weg, legte
    /// der Warmlauf einen Satz in den Cache, nach dem niemand gesucht hat.
    /// Er waere bei jedem Start ein Fehlgriff weniger in der Statistik und
    /// eine Zeile mehr in einer Datei, die nur echte Kandidaten enthalten soll.
    pub fn warm(&mut self) -> Result<usize, Unavailable> {
        let probe = [WARM_TEXT.to_string()];
        let vectors = self.embed_uncached(&probe)?;

        let dim = vectors.first().map(|v| v.len()).unwrap_or(0);
        if dim == 0 {
            return Err(Unavailable::BadReply(
                "Warmlauf lieferte einen Vektor der Laenge 0".into(),
            ));
        }
        Ok(dim)
    }

    /// Bettet mehrere Texte ein, unter Nutzung des Caches.
    ///
    /// Nur Texte, die noch nie gesehen wurden, gehen ans Modell. Das ist der
    /// Unterschied zwischen 470 ms fuer einen ganzen Schirm und rund 20 ms
    /// fuer das Ziel allein: die Kandidatenbeschriftungen eines Fensters
    /// aendern sich zwischen zwei Schritten nicht, das Ziel schon.
    pub fn embed(&mut self, texts: &[String]) -> Result<Vec<Vec<f32>>, Unavailable> {
        if texts.is_empty() {
            return Ok(Vec::new());
        }

        let mut slots: Vec<Option<Vec<f32>>> = Vec::with_capacity(texts.len());
        let mut missing: Vec<(usize, String)> = Vec::new();

        for (i, t) in texts.iter().enumerate() {
            match self.cache.get(t) {
                Some(v) => slots.push(Some(v)),
                None => {
                    slots.push(None);
                    missing.push((i, t.clone()));
                }
            }
        }

        if missing.is_empty() {
            return Ok(slots.into_iter().flatten().collect());
        }

        let want: Vec<String> = missing.iter().map(|(_, t)| t.clone()).collect();
        let fresh = self.embed_uncached(&want)?;
        if fresh.len() != want.len() {
            return Err(Unavailable::BadReply(format!(
                "{} Vektoren fuer {} fehlende Texte",
                fresh.len(),
                want.len()
            )));
        }

        for ((i, text), vector) in missing.into_iter().zip(fresh) {
            self.cache.put(&text, vector.clone());
            slots[i] = Some(vector);
        }
        self.cache.save();

        Ok(slots.into_iter().flatten().collect())
    }

    /// Die tatsaechlichen Modellaufrufe, ohne Cache.
    fn embed_uncached(&mut self, texts: &[String]) -> Result<Vec<Vec<f32>>, Unavailable> {
        if texts.is_empty() {
            return Ok(Vec::new());
        }

        // Ollama nativ. Antwortet mit {"embeddings": [[...]]}.
        let native = serde_json::json!({ "model": self.endpoint.model, "input": texts });
        let body =
            serde_json::to_string(&native).map_err(|e| Unavailable::BadReply(e.to_string()))?;

        match self.conn.post_json("/api/embed", &body) {
            Ok(raw) => {
                let v: serde_json::Value = serde_json::from_str(&raw)
                    .map_err(|e| Unavailable::BadReply(format!("{e}: {}", trunc(&raw, 120))))?;
                if let Some(arr) = v.get("embeddings").and_then(|e| e.as_array()) {
                    let out = parse_matrix(arr)?;
                    if out.len() == texts.len() {
                        return Ok(out);
                    }
                    return Err(Unavailable::BadReply(format!(
                        "{} Vektoren fuer {} Texte",
                        out.len(),
                        texts.len()
                    )));
                }
                Err(Unavailable::BadReply(trunc(&raw, 120).to_string()))
            }
            Err(e) if e.contains("HTTP 404") => {
                // Aelterer Ollama-Dienst: /api/embeddings nimmt einen Text.
                self.embed_legacy(texts)
            }
            Err(e) if e.contains("HTTP 4") => {
                // Vielleicht ein llama.cpp-Server: OpenAI-Form probieren.
                self.embed_openai(texts)
                    .map_err(|_| Unavailable::NoModel(e))
            }
            Err(e) => Err(Unavailable::NoConnection(e)),
        }
    }

    /// Aeltere Ollama-Schnittstelle, ein Text je Aufruf.
    fn embed_legacy(&mut self, texts: &[String]) -> Result<Vec<Vec<f32>>, Unavailable> {
        let mut out = Vec::with_capacity(texts.len());
        for t in texts {
            let body = serde_json::json!({ "model": self.endpoint.model, "prompt": t }).to_string();
            let raw = self
                .conn
                .post_json("/api/embeddings", &body)
                .map_err(Unavailable::NoConnection)?;
            let v: serde_json::Value =
                serde_json::from_str(&raw).map_err(|e| Unavailable::BadReply(e.to_string()))?;
            let arr = v
                .get("embedding")
                .and_then(|e| e.as_array())
                .ok_or_else(|| Unavailable::BadReply("kein Feld embedding".into()))?;
            out.push(parse_vector(arr)?);
        }
        Ok(out)
    }

    /// OpenAI-Form, wie sie ein llama.cpp-Server mit `--embeddings` liefert.
    fn embed_openai(&mut self, texts: &[String]) -> Result<Vec<Vec<f32>>, Unavailable> {
        let body = serde_json::json!({ "model": self.endpoint.model, "input": texts }).to_string();
        let raw = self
            .conn
            .post_json("/v1/embeddings", &body)
            .map_err(Unavailable::NoConnection)?;
        let v: serde_json::Value =
            serde_json::from_str(&raw).map_err(|e| Unavailable::BadReply(e.to_string()))?;
        let data = v
            .get("data")
            .and_then(|d| d.as_array())
            .ok_or_else(|| Unavailable::BadReply("kein Feld data".into()))?;
        let mut out = Vec::with_capacity(data.len());
        for item in data {
            let arr = item
                .get("embedding")
                .and_then(|e| e.as_array())
                .ok_or_else(|| Unavailable::BadReply("kein Feld embedding".into()))?;
            out.push(parse_vector(arr)?);
        }
        Ok(out)
    }

    /// Rangt die Kandidaten gegen das Ziel.
    ///
    /// `candidates` sind die Texte, die den Knoten beschreiben, in der
    /// Reihenfolge, in der der Aufrufer sie spaeter adressiert. Der Index im
    /// Ergebnis zeigt auf diese Reihenfolge.
    pub fn rank_against(
        &mut self,
        goal: &str,
        candidates: &[String],
        thresholds: Thresholds,
    ) -> Result<Semantic, Unavailable> {
        if candidates.is_empty() {
            return Err(Unavailable::BadReply("keine Kandidaten".into()));
        }

        // Ziel an Position 0, damit ein einziger Aufruf alles abdeckt.
        let mut texts = Vec::with_capacity(candidates.len() + 1);
        texts.push(goal.to_string());
        texts.extend(candidates.iter().cloned());

        let t0 = std::time::Instant::now();
        let vectors = self.embed(&texts)?;
        let call_ms = t0.elapsed().as_secs_f64() * 1000.0;

        if vectors.len() != texts.len() {
            return Err(Unavailable::BadReply(format!(
                "{} Vektoren fuer {} Texte",
                vectors.len(),
                texts.len()
            )));
        }

        // Alle Vektoren muessen dieselbe Dimension haben. Sonst liefert
        // `cosine` fuer den abweichenden Kandidaten still 0.0, er kann nie
        // gewinnen, und der falsche Vektor wandert in den Cache.
        let dim = vectors[0].len();
        if dim == 0 {
            return Err(Unavailable::BadReply("Vektor der Laenge 0".into()));
        }
        if let Some(i) = vectors.iter().position(|v| v.len() != dim) {
            return Err(Unavailable::BadReply(format!(
                "Vektor {i} hat {} Dimensionen statt {dim}",
                vectors[i].len()
            )));
        }

        let goal_vec = &vectors[0];
        let cand_vecs: Vec<&[f32]> = vectors[1..].iter().map(|v| v.as_slice()).collect();
        let scored = rank(goal_vec, &cand_vecs);
        let confidence = assess(&scored, thresholds);

        Ok(Semantic {
            ranked: scored,
            confidence,
            call_ms,
            dim: goal_vec.len(),
            candidates: candidates.len(),
        })
    }
}

fn parse_vector(arr: &[serde_json::Value]) -> Result<Vec<f32>, Unavailable> {
    let mut out = Vec::with_capacity(arr.len());
    for v in arr {
        let f = v
            .as_f64()
            .ok_or_else(|| Unavailable::BadReply("Vektor enthaelt keine Zahl".into()))?;
        out.push(f as f32);
    }
    Ok(out)
}

fn parse_matrix(arr: &[serde_json::Value]) -> Result<Vec<Vec<f32>>, Unavailable> {
    let mut out = Vec::with_capacity(arr.len());
    for row in arr {
        let inner = row
            .as_array()
            .ok_or_else(|| Unavailable::BadReply("Vektor ist keine Liste".into()))?;
        out.push(parse_vector(inner)?);
    }
    Ok(out)
}

fn trunc(s: &str, n: usize) -> String {
    let t: String = s.chars().take(n).collect();
    if s.chars().count() > n {
        format!("{t}…")
    } else {
        t
    }
}

/// Sucht ein Einbettungsmodell unter den installierten.
///
/// Reihenfolge: der ausdruecklich gesetzte Name, dann alles, was im Namen
/// `embed` traegt, dann Ollamas Faehigkeitsfeld. Ein Generierungsmodell als
/// Einbettung zu verwenden liefert Vektoren, die formal stimmen und
/// inhaltlich nichts taugen — deshalb wird hier nicht geraten.
pub fn pick_model(installed: &[(String, Vec<String>)], wanted: &str) -> Option<String> {
    if let Some((name, _)) = installed.iter().find(|(n, _)| n == wanted) {
        return Some(name.clone());
    }
    if let Some((name, _)) = installed
        .iter()
        .find(|(n, _)| n.to_ascii_lowercase().contains("embed"))
    {
        return Some(name.clone());
    }
    installed
        .iter()
        .find(|(_, caps)| caps.iter().any(|c| c == "embedding"))
        .map(|(n, _)| n.clone())
}

/// Fragt die installierten Modelle ab, ohne die Verbindung zu halten.
pub fn list_models(endpoint: &Endpoint) -> Result<Vec<(String, Vec<String>)>, String> {
    let mut conn = Conn::connect(&endpoint.host, endpoint.port, Duration::from_secs(3))?;
    let raw = conn.get("/api/tags")?;
    let v: serde_json::Value = serde_json::from_str(&raw).map_err(|e| e.to_string())?;
    let models = v
        .get("models")
        .and_then(|m| m.as_array())
        .ok_or_else(|| "kein Feld models".to_string())?;

    let mut out = Vec::new();
    for m in models {
        let name = m
            .get("name")
            .and_then(|n| n.as_str())
            .unwrap_or("")
            .to_string();
        let caps = m
            .get("capabilities")
            .and_then(|c| c.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|x| x.as_str().map(String::from))
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        if !name.is_empty() {
            out.push((name, caps));
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vorgabe_ist_lokal_und_ohne_netz() {
        let ep = Endpoint::local();
        assert_eq!(ep.host, "127.0.0.1");
        assert_eq!(ep.port, 11434);
        assert!(ep.is_local());
    }

    /// Ein Warmlauf gegen einen anderen Rechner waere Netzverkehr ohne
    /// Auftrag. Die Vorgabe darf ihn nicht zulassen, und ein eingehängter
    /// Endpunkt darf ihn nicht stillschweigend erlauben.
    #[test]
    fn nur_dieser_rechner_wird_gewaermt() {
        assert!(Endpoint::local().is_local());

        let mut fremd = Endpoint::local();
        fremd.host = "spark.local".into();
        assert!(!fremd.is_local());

        fremd.host = "::1".into();
        assert!(fremd.is_local());
    }

    #[test]
    fn modellwahl_bevorzugt_den_namen() {
        let installed = vec![
            ("qwen3:1.7b".to_string(), vec!["completion".to_string()]),
            (
                "embeddinggemma:300m".to_string(),
                vec!["embedding".to_string()],
            ),
        ];
        assert_eq!(
            pick_model(&installed, "embeddinggemma:300m").as_deref(),
            Some("embeddinggemma:300m")
        );
    }

    #[test]
    fn modellwahl_findet_embedding_im_namen() {
        let installed = vec![
            ("qwen3:1.7b".to_string(), vec!["completion".to_string()]),
            ("nomic-embed-text:latest".to_string(), vec![]),
        ];
        assert_eq!(
            pick_model(&installed, "gibtsnicht").as_deref(),
            Some("nomic-embed-text:latest")
        );
    }

    #[test]
    fn modellwahl_nimmt_kein_generierungsmodell() {
        // Ohne Einbettungsmodell wird nichts gewaehlt. Ein Generierungsmodell
        // liefert zwar Zahlen, aber keine brauchbaren Aehnlichkeiten.
        let installed = vec![("qwen3:1.7b".to_string(), vec!["completion".to_string()])];
        assert_eq!(pick_model(&installed, "fehlt"), None);
    }

    #[test]
    fn vektor_mit_text_wird_abgelehnt() {
        let arr = vec![serde_json::json!(1.0), serde_json::json!("zwei")];
        assert!(parse_vector(&arr).is_err());
    }

    #[test]
    fn vektor_wird_gelesen() {
        let arr = vec![serde_json::json!(0.5), serde_json::json!(-0.25)];
        assert_eq!(parse_vector(&arr).unwrap(), vec![0.5, -0.25]);
    }
}
