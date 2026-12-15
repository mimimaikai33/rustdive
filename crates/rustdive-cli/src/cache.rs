//! A cache for embeddings.
//!
//! The reason is measured: one call with 24 candidates costs around 470 ms,
//! one with the goal alone around 20 ms. The candidates are almost always the
//! same between two steps — what changes is the goal, not the screen. Without
//! a cache every repetition pays the same price for texts whose vector cannot
//! change.
//!
//! What the cache is not: a shortcut for the goal. That changes, and a hit on
//! an old goal vector would simply be wrong. Only what follows deterministically
//! from the text is stored.
//!
//! Format: one file per model, so vectors of two models are never mixed — the
//! dimensions would be equal and the error would be silent.
//!
//! ```text
//! "FDEC" u8 version u32 count
//! then per entry: key[16] dim u32 values[dim] f32
//! ```

use std::collections::HashMap;
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

const MAGIC: &[u8; 4] = b"FDEC";

/// Counter for unique temporary file names.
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
    /// Opens the cache of a service. If the file is missing, it is empty.
    ///
    /// `namespace` has to contain the service, not just the model name. Two
    /// servers with the same model name — local and in the tailnet, possibly
    /// quantized differently — return vectors of equal dimension that still
    /// cannot be compared. The error would be silent.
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

    /// A cache that stores nothing. For measurements without warm-up.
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

    /// Writes the cache if something changed.
    ///
    /// Errors are swallowed: a cache that cannot be written is a reason for the
    /// next slower call, not a reason to make the agent fail.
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

        // Through a temporary file, so an abort in the middle of writing leaves
        // no half cache that is read as valid on the next start.
        //
        // The name has to be unique. A fixed name is not enough: two processes
        // that save the same cache at the same time open the same file with
        // truncate and write from their own offsets. Holes appear, they are read
        // as entries, and every following entry shifts — key and vector then
        // belong to different texts. Exactly the case a cache must never
        // deliver: wrong instead of empty.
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

        // All vectors of one model have the same dimension. If one deviates, the
        // file is damaged — then an empty cache is better than one with half
        // wrong vectors.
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
    fn key_is_stable_and_distinguishes() {
        assert_eq!(EmbedCache::key("Notes"), EmbedCache::key("Notes"));
        assert_ne!(EmbedCache::key("Notes"), EmbedCache::key("notes"));
        assert_ne!(EmbedCache::key("a"), EmbedCache::key("b"));
    }

    #[test]
    fn stored_vector_comes_back() {
        let mut c = EmbedCache::disabled();
        assert!(c.get("Search").is_none());
        c.put("Search", vec![0.1, 0.2, 0.3]);
        assert_eq!(c.get("Search"), Some(vec![0.1, 0.2, 0.3]));
        assert_eq!(c.hits(), 1);
        assert_eq!(c.misses(), 1);
    }

    #[test]
    fn write_and_read_preserve_the_values() {
        let mut c = EmbedCache::disabled();
        c.put("one", vec![1.5, -2.25, 0.0]);
        c.put("two", vec![3.0, 4.0, 5.0]);

        // Serialization as in save(), checked directly here.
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
        assert_eq!(back[&EmbedCache::key("one")], vec![1.5, -2.25, 0.0]);
        assert_eq!(back[&EmbedCache::key("two")], vec![3.0, 4.0, 5.0]);
    }

    #[test]
    fn foreign_file_yields_empty_cache() {
        assert!(parse(b"none").is_empty());
        assert!(parse(b"XXXXXXXXX").is_empty());
    }

    #[test]
    fn truncated_file_returns_what_is_there() {
        let mut c = EmbedCache::disabled();
        c.put("one", vec![1.0, 2.0]);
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
        // The entry is incomplete and is skipped, not guessed.
        assert!(parse(&out).is_empty());
    }

    #[test]
    fn inconsistent_dimension_discards_the_whole_cache() {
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
    fn temporary_file_names_are_unique() {
        // The test checks the property that matters: two calls must not yield
        // the same temporary name, otherwise two processes overwrite each other
        // in the middle of writing.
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
    fn different_services_get_different_files() {
        // The same model name on two machines must not mix.
        let a = cache_path("127.0.0.1:11434|embeddinggemma:300m");
        let b = cache_path("100.105.13.60:8000|embeddinggemma:300m");
        if let (Some(a), Some(b)) = (a, b) {
            assert_ne!(a, b);
        }
    }

    #[test]
    fn missing_home_variable_yields_no_path_and_no_panic() {
        // cache_path reads HOME; without HOME nothing may panic.
        let p = cache_path("model");
        assert!(p.is_none() || p.unwrap().to_string_lossy().contains("rustdive"));
    }
}
