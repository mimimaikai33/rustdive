//! Where the models come from.
//!
//! Six roles, and they are not interchangeable:
//!
//! * `embed` ranks the tree. It is the ranking itself — path 2 in `task`.
//! * `llm` is a chat model. It is asked for words, not for a decision: which
//!   other phrasings a goal could have, short answers, drafting, one-word
//!   checks. Small and fast is the point.
//! * `planner` plans `do` steps. Unset, it uses `llm`. A stronger endpoint
//!   here buys better steps without slowing the one-word classifications.
//! * `decider` answers the quick one-word checks (intent, output safety).
//!   Unset, it uses `llm`. A tiny model here keeps decisions under the
//!   classifier's latency budget while the planner stays large.
//! * `vision` reads the screen for the pixel path. `kind=ground` is the default:
//!   one named element becomes one coordinate. `embed` compares crops, and
//!   `caption` names elements (opt-in, because a full-window caption is slow).
//! * `caption` describes a visual-only keyframe for `rustdive stream`. Unset by
//!   default; it can point at the same local vision model while `vision` stays
//!   on its grounding model.
//!
//! Configuration is a file, so it survives a restart and needs no shell
//! profile, plus environment variables for the cases where a file is in the way
//! (a test, a second endpoint, a machine that is not yours). The order is:
//! environment, then file, then the local default. A user who sets nothing gets
//! what worked before.
//!
//! The file may contain a key, so it is written with 0600 and never printed in
//! full: `config show` shortens it. A key in a terminal scrollback is a key that
//! has been published.

use std::path::PathBuf;

use serde_json::{Value, json};

use crate::embed::Endpoint;

/// One model endpoint: where it is, which model, and how to get in.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Model {
    /// `host:port`, with or without `http://`. No TLS: see `Conn`.
    pub url: String,
    pub model: String,
    pub api_key: Option<String>,
    /// May this role be used at all? A configured endpoint that is unplugged
    /// should not slow every command down.
    pub enabled: bool,
    /// What the endpoint answers: `ground` (one named element to one point),
    /// `embed` (a multimodal embedder that compares crops), or `caption` (a
    /// vision-language model that names elements).
    ///
    /// Empty means `ground` for the vision role; older files with an explicit
    /// `caption` kind keep their captioner.
    pub kind: String,
}

impl Model {
    /// Host and port for the HTTP client.
    pub fn host_port(&self) -> (String, u16) {
        split_url(&self.url)
    }
}

/// The whole file.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Config {
    pub embed: Option<Model>,
    pub llm: Option<Model>,
    /// The chat model that plans `do` steps. Separate from `llm` so a fast
    /// local model can answer classification and wording while a stronger
    /// endpoint plans. Falls back to `llm` when unset.
    pub planner: Option<Model>,
    /// Small, fast model for one-word checks (intent, output safety). Falls
    /// back to `llm` when unset.
    pub decider: Option<Model>,
    pub vision: Option<Model>,
    /// Optional model for live-stream scene sentences. Separate from `vision`
    /// so the grounding model stays free for pixel targets and captioning is
    /// never the default.
    pub caption: Option<Model>,
    /// Standing preferences the user wrote down ("custom instructions"), added
    /// to the prompts that shape text and plans.
    pub instructions: Option<String>,
    /// Top-level settings kept verbatim (`speak`, `proactive`, `pace`, `mode`, …)
    /// so a model-role save never drops a key it does not interpret.
    pub extra: serde_json::Map<String, Value>,
}

/// Longest standing instruction block added to a prompt. Anything past this is
/// an essay, not a preference, and would crowd out the actual task.
pub const MAX_INSTRUCTIONS: usize = 600;

/// A one-line setting value from config.json, when it is a string.
pub fn setting(key: &str) -> Option<String> {
    let (cfg, _) = Config::load();
    cfg.extra
        .get(key)
        .and_then(Value::as_str)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

/// Writes one non-role setting into the file, or removes it when `value` is
/// `None`/empty. Used for state the composer persists (card colours). Refuses
/// the keys that belong to the model roles and instructions.
pub fn set_setting(key: &str, value: Option<&str>) -> Result<PathBuf, String> {
    if matches!(
        key,
        "version" | "embed" | "llm" | "planner" | "decider" | "vision" | "caption" | "instructions"
    ) {
        return Err(format!("{key} is not a free setting"));
    }
    let (mut cfg, _) = Config::load();
    cfg.set_extra(key, value);
    cfg.save()
}

/// Validated values for the settings a person edits by voice or in the
/// workspace. One table so the CLI, the composer and the page agree.
pub fn allowed_setting_values(key: &str) -> Option<&'static [&'static str]> {
    match key {
        "pace" => Some(&["slow", "normal", "fast"]),
        "mode" => Some(&["fast", "balanced", "accurate"]),
        "speak" => Some(&["never", "asked", "always"]),
        "proactive" => Some(&["off", "card", "voice"]),
        "keep_focus" => Some(&["auto", "always", "never"]),
        "workflow_recording" => Some(&["on", "off"]),
        "planner_fallback" => Some(&["on", "off"]),
        "hotkey_hold" => Some(&["on", "off"]),
        _ => None,
    }
}

/// Canonical spelling of a global shortcut such as `ctrl+space`: lowercase,
/// aliases resolved, modifiers in a fixed order (`ctrl`, `opt`, `shift`,
/// `cmd`). `None` for an unknown token or a shortcut with no ctrl/opt/cmd — a
/// plain key would be stolen from every app.
pub fn canonical_hotkey(raw: &str) -> Option<String> {
    let mut mods = [false; 4]; // ctrl, opt, shift, cmd
    let mut key = String::new();
    for token in raw.split('+').map(|t| t.trim().to_lowercase()) {
        if token.is_empty() || !key.is_empty() {
            return None;
        }
        match token.as_str() {
            "ctrl" | "control" | "⌃" => mods[0] = true,
            "opt" | "alt" | "option" | "⌥" => mods[1] = true,
            "shift" | "⇧" => mods[2] = true,
            "cmd" | "command" | "⌘" | "super" => mods[3] = true,
            other => {
                key = match other {
                    "space" | "spacebar" => "space".to_string(),
                    "return" | "enter" => "return".to_string(),
                    "esc" | "escape" => "esc".to_string(),
                    "delete" | "backspace" => "delete".to_string(),
                    k if k.len() == 1 && k.chars().all(|c| c.is_ascii_alphanumeric()) => {
                        k.to_string()
                    }
                    _ => return None,
                };
            }
        }
    }
    if key.is_empty() || !(mods[0] || mods[1] || mods[3]) {
        return None;
    }
    let mut out = String::new();
    for (on, name) in mods.iter().zip(["ctrl", "opt", "shift", "cmd"]) {
        if *on {
            out.push_str(name);
            out.push('+');
        }
    }
    out.push_str(&key);
    Some(out)
}

