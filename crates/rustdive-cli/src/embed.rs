//! Path 2: semantic ranking over embeddings.
//!
//! The measurement that put this path against the obvious alternative:
//!
//! | Approach                                 | Hits    | Latency |
//! |------------------------------------------|---------|---------|
//! | Generation qwen3:1.7b (local)            | 6-7/10  | 118 ms  |
//! | Generation Qwen4-35B-A3B (Spark)         |   9/10  | 328 ms  |
//! | Embeddings embeddinggemma:300m (local)   |  10/10  |  60 ms  |
//!
//! The reason is the kind of task. "Which node matches this goal" is a
//! question of comparing, not of phrasing. A generation model has to produce
//! one token after another and hold the whole tree in context; an embedding
//! model compares all candidates in one forward pass. That is why the smaller
//! approach is both faster and more correct — and it also yields a margin
//! that can be read as a confidence measure.
//!
//! What deliberately does not happen here: letting a model decide. The call
//! returns a ranking and a margin; whether anything is acted on is decided by
//! `vector::assess` and then by the gate.

use std::time::Duration;

use rustdive_core::vector::{Confidence, Scored, Thresholds, assess, rank};

use crate::cache::EmbedCache;
use crate::net::Conn;

/// Where the embedding comes from.
#[derive(Debug, Clone, PartialEq)]
pub struct Endpoint {
    pub host: String,
    pub port: u16,
    pub model: String,
    /// A bearer token, when the service asks for one. `None` on a local Ollama,
    /// which is the default.
    pub api_key: Option<String>,
}

impl Endpoint {
    /// Default: the local Ollama service.
    pub fn local() -> Self {
        Endpoint {
            host: "127.0.0.1".into(),
            port: 11434,
            model: "embeddinggemma:300m".into(),
            api_key: None,
        }
    }

    /// The endpoint, in the order the user expects: environment, then the
    /// configuration file, then the local default.
    ///
    /// The resolution itself lives in `config`, and this name stays because it
    /// is the one the call sites already speak.
    pub fn from_env() -> Self {
        crate::config::resolve_embed().0
    }

    pub fn label(&self) -> String {
        format!("{}:{} · {}", self.host, self.port, self.model)
    }

    /// Is the endpoint on this machine?
    ///
    /// Only then may it be warmed up. A warm-up against the Spark would be
    /// network traffic nobody asked for: it uses memory and compute there for a
    /// goal that is not even in sight yet. The default is local;
    /// `RUSTDIVE_EMBED_URL` can point it at another machine, and then warming
    /// up is not our decision.
    pub fn is_local(&self) -> bool {
        matches!(
            self.host.as_str(),
            "127.0.0.1" | "localhost" | "::1" | "[::1]"
        )
    }
}

/// The text with which the warm-up nudges the model.
///
/// Deliberately not a real candidate: the warm-up is not meant to learn
/// anything about the world, only to bring weights into memory.
const WARM_TEXT: &str = "rustdive";

/// Why path 2 is not available.
///
/// Shown as text and never swallowed: "no model" is a different state than
/// "the model says nothing", and both are a different state than "no
/// candidate". Whoever confuses the three looks in the wrong place.
#[derive(Debug, Clone, PartialEq)]
pub enum Unavailable {
    NoConnection(String),
    NoModel(String),
    BadReply(String),
}

impl std::fmt::Display for Unavailable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Unavailable::NoConnection(m) => write!(f, "no connection: {m}"),
            Unavailable::NoModel(m) => write!(f, "no embedding model: {m}"),
            Unavailable::BadReply(m) => write!(f, "unusable reply: {m}"),
        }
    }
}

/// A result from path 2.
pub struct Semantic {
    pub ranked: Vec<Scored>,
    pub confidence: Confidence,
    /// Milliseconds for the model call, without reading the tree.
    pub call_ms: f64,
    pub dim: usize,
    pub candidates: usize,
}

/// Holds the connection and the model.
pub struct Embedder {
    conn: Conn,
    pub endpoint: Endpoint,
    cache: EmbedCache,
}

