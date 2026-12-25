//! Bounded cold-start planner read-ahead while the microphone is opening or a
//! sentence starts. The real planner still captures a fresh tree and passes
//! every gate; this module only warms a trusted model and its prompt-prefix
//! cache. When Ollama already has the model loaded, capture and OCR are skipped.
//!
//! Privacy is fail-closed. `local` (the default) permits loopback endpoints
//! only. `remote` is an explicit opt-in for private/Tailscale endpoints.
//! Public addresses, hostnames that cannot be classified without DNS, and
//! named cloud providers never receive window text from this module.

use std::net::IpAddr;
use std::time::{Duration, Instant};

use crate::config::Model;
use crate::task::Host;

static WARM_UP_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Off,
    Local,
    Remote,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Trust {
    Local,
    Private,
    Public,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Report {
    pub model: String,
    pub capture_ms: f64,
    pub model_ms: f64,
    pub total_ms: f64,
    pub prompt_chars: usize,
    pub elements: usize,
    pub menu_items: usize,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    Warm(Report),
    Skipped(String),
}

fn parse_mode(value: &str) -> Option<Mode> {
    match value.trim().to_ascii_lowercase().as_str() {
        "off" | "0" | "false" => Some(Mode::Off),
        "local" | "on" | "1" | "true" => Some(Mode::Local),
        "remote" => Some(Mode::Remote),
        _ => None,
    }
}

fn mode_from(config: Option<&str>, environment: Option<&str>) -> Mode {
    match config.map(str::trim).filter(|v| !v.is_empty()) {
        Some(value) => parse_mode(value).unwrap_or(Mode::Off),
        None => environment.and_then(parse_mode).unwrap_or(Mode::Local),
    }
}

pub fn mode() -> Mode {
    let config = crate::config::setting("read_ahead");
    mode_with(config.as_deref())
}

/// Resolve with an already-loaded config value for settings rendering.
pub fn mode_with(config: Option<&str>) -> Mode {
    let environment = std::env::var("RUSTDIVE_READ_AHEAD").ok();
    mode_from(config, environment.as_deref())
}

fn ip_trust(ip: IpAddr) -> Trust {
    if ip.is_loopback() {
        return Trust::Local;
    }
    let private = match ip {
        IpAddr::V4(ip) => {
            let o = ip.octets();
            ip.is_private() || ip.is_link_local() || (o[0] == 100 && (o[1] & 0xc0) == 64) // Tailscale/CGNAT
        }
        IpAddr::V6(ip) => {
            let s = ip.segments();
            (s[0] & 0xfe00) == 0xfc00 // unique local
                || (s[0] & 0xffc0) == 0xfe80 // link local
        }
    };
    if private {
        Trust::Private
    } else {
        Trust::Public
    }
}

pub fn endpoint_trust(model: &Model) -> Trust {
    if crate::config::provider_is_cloud(&model.provider) {
        return Trust::Public;
    }
    let (host, _) = model.host_port();
    let host = host
        .trim()
        .trim_start_matches('[')
        .trim_end_matches(']')
        .trim_end_matches('.')
        .to_ascii_lowercase();
    if host == "localhost" || host.ends_with(".localhost") {
        return Trust::Local;
    }
    host.parse::<IpAddr>()
        .map(ip_trust)
        .unwrap_or(Trust::Public)
}

pub fn permitted(model: &Model, mode: Mode) -> bool {
    match (mode, endpoint_trust(model)) {
        (Mode::Off, _) | (_, Trust::Public) => false,
        (Mode::Local, Trust::Local) => true,
        (Mode::Remote, Trust::Local | Trust::Private) => true,
        (Mode::Local, Trust::Private) => false,
    }
}

/// Capture and prefill through injected seams. A brake error before the model
/// call means the captured prompt was discarded.
fn capture_and_ask(
    host: &mut dyn Host,
    model: &mut dyn crate::planner::Model,
    goal: &str,
    system: &str,
    brake: &dyn Fn() -> Option<String>,
) -> Result<Outcome, String> {
    let started = Instant::now();
    if let Some(reason) = brake() {
        return Err(reason);
    }
    let capture_started = Instant::now();
    let before = host.capture()?;
    let menus = host.menus();
    let named = before
        .nodes
        .iter()
        .filter(|n| n.is_target() && crate::planner::on_screen(n).is_some())
        .count();
    let screen = if named < crate::planner::SHOT_THRESHOLD {
        host.screen_lines()
    } else {
        Vec::new()
    };
    let vision = std::env::var("RUSTDIVE_PLANNER_VISION").ok();
    if crate::planner::wants_shot(goal, named, vision.as_deref(), || model.supports_images()) {
        return Ok(Outcome::Skipped(
            "the real run needs an image; text read-ahead would not share its prompt".into(),
        ));
    }
    let mut prompt = crate::planner::user_with_layout_and_memory(
        goal,
        &before.nodes,
        &menus,
        &[],
        &screen,
        &[],
        false,
        None,
    );
    crate::planner::append_initial_context(&mut prompt.text, host, &before.nodes, &[]);
    let capture_ms = capture_started.elapsed().as_secs_f64() * 1000.0;
    let user = crate::safety::redact_secrets(&prompt.text);
    if let Some(reason) = brake() {
        return Err(reason);
    }
    let model_started = Instant::now();
    let _ = model.ask(system, &user)?;
    let model_ms = model_started.elapsed().as_secs_f64() * 1000.0;
    Ok(Outcome::Warm(Report {
        model: model.label(),
        capture_ms,
        model_ms,
        total_ms: started.elapsed().as_secs_f64() * 1000.0,
        prompt_chars: user.chars().count(),
        elements: prompt.seen,
        menu_items: prompt.commits,
    }))
}

/// Warm a cold planner with one output token. No job, journal, cursor, or
/// action is created. Image-policy paths are skipped; the reply is discarded.
pub fn warm_up(pid: i32, goal: &str) -> Result<Outcome, String> {
    warm_up_with_force(pid, goal, false)
}

/// `force` is for explicit measurements; the composer uses [`warm_up`] and
/// skips the capture entirely when Ollama already has the model loaded.
pub fn warm_up_with_force(pid: i32, goal: &str, force: bool) -> Result<Outcome, String> {
    let _guard = match WARM_UP_LOCK.try_lock() {
        Ok(guard) => guard,
        Err(_) => {
            return Ok(Outcome::Skipped(
                "another read-ahead is already running".into(),
            ));
        }
    };
    let mode = mode();
    let (model, _, _) = crate::config::resolve_planner();
    let Some(model) = model else {
        return Ok(Outcome::Skipped("no planner model is configured".into()));
    };
    if !model.enabled {
        return Ok(Outcome::Skipped("the planner model is disabled".into()));
    }
    if !permitted(&model, mode) {
        return Ok(Outcome::Skipped(format!(
            "read_ahead={mode:?} does not permit this endpoint"
        )));
    }
    let brake = || {
        crate::serve::brake_is_set()
            .then(|| "stopped — read-ahead discarded the window".to_string())
    };
    if let Some(reason) = brake() {
        return Ok(Outcome::Skipped(reason));
    }

    let mut llm = crate::llm::Llm::connect_timeout(model.clone(), Duration::from_secs(8))
        .map_err(|e| format!("planner warm-up connection failed: {e}"))?
        .with_max_tokens(1);
    if !force && llm.model_loaded() == Some(true) {
        return Ok(Outcome::Skipped(
            "the planner model is already loaded; no capture or OCR was started".into(),
        ));
    }
    let display = rustdive_mac::display_info();
    let scale = rustdive_mac::checked_display_scale(display)?;
    let mut host = crate::task::MacHost::attach(pid, scale)?;
    let adapter = crate::adapter::for_model(&model.model);
    let system = crate::safety::redact_secrets(&format!(
        "{}{}{}",
        crate::planner::system(),
        adapter.prompt_suffix,
        crate::config::instruction_suffix()
    ));
    match capture_and_ask(&mut host, &mut llm, goal, &system, &brake) {
        Ok(outcome) => Ok(outcome),
        Err(e) if brake().is_some() => Ok(Outcome::Skipped(e)),
        Err(e) => Err(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::postcondition::Verdict;
    use crate::task::Press;
    use rustdive_core::{Expect, Node, NodeId, Platform, Rect, SceneSnapshot};

    fn model(url: &str, provider: &str) -> Model {
        Model {
            url: url.into(),
            model: "test".into(),
            provider: provider.into(),
            enabled: true,
            ..Model::default()
        }
    }

    #[test]
    fn mode_is_local_by_default_and_fail_closed() {
        assert_eq!(mode_from(None, None), Mode::Local);
        assert_eq!(mode_from(None, Some("off")), Mode::Off);
        assert_eq!(mode_from(Some("remote"), Some("off")), Mode::Remote);
        assert_eq!(mode_from(Some("off"), Some("remote")), Mode::Off);
        assert_eq!(mode_from(Some("invalid"), Some("remote")), Mode::Off);
    }

    #[test]
    fn only_loopback_is_default_and_remote_is_explicit() {
        let local = model("http://127.0.0.1:11434", "ollama");
        let tailscale = model("http://100.105.13.60:8080", "ollama");
        let lan = model("http://192.168.1.20:11434", "ollama");
        let public = model("http://8.8.8.8:11434", "ollama");
        let cloud = model("https://127.0.0.1:443/v1", "openai");
        let hostname = model("http://dgx.local:8080", "ollama");
        assert!(permitted(&local, Mode::Local));
        assert!(!permitted(&tailscale, Mode::Local));
        assert!(permitted(&tailscale, Mode::Remote));
        assert!(permitted(&lan, Mode::Remote));
        assert!(!permitted(&public, Mode::Remote));
        assert!(!permitted(&cloud, Mode::Remote));
        assert!(!permitted(&hostname, Mode::Remote));
        assert!(!permitted(&local, Mode::Off));
    }

    struct FakeHost {
        nodes: Vec<Node>,
        captures: usize,
        presses: usize,
        screen: Vec<String>,
        windows: Vec<String>,
    }

    impl Host for FakeHost {
        fn capture(&mut self) -> Result<SceneSnapshot, String> {
            self.captures += 1;
            Ok(SceneSnapshot::seal(
                Platform::MacOs,
                None,
                self.nodes.clone(),
            ))
        }

        fn front(&mut self) -> Option<i32> {
            Some(1)
        }

        fn press(&mut self, _id: NodeId) -> Result<Press, String> {
            self.presses += 1;
            Err("read-ahead must not press".into())
        }

        fn settle(
            &mut self,
            _before: &SceneSnapshot,
            _node: NodeId,
            _front_before: Option<i32>,
            _budget_ms: u64,
            _expect: Option<&Expect>,
        ) -> Result<Verdict, String> {
            Err("read-ahead must not settle".into())
        }

        fn screen_lines(&mut self) -> Vec<String> {
            self.screen.clone()
        }

        fn windows(&mut self) -> Vec<String> {
            self.windows.clone()
        }
    }

    #[derive(Default)]
    struct FakeModel {
        asked: Vec<String>,
    }

    impl crate::planner::Model for FakeModel {
        fn ask(&mut self, _system: &str, user: &str) -> Result<String, String> {
            self.asked.push(user.to_string());
            Ok("x".into())
        }

        fn label(&self) -> String {
            "fake".into()
        }
    }

    fn node() -> Node {
        Node {
            id: NodeId(7),
            role: "AXButton".into(),
            subrole: String::new(),
            label: "Save".into(),
            value: String::new(),
            identifier: String::new(),
            bounds: Rect::new(0.0, 0.0, 80.0, 30.0),
            actions: vec!["AXPress".into()],
            enabled: true,
            focused: false,
        }
    }

    #[test]
    fn warm_up_reads_and_asks_but_never_presses() {
        let mut host = FakeHost {
            nodes: vec![node()],
            captures: 0,
            presses: 0,
            screen: vec!["OCR fallback text".into()],
            windows: vec!["Document window".into()],
        };
        let mut model = FakeModel::default();
        let Outcome::Warm(report) =
            capture_and_ask(&mut host, &mut model, "click Save", "system", &|| None)
                .expect("warm-up")
        else {
            panic!("text read-ahead was skipped");
        };
        assert_eq!(host.captures, 1);
        assert_eq!(host.presses, 0);
        assert_eq!(model.asked.len(), 1);
        assert!(model.asked[0].contains("click Save"));
        assert!(model.asked[0].contains("Save"));
        assert!(model.asked[0].contains("OCR fallback text"));
        assert!(model.asked[0].contains("Document window"));
        assert_eq!(report.model, "fake");
        assert!(report.prompt_chars > 0);
    }

    #[test]
    fn brake_after_capture_discards_the_prompt() {
        let mut host = FakeHost {
            nodes: vec![node()],
            captures: 0,
            presses: 0,
            screen: Vec::new(),
            windows: Vec::new(),
        };
        let mut model = FakeModel::default();
        let checks = std::cell::Cell::new(0);
        let brake = || {
            checks.set(checks.get() + 1);
            (checks.get() > 1).then(|| "stopped".to_string())
        };
        let result = capture_and_ask(&mut host, &mut model, "click Save", "system", &brake);
        assert!(result.is_err());
        assert_eq!(host.captures, 1);
        assert_eq!(host.presses, 0);
        assert!(model.asked.is_empty(), "the captured prompt was sent");
    }
}