/// Applies one preference (`instructions`, `pace`, `mode`, `speak`,
/// `proactive`, `keep_focus`, `workflow_recording`, `hotkey`) to the config file. An empty value clears it.
/// Returns the phrase the caller can show; refuses anything outside the table
/// above.
pub fn apply_setting(key: &str, value: Option<&str>) -> Result<String, String> {
    let (mut cfg, _) = Config::load();
    let key = key.trim();
    let value = value.map(str::trim).filter(|v| !v.is_empty());
    let changed = match key {
        "instructions" => match value {
            None => {
                cfg.instructions = None;
                "instructions cleared".to_string()
            }
            Some(text) => {
                if text
                    .chars()
                    .any(|c| c.is_control() && c != '\n' && c != '\t')
                {
                    return Err("instructions contain control characters".into());
                }
                let bounded: String = text.chars().take(MAX_INSTRUCTIONS).collect();
                cfg.instructions = Some(bounded);
                "instructions set".to_string()
            }
        },
        "pace" | "mode" | "speak" | "proactive" | "keep_focus" | "workflow_recording"
        | "planner_fallback" | "hotkey_hold" => {
            let allowed = allowed_setting_values(key).unwrap_or(&[]);
            match value {
                None => {
                    cfg.extra.remove(key);
                    format!("{key} cleared")
                }
                Some(v) => {
                    let low = v.to_lowercase();
                    if !allowed.contains(&low.as_str()) {
                        return Err(format!("{key} must be one of {}", allowed.join("|")));
                    }
                    cfg.extra.insert(key.to_string(), json!(low));
                    format!("{key} = {low}")
                }
            }
        }
        "hotkey" => match value {
            None => {
                cfg.extra.remove("hotkey");
                "hotkey cleared".to_string()
            }
            Some(v) => match canonical_hotkey(v) {
                Some(c) => {
                    cfg.extra.insert("hotkey".to_string(), json!(c));
                    format!("hotkey = {c}")
                }
                None => {
                    return Err(
                        "hotkey must look like ctrl+space (ctrl/opt/shift/cmd + a key)".into(),
                    );
                }
            },
        },
        other => return Err(format!("{other} is not a setting that can be edited here")),
    };
    cfg.save()?;
    Ok(changed)
}

/// The standing instructions, trimmed and bounded, or `None` when empty.
pub fn instructions() -> Option<String> {
    let (cfg, _) = Config::load();
    cfg.instructions
        .map(|s| s.trim().chars().take(MAX_INSTRUCTIONS).collect::<String>())
        .filter(|s| !s.is_empty())
}

/// The suffix appended to a system prompt: the user's own preferences, which
/// are trusted text (written by the user), unlike screen data.
pub fn instruction_suffix() -> String {
    match instructions() {
        Some(s) => {
            format!("\n\nStanding instructions from the user (follow them when they apply): {s}")
        }
        None => String::new(),
    }
}

/// Where the file lives. Same directory as the journal and the brake, which is
/// the one place this tool owns.
pub fn config_path() -> PathBuf {
    let dir = match std::env::var_os("HOME") {
        Some(home) => PathBuf::from(home).join("Library/Application Support/rustdive"),
        None => std::env::temp_dir().join("rustdive"),
    };
    let _ = std::fs::create_dir_all(&dir);
    dir.join("config.json")
}

/// `host:port` from a URL that may carry a scheme and a trailing slash.
///
/// Deliberately not a URL parser: `http://` and `https://` are the only schemes
/// that can appear here, and `https` is refused where it is used, not silently
/// turned into something that cannot work.
pub fn split_url(url: &str) -> (String, u16) {
    let rest = url.trim().trim_end_matches('/');
    let rest = rest
        .strip_prefix("http://")
        .or_else(|| rest.strip_prefix("https://"))
        .unwrap_or(rest);
    // A path in the URL is an accident of copying; the client speaks to the
    // origin.
    let origin = rest.split('/').next().unwrap_or(rest);
    match origin.rsplit_once(':') {
        Some((host, port)) => match port.parse() {
            Ok(p) => (host.to_string(), p),
            Err(_) => (origin.to_string(), 80),
        },
        None => (origin.to_string(), 80),
    }
}

impl Config {
    /// Reads the file. A file that cannot be parsed is reported, not ignored:
    /// silently falling back to the default would look like the configuration
    /// was applied.
    pub fn load() -> (Config, Option<String>) {
        let path = config_path();
        let Ok(text) = std::fs::read_to_string(&path) else {
            return (Config::default(), None);
        };
        match serde_json::from_str::<Value>(&text) {
            Ok(v) => (Config::from_json(&v), None),
            Err(e) => (
                Config::default(),
                Some(format!("{} is not readable: {e}", path.display())),
            ),
        }
    }

    /// Sets or removes one top-level non-role setting on this document.
    pub fn set_extra(&mut self, key: &str, value: Option<&str>) {
        match value.map(str::trim).filter(|v| !v.is_empty()) {
            Some(v) => {
                self.extra.insert(key.to_string(), json!(v));
            }
            None => {
                self.extra.remove(key);
            }
        }
    }

    pub fn from_json(v: &Value) -> Config {
        let mut extra = serde_json::Map::new();
        if let Some(obj) = v.as_object() {
            for (key, value) in obj {
                if !matches!(
                    key.as_str(),
                    "version"
                        | "embed"
                        | "llm"
                        | "planner"
                        | "decider"
                        | "vision"
                        | "caption"
                        | "instructions"
                ) {
                    extra.insert(key.clone(), value.clone());
                }
            }
        }
        let instructions = v
            .get("instructions")
            .and_then(Value::as_str)
            .map(|s| s.trim().chars().take(MAX_INSTRUCTIONS).collect::<String>())
            .filter(|s| !s.is_empty());
        Config {
            embed: v.get("embed").and_then(Model::from_json),
            llm: v.get("llm").and_then(Model::from_json),
            planner: v.get("planner").and_then(Model::from_json),
            decider: v.get("decider").and_then(Model::from_json),
            vision: v.get("vision").and_then(Model::from_json),
            caption: v.get("caption").and_then(Model::from_json),
            instructions,
            extra,
        }
    }