impl Embedder {
    pub fn connect(endpoint: Endpoint) -> Result<Embedder, Unavailable> {
        let mut conn = Conn::connect(&endpoint.host, endpoint.port, Duration::from_secs(20))
            .map_err(Unavailable::NoConnection)?;
        if let Some(key) = &endpoint.api_key {
            conn.authorize(key);
        }
        let cache = if std::env::var("RUSTDIVE_NO_CACHE").is_ok() {
            EmbedCache::disabled()
        } else {
            // The name contains the service, not just the model: the same model
            // name on another machine returns vectors of equal dimension that
            // cannot be compared.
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

    /// How often the cache has hit since the process started.
    pub fn cache_stats(&self) -> (usize, usize) {
        (self.cache.hits(), self.cache.misses())
    }

    /// Loads the model without writing anything into the cache.
    ///
    /// The reason is measured: the same call with 25 candidates costs 798.5 ms
    /// cold and 179.9 ms warm. The 618.6 ms in between are loading, not
    /// computing — and during the measurement they sat right in the critical
    /// path, because the service only touched the model at the first goal.
    ///
    /// Deliberately not via `embed`: warming up the normal way would put a
    /// sentence into the cache that nobody searched for. It would be one miss
    /// fewer in the statistics on every start and one line more in a file that
    /// should only contain real candidates.
    pub fn warm(&mut self) -> Result<usize, Unavailable> {
        let probe = [WARM_TEXT.to_string()];
        let vectors = self.embed_uncached(&probe)?;

        let dim = vectors.first().map(|v| v.len()).unwrap_or(0);
        if dim == 0 {
            return Err(Unavailable::BadReply(
                "warm-up returned a vector of length 0".into(),
            ));
        }
        Ok(dim)
    }

    /// Embeds several texts, using the cache.
    ///
    /// Only texts that have never been seen go to the model. That is the
    /// difference between 470 ms for a whole screen and around 20 ms for the
    /// goal alone: the candidate labels of a window do not change between two
    /// steps, the goal does.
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
                "{} vectors for {} missing texts",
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

    /// The actual model calls, without cache.
    fn embed_uncached(&mut self, texts: &[String]) -> Result<Vec<Vec<f32>>, Unavailable> {
        if texts.is_empty() {
            return Ok(Vec::new());
        }

        // Ollama native. Replies with {"embeddings": [[...]]}.
        // `keep_alive` pins the model in memory between requests (one hour by
        // default, see llm::keep_alive): without it every cold ranking pays
        // the load again. No `num_ctx` here on purpose — an embedding model
        // keeps its own small context (measured: embeddinggemma loads at 2048
        // regardless of the server default), and asking for a large window
        // would only waste memory. Servers that do not know the field ignore
        // it.
        let mut native = serde_json::json!({ "model": self.endpoint.model, "input": texts });
        if let Some(ka) = crate::llm::keep_alive() {
            native["keep_alive"] = serde_json::json!(ka);
        }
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
                        "{} vectors for {} texts",
                        out.len(),
                        texts.len()
                    )));
                }
                Err(Unavailable::BadReply(trunc(&raw, 120).to_string()))
            }
            Err(e) if e.contains("HTTP 404") => {
                // Older Ollama service: /api/embeddings takes one text.
                self.embed_legacy(texts)
            }
            Err(e) if e.contains("HTTP 4") => {
                // Maybe a llama.cpp server: try the chat-completions shape.
                self.embed_chat_completions(texts)
                    .map_err(|_| Unavailable::NoModel(e))
            }
            Err(e) => Err(Unavailable::NoConnection(e)),
        }
    }

    /// Older Ollama interface, one text per call.
    fn embed_legacy(&mut self, texts: &[String]) -> Result<Vec<Vec<f32>>, Unavailable> {
        let mut out = Vec::with_capacity(texts.len());
        for t in texts {
            let mut body = serde_json::json!({ "model": self.endpoint.model, "prompt": t });
            if let Some(ka) = crate::llm::keep_alive() {
                body["keep_alive"] = serde_json::json!(ka);
            }
            let raw = self
                .conn
                .post_json("/api/embeddings", &body.to_string())
                .map_err(Unavailable::NoConnection)?;
            let v: serde_json::Value =
                serde_json::from_str(&raw).map_err(|e| Unavailable::BadReply(e.to_string()))?;
            let arr = v
                .get("embedding")
                .and_then(|e| e.as_array())
                .ok_or_else(|| Unavailable::BadReply("no embedding field".into()))?;
            out.push(parse_vector(arr)?);
        }
        Ok(out)
    }

    /// The chat-completions shape as a llama.cpp server with `--embeddings` returns it.
    fn embed_chat_completions(&mut self, texts: &[String]) -> Result<Vec<Vec<f32>>, Unavailable> {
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
            .ok_or_else(|| Unavailable::BadReply("no data field".into()))?;
        let mut out = Vec::with_capacity(data.len());
        for item in data {
            let arr = item
                .get("embedding")
                .and_then(|e| e.as_array())
                .ok_or_else(|| Unavailable::BadReply("no embedding field".into()))?;
            out.push(parse_vector(arr)?);
        }
        Ok(out)
    }

    /// Ranks the candidates against the goal.
    ///
    /// `candidates` are the texts that describe the nodes, in the order in
    /// which the caller addresses them later. The index in the result points at
    /// that order.
    pub fn rank_against(
        &mut self,
        goal: &str,
        candidates: &[String],
        thresholds: Thresholds,
    ) -> Result<Semantic, Unavailable> {
        if candidates.is_empty() {
            return Err(Unavailable::BadReply("no candidates".into()));
        }

        // Goal at position 0, so a single call covers everything.
        let mut texts = Vec::with_capacity(candidates.len() + 1);
        texts.push(goal.to_string());
        texts.extend(candidates.iter().cloned());

        let t0 = std::time::Instant::now();
        let vectors = self.embed(&texts)?;
        let call_ms = t0.elapsed().as_secs_f64() * 1000.0;

        if vectors.len() != texts.len() {
            return Err(Unavailable::BadReply(format!(
                "{} vectors for {} texts",
                vectors.len(),
                texts.len()
            )));
        }

        // All vectors must have the same dimension. Otherwise `cosine` silently
        // returns 0.0 for the deviating candidate, it can never win, and the
        // wrong vector travels into the cache.
        let dim = vectors[0].len();
        if dim == 0 {
            return Err(Unavailable::BadReply("vector of length 0".into()));
        }
        if let Some(i) = vectors.iter().position(|v| v.len() != dim) {
            return Err(Unavailable::BadReply(format!(
                "vector {i} has {} dimensions instead of {dim}",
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
            .ok_or_else(|| Unavailable::BadReply("vector contains no number".into()))?;
        out.push(f as f32);
    }
    Ok(out)
}

fn parse_matrix(arr: &[serde_json::Value]) -> Result<Vec<Vec<f32>>, Unavailable> {
    let mut out = Vec::with_capacity(arr.len());
    for row in arr {
        let inner = row
            .as_array()
            .ok_or_else(|| Unavailable::BadReply("vector is not a list".into()))?;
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

/// Looks for an embedding model among the installed ones.
///
/// Order: the explicitly set name, then anything with `embed` in its name,
/// then Ollama's capability field. Using a generation model as an embedding
/// returns vectors that are formally correct and useless in content — so
/// nothing is guessed here.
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

/// Asks for the installed models without holding the connection.
pub fn list_models(endpoint: &Endpoint) -> Result<Vec<(String, Vec<String>)>, String> {
    let mut conn = Conn::connect(&endpoint.host, endpoint.port, Duration::from_secs(3))?;
    let raw = conn.get("/api/tags")?;
    let v: serde_json::Value = serde_json::from_str(&raw).map_err(|e| e.to_string())?;
    let models = v
        .get("models")
        .and_then(|m| m.as_array())
        .ok_or_else(|| "no models field".to_string())?;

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

    /// A warm-up against another machine would be network traffic without an
    /// order. The default must not allow it, and an attached endpoint must not
    /// allow it silently.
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
    fn model_choice_prefers_the_name() {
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
    fn model_choice_finds_embedding_in_the_name() {
        let installed = vec![
            ("qwen3:1.7b".to_string(), vec!["completion".to_string()]),
            ("nomic-embed-text:latest".to_string(), vec![]),
        ];
        assert_eq!(
            pick_model(&installed, "doesnotexist").as_deref(),
            Some("nomic-embed-text:latest")
        );
    }

    #[test]
    fn model_choice_takes_no_generation_model() {
        // Without an embedding model nothing is chosen. A generation model does
        // return numbers, but no usable similarities.
        let installed = vec![("qwen3:1.7b".to_string(), vec!["completion".to_string()])];
        assert_eq!(pick_model(&installed, "missing"), None);
    }

    #[test]
    fn vector_with_text_is_rejected() {
        let arr = vec![serde_json::json!(1.0), serde_json::json!("two")];
        assert!(parse_vector(&arr).is_err());
    }

    #[test]
    fn vector_is_read() {
        let arr = vec![serde_json::json!(0.5), serde_json::json!(-0.25)];
        assert_eq!(parse_vector(&arr).unwrap(), vec![0.5, -0.25]);
    }
}
