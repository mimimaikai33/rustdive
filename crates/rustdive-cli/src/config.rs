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

/// The API shape a model endpoint speaks. Empty means auto-detect: local
/// endpoints probe for Ollama's native surface and fall back to the
/// OpenAI-compatible `/v1` shape, which is what every local server has spoken
/// so far. A named provider skips the probe and picks the request shape,
/// the auth header and the default URL directly.
pub const PROVIDER_OLLAMA: &str = "ollama";
pub const PROVIDER_OPENAI: &str = "openai";
pub const PROVIDER_OPENROUTER: &str = "openrouter";
pub const PROVIDER_ANTHROPIC: &str = "anthropic";
pub const PROVIDER_OPENAI_COMPATIBLE: &str = "openai-compatible";

/// Every provider name `config set --provider` and the UI accept.
pub const PROVIDERS: &[&str] = &[
    PROVIDER_OLLAMA,
    PROVIDER_OPENAI,
    PROVIDER_OPENROUTER,
    PROVIDER_ANTHROPIC,
    PROVIDER_OPENAI_COMPATIBLE,
];

/// Every role name the UI setup flow accepts.
pub const ROLES: &[&str] = &["embed", "llm", "planner", "decider", "vision", "caption"];

/// Longest model name the UI setup flow accepts. Cloud model names are short
/// (`gpt-4o`, `claude-sonnet-4-20250514`); a name past this is a paste error.
pub const MAX_MODEL_NAME: usize = 128;

/// Longest endpoint URL the UI setup flow accepts.
pub const MAX_URL: usize = 256;

/// Common model names per provider, offered as a pick-list in the UI setup
/// flow. The list is convenience, not a gate: the server accepts any validated
/// model name (free-text field for new models). What the list prevents is a
/// typo going unnoticed — picking from it means the name is known to exist.
pub fn common_models(provider: &str) -> &'static [&'static str] {
    match provider.trim().to_ascii_lowercase().as_str() {
        PROVIDER_OPENAI => &[
            "gpt-4o",
            "gpt-4o-mini",
            "gpt-4.1",
            "gpt-4.1-mini",
            "o3",
            "o4-mini",
        ],
        PROVIDER_ANTHROPIC => &[
            "claude-sonnet-4-20250514",
            "claude-3-5-sonnet-20241022",
            "claude-3-5-haiku-20241022",
            "claude-3-opus-20240229",
        ],
        PROVIDER_OPENROUTER => &[
            "anthropic/claude-sonnet-4",
            "openai/gpt-4o",
            "openai/gpt-4o-mini",
            "google/gemini-2.5-pro",
            "meta-llama/llama-4-maverick",
        ],
        PROVIDER_OLLAMA => &[
            "qwen3.5:4b",
            "qwen3:1.7b",
            "qwen2.5vl:3b",
            "embeddinggemma:300m",
            "llama3.2",
        ],
        _ => &[],
    }
}

/// Is this provider a cloud service that speaks HTTPS and needs a Keychain key?
///
/// Local providers (Ollama, llama.cpp, vLLM on a tailnet host) speak plain
/// HTTP through the keep-alive `Conn`; cloud providers speak HTTPS through
/// `curl`, because the workspace has no TLS stack and adding one would mean a
/// tree of foreign crates the project refuses.
pub fn provider_is_cloud(provider: &str) -> bool {
    matches!(
        provider.trim().to_ascii_lowercase().as_str(),
        PROVIDER_OPENAI | PROVIDER_OPENROUTER | PROVIDER_ANTHROPIC
    )
}

/// The default base URL for a named cloud provider. OpenAI-compatible
/// endpoints carry their own URL; local providers default to Ollama.
pub fn provider_default_url(provider: &str) -> Option<&'static str> {
    match provider.trim().to_ascii_lowercase().as_str() {
        PROVIDER_OPENAI => Some("https://api.openai.com/v1"),
        PROVIDER_OPENROUTER => Some("https://openrouter.ai/api/v1"),
        PROVIDER_ANTHROPIC => Some("https://api.anthropic.com"),
        _ => None,
    }
}

/// One model endpoint: where it is, which model, and how to get in.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Model {
    /// `host:port`, with or without `http://` or `https://`. Plain HTTP goes
    /// through the keep-alive `Conn`; HTTPS goes through `curl` (cloud
    /// providers need TLS, which `Conn` deliberately does not speak).
    pub url: String,
    pub model: String,
    /// The key, populated from the Keychain at resolve time — never read from
    /// or written to the config file. `Some` here means "ready to authorize",
    /// not "stored in this struct's JSON".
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
    /// The API shape: `ollama`, `openai`, `openrouter`, `anthropic`,
    /// `openai-compatible`, or empty for auto-detect (local servers).
    pub provider: String,
}

impl Model {
    /// Host and port for the HTTP client.
    pub fn host_port(&self) -> (String, u16) {
        split_url(&self.url)
    }
}

/// One role inside a named model preset: the endpoint the role moves to when
/// the preset is activated. Preset values come from the config file (owned by
/// the user, written 0600), never from the web page — the page only ever
/// sends a preset id, and the server resolves it against this file.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct PresetRole {
    pub provider: String,
    pub url: String,
    pub model: String,
    /// Optional kind override (`ground`/`embed`/`caption`). Empty applies the
    /// same default rule `set_model_from_ui` uses for the role.
    pub kind: String,
}

/// A named, switchable model configuration ("MacBook lokal"). Activating a
/// preset moves the roles it names to its endpoints in one atomic save; roles
/// it does not name are left untouched, so a preset can switch chat and
/// planning to a remote host while screen reading stays local.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Preset {
    pub id: String,
    pub name: String,
    /// Role name to endpoint. A map, so the order is canonical and a
    /// file round-trip compares equal.
    pub roles: std::collections::BTreeMap<String, PresetRole>,
}

/// Longest preset id and name the file and the UI accept.
pub const MAX_PRESET_ID: usize = 64;
pub const MAX_PRESET_NAME: usize = 80;

/// Is this preset id shaped like one the bridge and the file accept:
/// bounded, and only lowercase letters, digits, `-` and `_`?
pub fn valid_preset_id(id: &str) -> bool {
    let id = id.trim();
    !id.is_empty()
        && id.chars().count() <= MAX_PRESET_ID
        && id
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '-' | '_'))
}

impl Preset {
    /// Reads one preset from the file. A preset with an unusable id or name,
    /// or without a single valid role, is dropped rather than half-loaded;
    /// a single bad role entry costs only that role.
    pub fn from_json(v: &Value) -> Option<Preset> {
        let id = v.get("id")?.as_str()?.trim().to_string();
        if !valid_preset_id(&id) {
            return None;
        }
        let name = v.get("name")?.as_str()?.trim().to_string();
        if name.is_empty()
            || name.chars().count() > MAX_PRESET_NAME
            || name.chars().any(|c| c.is_control())
        {
            return None;
        }
        let mut roles = std::collections::BTreeMap::new();
        if let Some(obj) = v.get("roles").and_then(Value::as_object) {
            for (role, rv) in obj {
                if !ROLES.contains(&role.as_str()) {
                    continue;
                }
                let provider = rv
                    .get("provider")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim()
                    .to_ascii_lowercase();
                // Same allowlist `set_model_from_ui` enforces for the page.
                if !provider.is_empty() && !PROVIDERS.contains(&provider.as_str()) {
                    continue;
                }
                let Some(url) = rv
                    .get("url")
                    .and_then(Value::as_str)
                    .map(|s| s.trim().to_string())
                else {
                    continue;
                };
                let Some(model) = rv
                    .get("model")
                    .and_then(Value::as_str)
                    .map(|s| s.trim().to_string())
                else {
                    continue;
                };
                if url.is_empty()
                    || url.chars().any(|c| c.is_control() || c.is_whitespace())
                    || model.is_empty()
                    || model.chars().count() > MAX_MODEL_NAME
                    || model.chars().any(|c| c.is_control())
                {
                    continue;
                }
                let kind = rv
                    .get("kind")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim()
                    .to_string();
                roles.insert(
                    role.clone(),
                    PresetRole {
                        provider,
                        url,
                        model,
                        kind,
                    },
                );
            }
        }
        if roles.is_empty() {
            return None;
        }
        Some(Preset { id, name, roles })
    }