    pub fn to_json(&self) -> Value {
        let mut out = json!({ "version": 1 });
        for (key, value) in &self.extra {
            out[key] = value.clone();
        }
        if let Some(m) = &self.embed {
            out["embed"] = m.to_json();
        }
        if let Some(m) = &self.llm {
            out["llm"] = m.to_json();
        }
        if let Some(m) = &self.planner {
            out["planner"] = m.to_json();
        }
        if let Some(m) = &self.decider {
            out["decider"] = m.to_json();
        }
        if let Some(m) = &self.vision {
            out["vision"] = m.to_json();
        }
        if let Some(m) = &self.caption {
            out["caption"] = m.to_json();
        }
        if let Some(text) = &self.instructions {
            out["instructions"] = json!(text);
        }
        out
    }

    /// Writes the file with 0600. A key that others can read is not a key.
    pub fn save(&self) -> Result<PathBuf, String> {
        use std::io::Write;
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        let path = config_path();
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
            let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
        }
        if let Ok(meta) = std::fs::symlink_metadata(&path)
            && meta.file_type().is_symlink()
        {
            return Err(format!(
                "{} is a symlink — refusing to write",
                path.display()
            ));
        }
        let text = serde_json::to_string_pretty(&self.to_json())
            .map_err(|e| format!("not writable: {e}"))?;
        // Atomic private write: temp file 0600, fsync, rename. A crash cannot
        // leave a half-written config and a symlink cannot redirect the key.
        let tmp = path.with_extension(format!("tmp.{}", std::process::id()));
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .custom_flags(if cfg!(target_os = "macos") {
                0x100
            } else {
                0o400000
            })
            .open(&tmp)
            .map_err(|e| format!("{}: {e}", tmp.display()))?;
        file.write_all(text.as_bytes())
            .and_then(|_| file.write_all(b"\n"))
            .and_then(|_| file.sync_all())
            .map_err(|e| format!("{}: {e}", tmp.display()))?;
        drop(file);
        let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600));
        std::fs::rename(&tmp, &path).map_err(|e| format!("{}: {e}", path.display()))?;
        Ok(path)
    }
}

impl Model {
    pub fn from_json(v: &Value) -> Option<Model> {
        let url = v.get("url").and_then(Value::as_str)?.trim().to_string();
        if url.is_empty() {
            return None;
        }
        Some(Model {
            url,
            model: v
                .get("model")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
            api_key: v
                .get("api_key")
                .and_then(Value::as_str)
                .filter(|k| !k.is_empty())
                .map(str::to_string),
            enabled: v.get("enabled").and_then(Value::as_bool).unwrap_or(true),
            kind: v
                .get("kind")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string(),
        })
    }

    pub fn to_json(&self) -> Value {
        json!({
            "url": self.url,
            "model": self.model,
            "api_key": self.api_key,
            "enabled": self.enabled,
            "kind": self.kind,
        })
    }

    /// For the screen: a key is shortened to its ends, never printed.
    pub fn shown_key(&self) -> String {
        match &self.api_key {
            None => "none".into(),
            Some(k) if k.chars().count() <= 8 => "set".into(),
            Some(k) => {
                let chars: Vec<char> = k.chars().collect();
                let n = chars.len();
                let head: String = chars[..4].iter().collect();
                let tail: String = chars[n - 4..].iter().collect();
                format!("{head}…{tail}")
            }
        }
    }

    /// Refuses what cannot work instead of failing later with a timeout.
    pub fn check(&self) -> Result<(), String> {
        if self
            .url
            .chars()
            .any(|c| c.is_control() || c.is_whitespace())
            || self.model.chars().any(|c| c.is_control())
            || self
                .api_key
                .as_deref()
                .is_some_and(|k| k.chars().any(|c| c.is_control()))
        {
            return Err(
                "url, model and key must not contain control characters or newlines".into(),
            );
        }
        if !self.url.starts_with("http://")
            && !self.url.starts_with("https://")
            && self.url.contains("://")
        {
            return Err("only http:// URLs are supported".into());
        }
        if self.url.starts_with("https://") {
            return Err(
                "https is not supported: this client speaks plain HTTP/1.1 and has no TLS. \
                 Use a local or tailnet address, or put a proxy in front."
                    .into(),
            );
        }
        let (host, port) = self.host_port();
        if host.is_empty() {
            return Err(format!("no host in {:?}", self.url));
        }
        if host.chars().any(|c| {
            c.is_control()
                || c.is_whitespace()
                || !(c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | '[' | ']' | ':'))
        }) {
            return Err(format!("invalid host in {:?}", self.url));
        }
        if port == 0 {
            return Err(format!("no port in {:?}", self.url));
        }
        if self.model.trim().is_empty() {
            return Err("no model name given".into());
        }
        Ok(())
    }
}

/// The embedding endpoint as configured: environment, then file, then local.
///
/// `source` says which one won, because "which endpoint am I actually talking
/// to" is the first question when a number looks wrong.
pub fn resolve_embed() -> (Endpoint, &'static str, Option<String>) {
    let mut ep = Endpoint::local();
    let mut source = "default";
    let (cfg, warning) = Config::load();
    if let Some(m) = cfg.embed.filter(|m| m.enabled) {
        let (host, port) = m.host_port();
        ep.host = host;
        ep.port = port;
        ep.api_key = m.api_key.clone();
        if !m.model.trim().is_empty() {
            ep.model = m.model.clone();
        }
        source = "config";
    }
    if let Ok(url) = std::env::var("RUSTDIVE_EMBED_URL")
        && !url.trim().is_empty()
    {
        let (host, port) = split_url(&url);
        ep.host = host;
        ep.port = port;
        source = "environment";
    }
    if let Ok(model) = std::env::var("RUSTDIVE_EMBED_MODEL")
        && !model.trim().is_empty()
    {
        ep.model = model.trim().to_string();
        source = "environment";
    }
    if let Ok(key) = std::env::var("RUSTDIVE_EMBED_KEY")
        && !key.trim().is_empty()
    {
        ep.api_key = Some(key);
        source = "environment";
    }
    (ep, source, warning)
}

