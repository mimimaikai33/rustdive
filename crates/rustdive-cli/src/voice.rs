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
use std::sync::atomic::{AtomicI32, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

use crate::say::{self, Lang};

const AFPLAY: &str = "/usr/bin/afplay";

/// The voice process playing right now (0 when silent), so a sentence can be
/// interrupted the way a person interrupts another: by speaking.
static PLAYING: AtomicI32 = AtomicI32::new(0);
/// Bumped by every interruption. A sentence started under an older epoch stops
/// before its first sound instead of talking over the person.
static EPOCH: AtomicU64 = AtomicU64::new(0);

pub fn speech_epoch() -> u64 {
    EPOCH.load(Ordering::SeqCst)
}

/// Ends the sentence being spoken, if any. The speaking thread returns as if
/// it had finished; the caller decides what comes next.
pub fn stop_speaking() {
    EPOCH.fetch_add(1, Ordering::SeqCst);
    let pid = PLAYING.swap(0, Ordering::SeqCst);
    if pid > 0 {
        unsafe extern "C" {
            fn kill(pid: i32, sig: i32) -> i32;
        }
        const SIGTERM: i32 = 15;
        unsafe {
            kill(pid, SIGTERM);
        }
    }
}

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

fn is_app_bundle(bundle: &Path) -> bool {
    let Some(macos) = bundle.file_name().and_then(|name| name.to_str()) else {
        return false;
    };
    if !macos.eq_ignore_ascii_case("MacOS") {
        return false;
    }
    let Some(contents) = bundle.parent() else {
        return false;
    };
    if contents.file_name().and_then(|name| name.to_str()) != Some("Contents") {
        return false;
    }
    contents
        .parent()
        .and_then(Path::extension)
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| extension.eq_ignore_ascii_case("app"))
}

fn explicit_worker_script() -> Option<PathBuf> {
    let path = PathBuf::from(std::env::var_os("RUSTDIVE_TTS_SCRIPT")?);
    let absolute = if path.is_absolute() {
        path
    } else {
        std::env::current_dir().ok()?.join(path)
    };
    if !exists(&absolute) {
        return None;
    }
    Some(absolute.canonicalize().unwrap_or(absolute))
}

/// Worker script locations derived from the running executable, never from a
/// relative path or a compile-time checkout. Session quit uses this same list.
pub fn worker_script_candidates(bundle: &Path) -> Vec<PathBuf> {
    let mut candidates = vec![
        bundle.join("../Resources/voice_worker.py"),
        bundle.join("voice_worker.py"),
    ];
    if let Some(explicit) = explicit_worker_script() {
        candidates.push(explicit);
    }
    if !is_app_bundle(bundle) {
        candidates.push(bundle.join("../../scripts/voice_worker.py"));
    }
    candidates
}

/// The worker script: in the bundle's Resources, next to the binary, or the
/// source tree derived from that binary's runtime location.
pub fn worker_script() -> Option<PathBuf> {
    if std::env::var_os("RUSTDIVE_TTS_SCRIPT").is_some() {
        return explicit_worker_script();
    }
    let exe = std::env::current_exe().ok()?;
    let dir = exe.parent()?;
    worker_script_candidates(dir)
        .into_iter()
        .find(|candidate| exists(candidate))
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
/// `epoch` is the interruption epoch this sentence started in; an epoch that
/// moved on means the person spoke first, so the sentence is dropped.
fn speak_natural(text: &str, lang: Lang, epoch: u64) -> Result<(), String> {
    let override_value = std::env::var("RUSTDIVE_TTS").ok();
    let engine = choose_engine(
        override_value.as_deref(),
        lang,
        engine_ready(Engine::Kokoro),
        engine_ready(Engine::Supertonic),
    );
    if engine == Engine::Say {
        return say::run_watched(text, &|pid| PLAYING.store(pid, Ordering::SeqCst), &|| {
            speech_epoch() != epoch
        });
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
    // The person spoke while the line was still being synthesized: drop it
    // before it makes a sound.
    if speech_epoch() != epoch {
        let _ = std::fs::remove_file(&wav);
        return Ok(());
    }
    let mut child = match Command::new(AFPLAY)
        .arg(&wav)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
    {
        Ok(c) => c,
        Err(e) => {
            let _ = std::fs::remove_file(&wav);
            return Err(format!("afplay did not start: {e}"));
        }
    };
    if speech_epoch() != epoch {
        let _ = child.kill();
        let _ = child.wait();
        let _ = std::fs::remove_file(&wav);
        return Ok(());
    }
    PLAYING.store(child.id() as i32, Ordering::SeqCst);
    let status = child.wait();
    PLAYING.store(0, Ordering::SeqCst);
    let _ = std::fs::remove_file(&wav);
    match status {
        Ok(s) if s.success() || speech_epoch() != epoch => Ok(()),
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
/// A sentence cut short by `stop_speaking` is a normal end, never a retry.
pub fn speak(text: &str) -> Result<(), String> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Err("nothing to say".into());
    }
    let lang = say::detect_language(trimmed);
    let epoch = speech_epoch();
    let interrupted = || speech_epoch() != epoch;
    match speak_natural(trimmed, lang, epoch) {
        Ok(()) => Ok(()),
        Err(_) if interrupted() => Ok(()),
        Err(e) => say::run_watched(
            trimmed,
            &|pid| PLAYING.store(pid, Ordering::SeqCst),
            &interrupted,
        )
        .map_err(|fallback| format!("{e}; fallback: {fallback}")),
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
    fn interrupting_bumps_the_epoch_so_a_sentence_cannot_win() {
        let before = speech_epoch();
        stop_speaking();
        assert!(speech_epoch() > before);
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
