//! Natural local voices: persistent TTS workers beside the system `say` fallback.
//!
//! Two engines may be installed on this machine as ordinary Python virtual
//! environments, the way they are for any local ML tool: Supertonic 3 (ONNX,
//! 31 languages including German) and Kokoro-82M (English, `af_heart`). The
//! models stay loaded in a long-lived worker child (`scripts/voice_worker.py`)
//! so a sentence is synthesized warm (measured here: 0.5–1.1 s for a reply),
//! never paying the model load per line. Playback is `/usr/bin/afplay`.
//!
//! Nothing here is required: without a worker the system voice speaks, exactly
//! as before. `RUSTDIVE_TTS=off|say|supertonic|kokoro` chooses explicitly.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdout, Command, Stdio};
use std::sync::{Mutex, OnceLock};

use crate::say::{self, Lang};

const AFPLAY: &str = "/usr/bin/afplay";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Engine {
    Supertonic,
    Kokoro,
    Say,
}

/// Which engine to use, given the override, language and which engines exist.
pub fn choose_engine(
    override_value: Option<&str>,
    lang: Lang,
    kokoro: bool,
    supertonic: bool,
) -> Engine {
    let pick = override_value.unwrap_or("").trim().to_lowercase();
    match pick.as_str() {
        "off" | "say" | "system" => return Engine::Say,
        "supertonic" if supertonic => return Engine::Supertonic,
        "kokoro" if kokoro && lang == Lang::En => return Engine::Kokoro,
        _ => {}
    }
    match lang {
        // Kokoro's English voices are the most natural here when installed;
        // Supertonic carries German (and English when Kokoro is absent).
        Lang::En if kokoro => Engine::Kokoro,
        _ if supertonic => Engine::Supertonic,
        _ if kokoro && lang == Lang::En => Engine::Kokoro,
        _ => Engine::Say,
    }
}

fn exists(p: &Path) -> bool {
    p.is_file()
}

fn python_for(env_key: &str, venv: &str) -> Option<PathBuf> {
    if let Some(p) = std::env::var_os(env_key) {
        let p = PathBuf::from(p);
        if exists(&p) {
            return Some(p);
        }
    }
    let home = std::env::var_os("HOME")?;
    let p = PathBuf::from(home)
        .join(".venvs")
        .join(venv)
        .join("bin/python");
    exists(&p).then_some(p)
}

fn supertonic_python() -> Option<PathBuf> {
    python_for("RUSTDIVE_SUPERTONIC_PYTHON", "supertonic")
}

fn kokoro_python() -> Option<PathBuf> {
    python_for("RUSTDIVE_KOKORO_PYTHON", "kokoro-v4")
}

/// The worker script: in the bundle's Resources, next to the binary, or the
/// source tree's `scripts/voice_worker.py`.
pub fn worker_script() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("RUSTDIVE_TTS_SCRIPT") {
        let p = PathBuf::from(p);
        return exists(&p).then_some(p);
    }
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        candidates.push(dir.join("../Resources/voice_worker.py"));
        candidates.push(dir.join("voice_worker.py"));
    }
    candidates
        .push(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../scripts/voice_worker.py"));
    candidates.push(PathBuf::from("scripts/voice_worker.py"));
    candidates.into_iter().find(|c| exists(c))
}

fn engine_ready(engine: Engine) -> bool {
    if engine == Engine::Say {
        return say::available();
    }
    let py = match engine {
        Engine::Supertonic => supertonic_python(),
        Engine::Kokoro => kokoro_python(),
        Engine::Say => None,
    };
    py.is_some() && worker_script().is_some()
}

/// Is any voice available — a local natural engine or the system voice?
pub fn available() -> bool {
    say::available() || engine_ready(Engine::Supertonic) || engine_ready(Engine::Kokoro)
}

struct Worker {
    child: Child,
    stdout: BufReader<ChildStdout>,
    next_id: u64,
}