/// The chat model as configured. `None` means: none was set up, and nothing
/// that needs one runs.
pub fn resolve_llm() -> (Option<Model>, &'static str, Option<String>) {
    let (cfg, warning) = Config::load();
    let mut model = cfg.llm.filter(|m| m.enabled);
    let mut source = if model.is_some() { "config" } else { "none" };

    if let Ok(url) = std::env::var("RUSTDIVE_LLM_URL")
        && !url.trim().is_empty()
    {
        let entry = model.get_or_insert_with(Model::default);
        entry.url = url;
        entry.enabled = true;
        source = "environment";
    }
    if let Ok(name) = std::env::var("RUSTDIVE_LLM_MODEL")
        && !name.trim().is_empty()
    {
        let entry = model.get_or_insert_with(Model::default);
        entry.model = name;
        source = "environment";
    }
    if let Ok(key) = std::env::var("RUSTDIVE_LLM_KEY")
        && !key.trim().is_empty()
    {
        let entry = model.get_or_insert_with(Model::default);
        entry.api_key = Some(key);
        source = "environment";
    }
    (model, source, warning)
}

/// The planner's chat model: the dedicated `planner` role when configured
/// (with its own `RUSTDIVE_PLANNER_*` overrides), otherwise the `llm` role.
///
/// Splitting the two lets classification keep its 400 ms budget on a small
/// local model while `do` plans on a stronger endpoint — a remote planner
/// would otherwise time out every one-word classification.
pub fn resolve_planner() -> (Option<Model>, &'static str, Option<String>) {
    let (cfg, warning) = Config::load();
    let mut model = cfg.planner.filter(|m| m.enabled);
    let mut source = if model.is_some() { "config" } else { "none" };

    if let Ok(url) = std::env::var("RUSTDIVE_PLANNER_URL")
        && !url.trim().is_empty()
    {
        let entry = model.get_or_insert_with(Model::default);
        entry.url = url;
        entry.enabled = true;
        source = "environment";
    }
    if let Ok(name) = std::env::var("RUSTDIVE_PLANNER_MODEL")
        && !name.trim().is_empty()
    {
        let entry = model.get_or_insert_with(Model::default);
        entry.model = name;
        source = "environment";
    }
    if let Ok(key) = std::env::var("RUSTDIVE_PLANNER_KEY")
        && !key.trim().is_empty()
    {
        let entry = model.get_or_insert_with(Model::default);
        entry.api_key = Some(key);
        source = "environment";
    }
    if model.is_some() || source == "environment" {
        return (model, source, warning);
    }
    let (llm, llm_source, _) = resolve_llm();
    (llm, llm_source, warning)
}

/// The secondary planner when the primary endpoint is not the local `llm`
/// role. Disabled by `planner_fallback=off` in config.json or
/// `RUSTDIVE_PLANNER_FALLBACK=off`; unset when the planner already is `llm`.
pub fn resolve_planner_fallback() -> Option<Model> {
    let off = std::env::var("RUSTDIVE_PLANNER_FALLBACK")
        .map(|v| {
            matches!(
                v.trim().to_ascii_lowercase().as_str(),
                "off" | "0" | "false" | "no"
            )
        })
        .unwrap_or(false)
        || setting("planner_fallback").is_some_and(|v| {
            matches!(
                v.trim().to_ascii_lowercase().as_str(),
                "off" | "0" | "false" | "no"
            )
        });
    if off {
        return None;
    }
    let (primary, _, _) = resolve_planner();
    let primary = primary?;
    let (llm, _, _) = resolve_llm();
    let llm = llm?;
    if primary.url.trim() == llm.url.trim() && primary.model.trim() == llm.model.trim() {
        return None;
    }
    Some(llm)
}

/// Time budget for one planner round trip, from `RUSTDIVE_PLANNER_TIMEOUT_S`
/// (default 20 s, clamped 5..120). Keeps a hung tailnet endpoint from holding
/// the whole plan until the fallback can take over.
pub fn planner_timeout() -> std::time::Duration {
    // 60 s default: a cold model load (~13 s measured for a 2B) plus prefill
    // of the planner prompt exceeded the old 20 s and killed valid runs.
    let secs = std::env::var("RUSTDIVE_PLANNER_TIMEOUT_S")
        .ok()
        .and_then(|v| v.trim().parse::<f64>().ok())
        .filter(|v| v.is_finite())
        .map(|v| v.clamp(5.0, 300.0))
        .unwrap_or(60.0);
    std::time::Duration::from_secs_f64(secs)
}

/// The small decision model: the dedicated `decider` role when configured
/// (with its own `RUSTDIVE_DECIDER_*` overrides), otherwise the `llm` role.
pub fn resolve_decider() -> (Option<Model>, &'static str, Option<String>) {
    let (cfg, warning) = Config::load();
    let mut model = cfg.decider.filter(|m| m.enabled);
    let mut source = if model.is_some() { "config" } else { "none" };

    if let Ok(url) = std::env::var("RUSTDIVE_DECIDER_URL")
        && !url.trim().is_empty()
    {
        let entry = model.get_or_insert_with(Model::default);
        entry.url = url;
        entry.enabled = true;
        source = "environment";
    }
    if let Ok(name) = std::env::var("RUSTDIVE_DECIDER_MODEL")
        && !name.trim().is_empty()
    {
        let entry = model.get_or_insert_with(Model::default);
        entry.model = name;
        source = "environment";
    }
    if let Ok(key) = std::env::var("RUSTDIVE_DECIDER_KEY")
        && !key.trim().is_empty()
    {
        let entry = model.get_or_insert_with(Model::default);
        entry.api_key = Some(key);
        source = "environment";
    }
    if model.is_some() || source == "environment" {
        return (model, source, warning);
    }
    let (llm, llm_source, _) = resolve_llm();
    (llm, llm_source, warning)
}

// ---------------------------------------------------------------- Command