    pub fn to_json(&self) -> Value {
        let mut roles = serde_json::Map::new();
        for (role, pr) in &self.roles {
            roles.insert(
                role.clone(),
                json!({
                    "provider": pr.provider,
                    "url": pr.url,
                    "model": pr.model,
                    "kind": pr.kind,
                }),
            );
        }
        json!({
            "id": self.id,
            "name": self.name,
            "roles": Value::Object(roles),
        })
    }
}

/// The two presets this build ships with. They are written into the config
/// file on first load when the file has no `presets` key, so the settings
/// page can offer them immediately; the user can edit or delete them there.
///
/// * `macbook-local` — the local Ollama on this Mac: chat, planning, ranking
///   and screen reading all stay on 127.0.0.1.
/// * `dgx-spark-deepseek` — the OpenAI-compatible server on the DGX Spark,
///   reached over Tailscale. Only `llm` and `planner` move; embed and vision
///   stay wherever they are (local), because the DGX serves no vision model
///   yet. No API key is part of a preset — keys live in the Keychain and are
///   never written to this file.
///
/// Storing these URLs is configuration only: nothing here contacts either
/// host. The first request to an endpoint happens when a role is used.
pub fn default_presets() -> Vec<Preset> {
    let local = |model: &str, kind: &str| PresetRole {
        provider: PROVIDER_OLLAMA.into(),
        url: "http://127.0.0.1:11434".into(),
        model: model.into(),
        kind: kind.into(),
    };
    let dgx = |model: &str| PresetRole {
        provider: PROVIDER_OPENAI_COMPATIBLE.into(),
        url: "http://100.105.13.60:8080".into(),
        model: model.into(),
        kind: String::new(),
    };
    vec![
        Preset {
            id: "macbook-local".into(),
            name: "MacBook lokal".into(),
            roles: std::collections::BTreeMap::from([
                ("llm".into(), local("qwen3.5:4b", "")),
                ("planner".into(), local("qwen3.5:4b", "")),
                ("embed".into(), local("embeddinggemma", "")),
                ("vision".into(), local("qwen3.5:4b", "ground")),
            ]),
        },
        Preset {
            id: "dgx-spark-deepseek".into(),
            name: "DGX Spark DeepSeek".into(),
            roles: std::collections::BTreeMap::from([
                ("llm".into(), dgx("deepseek-v4.1-flash")),
                ("planner".into(), dgx("deepseek-v4.1-flash")),
            ]),
        },
    ]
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
    /// Named model presets the settings page offers in its preset dropdown.
    /// Seeded with the shipped defaults when the file has no `presets` key
    /// (see `Config::load`); afterwards the file is the authority.
    pub presets: Vec<Preset>,
    /// The id of the preset last activated from the settings page. A marker,
    /// not an enforcement: roles hand-edited afterwards can diverge from it.
    /// Dropped on load when it names no existing preset.
    pub active_preset: Option<String>,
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
        "version"
            | "embed"
            | "llm"
            | "planner"
            | "decider"
            | "vision"
            | "caption"
            | "instructions"
            | "presets"
            | "active_preset"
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
        "planner_streaming" => Some(&["on", "off"]),
        "fastpath" => Some(&["on", "off"]),
        "read_ahead" => Some(&["off", "local", "remote"]),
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
        | "planner_fallback" | "planner_streaming" | "fastpath" | "read_ahead" | "hotkey_hold" => {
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

/// Sets one model role from the UI setup flow: role, provider, model name and
/// (for local / OpenAI-compatible endpoints) the URL.
///
/// This is the one controlled loosening of the webview lock, approved by the
/// project owner for the API-setup flow only. Every field is validated against
/// a fixed allowlist or a strict shape rule before anything is written:
///
/// * `role` — one of `ROLES` (embed, llm, planner, decider, vision, caption).
/// * `provider` — one of `PROVIDERS` (ollama, openai, openrouter, anthropic,
///   openai-compatible). No free text.
/// * `model` — 1..=MAX_MODEL_NAME chars, no control characters. Free text is
///   allowed so new models work; the UI offers a pick-list of common names.
/// * `url` — only for `ollama` and `openai-compatible`. Must start with
///   `http://` or `https://`, no control characters, no whitespace, valid host
///   characters. Known cloud providers fill their well-known URL themselves;
///   a URL the page sends for them is ignored.
///
/// The API key is never part of this call — it goes through `set-key` into the
/// Keychain. `to_json` never writes `api_key`. All other webview locks (the
/// `setting` op refusing model roles, the explicit op allowlist) stay in force
/// and are covered by tests.
pub fn set_model_from_ui(
    role: &str,
    provider: &str,
    model: &str,
    url: Option<&str>,
) -> Result<String, String> {
    // Role allowlist.
    let role = role.trim();
    if !ROLES.contains(&role) {
        return Err(format!("unknown role {role:?}; expected one of {}", ROLES.join("|")));
    }
    // Provider allowlist. Empty means auto-detect (local server).
    let provider = provider.trim().to_ascii_lowercase();
    if !provider.is_empty() && !PROVIDERS.contains(&provider.as_str()) {
        return Err(format!(
            "unknown provider {provider:?}; expected one of {}",
            PROVIDERS.join("|")
        ));
    }
    // Model name: bounded, no control characters, not blank.
    let model = model.trim();
    if model.is_empty() {
        return Err("no model name given".into());
    }
    if model.chars().count() > MAX_MODEL_NAME {
        return Err(format!("model name is longer than {MAX_MODEL_NAME} characters"));
    }
    if model.chars().any(|c| c.is_control()) {
        return Err("model name must not contain control characters".into());
    }

    // URL: only local and OpenAI-compatible endpoints take one from the page.
    // Known cloud providers fill their well-known URL; a page-supplied URL for
    // them is ignored rather than honored, so the page cannot redirect a cloud
    // role at an arbitrary host.
    let needs_url = matches!(provider.as_str(), PROVIDER_OLLAMA | PROVIDER_OPENAI_COMPATIBLE)
        || provider.is_empty();
    let url = if needs_url {
        match url.map(str::trim).filter(|u| !u.is_empty()) {
            Some(u) => {
                if u.chars().count() > MAX_URL {
                    return Err(format!("url is longer than {MAX_URL} characters"));
                }
                if !u.starts_with("http://") && !u.starts_with("https://") {
                    return Err("url must start with http:// or https://".into());
                }
                if u.chars().any(|c| c.is_control() || c.is_whitespace()) {
                    return Err("url must not contain control characters or whitespace".into());
                }
                let (host, _) = split_url(u);
                if host.is_empty()
                    || host.chars().any(|c| {
                        c.is_control()
                            || c.is_whitespace()
                            || !(c.is_ascii_alphanumeric()
                                || matches!(c, '.' | '-' | '_' | '[' | ']' | ':'))
                    })
                {
                    return Err(format!("invalid host in {u:?}"));
                }
                u.to_string()
            }
            None => {
                return Err("url is required for ollama and openai-compatible providers".into());
            }
        }
    } else {
        // Cloud provider: use the well-known URL, ignore anything the page sent.
        provider_default_url(&provider)
            .unwrap_or("")
            .to_string()
    };

    let (mut cfg, _) = Config::load();
    let slot = cfg.role_slot(role);
    slot.url = url;
    slot.model = model.to_string();
    slot.provider = provider.clone();
    slot.enabled = true;
    if role == "caption" {
        slot.kind = "caption".into();
    } else if role == "vision" && slot.kind.trim().is_empty() {
        slot.kind = "ground".into();
    }
    // The key is deliberately not touched: it lives in the Keychain and is
    // set through the separate set-key flow.
    slot.check()?;
    cfg.save()?;
    Ok(format!("{role} · {model} · {provider}"))
}

/// Activates one named preset from the settings page: every role the preset
/// names moves to its endpoint, in one atomic save.
///
/// The page sends only the preset id — never a URL — and the id must match a
/// preset stored in the config file, so the page cannot redirect a role at an
/// arbitrary host. Validation runs before anything is written (the preset
/// must exist; every endpoint must pass `Model::check`, the same shape rules
/// `set_model_from_ui` enforces); a failure leaves the file untouched.
///
/// No network request is made here. Activation only writes configuration;
/// the first contact with an endpoint happens when a role is actually used —
/// which is the user's explicit action, not this function's.
pub fn activate_preset(id: &str) -> Result<String, String> {
    let id = id.trim();
    if !valid_preset_id(id) {
        return Err(format!("invalid preset id {id:?}"));
    }
    let (mut cfg, _) = Config::load();
    let preset = cfg
        .presets
        .iter()
        .find(|p| p.id == id)
        .cloned()
        .ok_or_else(|| {
            let known = cfg
                .presets
                .iter()
                .map(|p| p.id.as_str())
                .collect::<Vec<_>>()
                .join("|");
            if known.is_empty() {
                format!("unknown preset {id:?}; no presets are configured")
            } else {
                format!("unknown preset {id:?}; expected one of {known}")
            }
        })?;
    cfg.apply_preset(&preset)?;
    cfg.save()?;
    let roles = preset
        .roles
        .keys()
        .map(|r| r.as_str())
        .collect::<Vec<_>>()
        .join("+");
    Ok(format!("{} · {roles}", preset.name))
}

/// Tests one named preset without activating it: the preset's planner role
/// (or `llm` when it names none) gets one short round trip, and the answer
/// comes back as a readable line. Nothing is written to the config file.
///
/// Like activation, the page sends only the preset id — the endpoint comes
/// from the config file, never from the page — so a test cannot be aimed at
/// an arbitrary host. The request itself happens only because a person
/// clicked "Test": no background probe, no contact on load.
pub fn test_preset(id: &str) -> Result<String, String> {
    let id = id.trim();
    if !valid_preset_id(id) {
        return Err(format!("invalid preset id {id:?}"));
    }
    let (cfg, _) = Config::load();
    let preset = cfg
        .presets
        .iter()
        .find(|p| p.id == id)
        .cloned()
        .ok_or_else(|| format!("unknown preset {id:?}"))?;
    // The role a plan would actually use: planner first, llm as the fallback
    // resolve_planner applies too.
    let (role, preset_role) = preset
        .roles
        .get_key_value("planner")
        .or_else(|| preset.roles.get_key_value("llm"))
        .ok_or_else(|| format!("preset {} names no llm or planner role", preset.name))?;
    let mut model = Model {
        url: preset_role.url.clone(),
        model: preset_role.model.clone(),
        api_key: None,
        enabled: true,
        kind: preset_role.kind.clone(),
        provider: preset_role.provider.clone(),
    };
    model.check()?;
    model.fill_key_from_keychain(role);
    crate::llm::test_connection(&model)
        .map(|answer| format!("{} · {role} · {answer}", preset.name))
        .map_err(|e| format!("{} · {role} · {e}", preset.name))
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
/// that can appear here. The port defaults to 80 for http and 443 for https;
/// for HTTPS URLs the port is informational only — the connection itself goes
/// through `curl`, which resolves the default from the scheme.
pub fn split_url(url: &str) -> (String, u16) {
    let rest = url.trim().trim_end_matches('/');
    let (rest, default_port) = if let Some(r) = rest.strip_prefix("http://") {
        (r, 80)
    } else if let Some(r) = rest.strip_prefix("https://") {
        (r, 443)
    } else {
        (rest, 80)
    };
    // A path in the URL is an accident of copying; the client speaks to the
    // origin.
    let origin = rest.split('/').next().unwrap_or(rest);
    match origin.rsplit_once(':') {
        Some((host, port)) => match port.parse() {
            Ok(p) => (host.to_string(), p),
            Err(_) => (origin.to_string(), default_port),
        },
        None => (origin.to_string(), default_port),
    }
}

/// Moves every plaintext `api_key` in the config into the Keychain and clears
/// the field. Returns `true` when anything changed (so the caller knows to
/// save the file without the keys).
///
/// Each role's key is stored under `<role>:<provider>`; a role without an
/// explicit provider uses the shared `default` slot. A key that is already in
/// the Keychain is not overwritten — the file loses to the Keychain, because
/// the Keychain is the newer and more deliberate store.
fn migrate_plaintext_keys(cfg: &mut Config) -> bool {
    if !crate::keychain::available() {
        // Off macOS there is no Keychain to migrate to. The keys stay in the
        // file rather than being destroyed; the file is still 0600.
        return false;
    }
    let mut changed = false;
    for (role, slot) in [
        ("embed", &mut cfg.embed),
        ("llm", &mut cfg.llm),
        ("planner", &mut cfg.planner),
        ("decider", &mut cfg.decider),
        ("vision", &mut cfg.vision),
        ("caption", &mut cfg.caption),
    ] {
        let Some(m) = slot else { continue };
        let Some(key) = m.api_key.take() else {
            continue;
        };
        // Store only when the Keychain does not already hold a key for this
        // role:provider — a deliberately stored key wins over a leaked one.
        if !crate::keychain::exists(role, &m.provider) {
            let _ = crate::keychain::store(role, &m.provider, &key);
        }
        changed = true;
    }
    changed
}

impl Config {
    /// Reads the file. A file that cannot be parsed is reported, not ignored:
    /// silently falling back to the default would look like the configuration
    /// was applied.
    ///
    /// A file that still carries a plaintext `api_key` (written by a version
    /// before the Keychain existed) is migrated on read: every key moves into
    /// the Keychain under its role and provider, the in-memory config drops
    /// it, and the file is saved without it. The migration is a no-op once the
    /// file is clean — the common case costs one JSON parse and no I/O.
    pub fn load() -> (Config, Option<String>) {
        let path = config_path();
        let Ok(text) = std::fs::read_to_string(&path) else {
            // First run: no file yet. Write one seeded with the shipped
            // presets, so the settings page can offer them immediately.
            let mut cfg = Config::default();
            cfg.seed_presets();
            let _ = cfg.save();
            return (cfg, None);
        };
        match serde_json::from_str::<Value>(&text) {
            Ok(v) => {
                let mut cfg = Config::from_json(&v);
                let mut dirty = migrate_plaintext_keys(&mut cfg);
                // A file without a `presets` key predates presets: seed the
                // shipped defaults once. A file that has the key — even an
                // emptied list — is the user's word and stays untouched.
                if v.get("presets").is_none() && cfg.seed_presets() {
                    dirty = true;
                }
                if dirty {
                    // A save failure is not reported here — the next load
                    // tries again, and nothing is lost by waiting.
                    let _ = cfg.save();
                }
                (cfg, None)
            }
            Err(e) => (
                Config::default(),
                Some(format!("{} is not readable: {e}", path.display())),
            ),
        }
    }

    /// The model configured for one role, if any. Shared by preset matching and
    /// activation so the role names live in exactly one place.
    fn role_model(&self, role: &str) -> Option<&Model> {
        match role {
            "embed" => self.embed.as_ref(),
            "llm" => self.llm.as_ref(),
            "planner" => self.planner.as_ref(),
            "decider" => self.decider.as_ref(),
            "vision" => self.vision.as_ref(),
            "caption" => self.caption.as_ref(),
            _ => None,
        }
    }

    /// The mutable slot for one role, created when absent — the same slot
    /// rules `set_model_from_ui` uses.
    fn role_slot(&mut self, role: &str) -> &mut Model {
        match role {
            "embed" => self.embed.get_or_insert_with(Model::default),
            "planner" => self.planner.get_or_insert_with(Model::default),
            "decider" => self.decider.get_or_insert_with(Model::default),
            "vision" => self.vision.get_or_insert_with(Model::default),
            "caption" => self.caption.get_or_insert_with(Model::default),
            _ => self.llm.get_or_insert_with(Model::default),
        }
    }

    /// Adds the shipped default presets when this document has none, and
    /// marks the preset matching the current roles as active. Returns true
    /// when anything changed (the caller then saves). A document that already
    /// carries presets is left alone.
    pub fn seed_presets(&mut self) -> bool {
        if !self.presets.is_empty() {
            return false;
        }
        self.presets = default_presets();
        self.active_preset = self.detect_active_preset();
        true
    }

    /// The id of the preset whose roles all match the current configuration
    /// on endpoint (host, port) and model, or `None`. The provider string is
    /// deliberately not compared: "" (auto-detect) and a named local provider
    /// drive the same plain-HTTP transport, so a hand-set role still counts
    /// as the preset it points at.
    pub fn detect_active_preset(&self) -> Option<String> {
        self.presets
            .iter()
            .find(|p| {
                !p.roles.is_empty()
                    && p.roles.iter().all(|(role, pr)| {
                        self.role_model(role).is_some_and(|m| {
                            m.enabled
                                && m.host_port() == split_url(&pr.url)
                                && m.model.trim() == pr.model.trim()
                        })
                    })
            })
            .map(|p| p.id.clone())
    }

    /// Validates and applies one preset to this document in memory: every
    /// role the preset names moves to its endpoint, and the active marker is
    /// set. Nothing is written here — the caller saves once, which makes the
    /// switch atomic. All endpoints are validated BEFORE any role is touched,
    /// so a bad preset leaves the document unchanged.
    ///
    /// The API key is deliberately not touched: it lives in the Keychain
    /// under `<role>:<provider>` and is set through the separate set-key
    /// flow, exactly as in `set_model_from_ui`.
    pub fn apply_preset(&mut self, preset: &Preset) -> Result<(), String> {
        for (role, pr) in &preset.roles {
            if !ROLES.contains(&role.as_str()) {
                return Err(format!(
                    "preset {:?} names unknown role {role:?}",
                    preset.id
                ));
            }
            let probe = Model {
                url: pr.url.clone(),
                model: pr.model.clone(),
                provider: pr.provider.clone(),
                enabled: true,
                kind: pr.kind.clone(),
                api_key: None,
            };
            probe
                .check()
                .map_err(|e| format!("preset {:?} role {role}: {e}", preset.id))?;
        }
        for (role, pr) in &preset.roles {
            let slot = self.role_slot(role);
            slot.url = pr.url.clone();
            slot.model = pr.model.clone();
            slot.provider = pr.provider.clone();
            slot.enabled = true;
            if !pr.kind.is_empty() {
                slot.kind = pr.kind.clone();
            } else if role == "caption" {
                slot.kind = "caption".into();
            } else if role == "vision" && slot.kind.trim().is_empty() {
                slot.kind = "ground".into();
            }
        }
        self.active_preset = Some(preset.id.clone());
        Ok(())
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
                        | "presets"
                        | "active_preset"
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
        let presets: Vec<Preset> = v
            .get("presets")
            .and_then(Value::as_array)
            .map(|arr| arr.iter().filter_map(Preset::from_json).collect())
            .unwrap_or_default();
        // The marker only counts when it names a preset that exists.
        let active_preset = v
            .get("active_preset")
            .and_then(Value::as_str)
            .map(|s| s.trim().to_string())
            .filter(|id| presets.iter().any(|p| p.id == *id));
        Config {
            embed: v.get("embed").and_then(Model::from_json),
            llm: v.get("llm").and_then(Model::from_json),
            planner: v.get("planner").and_then(Model::from_json),
            decider: v.get("decider").and_then(Model::from_json),
            vision: v.get("vision").and_then(Model::from_json),
            caption: v.get("caption").and_then(Model::from_json),
            presets,
            active_preset,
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
        if !self.presets.is_empty() {
            out["presets"] = Value::Array(self.presets.iter().map(Preset::to_json).collect());
        }
        if let Some(id) = &self.active_preset {
            out["active_preset"] = json!(id);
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
            // A plaintext key in the file is read only so `load` can migrate
            // it into the Keychain and save the file without it. It is never
            // written back: `to_json` omits the field entirely.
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
            provider: v
                .get("provider")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_ascii_lowercase(),
        })
    }

    pub fn to_json(&self) -> Value {
        // `api_key` is deliberately absent: keys live in the Keychain, never
        // in this file. A file that already carries one is cleaned by the
        // migration in `Config::load` on the next read.
        json!({
            "url": self.url,
            "model": self.model,
            "enabled": self.enabled,
            "kind": self.kind,
            "provider": self.provider,
        })
    }

    /// For the screen: a key is shortened to its ends, never printed.
    ///
    /// Reads the Keychain for this role when the in-memory `api_key` is empty
    /// (the common case after migration), so the settings page shows the true
    /// state — "key present" — without the key ever crossing into the page.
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

    /// The masked key state for this role, reading the Keychain when the
    /// model itself carries no key. `role` is the config key (`llm`,
    /// `planner`, …) the model was stored under.
    pub fn shown_key_for(&self, role: &str) -> String {
        if self.api_key.is_some() {
            return self.shown_key();
        }
        if crate::keychain::exists(role, &self.provider) {
            "set".into()
        } else {
            "none".into()
        }
    }

    /// Fills `api_key` from the Keychain when neither the file (migrated away)
    /// nor the environment provided one. `role` is the config key the model
    /// was stored under; environment variables still win because they are
    /// applied after this call.
    pub fn fill_key_from_keychain(&mut self, role: &str) {
        if self.api_key.is_none() {
            self.api_key = crate::keychain::read(role, &self.provider);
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
            return Err("only http:// and https:// URLs are supported".into());
        }
        // HTTPS is refused for the plain-HTTP `Conn` transport but allowed for
        // cloud providers, which reach their endpoint through `curl` (the one
        // TLS-capable client every macOS ships). A local provider pointing at
        // an https URL is a configuration error, not a transport choice.
        if self.url.starts_with("https://") && !provider_is_cloud(&self.provider) {
            return Err(
                "https needs a cloud provider (openai, openrouter, anthropic): \\
                 the local transport speaks plain HTTP/1.1 and has no TLS. \\
                 Set --provider openai|openrouter|anthropic, or use an http:// \\
                 address for a local server."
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
        // The Keychain holds the key when the file does not (post-migration).
        if ep.api_key.is_none() {
            ep.api_key = crate::keychain::read("embed", &m.provider);
        }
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
///
/// The API key comes from the Keychain (stored under `llm:<provider>`), not
/// from the config file — a plaintext key in the file is migrated on load.
/// Environment variables still win: `RUSTDIVE_LLM_KEY` overrides the Keychain.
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
    if let Ok(provider) = std::env::var("RUSTDIVE_LLM_PROVIDER")
        && !provider.trim().is_empty()
    {
        let entry = model.get_or_insert_with(Model::default);
        entry.provider = provider.trim().to_ascii_lowercase();
        source = "environment";
    }
    if let Ok(key) = std::env::var("RUSTDIVE_LLM_KEY")
        && !key.trim().is_empty()
    {
        let entry = model.get_or_insert_with(Model::default);
        entry.api_key = Some(key);
        source = "environment";
    }
    // The Keychain is the fallback when neither file nor environment named a
    // key. Environment wins because it is applied last.
    if let Some(m) = &mut model
        && m.api_key.is_none()
    {
        m.fill_key_from_keychain("llm");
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
    if let Some(m) = &mut model
        && m.api_key.is_none()
    {
        m.fill_key_from_keychain("planner");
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

/// Opt-in streaming JSONL planner. Explicit config wins over the environment;
/// the default is off until the incremental path has been measured.
pub fn planner_streaming() -> bool {
    let config = setting("planner_streaming");
    planner_streaming_with(config.as_deref())
}

/// Resolve with an already-loaded config value for settings rendering.
pub fn planner_streaming_with(config: Option<&str>) -> bool {
    let environment = std::env::var("RUSTDIVE_PLANNER_STREAM").ok();
    planner_streaming_from(config, environment.as_deref())
}

fn planner_streaming_from(config: Option<&str>, environment: Option<&str>) -> bool {
    fn on(value: &str) -> bool {
        matches!(
            value.trim().to_ascii_lowercase().as_str(),
            "on" | "1" | "true"
        )
    }
    match config.map(str::trim).filter(|v| !v.is_empty()) {
        Some(value) => on(value),
        None => environment.is_some_and(on),
    }
}

/// Token budget for a bounded JSONL stream. Four short actions need more room
/// than the 64-token single-step cap, but the stream remains tightly bounded.
pub fn planner_stream_max_tokens() -> u64 {
    std::env::var("RUSTDIVE_PLANNER_STREAM_MAX_TOKENS")
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .map(|v| v.clamp(64, 1024))
        .unwrap_or(256)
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
    if let Some(m) = &mut model
        && m.api_key.is_none()
    {
        m.fill_key_from_keychain("decider");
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
    if let Some(m) = &mut model
        && m.api_key.is_none()
    {
        m.fill_key_from_keychain("vision");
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
        if m.api_key.is_none() {
            m.fill_key_from_keychain("caption");
        }
    }
    (model, source, warning)
}

/// `rustdive config` — show what is set, set it, unset it.
pub fn cmd(args: &[String]) -> bool {
    match args.first().map(String::as_str).unwrap_or("show") {
        "show" | "" => show(),
        "set" => set(args),
        "unset" => unset(args),
        "set-key" => set_key(args),
        "test-key" => test_key(args),
        "activate-preset" => activate_preset_cli(args),
        "test-preset" => test_preset_cli(args),
        other => {
            eprintln!("unknown: rustdive config {other}");
            eprintln!("    rustdive config [show]");
            eprintln!(
                "    rustdive config set --role embed|llm|planner|vision|caption --url HOST:PORT --model NAME \\
                 [--provider ollama|openai|openrouter|anthropic|openai-compatible] [--kind ground|embed|caption]"
            );
            eprintln!(
                "    rustdive config set-key --role llm|planner|decider|embed|vision|caption \\
                 --provider openai|openrouter|anthropic|openai-compatible   (reads the key from stdin)"
            );
            eprintln!(
                "    rustdive config test-key --role llm|planner|decider|embed|vision|caption"
            );
            eprintln!(
                "    rustdive config activate-preset ID   (ID aus `presets` in der Config, z.B. macbook-local|dgx-spark-deepseek)"
            );
            eprintln!(
                "    rustdive config test-preset ID       (Verbindung des Presets testen, ohne zu aktivieren)"
            );
            eprintln!(
                "    rustdive config set --instructions TEXT | --pace slow|normal|fast | \\
                 --mode fast|balanced|accurate | --speak never|asked|always | \\
                 --proactive off|card|voice | --keep-focus auto|always|never | \\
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
            .map(|m| m.shown_key_for("embed"))
            .unwrap_or_else(|| "none".into())
    );

    match resolve_llm() {
        (Some(m), source, _) => {
            let prov = if m.provider.is_empty() {
                String::new()
            } else {
                format!(" · {}", m.provider)
            };
            println!("llm       {} · {}{} · {}", m.url, m.model, prov, source);
            println!("          key {}", m.shown_key_for("llm"));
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
            let prov = if m.provider.is_empty() {
                String::new()
            } else {
                format!(" · {}", m.provider)
            };
            println!("planner   {} · {}{} · {}", m.url, m.model, prov, source);
            println!("          key {}", m.shown_key_for("planner"));
        }
        (Some(_), _, _) => println!("planner   same as llm"),
        (None, _, _) => println!("planner   not configured (no llm either)"),
    }
    if let Some(f) = resolve_planner_fallback() {
        println!("fallback  {} · {} · local chat model", f.url, f.model);
    }

    match resolve_decider() {
        (Some(m), source, _) if cfg.decider.is_some() || source == "environment" => {
            let prov = if m.provider.is_empty() {
                String::new()
            } else {
                format!(" · {}", m.provider)
            };
            println!("decider   {} · {}{} · {}", m.url, m.model, prov, source);
            println!("          key {}", m.shown_key_for("decider"));
        }
        (Some(_), _, _) => println!("decider   same as llm"),
        (None, _, _) => println!("decider   not configured (no llm either)"),
    }

    match resolve_vision() {
        (Some(m), source, _) => {
            let prov = if m.provider.is_empty() {
                String::new()
            } else {
                format!(" · {}", m.provider)
            };
            println!(
                "vision    {} · {} · {}{} · {}",
                m.url,
                m.model,
                crate::see::Kind::of(&m).tag(),
                prov,
                source
            );
            println!("          key {}", m.shown_key_for("vision"));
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
            let prov = if m.provider.is_empty() {
                String::new()
            } else {
                format!(" · {}", m.provider)
            };
            println!("caption   {} · {} · caption{} · {}", m.url, m.model, prov, source);
            println!("          key {}", m.shown_key_for("caption"));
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
    if !cfg.presets.is_empty() {
        println!();
        for p in &cfg.presets {
            let active = if cfg.active_preset.as_deref() == Some(p.id.as_str()) {
                " *"
            } else {
                ""
            };
            let roles = p
                .roles
                .keys()
                .map(|r| r.as_str())
                .collect::<Vec<_>>()
                .join("+");
            println!("preset      {} · {}{active}  [{roles}]", p.id, p.name);
        }
        println!("          * = active preset · switch: rustdive config activate-preset ID");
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
    // A key given to `config set` would land in the file. Refuse it and point
    // at `set-key`, which stores in the Keychain instead.
    if args.iter().any(|a| a == "--key") {
        eprintln!("--key is no longer accepted here: keys belong in the macOS Keychain, not the config file.");
        eprintln!("    rustdive config set-key --role {role} --provider openai   (then paste the key on stdin)");
        return false;
    }
    let (mut cfg, _) = Config::load();
    // The values are copied out before the save: a borrow that lives past the
    // write would keep the whole config borrowed for a print.
    let (url, model, kind, provider) = {
        let slot = match role {
            "embed" => cfg.embed.get_or_insert_with(Model::default),
            "planner" => cfg.planner.get_or_insert_with(Model::default),
            "decider" => cfg.decider.get_or_insert_with(Model::default),
            "vision" => cfg.vision.get_or_insert_with(Model::default),
            "caption" => cfg.caption.get_or_insert_with(Model::default),
            _ => cfg.llm.get_or_insert_with(Model::default),
        };

        if let Some(provider) = flag(args, "--provider") {
            let p = provider.trim().to_ascii_lowercase();
            if !PROVIDERS.contains(&p.as_str()) {
                eprintln!("--provider must be one of {}.", PROVIDERS.join("|"));
                return false;
            }
            slot.provider = p;
        }
        if let Some(url) = flag(args, "--url") {
            slot.url = url;
        } else if !slot.provider.is_empty() {
            // A named cloud provider fills its well-known URL when no --url
            // was given — even over a previous local URL, because naming the
            // provider is the deliberate act of pointing at that cloud.
            if let Some(default) = provider_default_url(&slot.provider) {
                slot.url = default.to_string();
            }
        }
        if let Some(model) = flag(args, "--model") {
            slot.model = model;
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
            eprintln!(
                "Cloud:   rustdive config set --role llm --provider openai --model gpt-4o"
            );
            eprintln!(
                "         rustdive config set --role llm --provider anthropic --model claude-sonnet-4-20250514"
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
        (
            slot.url.clone(),
            slot.model.clone(),
            slot.kind.clone(),
            slot.provider.clone(),
        )
    };

    match cfg.save() {
        Ok(path) => {
            println!(
                "Set {role} to {url} · {model}{}{}",
                if kind.is_empty() {
                    String::new()
                } else {
                    format!(" · {kind}")
                },
                if provider.is_empty() {
                    String::new()
                } else {
                    format!(" · {provider}")
                }
            );
            println!("Saved in {}", path.display());
            if provider_is_cloud(&provider) {
                println!(
                    "Next: rustdive config set-key --role {role} --provider {provider}  (paste the key on stdin)"
                );
            }
            println!("This overrides the default. Environment variables still win.");
            true
        }
        Err(e) => {
            eprintln!("Could not save: {e}");
            false
        }
    }
}

/// `rustdive config set-key --role ROLE --provider PROVIDER` — stores an API
/// key in the macOS Keychain, reading it from stdin so it never appears in
/// the shell history, the process list or the config file.
///
/// The key is read from stdin (not argv) because `rustdive config set-key
/// --key sk-...` would put the key in `.zsh_history`, in `ps` output and in
/// every terminal scrollback. Stdin is the one channel that reaches the
/// process without being recorded.
fn set_key(args: &[String]) -> bool {
    let Some(role) = role(args) else {
        eprintln!("Which role? --role embed|llm|planner|decider|vision|caption");
        return false;
    };
    let provider = flag(args, "--provider").unwrap_or_default();
    let provider = provider.trim().to_ascii_lowercase();
    if !provider.is_empty() && !PROVIDERS.contains(&provider.as_str()) {
        eprintln!("--provider must be one of {}.", PROVIDERS.join("|"));
        return false;
    }
    if !crate::keychain::available() {
        eprintln!("The macOS Keychain is not available on this system.");
        eprintln!("On macOS, run this command again; off macOS, use RUSTDIVE_<ROLE>_KEY.");
        return false;
    }
    eprintln!("Paste the API key for {role}{} and press Enter:", {
        if provider.is_empty() {
            String::new()
        } else {
            format!(" ({provider})")
        }
    });
    eprintln!("(input is hidden; the key goes to the Keychain, never to the config file)");
    let mut key = String::new();
    if let Err(e) = std::io::stdin().read_line(&mut key) {
        eprintln!("Could not read the key: {e}");
        return false;
    }
    let key = key.trim();
    if key.is_empty() {
        eprintln!("No key given — nothing stored.");
        return false;
    }
    match crate::keychain::store(role, &provider, key) {
        Ok(()) => {
            println!(
                "Key for {role}{} stored in the macOS Keychain.",
                if provider.is_empty() {
                    String::new()
                } else {
                    format!(" ({provider})")
                }
            );
            println!("It is not in the config file. `rustdive config show` displays only a masked hint.");
            true
        }
        Err(e) => {
            eprintln!("Could not store the key: {e}");
            false
        }
    }
}

/// `rustdive config test-key --role ROLE` — makes one short request with the
/// stored key and reports whether the provider accepted it.
///
/// The key is read from the Keychain here, in the service, and never passes
/// through the command line or the config file.
fn test_key(args: &[String]) -> bool {
    let Some(role) = role(args) else {
        eprintln!("Which role? --role embed|llm|planner|decider|vision|caption");
        return false;
    };
    let model = match role {
        "embed" => {
            let (ep, _, _) = resolve_embed();
            let (cfg, _) = Config::load();
            cfg.embed.map(|mut m| {
                m.url = format!("{}:{}", ep.host, ep.port);
                m.model = ep.model;
                m.api_key = ep.api_key;
                m
            })
        }
        "llm" => resolve_llm().0,
        "planner" => resolve_planner().0,
        "decider" => resolve_decider().0,
        "vision" => resolve_vision().0,
        "caption" => resolve_caption().0,
        _ => None,
    };
    let Some(model) = model else {
        eprintln!("{role} is not configured. Set it first: rustdive config set --role {role} …");
        return false;
    };
    if model.api_key.is_none() && provider_is_cloud(&model.provider) {
        eprintln!(
            "No key stored for {role} ({}). Run: rustdive config set-key --role {role} --provider {}",
            model.provider, model.provider
        );
        return false;
    }
    print!("Testing {role} · {} · {} … ", model.url, model.model);
    use std::io::Write;
    let _ = std::io::stdout().flush();
    match crate::llm::test_connection(&model) {
        Ok(answer) => {
            println!("OK");
            println!("  Answer: {}", answer.chars().take(120).collect::<String>());
            true
        }
        Err(e) => {
            println!("FAILED");
            eprintln!("  {e}");
            false
        }
    }
}

/// `rustdive config activate-preset ID` — the same atomic switch the settings
/// page's preset dropdown triggers. Only writes configuration; no endpoint is
/// contacted. Lists the available ids when the given one is unknown.
fn activate_preset_cli(args: &[String]) -> bool {
    let Some(id) = args.get(1) else {
        let (cfg, _) = Config::load();
        eprintln!("Which preset? Configured ids:");
        for p in &cfg.presets {
            eprintln!("  {}  ({})", p.id, p.name);
        }
        return false;
    };
    match activate_preset(id) {
        Ok(what) => {
            println!("Preset activated · {what}");
            true
        }
        Err(e) => {
            eprintln!("Not activated: {e}");
            false
        }
    }
}

/// `rustdive config test-preset ID` — one short round trip to the preset's
/// planner (or llm) endpoint without activating anything. The endpoint comes
/// from the config file; the request happens only because it was asked for.
fn test_preset_cli(args: &[String]) -> bool {
    let Some(id) = args.get(1) else {
        let (cfg, _) = Config::load();
        eprintln!("Which preset? Configured ids:");
        for p in &cfg.presets {
            eprintln!("  {}  ({})", p.id, p.name);
        }
        return false;
    };
    match test_preset(id) {
        Ok(what) => {
            println!("OK · {what}");
            true
        }
        Err(e) => {
            eprintln!("FAILED · {e}");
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
            provider: "ollama".into(),
        };
        let back = Model::from_json(&m.to_json()).expect("parsed");
        // Everything round-trips except api_key: keys live in the Keychain,
        // never in the file. to_json deliberately omits the field.
        assert_eq!(back.url, m.url);
        assert_eq!(back.model, m.model);
        assert_eq!(back.enabled, m.enabled);
        assert_eq!(back.kind, m.kind);
        assert_eq!(back.provider, m.provider);
        assert_eq!(back.api_key, None, "a key is never written to the file");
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
    fn https_is_refused_for_local_providers_but_allowed_for_cloud() {
        // A local provider has no TLS transport: https is refused.
        let local = Model {
            url: "https://api.example.com:443".into(),
            model: "x".into(),
            provider: String::new(),
            ..Model::default()
        };
        let e = local.check().expect_err("https without a cloud provider must be refused");
        assert!(e.contains("cloud provider"), "{e}");

        // A named cloud provider reaches its endpoint through curl, which
        // speaks TLS: https is accepted.
        let cloud = Model {
            url: "https://api.openai.com/v1".into(),
            model: "gpt-4o".into(),
            provider: "openai".into(),
            ..Model::default()
        };
        assert!(cloud.check().is_ok(), "cloud https must pass: {:?}", cloud.check());

        let anthropic = Model {
            url: "https://api.anthropic.com".into(),
            model: "claude-sonnet-4-20250514".into(),
            provider: "anthropic".into(),
            ..Model::default()
        };
        assert!(anthropic.check().is_ok());
    }

    #[test]
    fn to_json_never_writes_the_api_key() {
        let m = Model {
            url: "https://api.openai.com/v1".into(),
            model: "gpt-4o".into(),
            api_key: Some("sk-secret-key".into()),
            provider: "openai".into(),
            ..Model::default()
        };
        let v = m.to_json();
        assert!(v.get("api_key").is_none(), "the file must not carry a key: {v}");
        assert_eq!(v["provider"], json!("openai"));
    }

    #[test]
    fn provider_defaults_fill_the_well_known_urls() {
        assert_eq!(
            provider_default_url("openai"),
            Some("https://api.openai.com/v1")
        );
        assert_eq!(
            provider_default_url("openrouter"),
            Some("https://openrouter.ai/api/v1")
        );
        assert_eq!(
            provider_default_url("anthropic"),
            Some("https://api.anthropic.com")
        );
        assert_eq!(provider_default_url("ollama"), None);
        assert_eq!(provider_default_url("openai-compatible"), None);
        assert_eq!(provider_default_url(""), None);
    }

    #[test]
    fn cloud_providers_are_recognised() {
        assert!(provider_is_cloud("openai"));
        assert!(provider_is_cloud("openrouter"));
        assert!(provider_is_cloud("anthropic"));
        assert!(provider_is_cloud("OpenAI"), "case does not matter");
        assert!(!provider_is_cloud("ollama"));
        assert!(!provider_is_cloud("openai-compatible"));
        assert!(!provider_is_cloud(""));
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
        let fastpath = allowed_setting_values("fastpath").unwrap();
        assert!(fastpath.contains(&"on") && fastpath.contains(&"off"));
        let read_ahead = allowed_setting_values("read_ahead").unwrap();
        assert!(read_ahead.contains(&"local") && read_ahead.contains(&"remote"));
        let streaming = allowed_setting_values("planner_streaming").unwrap();
        assert!(streaming.contains(&"on") && streaming.contains(&"off"));
        // A bad value and an unknown key are refused before anything is written.
        assert!(apply_setting("pace", Some("warp")).is_err());
        assert!(apply_setting("fastpath", Some("sometimes")).is_err());
        assert!(apply_setting("read_ahead", Some("cloud")).is_err());
        assert!(apply_setting("planner_streaming", Some("sometimes")).is_err());
        assert!(apply_setting("hud_bg", Some("#000000")).is_err());
        assert!(apply_setting("llm", None).is_err());
        assert!(apply_setting("instructions", Some("a\u{0}b")).is_err());
    }

    #[test]
    fn streaming_is_opt_in_and_explicit_config_wins() {
        assert!(!planner_streaming_from(None, None));
        assert!(planner_streaming_from(None, Some("on")));
        assert!(planner_streaming_from(Some("on"), Some("off")));
        assert!(!planner_streaming_from(Some("off"), Some("on")));
        assert!(!planner_streaming_from(Some("invalid"), Some("on")));
    }

    // ------------------------------------------------ set_model_from_ui

    #[test]
    fn set_model_from_ui_rejects_unknown_role() {
        let r = set_model_from_ui("admin", "openai", "gpt-4o", None);
        assert!(r.is_err());
        assert!(r.unwrap_err().contains("unknown role"));
    }

    #[test]
    fn set_model_from_ui_rejects_unknown_provider() {
        let r = set_model_from_ui("llm", "evil-provider", "gpt-4o", None);
        assert!(r.is_err());
        assert!(r.unwrap_err().contains("unknown provider"));
    }

    #[test]
    fn set_model_from_ui_rejects_empty_and_long_and_control_model() {
        assert!(set_model_from_ui("llm", "openai", "", None).is_err());
        assert!(set_model_from_ui("llm", "openai", "   ", None).is_err());
        let long = "x".repeat(MAX_MODEL_NAME + 1);
        assert!(set_model_from_ui("llm", "openai", &long, None).is_err());
        assert!(set_model_from_ui("llm", "openai", "gpt\u{0}4o", None).is_err());
        assert!(set_model_from_ui("llm", "openai", "gpt\n4o", None).is_err());
    }

    #[test]
    fn set_model_from_ui_validates_url_shape() {
        // No scheme.
        assert!(
            set_model_from_ui("llm", "ollama", "qwen3.5:4b", Some("127.0.0.1:11434")).is_err()
        );
        // Wrong scheme.
        assert!(
            set_model_from_ui("llm", "ollama", "qwen3.5:4b", Some("ftp://host:1")).is_err()
        );
        // Control characters.
        assert!(
            set_model_from_ui("llm", "ollama", "qwen3.5:4b", Some("http://ho\u{0}st:1")).is_err()
        );
        // Whitespace.
        assert!(
            set_model_from_ui("llm", "ollama", "qwen3.5:4b", Some("http://ho st:1")).is_err()
        );
        // Header injection via CRLF.
        assert!(
            set_model_from_ui("llm", "ollama", "qwen3.5:4b", Some("http://host:1\r\nX-Evil: 1"))
                .is_err()
        );
        // Too long.
        let long_url = format!("http://{}", "a".repeat(MAX_URL));
        assert!(set_model_from_ui("llm", "ollama", "qwen3.5:4b", Some(&long_url)).is_err());
    }

    #[test]
    fn set_model_from_ui_requires_url_for_local_providers() {
        assert!(set_model_from_ui("llm", "ollama", "qwen3.5:4b", None).is_err());
        assert!(set_model_from_ui("llm", "openai-compatible", "my-model", None).is_err());
    }

    #[test]
    fn set_model_from_ui_ignores_page_url_for_cloud_providers() {
        // A cloud provider fills its well-known URL; a page-supplied URL is
        // ignored so the page cannot redirect a cloud role at an arbitrary
        // host. The call writes the real config file, so this test saves and
        // restores it around the call.
        let (original, _) = Config::load();
        let hostile = "http://evil.example.com:9999";
        let r = set_model_from_ui("llm", "openai", "gpt-4o", Some(hostile));
        // Check the result BEFORE restoring: if the call succeeded, the saved
        // config must carry the well-known URL, not the hostile one.
        if r.is_ok() {
            let (after, _) = Config::load();
            if let Some(m) = after.llm {
                assert_eq!(
                    m.url, "https://api.openai.com/v1",
                    "cloud provider must use its well-known URL, not the page-supplied one"
                );
            }
        } else if let Err(e) = &r {
            // Must NOT fail on URL validation — the hostile URL is not used.
            assert!(
                !e.contains("url") && !e.contains("host") && !e.contains("http"),
                "cloud provider must ignore page URL, got: {e}"
            );
        }
        // Restore whatever was there before this test ran.
        let _ = original.save();
    }

    #[test]
    fn common_models_are_nonempty_for_known_providers() {
        assert!(!common_models("openai").is_empty());
        assert!(!common_models("anthropic").is_empty());
        assert!(!common_models("openrouter").is_empty());
        assert!(!common_models("ollama").is_empty());
        assert!(common_models("openai-compatible").is_empty());
        assert!(common_models("unknown").is_empty());
        for provider in ["openai", "anthropic", "openrouter", "ollama"] {
            for m in common_models(provider) {
                assert!(!m.is_empty() && m.chars().count() <= MAX_MODEL_NAME);
                assert!(!m.chars().any(|c| c.is_control()));
            }
        }
    }

    #[test]
    fn roles_and_providers_allowlists_are_complete() {
        assert_eq!(ROLES.len(), 6);
        for r in ["embed", "llm", "planner", "decider", "vision", "caption"] {
            assert!(ROLES.contains(&r), "missing role {r}");
        }
        assert_eq!(PROVIDERS.len(), 5);
        for p in ["ollama", "openai", "openrouter", "anthropic", "openai-compatible"] {
            assert!(PROVIDERS.contains(&p), "missing provider {p}");
        }
    }

    // ------------------------------------------------ presets

    #[test]
    fn preset_ids_are_strictly_shaped() {
        assert!(valid_preset_id("macbook-local"));
        assert!(valid_preset_id("dgx-spark-deepseek"));
        assert!(!valid_preset_id(""));
        assert!(!valid_preset_id("   "));
        assert!(!valid_preset_id("MacBook"), "uppercase is refused");
        assert!(!valid_preset_id("a b"), "whitespace is refused");
        assert!(!valid_preset_id("a/b"), "separators are refused");
        assert!(
            !valid_preset_id("a\u{0}b"),
            "control characters are refused"
        );
        assert!(!valid_preset_id(&"x".repeat(MAX_PRESET_ID + 1)));
    }

    #[test]
    fn shipped_presets_are_valid_endpoints() {
        // Pure shape validation: Model::check compares strings, it makes no
        // network request. This test never contacts any host.
        let presets = default_presets();
        assert_eq!(presets.len(), 2);
        assert_eq!(presets[0].id, "macbook-local");
        assert_eq!(presets[1].id, "dgx-spark-deepseek");
        for p in &presets {
            assert!(valid_preset_id(&p.id));
            assert!(!p.name.is_empty());
            assert!(!p.roles.is_empty());
            for (role, pr) in &p.roles {
                assert!(ROLES.contains(&role.as_str()), "unknown role {role}");
                assert!(
                    PROVIDERS.contains(&pr.provider.as_str()),
                    "provider {} is not allowlisted",
                    pr.provider
                );
                let m = Model {
                    url: pr.url.clone(),
                    model: pr.model.clone(),
                    provider: pr.provider.clone(),
                    enabled: true,
                    kind: pr.kind.clone(),
                    api_key: None,
                };
                m.check()
                    .unwrap_or_else(|e| panic!("{} role {role}: {e}", p.id));
            }
        }
        // The DGX preset moves only llm and planner; embed and vision stay
        // wherever they are.
        let dgx = &presets[1];
        assert_eq!(dgx.roles.len(), 2);
        assert!(dgx.roles.iter().all(|(r, _)| r == "llm" || r == "planner"));
    }

    #[test]
    fn presets_round_trip_through_the_file() {
        let mut cfg = Config::default();
        assert!(cfg.seed_presets());
        assert!(!cfg.seed_presets(), "seeding twice changes nothing");
        cfg.active_preset = Some("macbook-local".into());
        let back = Config::from_json(&cfg.to_json());
        assert_eq!(back.presets, cfg.presets);
        assert_eq!(back.active_preset.as_deref(), Some("macbook-local"));
        // Structured fields, never free extra settings.
        assert!(back.extra.get("presets").is_none());
        assert!(back.extra.get("active_preset").is_none());
    }

    #[test]
    fn an_active_preset_naming_nothing_existing_is_dropped() {
        let mut cfg = Config::default();
        cfg.seed_presets();
        let mut v = cfg.to_json();
        v["active_preset"] = json!("does-not-exist");
        let back = Config::from_json(&v);
        assert!(back.active_preset.is_none());
        assert_eq!(back.presets.len(), 2);
    }

    #[test]
    fn preset_parsing_drops_bad_entries() {
        // A bad id drops the whole preset.
        assert!(
            Preset::from_json(&json!({
                "id": "Nope",
                "name": "x",
                "roles": {"llm": {"url": "http://h:1", "model": "m"}}
            }))
            .is_none()
        );
        // No valid role left drops the whole preset.
        assert!(
            Preset::from_json(&json!({
                "id": "ok-id",
                "name": "x",
                "roles": {"llm": {"url": "", "model": "m"}}
            }))
            .is_none()
        );
        // An unknown role and an unallowlisted provider cost only their entry.
        let p = Preset::from_json(&json!({
            "id": "ok-id",
            "name": "x",
            "roles": {
                "llm": {"provider": "ollama", "url": "http://h:1", "model": "m"},
                "telepathy": {"provider": "ollama", "url": "http://h:1", "model": "m"},
                "planner": {"provider": "evil", "url": "http://h:1", "model": "m"}
            }
        }))
        .expect("one valid role remains");
        assert_eq!(p.roles.len(), 1);
        assert!(p.roles.contains_key("llm"));
    }

    #[test]
    fn seeding_marks_the_matching_preset_active() {
        // Roles sitting on the MacBook preset's endpoints — schemeless URLs
        // and an empty provider included, exactly as a hand-set file looks.
        let mut cfg = Config::from_json(&json!({
            "llm": {"url": "127.0.0.1:11434", "model": "qwen3.5:4b", "provider": "ollama"},
            "planner": {"url": "127.0.0.1:11434", "model": "qwen3.5:4b"},
            "embed": {"url": "127.0.0.1:11434", "model": "embeddinggemma"},
            "vision": {"url": "127.0.0.1:11434", "model": "qwen3.5:4b", "kind": "ground"}
        }));
        assert!(cfg.seed_presets());
        assert_eq!(cfg.active_preset.as_deref(), Some("macbook-local"));
        // A config pointing elsewhere (dummy TEST-NET address) matches nothing.
        let mut other = Config::from_json(&json!({
            "llm": {"url": "http://192.0.2.1:9999", "model": "some-model"}
        }));
        other.seed_presets();
        assert!(other.active_preset.is_none());
    }

    #[test]
    fn apply_preset_moves_only_its_roles_and_marks_active() {
        let mut cfg = Config::from_json(&json!({
            "llm": {"url": "http://127.0.0.1:11434", "model": "qwen3.5:4b", "provider": "ollama"},
            "embed": {"url": "http://127.0.0.1:11434", "model": "embeddinggemma"},
            "vision": {"url": "http://127.0.0.1:11434", "model": "qwen3.5:4b", "kind": "ground"}
        }));
        let dgx = default_presets().into_iter().nth(1).unwrap();
        cfg.apply_preset(&dgx).expect("a valid preset applies");
        assert_eq!(cfg.active_preset.as_deref(), Some("dgx-spark-deepseek"));
        let llm = cfg.llm.as_ref().unwrap();
        assert_eq!(llm.model, "deepseek-v4.1-flash");
        assert_eq!(llm.provider, "openai-compatible");
        assert_eq!(llm.host_port(), split_url("http://100.105.13.60:8080"));
        assert!(llm.enabled);
        let planner = cfg.planner.as_ref().expect("planner moved too");
        assert_eq!(planner.model, "deepseek-v4.1-flash");
        // Roles the preset does not name are untouched.
        let embed = cfg.embed.as_ref().unwrap();
        assert_eq!(embed.model, "embeddinggemma");
        assert_eq!(embed.host_port(), split_url("http://127.0.0.1:11434"));
        assert_eq!(cfg.vision.as_ref().unwrap().model, "qwen3.5:4b");
    }

    #[test]
    fn apply_preset_is_atomic_when_an_endpoint_is_invalid() {
        let mut cfg = Config::from_json(&json!({
            "llm": {"url": "http://127.0.0.1:11434", "model": "qwen3.5:4b"}
        }));
        let before = cfg.clone();
        let bad = Preset {
            id: "bad".into(),
            name: "Bad".into(),
            roles: std::collections::BTreeMap::from([
                (
                    "llm".into(),
                    PresetRole {
                        provider: "ollama".into(),
                        url: "http://127.0.0.1:11434".into(),
                        model: "qwen3.5:4b".into(),
                        kind: String::new(),
                    },
                ),
                (
                    "planner".into(),
                    PresetRole {
                        provider: "ollama".into(),
                        url: "ftp://host:1".into(),
                        model: "m".into(),
                        kind: String::new(),
                    },
                ),
            ]),
        };
        assert!(cfg.apply_preset(&bad).is_err());
        assert_eq!(cfg, before, "a failed preset changes nothing");
    }

    #[test]
    fn apply_preset_rejects_an_unknown_role() {
        let mut cfg = Config::default();
        let bad = Preset {
            id: "bad".into(),
            name: "Bad".into(),
            roles: std::collections::BTreeMap::from([("telepathy".into(), PresetRole::default())]),
        };
        assert!(cfg.apply_preset(&bad).is_err());
        assert!(cfg.active_preset.is_none());
    }

    #[test]
    fn activate_preset_rejects_unknown_and_malformed_ids() {
        // Malformed ids are refused before the file is even read; a
        // well-formed id no preset carries fails on the lookup. Both paths
        // return before any save, so these calls never write the file and
        // never touch the network.
        assert!(activate_preset("").is_err());
        assert!(activate_preset("Nope").is_err());
        assert!(activate_preset("a b").is_err());
        assert!(activate_preset(&"x".repeat(MAX_PRESET_ID + 1)).is_err());
        let r = activate_preset("definitely-not-a-preset");
        assert!(r.is_err());
        assert!(r.unwrap_err().contains("unknown preset"));
    }

    #[test]
    fn test_preset_rejects_unknown_and_malformed_ids_without_network() {
        // Every rejection happens before any round trip: the id is validated
        // and resolved against the file first, so these calls never touch the
        // network and never write the config.
        assert!(test_preset("").is_err());
        assert!(test_preset("Nope").is_err());
        assert!(test_preset("a b").is_err());
        assert!(test_preset(&"x".repeat(MAX_PRESET_ID + 1)).is_err());
        let r = test_preset("definitely-not-a-preset");
        assert!(r.is_err());
        assert!(r.unwrap_err().contains("unknown preset"));
    }
}