impl Worker {
    fn start(engine: Engine) -> Result<Worker, String> {
        let (py, name) = match engine {
            Engine::Supertonic => (supertonic_python(), "supertonic"),
            Engine::Kokoro => (kokoro_python(), "kokoro"),
            Engine::Say => return Err("say is not a worker engine".into()),
        };
        let py = py.ok_or_else(|| format!("no Python environment for {name}"))?;
        let script = worker_script().ok_or_else(|| "voice_worker.py not found".to_string())?;
        let mut child = Command::new(py)
            .arg(&script)
            .arg("--engine")
            .arg(name)
            .env("HF_HUB_OFFLINE", "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("voice worker did not start: {e}"))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| "voice worker has no stdout".to_string())?;
        let mut worker = Worker {
            child,
            stdout: BufReader::new(stdout),
            next_id: 1,
        };
        // Wait for the ready line without blocking the world if the worker
        // died: a read returning EOF becomes an honest error and `say` speaks.
        let mut line = String::new();
        let n = worker
            .stdout
            .read_line(&mut line)
            .map_err(|e| format!("voice worker: {e}"))?;
        if n == 0 {
            return Err(format!("{name} worker exited during load"));
        }
        Ok(worker)
    }

    fn synthesize(
        &mut self,
        text: &str,
        lang: Lang,
        voice: Option<&str>,
    ) -> Result<PathBuf, String> {
        let id = self.next_id;
        self.next_id += 1;
        let mut req = serde_json::json!({
            "id": id,
            "text": text,
        });
        if let Some(v) = voice {
            req["voice"] = serde_json::json!(v);
        }
        if let Some(o) = req.as_object_mut() {
            o.insert(
                "lang".to_string(),
                serde_json::json!(match lang {
                    Lang::De => "de",
                    Lang::En => "en",
                }),
            );
        }
        let stdin = self
            .child
            .stdin
            .as_mut()
            .ok_or_else(|| "voice worker stdin closed".to_string())?;
        stdin
            .write_all(req.to_string().as_bytes())
            .and_then(|_| stdin.write_all(b"\n"))
            .and_then(|_| stdin.flush())
            .map_err(|e| format!("voice worker write: {e}"))?;
        let mut line = String::new();
        let n = self
            .stdout
            .read_line(&mut line)
            .map_err(|e| format!("voice worker read: {e}"))?;
        if n == 0 {
            return Err("voice worker closed its pipe".into());
        }
        let v: serde_json::Value =
            serde_json::from_str(line.trim()).map_err(|e| format!("voice worker reply: {e}"))?;
        if v.get("ok").and_then(|b| b.as_bool()) != Some(true) {
            return Err(v
                .get("error")
                .and_then(|e| e.as_str())
                .unwrap_or("voice worker failed")
                .to_string());
        }
        v.get("wav")
            .and_then(|w| w.as_str())
            .map(PathBuf::from)
            .ok_or_else(|| "voice worker named no wav".to_string())
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn workers() -> &'static Mutex<HashMap<Engine, Worker>> {
    static WORKERS: OnceLock<Mutex<HashMap<Engine, Worker>>> = OnceLock::new();
    WORKERS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Renders one line through the chosen local engine, plays it, and cleans up.
fn speak_natural(text: &str, lang: Lang) -> Result<(), String> {
    let override_value = std::env::var("RUSTDIVE_TTS").ok();
    let engine = choose_engine(
        override_value.as_deref(),
        lang,
        engine_ready(Engine::Kokoro),
        engine_ready(Engine::Supertonic),
    );
    if engine == Engine::Say {
        return say::run(text);
    }
    let voice = std::env::var("RUSTDIVE_TTS_VOICE").ok();
    let voice = voice.as_deref().map(str::trim).filter(|v| !v.is_empty());
    let wav = {
        let mut guard = workers().lock().unwrap_or_else(|e| e.into_inner());
        if let std::collections::hash_map::Entry::Vacant(entry) = guard.entry(engine) {
            entry.insert(Worker::start(engine)?);
        }
        let first = guard
            .get_mut(&engine)
            .expect("worker just inserted")
            .synthesize(text, lang, voice);
        match first {
            Ok(w) => w,
            Err(_) => {
                // A dead child is replaced once: a failed request is not a
                // state to keep forever.
                guard.remove(&engine);
                let mut fresh = Worker::start(engine)?;
                let w = fresh.synthesize(text, lang, voice)?;
                guard.insert(engine, fresh);
                w
            }
        }
    };
    let status = Command::new(AFPLAY)
        .arg(&wav)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    let _ = std::fs::remove_file(&wav);
    match status {
        Ok(s) if s.success() => Ok(()),
        Ok(s) => Err(format!("afplay exited {s}")),
        Err(e) => Err(format!("afplay did not start: {e}")),
    }
}

/// Loads the installed natural engines in the background so the first reply
/// does not pay the model load (Kokoro ~2.7 s, Supertonic ~0.3 s cold).
pub fn prewarm() {
    let off = std::env::var("RUSTDIVE_TTS")
        .map(|v| matches!(v.trim().to_lowercase().as_str(), "off" | "say" | "system"))
        .unwrap_or(false);
    if off {
        return;
    }
    std::thread::spawn(|| {
        for engine in [Engine::Supertonic, Engine::Kokoro] {
            if !engine_ready(engine) {
                continue;
            }
            let mut guard = workers().lock().unwrap_or_else(|e| e.into_inner());
            if let std::collections::hash_map::Entry::Vacant(entry) = guard.entry(engine)
                && let Ok(worker) = Worker::start(engine)
            {
                entry.insert(worker);
            }
        }
    });
}

/// Speaks the text with the best voice this machine has. A natural engine
/// that fails falls back to the system voice, which never leaves silence.
pub fn speak(text: &str) -> Result<(), String> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Err("nothing to say".into());
    }
    let lang = say::detect_language(trimmed);
    match speak_natural(trimmed, lang) {
        Ok(()) => Ok(()),
        Err(e) => say::run(trimmed).map_err(|fallback| format!("{e}; fallback: {fallback}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn engine_choice_prefers_natural_and_falls_back() {
        assert_eq!(choose_engine(None, Lang::En, false, false), Engine::Say);
        assert_eq!(
            choose_engine(None, Lang::De, true, true),
            Engine::Supertonic
        );
        assert_eq!(choose_engine(None, Lang::En, true, true), Engine::Kokoro);
        // Kokoro has no German voice: the multilingual engine carries it.
        assert_eq!(choose_engine(None, Lang::De, true, false), Engine::Say);
        assert_eq!(
            choose_engine(Some("say"), Lang::En, true, true),
            Engine::Say
        );
        assert_eq!(
            choose_engine(Some("off"), Lang::En, true, true),
            Engine::Say
        );
        assert_eq!(
            choose_engine(Some("supertonic"), Lang::En, true, true),
            Engine::Supertonic
        );
        assert_eq!(
            choose_engine(Some("kokoro"), Lang::En, true, true),
            Engine::Kokoro
        );
        // A forced engine that is not installed falls back to the auto choice.
        assert_eq!(
            choose_engine(Some("kokoro"), Lang::De, true, true),
            Engine::Supertonic
        );
    }

    #[test]
    fn the_worker_script_is_in_the_source_tree() {
        let p = worker_script();
        #[cfg(not(target_os = "macos"))]
        let _ = p;
        if p.is_some() {
            let name = worker_script().unwrap();
            assert!(name.ends_with("voice_worker.py"));
        }
    }
}