/// The vision role as configured. `None` means: none was set up.
///
/// Deliberately without a local default, unlike `embed`. A model endpoint that
/// exists is not a vision model, and a silent default would send screenshots of
/// the user's screen to whatever happens to listen on that port.
pub fn resolve_vision() -> (Option<Model>, &'static str, Option<String>) {
    let (cfg, warning) = Config::load();
    let mut model = cfg.vision.filter(|m| m.enabled);
    let mut source = if model.is_some() { "config" } else { "none" };

    if let Ok(url) = std::env::var("RUSTDIVE_VISION_URL")
        && !url.trim().is_empty()
    {
        let entry = model.get_or_insert_with(Model::default);
        entry.url = url;
        entry.enabled = true;
        source = "environment";
    }
    if let Ok(name) = std::env::var("RUSTDIVE_VISION_MODEL")
        && !name.trim().is_empty()
    {
        let entry = model.get_or_insert_with(Model::default);
        entry.model = name;
        source = "environment";
    }
    if let Ok(kind) = std::env::var("RUSTDIVE_VISION_KIND")
        && !kind.trim().is_empty()
    {
        let entry = model.get_or_insert_with(Model::default);
        entry.kind = kind;
        source = "environment";
    }
    if let Ok(key) = std::env::var("RUSTDIVE_VISION_KEY")
        && !key.trim().is_empty()
    {
        let entry = model.get_or_insert_with(Model::default);
        entry.api_key = Some(key);
        source = "environment";
    }
    (model, source, warning)
}

/// The caption role for `stream` scene sentences. Unset by default; env
/// overrides use `RUSTDIVE_CAPTION_*`. Unlike `vision`, it has no fallback to
/// another role, so grounding a click never turns into captioning the desktop.
pub fn resolve_caption() -> (Option<Model>, &'static str, Option<String>) {
    let (cfg, warning) = Config::load();
    let mut model = cfg.caption.filter(|m| m.enabled);
    let mut source = if model.is_some() { "config" } else { "none" };

    if let Ok(url) = std::env::var("RUSTDIVE_CAPTION_URL")
        && !url.trim().is_empty()
    {
        let entry = model.get_or_insert_with(Model::default);
        entry.url = url;
        entry.enabled = true;
        source = "environment";
    }
    if let Ok(name) = std::env::var("RUSTDIVE_CAPTION_MODEL")
        && !name.trim().is_empty()
    {
        let entry = model.get_or_insert_with(Model::default);
        entry.model = name;
        source = "environment";
    }
    if let Ok(key) = std::env::var("RUSTDIVE_CAPTION_KEY")
        && !key.trim().is_empty()
    {
        let entry = model.get_or_insert_with(Model::default);
        entry.api_key = Some(key);
        source = "environment";
    }
    if let Some(m) = &mut model {
        m.kind = "caption".into();
    }
    (model, source, warning)
}

/// `rustdive config` — show what is set, set it, unset it.
pub fn cmd(args: &[String]) -> bool {
    match args.first().map(String::as_str).unwrap_or("show") {
        "show" | "" => show(),
        "set" => set(args),
        "unset" => unset(args),
        other => {
            eprintln!("unknown: rustdive config {other}");
            eprintln!("    rustdive config [show]");
            eprintln!(
                "    rustdive config set --role embed|llm|planner|vision|caption --url HOST:PORT --model NAME \
                 [--key K] [--kind ground|embed|caption]"
            );
            eprintln!(
                "    rustdive config set --instructions TEXT | --pace slow|normal|fast | \
                 --mode fast|balanced|accurate | --speak never|asked|always | \
                 --proactive off|card|voice | --keep-focus auto|always|never | \
                 --workflow-recording on|off | --hotkey ctrl+space"
            );
            eprintln!(
                "    rustdive config unset --role embed|llm|planner|decider|vision|caption|--instructions|--pace …"
            );
            false
        }
    }
}

fn flag(args: &[String], name: &str) -> Option<String> {
    let i = args.iter().position(|a| a == name)?;
    args.get(i + 1).filter(|v| !v.starts_with("--")).cloned()
}

fn role(args: &[String]) -> Option<&'static str> {
    match flag(args, "--role").as_deref() {
        Some("embed") => Some("embed"),
        Some("llm") => Some("llm"),
        Some("planner") => Some("planner"),
        Some("decider") => Some("decider"),
        Some("vision") => Some("vision"),
        Some("caption") => Some("caption"),
        _ => None,
    }
}

fn show() -> bool {
    let (cfg, warning) = Config::load();
    println!("File      {}", config_path().display());
    if let Some(w) = warning {
        eprintln!("Warning   {w}");
    }
    println!();

    let (embed, embed_source, _) = resolve_embed();
    println!("embed     {} · {}", embed.label(), embed_source);
    println!(
        "          key {}",
        cfg.embed
            .as_ref()
            .map(Model::shown_key)
            .unwrap_or_else(|| "none".into())
    );

    match resolve_llm() {
        (Some(m), source, _) => {
            println!("llm       {} · {} · {}", m.url, m.model, source);
            println!("          key {}", m.shown_key());
            if let Err(e) = m.check() {
                eprintln!("Warning   llm: {e}");
            }
        }
        (None, _, _) => {
            println!("llm       not configured");
            println!("          Wording expansion and questions use Apple's model instead.");
        }
    }

    match resolve_planner() {
        (Some(m), source, _) if cfg.planner.is_some() || source == "environment" => {
            println!("planner   {} · {} · {}", m.url, m.model, source);
            println!("          key {}", m.shown_key());
        }
        (Some(_), _, _) => println!("planner   same as llm"),
        (None, _, _) => println!("planner   not configured (no llm either)"),
    }
    if let Some(f) = resolve_planner_fallback() {
        println!("fallback  {} · {} · local chat model", f.url, f.model);
    }

    match resolve_decider() {
        (Some(m), source, _) if cfg.decider.is_some() || source == "environment" => {
            println!("decider   {} · {} · {}", m.url, m.model, source);
            println!("          key {}", m.shown_key());
        }
        (Some(_), _, _) => println!("decider   same as llm"),
        (None, _, _) => println!("decider   not configured (no llm either)"),
    }

    match resolve_vision() {
        (Some(m), source, _) => {
            println!(
                "vision    {} · {} · {} · {}",
                m.url,
                m.model,
                crate::see::Kind::of(&m).tag(),
                source
            );
            println!("          key {}", m.shown_key());
            if let Err(e) = m.check() {
                eprintln!("Warning   vision: {e}");
            }
        }
        (None, _, _) => {
            println!("vision    not configured");
            println!("          Only the pixel path needs one: `rustdive see`, `run --pixels`.");
            println!("          {}", crate::see::CONFIG_LINE);
        }
    }
    match resolve_caption() {
        (Some(m), source, _) => {
            println!("caption   {} · {} · caption · {}", m.url, m.model, source);
            println!("          key {}", m.shown_key());
            if let Err(e) = m.check() {
                eprintln!("Warning   caption: {e}");
            }
        }
        (None, _, _) => {
            println!("caption   not configured");
            println!("          Live-stream scene sentences are off until --role caption is set.");
        }
    }
    if !cfg.extra.is_empty() || cfg.instructions.is_some() {
        println!();
        if let Some(text) = &cfg.instructions {
            println!("instructions  {text}");
        }
        for (key, value) in &cfg.extra {
            println!("{key:<12}  {value}");
        }
    }
    println!();
    println!("All roles are optional. Path 1 needs no model at all, and the");
    println!("OCR stage of the pixel path needs none either.");
    println!("Try it:   rustdive models");
    true
}

/// Settings that are not model roles: standing instructions and the composer's
/// pace, speed mode and voice behaviour. Stored in the same config.json, valid
/// values only, environment variables still win at run time.
fn set_settings(args: &[String]) -> bool {
    let (mut cfg, _) = Config::load();
    let mut changed: Vec<String> = Vec::new();
    if let Some(text) = flag(args, "--instructions") {
        let trimmed = text.trim();
        if trimmed == "-" || trimmed.is_empty() {
            cfg.instructions = None;
            changed.push("instructions cleared".into());
        } else if trimmed
            .chars()
            .any(|c| c.is_control() && c != '\n' && c != '\t')
        {
            eprintln!("Not accepted: instructions contain control characters.");
            return false;
        } else {
            let bounded: String = trimmed.chars().take(MAX_INSTRUCTIONS).collect();
            cfg.instructions = Some(bounded);
            changed.push("instructions set".into());
        }
    }
    for (flag_name, key, allowed) in [
        ("--pace", "pace", &["slow", "normal", "fast"][..]),
        ("--mode", "mode", &["fast", "balanced", "accurate"][..]),
        ("--speak", "speak", &["never", "asked", "always"][..]),
        ("--proactive", "proactive", &["off", "card", "voice"][..]),
        (
            "--keep-focus",
            "keep_focus",
            &["auto", "always", "never"][..],
        ),
        (
            "--workflow-recording",
            "workflow_recording",
            &["on", "off"][..],
        ),
        ("--planner-fallback", "planner_fallback", &["on", "off"][..]),
        ("--hotkey-hold", "hotkey_hold", &["on", "off"][..]),
    ] {
        let Some(value) = flag(args, flag_name) else {
            continue;
        };
        let low = value.trim().to_lowercase();
        if !allowed.contains(&low.as_str()) {
            eprintln!(
                "Not accepted: {flag_name} must be one of {}.",
                allowed.join("|")
            );
            return false;
        }
        cfg.extra.insert(key.to_string(), json!(low));
        changed.push(format!("{key} = {low}"));
    }
    if let Some(value) = flag(args, "--hotkey") {
        match canonical_hotkey(&value) {
            Some(c) => {
                cfg.extra.insert("hotkey".to_string(), json!(c));
                changed.push(format!("hotkey = {c}"));
            }
            None => {
                eprintln!(
                    "Not accepted: --hotkey must look like ctrl+space (ctrl/opt/shift/cmd + a key)."
                );
                return false;
            }
        }
    }
    if changed.is_empty() {
        eprintln!(
            "Nothing to set. Give --instructions, --pace, --mode, --speak, --proactive, --keep-focus, --workflow-recording, --planner-fallback, --hotkey-hold or --hotkey."
        );
        return false;
    }
    match cfg.save() {
        Ok(path) => {
            println!("{}", changed.join(" · "));
            println!("Saved in {}", path.display());
            println!("Environment variables still win.");
            true
        }
        Err(e) => {
            eprintln!("Could not save: {e}");
            false
        }
    }
}

fn set(args: &[String]) -> bool {
    let setting_flags = [
        "--instructions",
        "--pace",
        "--mode",
        "--speak",
        "--proactive",
        "--hotkey",
        "--workflow-recording",
        "--planner-fallback",
        "--hotkey-hold",
    ];
    if role(args).is_none() && setting_flags.iter().any(|f| args.iter().any(|a| a == f)) {
        return set_settings(args);
    }
    let Some(role) = role(args) else {
        eprintln!(
            "Which role? --role embed (ranks the tree), --role llm (chat model), \
             --role planner (plans `do` steps; falls back to llm), \
             --role decider (one-word checks; falls back to llm), \
             --role vision (grounds/reads the screen) or --role caption (describes stream keyframes)."
        );
        return false;
    };
    let (mut cfg, _) = Config::load();
    // The values are copied out before the save: a borrow that lives past the
    // write would keep the whole config borrowed for a print.
    let (url, model, kind) = {
        let slot = match role {
            "embed" => cfg.embed.get_or_insert_with(Model::default),
            "planner" => cfg.planner.get_or_insert_with(Model::default),
            "decider" => cfg.decider.get_or_insert_with(Model::default),
            "vision" => cfg.vision.get_or_insert_with(Model::default),
            "caption" => cfg.caption.get_or_insert_with(Model::default),
            _ => cfg.llm.get_or_insert_with(Model::default),
        };

        if let Some(url) = flag(args, "--url") {
            slot.url = url;
        }
        if let Some(model) = flag(args, "--model") {
            slot.model = model;
        }
        // A key is only touched when one is given: `set --url` must not wipe a
        // token that was configured earlier.
        if let Some(key) = flag(args, "--key") {
            slot.api_key = if key == "-" { None } else { Some(key) };
        }
        if let Some(kind) = flag(args, "--kind") {
            if !matches!(kind.as_str(), "caption" | "embed" | "ground") {
                eprintln!(
                    "--kind is ground (a grounding model that returns one click point), \
                     embed (a multimodal one) or caption (a vision-language model that names elements)."
                );
                return false;
            }
            slot.kind = kind;
        }
        if role == "caption" {
            if !slot.kind.is_empty() && slot.kind != "caption" {
                eprintln!(
                    "--role caption only describes keyframes (--kind caption). \
                     Use --role vision for embed or ground."
                );
                return false;
            }
            slot.kind = "caption".into();
        }
        if role == "vision" && slot.kind.trim().is_empty() {
            slot.kind = "ground".into();
        }
        slot.enabled = true;

        if slot.url.trim().is_empty() || slot.model.trim().is_empty() {
            eprintln!("Both are needed: --url HOST:PORT and --model NAME.");
            eprintln!(
                "Example: rustdive config set --role llm --url 100.64.0.2:8000 --model Qwen4-35B-A3B"
            );
            if role == "vision" {
                eprintln!(
                    "         rustdive config set --role vision --url 127.0.0.1:11434 \
                     --model ahmadwaqar/holo-3.1:4b-q4 --kind ground"
                );
            } else if role == "caption" {
                eprintln!(
                    "         rustdive config set --role caption --url 127.0.0.1:11434 \
                     --model qwen3.5:4b"
                );
            }
            return false;
        }
        if let Err(e) = slot.check() {
            eprintln!("Not accepted: {e}");
            return false;
        }
        (slot.url.clone(), slot.model.clone(), slot.kind.clone())
    };

    match cfg.save() {
        Ok(path) => {
            println!(
                "Set {role} to {url} · {model}{}",
                if kind.is_empty() {
                    String::new()
                } else {
                    format!(" · {kind}")
                }
            );
            println!("Saved in {}", path.display());
            println!("This overrides the default. Environment variables still win.");
            true
        }
        Err(e) => {
            eprintln!("Could not save: {e}");
            false
        }
    }
}

fn unset(args: &[String]) -> bool {
    // Settings that are not roles: clear them without touching the models.
    if role(args).is_none() {
        let keys = [
            ("--instructions", "instructions"),
            ("--pace", "pace"),
            ("--mode", "mode"),
            ("--speak", "speak"),
            ("--proactive", "proactive"),
            ("--keep-focus", "keep_focus"),
            ("--workflow-recording", "workflow_recording"),
            ("--planner-fallback", "planner_fallback"),
            ("--hotkey-hold", "hotkey_hold"),
            ("--hotkey", "hotkey"),
        ];
        let asked: Vec<(&str, &str)> = keys
            .iter()
            .copied()
            .filter(|(f, _)| args.iter().any(|a| a == f))
            .collect();
        if asked.is_empty() {
            eprintln!(
                "Which role? --role embed, --role llm, --role planner, --role decider, --role vision or --role caption."
            );
            return false;
        }
        let (mut cfg, _) = Config::load();
        for (_, key) in &asked {
            if *key == "instructions" {
                cfg.instructions = None;
            } else {
                cfg.extra.remove(*key);
            }
        }
        return match cfg.save() {
            Ok(_) => {
                println!(
                    "Cleared: {}",
                    asked.iter().map(|(_, k)| *k).collect::<Vec<_>>().join(", ")
                );
                true
            }
            Err(e) => {
                eprintln!("Could not save: {e}");
                false
            }
        };
    }
    let Some(role) = role(args) else {
        eprintln!(
            "Which role? --role embed, --role llm, --role planner, --role decider, --role vision or --role caption."
        );
        return false;
    };
    let (mut cfg, _) = Config::load();
    let existed = match role {
        "embed" => cfg.embed.take().is_some(),
        "planner" => cfg.planner.take().is_some(),
        "decider" => cfg.decider.take().is_some(),
        "vision" => cfg.vision.take().is_some(),
        "caption" => cfg.caption.take().is_some(),
        _ => cfg.llm.take().is_some(),
    };
    match cfg.save() {
        Ok(_) => {
            println!(
                "{}",
                if existed {
                    format!("{role} is back to the default.")
                } else {
                    format!("{role} was not configured.")
                }
            );
            true
        }
        Err(e) => {
            eprintln!("Could not save: {e}");
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_url_is_read_with_and_without_a_scheme_and_slash() {
        assert_eq!(
            split_url("http://100.105.13.60:8000/"),
            ("100.105.13.60".to_string(), 8000)
        );
        assert_eq!(
            split_url("100.105.13.60:8000"),
            ("100.105.13.60".to_string(), 8000)
        );
        assert_eq!(split_url("localhost"), ("localhost".to_string(), 80));
        // A path after the origin is an accident of copying, not an endpoint.
        assert_eq!(
            split_url("http://host:11434/api/tags"),
            ("host".to_string(), 11434)
        );
    }

    #[test]
    fn a_model_survives_the_round_trip_through_json() {
        let m = Model {
            url: "http://127.0.0.1:11434".into(),
            model: "embeddinggemma:300m".into(),
            api_key: Some("secret".into()),
            enabled: true,
            kind: "caption".into(),
        };
        let back = Model::from_json(&m.to_json()).expect("parsed");
        assert_eq!(m, back);
    }

    #[test]
    fn a_key_is_shortened_and_never_printed() {
        let m = Model {
            url: "http://h:1".into(),
            model: "m".into(),
            api_key: Some("abcdefghijklmnop".into()),
            enabled: true,
            ..Model::default()
        };
        let shown = m.shown_key();
        assert!(!shown.contains("efghijk"), "{shown}");
        assert!(shown.starts_with("abcd"), "{shown}");
        assert_eq!(
            Model {
                api_key: Some("short".into()),
                ..m.clone()
            }
            .shown_key(),
            "set"
        );
        assert_eq!(Model { api_key: None, ..m }.shown_key(), "none");
    }

    #[test]
    fn https_is_refused_instead_of_failing_later() {
        let m = Model {
            url: "https://api.example.com:443".into(),
            model: "x".into(),
            ..Model::default()
        };
        let e = m.check().expect_err("https must be refused");
        assert!(e.contains("not supported"), "{e}");
    }

    #[test]
    fn a_config_without_a_model_is_not_a_config() {
        let cfg = Config::from_json(&json!({"embed": {"url": ""}}));
        assert!(cfg.embed.is_none(), "an empty url is not an endpoint");
    }

    #[test]
    fn the_json_carries_the_roles_it_has() {
        let cfg = Config {
            embed: Some(Model {
                url: "http://127.0.0.1:11434".into(),
                model: "embeddinggemma:300m".into(),
                ..Model::default()
            }),
            ..Config::default()
        };
        let v = cfg.to_json();
        assert_eq!(v["version"], json!(1));
        assert!(v.get("embed").is_some());
        assert!(v.get("llm").is_none());
        assert!(v.get("planner").is_none());
        assert!(v.get("vision").is_none());
        assert!(v.get("caption").is_none());
        assert!(v.get("decider").is_none());
    }

    #[test]
    fn the_decider_role_round_trips_through_the_file() {
        let decider = Model {
            url: "127.0.0.1:11434".into(),
            model: "qwen3:1.7b".into(),
            ..Model::default()
        };
        let cfg = Config {
            decider: Some(decider.clone()),
            ..Config::default()
        };
        let back = Config::from_json(&cfg.to_json());
        assert_eq!(back.decider, Some(decider));
        // Older files have no decider; the role falls back to llm.
        let older = Config::from_json(&json!({"llm": {"url": "h:1", "model": "m"}}));
        assert!(older.decider.is_none());
    }

    #[test]
    fn the_caption_role_round_trips_through_the_file() {
        let caption = Model {
            url: "127.0.0.1:11434".into(),
            model: "qwen3.5:4b".into(),
            kind: "caption".into(),
            enabled: true,
            ..Model::default()
        };
        let cfg = Config {
            caption: Some(caption.clone()),
            ..Config::default()
        };
        let back = Config::from_json(&cfg.to_json());
        assert_eq!(back.caption, Some(caption));
        let older = Config::from_json(&json!({"vision": {"url": "h:1", "model": "m"}}));
        assert!(older.caption.is_none());
    }

    #[test]
    fn the_planner_role_round_trips_through_the_file() {
        let planner = Model {
            url: "spark-2c73:8080".into(),
            model: "deepseek-v4.1-flash".into(),
            ..Model::default()
        };
        let cfg = Config {
            planner: Some(planner.clone()),
            ..Config::default()
        };
        let back = Config::from_json(&cfg.to_json());
        assert_eq!(back.planner, Some(planner));
        // A file without the key has no planner and therefore falls back to llm.
        let older = Config::from_json(&json!({"llm": {"url": "h:1", "model": "m"}}));
        assert!(older.planner.is_none());
        assert!(older.llm.is_some());
    }

    #[test]
    fn the_vision_role_carries_its_kind_through_the_file() {
        let vision = Model {
            url: "127.0.0.1:8080".into(),
            model: "qwen2.5vl:7b".into(),
            kind: "embed".into(),
            enabled: true,
            ..Model::default()
        };
        let cfg = Config {
            vision: Some(vision.clone()),
            ..Config::default()
        };
        let back = Config::from_json(&cfg.to_json());
        assert_eq!(back.vision, Some(vision));
        // A file written before the field existed reads as the default mode.
        let older = Config::from_json(&json!({"vision": {"url": "h:1", "model": "m"}}));
        assert_eq!(older.vision.map(|m| m.kind), Some(String::new()));
    }

    #[test]
    fn the_third_role_is_recognised_and_nothing_else_is() {
        let args = |role: &str| vec!["set".to_string(), "--role".to_string(), role.to_string()];
        assert_eq!(role(&args("embed")), Some("embed"));
        assert_eq!(role(&args("llm")), Some("llm"));
        assert_eq!(role(&args("planner")), Some("planner"));
        assert_eq!(role(&args("vision")), Some("vision"));
        assert_eq!(role(&args("caption")), Some("caption"));
        assert_eq!(role(&args("decider")), Some("decider"));
        assert_eq!(role(&args("llmm")), None);
    }

    #[test]
    fn settings_and_instructions_survive_a_model_save() {
        let raw = json!({
            "version": 1,
            "speak": "asked",
            "pace": "slow",
            "mode": "fast",
            "instructions": "answer in German, keep it short",
            "llm": {"url": "127.0.0.1:11434", "model": "qwen3:1.7b"}
        });
        let cfg = Config::from_json(&raw);
        assert_eq!(
            cfg.instructions.as_deref(),
            Some("answer in German, keep it short")
        );
        let back = cfg.to_json();
        assert_eq!(back["speak"], json!("asked"));
        assert_eq!(back["pace"], json!("slow"));
        assert_eq!(back["mode"], json!("fast"));
        assert_eq!(
            back["instructions"],
            json!("answer in German, keep it short")
        );
        assert_eq!(back["llm"]["model"], json!("qwen3:1.7b"));
    }

    #[test]
    fn an_empty_instruction_block_is_no_instruction() {
        let cfg = Config::from_json(&json!({"instructions": "   "}));
        assert!(cfg.instructions.is_none());
        let v = cfg.to_json();
        assert!(v.get("instructions").is_none());
    }

    #[test]
    fn set_extra_sets_and_removes_a_setting() {
        let mut cfg =
            Config::from_json(&json!({"llm": {"url": "127.0.0.1:11434", "model": "qwen3:1.7b"}}));
        cfg.set_extra("hud_bg", Some("#173a7a"));
        cfg.set_extra("hud_fg", None);
        let v = cfg.to_json();
        assert_eq!(v["hud_bg"], json!("#173a7a"));
        assert!(v.get("hud_fg").is_none());
        assert_eq!(v["llm"]["model"], json!("qwen3:1.7b"));
        cfg.set_extra("hud_bg", Some("   "));
        assert!(cfg.to_json().get("hud_bg").is_none());
    }

    #[test]
    fn hotkeys_are_canonical_and_need_a_modifier() {
        assert_eq!(
            canonical_hotkey("Ctrl + Space").as_deref(),
            Some("ctrl+space")
        );
        assert_eq!(
            canonical_hotkey("shift+cmd+space").as_deref(),
            Some("shift+cmd+space")
        );
        assert_eq!(
            canonical_hotkey("alt+return").as_deref(),
            Some("opt+return")
        );
        assert_eq!(canonical_hotkey("space"), None);
        assert_eq!(canonical_hotkey("ctrl+"), None);
        assert_eq!(canonical_hotkey("ctrl+hyper+space"), None);
    }

    #[test]
    fn apply_setting_validates_and_clears() {
        // Value table only: the file write is exercised by the CLI test.
        let allowed = allowed_setting_values("pace").unwrap();
        assert!(allowed.contains(&"fast"));
        assert!(!allowed.contains(&"warp"));
        assert!(allowed_setting_values("llm").is_none());
        let focus = allowed_setting_values("keep_focus").unwrap();
        assert!(focus.contains(&"auto") && focus.contains(&"always") && focus.contains(&"never"));
        let hold = allowed_setting_values("hotkey_hold").unwrap();
        assert!(hold.contains(&"on") && hold.contains(&"off"));
        // A bad value and an unknown key are refused before anything is written.
        assert!(apply_setting("pace", Some("warp")).is_err());
        assert!(apply_setting("hud_bg", Some("#000000")).is_err());
        assert!(apply_setting("llm", None).is_err());
        assert!(apply_setting("instructions", Some("a\u{0}b")).is_err());
    }
}
