//! Native Safari target binding and guarded AX/CGEvent effects.
//!
//! This module deliberately contains no JavaScript and no page-source read.
//! Safari supplies only window/tab metadata. The effect target is an exact AX
//! element from a strict walk, bound to the focused AX window and a CGWindow.

use rustdive_core::{Node, NodeId, Rect};
use rustdive_mac::ax::AppHandle;
use rustdive_mac::ax::native::{Binding, FocusProof, NativeElement, NativeSelector};
use rustdive_mac::input::{Reach, Refused};
use std::time::{Duration, Instant};

pub(crate) const NATIVE_SENT_UNVERIFIED: &str =
    "native Safari action was sent but is unverified — re-observe before any retry";
pub(crate) const NATIVE_TARGET_CHANGED: &str =
    "native Safari window/tab/element changed — no further event sent";

/// Trusted caller-supplied locator for one expected native click. This type is
/// deliberately not part of Proposal, WorkflowStep, jobs, or model prompts.
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AxSelector {
    pub id: u64,
    pub role: String,
    pub label: String,
    pub identifier: String,
    pub web_only: bool,
}

/// An exact tri-state AXValue expectation. The tagged representation makes an
/// absent value explicit; a missing `kind` or `value` is a parse error.
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
#[serde(
    tag = "kind",
    content = "value",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum AxValue {
    Absent,
    Value(String),
}

impl AxValue {
    pub fn matches(&self, actual: Option<&str>) -> bool {
        match (self, actual) {
            (AxValue::Absent, None) => true,
            (AxValue::Value(expected), Some(actual)) => expected == actual,
            _ => false,
        }
    }
}

/// One run-scoped, trusted action/observation pair. The action selector stops
/// a plausible observation delta from authorizing a different clicked control.
#[derive(Debug, Clone, PartialEq, Eq, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClickExpectation {
    pub action: AxSelector,
    pub observe: AxSelector,
    pub before: AxValue,
    pub after: AxValue,
}

impl AxSelector {
    fn native(&self) -> NativeSelector {
        NativeSelector {
            id: NodeId(self.id),
            role: self.role.clone(),
            label: self.label.clone(),
            identifier: self.identifier.clone(),
            web_only: self.web_only,
        }
    }

    fn valid(&self) -> bool {
        self.id > 0
            && !self.role.is_empty()
            && !self.role.chars().any(char::is_control)
            && !self.label.chars().any(char::is_control)
            && !self.identifier.chars().any(char::is_control)
    }
}

pub(crate) fn selector_matches(selector: &AxSelector, node: &Node, web_only: bool) -> bool {
    selector.id == node.id.0
        && selector.role == node.role
        && selector.label == node.label
        && selector.identifier == node.identifier
        && selector.web_only == web_only
}

/// Parse and validate the trusted CLI payload before any planner or AX work.
pub fn parse_click_expectation(raw: &str) -> Result<ClickExpectation, String> {
    if raw.len() > 16 * 1024 {
        return Err("--expect-click payload is larger than 16 KiB".into());
    }
    let expectation: ClickExpectation =
        serde_json::from_str(raw).map_err(|e| format!("invalid --expect-click JSON: {e}"))?;
    if !expectation.action.valid() || !expectation.observe.valid() {
        return Err(
            "--expect-click selectors need a positive id and valid role/label/identifier".into(),
        );
    }
    if expectation.before == expectation.after {
        return Err("--expect-click before and after must be different".into());
    }
    for value in [&expectation.before, &expectation.after] {
        if let AxValue::Value(text) = value
            && text.chars().count() > 4096
        {
            return Err("--expect-click values are limited to 4096 characters".into());
        }
    }
    Ok(expectation)
}

const US: char = '\u{1f}';

/// Metadata only: no HTML source, page text, cookies, or JavaScript result.
#[derive(Debug, Clone, PartialEq)]
pub struct SafariMetadata {
    pub window: i32,
    pub tab: usize,
    pub url: String,
    pub tab_pid: i32,
    pub tab_title: String,
    pub tab_count: usize,
    pub window_title: String,
    pub bounds: Rect,
    pub visible: bool,
}

/// One observable page generation. `metadata` is absent for compatibility
/// hosts that cannot prove window/tab identity; navigation never commits those.
#[derive(Debug, Clone, PartialEq)]
pub struct PageStateSnapshot {
    pub url: String,
    pub ready: bool,
    pub metadata: Option<SafariMetadata>,
}

impl PageStateSnapshot {
    pub fn bound(metadata: SafariMetadata, ready: bool) -> Self {
        let url = metadata.url.clone();
        Self {
            url,
            ready,
            metadata: Some(metadata),
        }
    }

    pub fn unbound(url: String, ready: bool) -> Self {
        Self {
            url,
            ready,
            metadata: None,
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) struct SafariTarget {
    pub element: NativeElement,
    pub metadata: SafariMetadata,
    /// Whether this target must remain inside complete AX web content.
    pub web_only: bool,
}

#[derive(Debug, Clone)]
pub(crate) struct PendingTyping {
    pub target: SafariTarget,
    pub before_value: Option<String>,
}

#[derive(Debug, Clone)]
pub(crate) enum NativeClickOutcome {
    Same(Box<SafariTarget>),
    Navigated(SafariMetadata),
}

/// A prepared trusted expectation. The selectors travel with both targets so
/// every later refresh is checked before its AXValue read as well.
#[derive(Debug, Clone)]
pub(crate) struct ExpectedClick {
    pub action: SafariTarget,
    pub observe: SafariTarget,
    pub action_selector: NativeSelector,
    pub observe_selector: NativeSelector,
    pub before: AxValue,
    pub after: AxValue,
}

const SAFARI_NATIVE_METADATA_SCRIPT: &str = r#"on run
  tell application "Safari"
    if (count of windows) = 0 then return "NO_WINDOW"
    set targetWindow to front window
    if targetWindow is missing value then return "NO_WINDOW"
    if (count of tabs of targetWindow) = 0 then return "NO_TAB"
    set targetTab to current tab of targetWindow
    if targetTab is missing value then return "NO_TAB"
    set tabPid to -1
    try
      set tabPid to pid of targetTab as integer
    end try
    set b to bounds of targetWindow
    return (id of targetWindow as text) & (character id 31) & ¬
      (index of targetTab as text) & (character id 31) & ¬
      (URL of targetTab as text) & (character id 31) & ¬
      (tabPid as text) & (character id 31) & ¬
      (name of targetTab as text) & (character id 31) & ¬
      (count of tabs of targetWindow as text) & (character id 31) & ¬
      (name of targetWindow as text) & (character id 31) & ¬
      (item 1 of b as text) & (character id 31) & ¬
      (item 2 of b as text) & (character id 31) & ¬
      (item 3 of b as text) & (character id 31) & ¬
      (item 4 of b as text) & (character id 31) & ¬
      (visible of targetTab as text)
  end tell
end run"#;

/// Return Safari PIDs only when the identity query itself is trustworthy.
/// Exit status 1 is pgrep's normal "no match" answer; every other failure is
/// uncertainty and must never be converted into an empty, trusted PID list.
pub(crate) fn safari_pids_checked() -> Result<Vec<i32>, String> {
    let out = std::process::Command::new("/usr/bin/pgrep")
        .args(["-x", "Safari"])
        .output()
        .map_err(|e| format!("pgrep failed: {e}"))?;
    if out.status.code() == Some(1) {
        return Ok(Vec::new());
    }
    if !out.status.success() {
        return Err(format!("pgrep failed with status {}", out.status));
    }
    let stdout = std::str::from_utf8(&out.stdout)
        .map_err(|_| "pgrep returned non-UTF-8 output".to_string())?;
    parse_safari_pids(stdout)
}

fn parse_safari_pids(stdout: &str) -> Result<Vec<i32>, String> {
    if stdout.trim().is_empty() {
        return Err("pgrep succeeded without a PID record".into());
    }
    stdout
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| {
            let pid = line
                .trim()
                .parse::<i32>()
                .map_err(|_| "pgrep returned an invalid PID".to_string())?;
            if pid <= 0 {
                return Err("pgrep returned a non-positive PID".into());
            }
            Ok(pid)
        })
        .collect()
}

fn frontmost_detail() -> String {
    match rustdive_mac::ax::frontmost_app_info() {
        Some((pid, name)) => {
            let name: String = name
                .chars()
                .map(|c| if c.is_control() { '?' } else { c })
                .take(80)
                .collect();
            if name.trim().is_empty() {
                format!("unnamed application (pid {pid})")
            } else {
                format!("{name} (pid {pid})")
            }
        }
        None => "no frontmost app observed; query inconclusive".into(),
    }
}

fn report_frontmost_mismatch(pid: i32) {
    eprintln!(
        "native Safari guard: target app {pid} is not frontmost; observed {}",
        frontmost_detail()
    );
}

fn ensure_frontmost_safari(pid: i32) -> Result<(), String> {
    if rustdive_mac::ax::frontmost_pid() != Some(pid) {
        return Err(format!(
            "target app {pid} is not frontmost; observed {} — no native Safari event sent",
            frontmost_detail()
        ));
    }
    if !safari_pids_checked()?.contains(&pid) {
        return Err(format!(
            "native Safari target {pid} is not Safari; observed {} — no event sent",
            frontmost_detail()
        ));
    }
    Ok(())
}

fn number<T: std::str::FromStr>(field: &str, what: &str) -> Result<T, String> {
    field
        .parse::<T>()
        .map_err(|_| format!("Safari returned an invalid {what}"))
}

/// Parse the fixed metadata record. Control characters in text fields are
/// rejected rather than allowed to forge additional fields.
fn parse_metadata(raw: &str) -> Result<SafariMetadata, String> {
    let raw = raw.trim_end_matches(['\r', '\n']);
    if raw == "NO_WINDOW" {
        return Err("Safari has no front window".into());
    }
    if raw == "NO_TAB" {
        return Err("Safari front window has no current tab".into());
    }
    let fields: Vec<&str> = raw.split(US).collect();
    if fields.len() != 12 {
        return Err("Safari returned an invalid native target record".into());
    }
    for (index, name) in [(2, "URL"), (4, "tab title"), (6, "window title")] {
        if fields[index].chars().any(char::is_control) {
            return Err(format!("Safari returned a control character in {name}"));
        }
    }
    let window = number::<i32>(fields[0], "window id")?;
    let tab = number::<usize>(fields[1], "tab index")?;
    let tab_pid = number::<i32>(fields[3], "tab process id")?;
    let tab_count = number::<usize>(fields[5], "tab count")?;
    let left = number::<f64>(fields[7], "window bounds")?;
    let top = number::<f64>(fields[8], "window bounds")?;
    let right = number::<f64>(fields[9], "window bounds")?;
    let bottom = number::<f64>(fields[10], "window bounds")?;
    let visible = match fields[11].trim() {
        "true" => true,
        "false" => false,
        _ => return Err("Safari returned an invalid tab visibility".into()),
    };
    if window <= 0 || tab == 0 || tab_pid <= 0 || tab_count == 0 || fields[2].is_empty() {
        return Err("Safari native target identity is incomplete".into());
    }
    let bounds = Rect::new(left, top, right - left, bottom - top);
    if !bounds.x.is_finite()
        || !bounds.y.is_finite()
        || !bounds.w.is_finite()
        || !bounds.h.is_finite()
        || bounds.w <= 0.0
        || bounds.h <= 0.0
    {
        return Err("Safari returned invalid window geometry".into());
    }
    Ok(SafariMetadata {
        window,
        tab,
        url: fields[2].to_string(),
        tab_pid,
        tab_title: fields[4].to_string(),
        tab_count,
        window_title: fields[6].to_string(),
        bounds,
        visible,
    })
}

pub(crate) fn current_metadata(pid: i32) -> Result<SafariMetadata, String> {
    ensure_frontmost_safari(pid)?;
    let out = std::process::Command::new("/usr/bin/osascript")
        .arg("-e")
        .arg(SAFARI_NATIVE_METADATA_SCRIPT)
        .output()
        .map_err(|e| format!("osascript failed: {e}"))?;
    if !out.status.success() {
        let error = String::from_utf8_lossy(&out.stderr);
        return Err(format!(
            "Safari native metadata request failed: {}",
            error.trim().chars().take(300).collect::<String>()
        ));
    }
    parse_metadata(&String::from_utf8_lossy(&out.stdout))
}

fn near(a: Rect, b: Rect) -> bool {
    let tolerance = 2.0;
    (a.x - b.x).abs() <= tolerance
        && (a.y - b.y).abs() <= tolerance
        && (a.w - b.w).abs() <= tolerance
        && (a.h - b.h).abs() <= tolerance
}

impl SafariMetadata {
    /// Bind Safari's window metadata to the AX root and the independently
    /// hit-tested CGWindow. AppleScript window IDs and CGWindow IDs are never
    /// assumed to be the same ID space.
    fn binds(&self, binding: &Binding, pid: i32) -> Result<(), String> {
        if binding.pid != pid || binding.cg_window.pid != pid {
            return Err("native target PID mismatch".into());
        }
        if !self.visible {
            return Err("Safari target tab is not visible".into());
        }
        if self.window_title != binding.ax_title {
            return Err("Safari window title does not match the focused AX window".into());
        }
        if !binding.cg_window.title.is_empty()
            && !self.window_title.is_empty()
            && binding.cg_window.title != self.window_title
        {
            return Err("Safari window title does not match the CGWindow title".into());
        }
        if !near(self.bounds, binding.ax_frame) {
            return Err("Safari window bounds do not match the focused AX window".into());
        }
        Ok(())
    }
}

/// Capture metadata, strict AX element, and metadata again as one generation.
/// Any change or unreadable value refuses the capture.
pub(crate) fn capture_target(
    handle: &AppHandle,
    pid: i32,
    node: &Node,
    web_only: bool,
) -> Result<SafariTarget, String> {
    capture_target_inner(handle, pid, node, web_only, None)
}

/// Capture only an exact trusted selector, checked before AXValue is read.
fn capture_target_matching(
    handle: &AppHandle,
    pid: i32,
    node: &Node,
    web_only: bool,
    selector: &NativeSelector,
) -> Result<SafariTarget, String> {
    capture_target_inner(handle, pid, node, web_only, Some(selector))
}

fn capture_target_inner(
    handle: &AppHandle,
    pid: i32,
    node: &Node,
    web_only: bool,
    selector: Option<&NativeSelector>,
) -> Result<SafariTarget, String> {
    let before = current_metadata(pid)?;
    let element = match selector {
        Some(selector) => handle.capture_native_element_matching(node.id, web_only, selector),
        None => handle.capture_native_element(node.id, web_only),
    }
    .map_err(|e| format!("strict native AX capture refused: {e}"))?;
    let after = current_metadata(pid)?;
    if before != after {
        return Err(NATIVE_TARGET_CHANGED.into());
    }
    after.binds(&element.binding, pid)?;
    Ok(SafariTarget {
        element,
        metadata: after,
        web_only,
    })
}

/// Re-resolve the same node and require every stable identity field to match.
pub(crate) fn refresh_target(
    handle: &AppHandle,
    pid: i32,
    previous: &SafariTarget,
    web_only: bool,
) -> Result<SafariTarget, String> {
    refresh_target_inner(handle, pid, previous, web_only, None)
}

fn refresh_target_matching(
    handle: &AppHandle,
    pid: i32,
    previous: &SafariTarget,
    web_only: bool,
    selector: &NativeSelector,
) -> Result<SafariTarget, String> {
    refresh_target_inner(handle, pid, previous, web_only, Some(selector))
}

fn refresh_target_inner(
    handle: &AppHandle,
    pid: i32,
    previous: &SafariTarget,
    web_only: bool,
    selector: Option<&NativeSelector>,
) -> Result<SafariTarget, String> {
    if previous.web_only != web_only {
        return Err(NATIVE_TARGET_CHANGED.into());
    }
    let fresh = match selector {
        Some(selector) => {
            capture_target_matching(handle, pid, &previous.element.node, web_only, selector)
        }
        None => capture_target(handle, pid, &previous.element.node, web_only),
    }?;
    if fresh.metadata != previous.metadata || !previous.element.same_identity(&fresh.element) {
        return Err(NATIVE_TARGET_CHANGED.into());
    }
    Ok(fresh)
}

fn target_refusal(error: &str) -> Refused {
    if error.contains("not frontmost") {
        Refused::NotFrontmost
    } else if error.contains("no front window") || error.contains("NO_WINDOW") {
        Refused::NoWindow
    } else {
        Refused::WindowChanged
    }
}

fn reach_for(pid: i32, expected: &rustdive_mac::screen::WindowRef) -> Result<Reach, Refused> {
    let braked = crate::serve::brake_is_set();
    let frontmost = rustdive_mac::ax::frontmost_pid();
    if braked {
        return Err(Refused::Braked);
    }
    if frontmost != Some(pid) {
        report_frontmost_mismatch(pid);
        return Err(Refused::NotFrontmost);
    }
    let infos = rustdive_mac::screen::window_infos().map_err(|_| Refused::NoWindow)?;
    let found = infos
        .iter()
        .find(|info| info.window.pid == pid && info.window.id == expected.id && info.layer == 0)
        .ok_or(Refused::NoWindow)?;
    if !found.window.same_place(expected) {
        return Err(Refused::WindowChanged);
    }
    let w = &found.window;
    Ok(Reach {
        pid,
        frontmost,
        braked,
        window: Some(Rect::new(w.origin.x, w.origin.y, w.size.0, w.size.1)),
        window_id: Some(w.id),
    })
}

/// Fresh guard for a click. It checks the complete target generation, the
/// current CGWindow geometry, and the actual AX hit target at the click point.
fn click_guard(
    handle: &AppHandle,
    pid: i32,
    previous: &SafariTarget,
    x: f64,
    y: f64,
) -> Result<SafariTarget, Refused> {
    click_guard_inner(handle, pid, previous, x, y, None)
}

/// The expected-click variant additionally re-checks the trusted selector
/// against the fresh strict tree before the target's AXValue is read.
fn click_guard_matching(
    handle: &AppHandle,
    pid: i32,
    previous: &SafariTarget,
    x: f64,
    y: f64,
    selector: &NativeSelector,
) -> Result<SafariTarget, Refused> {
    click_guard_inner(handle, pid, previous, x, y, Some(selector))
}

fn click_guard_inner(
    handle: &AppHandle,
    pid: i32,
    previous: &SafariTarget,
    x: f64,
    y: f64,
    selector: Option<&NativeSelector>,
) -> Result<SafariTarget, Refused> {
    let fresh = match selector {
        Some(selector) => {
            refresh_target_matching(handle, pid, previous, previous.web_only, selector)
        }
        None => refresh_target(handle, pid, previous, previous.web_only),
    }
    .map_err(|error| target_refusal(&error))?;
    let reach = reach_for(pid, &fresh.element.binding.cg_window)?;
    rustdive_mac::input::may_click(reach, &fresh.element.binding.cg_window, x, y)?;
    let hit = handle
        .hit_within(&fresh.element, x, y)
        .map_err(|_| Refused::WindowChanged)?;
    if !hit {
        return Err(Refused::WindowChanged);
    }
    Ok(fresh)
}

/// Fresh guard for keyboard input. Unknown and Different are distinct and both
/// stop; neither is converted into permission to type.
fn focus_guard(
    handle: &AppHandle,
    pid: i32,
    previous: &SafariTarget,
) -> Result<SafariTarget, Refused> {
    if crate::serve::brake_is_set() {
        return Err(Refused::Braked);
    }
    if rustdive_mac::ax::frontmost_pid() != Some(pid) {
        report_frontmost_mismatch(pid);
        return Err(Refused::NotFrontmost);
    }
    let fresh = refresh_target(handle, pid, previous, previous.web_only)
        .map_err(|error| target_refusal(&error))?;
    match handle.focus_proof(&fresh.element.element) {
        FocusProof::Confirmed => Ok(fresh),
        FocusProof::Different => Err(Refused::FocusChanged),
        FocusProof::Unknown => Err(Refused::FocusUnknown),
    }
}

fn point(node: &Node, scale: f64) -> Result<(f64, f64), Refused> {
    if !scale.is_finite() || scale <= 0.0 {
        return Err(Refused::NotFinite);
    }
    let center = node.bounds.center();
    let x = center.x / scale;
    let y = center.y / scale;
    if !x.is_finite() || !y.is_finite() || node.bounds.area() <= 0.0 {
        return Err(Refused::NotFinite);
    }
    Ok((x, y))
}

pub(crate) fn sent(error: Refused) -> String {
    match error {
        Refused::SentUnverified => NATIVE_SENT_UNVERIFIED.to_string(),
        Refused::BrakedSentUnverified => {
            format!("{NATIVE_SENT_UNVERIFIED}: {}", error.message())
        }
        _ => format!(
            "native Safari input refused [{}]: {} — no retry",
            error.tag(),
            error.message()
        ),
    }
}

/// Focus a field with one real, guarded mouse click. If it was already
/// focused, no event is needed. A click whose focus cannot be proved is
/// sent-unverified and is never followed by another focus attempt.
pub(crate) fn focus_target(
    handle: &AppHandle,
    pid: i32,
    previous: &SafariTarget,
    scale: f64,
) -> Result<SafariTarget, String> {
    let initial = refresh_target(handle, pid, previous, previous.web_only)?;
    match handle.focus_proof(&initial.element.element) {
        FocusProof::Confirmed => return Ok(initial),
        FocusProof::Unknown => {
            return Err("native Safari focus proof is unknown — no event sent".into());
        }
        FocusProof::Different => {}
    }
    let (x, y) = point(&initial.element.node, scale).map_err(sent)?;
    let mut baseline = initial.clone();
    rustdive_mac::input::click_at_checked_phased(x, y, |phase| {
        let fresh = click_guard(handle, pid, &baseline, x, y)?;
        if phase == rustdive_mac::input::ClickGuardPhase::BeforeDown {
            match handle.focus_proof(&fresh.element.element) {
                FocusProof::Different => baseline = fresh,
                FocusProof::Confirmed => return Err(Refused::FocusChanged),
                FocusProof::Unknown => return Err(Refused::FocusUnknown),
            }
        }
        Ok(())
    })
    .map_err(sent)?;
    let after = refresh_target(handle, pid, &baseline, baseline.web_only)
        .map_err(|_| NATIVE_SENT_UNVERIFIED.to_string())?;
    match handle.focus_proof(&after.element.element) {
        FocusProof::Confirmed => Ok(after),
        FocusProof::Different | FocusProof::Unknown => Err(NATIVE_SENT_UNVERIFIED.into()),
    }
}

/// Click a non-field control and require a proven AX/URL delta. Same-target
/// clicks need a changed tri-state target value; navigation needs the same window,
/// tab and web process, a new URL, and a fresh ready AX web tree.
pub(crate) fn click_target(
    handle: &AppHandle,
    pid: i32,
    previous: &SafariTarget,
    scale: f64,
) -> Result<NativeClickOutcome, String> {
    let initial = refresh_target(handle, pid, previous, previous.web_only)?;
    let (x, y) = point(&initial.element.node, scale).map_err(sent)?;
    let mut baseline = initial.clone();
    rustdive_mac::input::click_at_checked_phased(x, y, |phase| {
        let fresh = click_guard(handle, pid, &baseline, x, y)?;
        if phase == rustdive_mac::input::ClickGuardPhase::BeforeDown {
            baseline = fresh;
        }
        Ok(())
    })
    .map_err(sent)?;
    verified_after(handle, pid, &baseline)
}

const EXPECTED_OBSERVATION_TIMEOUT: Duration = Duration::from_millis(1800);
const EXPECTED_OBSERVATION_INTERVAL: Duration = Duration::from_millis(40);

/// Both selectors must resolve in one Safari window/tab generation. AX and CG
/// window identity are compared directly; AppleScript and CGWindow IDs are
/// never assumed to share an ID space.
fn same_expected_generation(action: &SafariTarget, observe: &SafariTarget) -> Result<(), String> {
    if action.metadata != observe.metadata {
        return Err(NATIVE_TARGET_CHANGED.into());
    }
    let action_binding = &action.element.binding;
    let observe_binding = &observe.element.binding;
    if action_binding.pid != observe_binding.pid
        || !action_binding
            .cg_window
            .same_place(&observe_binding.cg_window)
        || !action_binding
            .ax_window
            .same_object(&observe_binding.ax_window)
    {
        return Err(NATIVE_TARGET_CHANGED.into());
    }
    if let (Some(action_root), Some(observe_root)) =
        (&action_binding.web_root, &observe_binding.web_root)
        && !action_root.same_object(observe_root)
    {
        return Err(NATIVE_TARGET_CHANGED.into());
    }
    Ok(())
}

fn validate_expected_baseline(
    expectation: &ClickExpectation,
    actual: Option<&str>,
) -> Result<(), String> {
    if expectation.before.matches(actual) {
        Ok(())
    } else {
        Err("native Safari expectation baseline does not match — no click sent".into())
    }
}

/// Capture the exact action and observation before any pointer event. The
/// caller resolves both nodes from the same current strict tree; every capture
/// then checks its selector again against a fresh tree before reading AXValue.
fn prepare_expected_click(
    handle: &AppHandle,
    pid: i32,
    action_node: &Node,
    action_web_only: bool,
    observe_node: &Node,
    observe_web_only: bool,
    expectation: &ClickExpectation,
) -> Result<ExpectedClick, String> {
    if !selector_matches(&expectation.action, action_node, action_web_only)
        || !selector_matches(&expectation.observe, observe_node, observe_web_only)
    {
        return Err("native Safari expectation selector mismatch — no click sent".into());
    }
    let action = capture_target_matching(
        handle,
        pid,
        action_node,
        action_web_only,
        &expectation.action.native(),
    )?;
    let observe = capture_target_matching(
        handle,
        pid,
        observe_node,
        observe_web_only,
        &expectation.observe.native(),
    )?;
    same_expected_generation(&action, &observe)?;
    validate_expected_baseline(expectation, observe.element.value.as_deref())?;
    Ok(ExpectedClick {
        action,
        observe,
        action_selector: expectation.action.native(),
        observe_selector: expectation.observe.native(),
        before: expectation.before.clone(),
        after: expectation.after.clone(),
    })
}

/// Refresh both sides before Down. A changed baseline is not repaired by
/// clicking anyway: before the pointer moves it is a plain refusal, and the
/// input state machine conservatively marks later phases sent-unverified.
fn refresh_expected_pair(
    handle: &AppHandle,
    pid: i32,
    baseline: &ExpectedClick,
    x: f64,
    y: f64,
) -> Result<(SafariTarget, SafariTarget), Refused> {
    let action = click_guard_matching(
        handle,
        pid,
        &baseline.action,
        x,
        y,
        &baseline.action_selector,
    )?;
    let observe = refresh_target_matching(
        handle,
        pid,
        &baseline.observe,
        baseline.observe.web_only,
        &baseline.observe_selector,
    )
    .map_err(|error| target_refusal(&error))?;
    same_expected_generation(&action, &observe).map_err(|error| target_refusal(&error))?;
    if !baseline.before.matches(observe.element.value.as_deref()) {
        return Err(Refused::NotPosted);
    }
    Ok((action, observe))
}

/// Poll one declared value after an effect. The read closure is responsible
/// for revalidating identity and metadata; this state machine accepts only the
/// exact after value, keeps polling only while the exact before value remains,
/// and turns every other post-effect outcome into SentUnverified.
#[allow(clippy::too_many_arguments)] // the polling state machine's inputs are its contract
fn poll_expected_value<T, R, V, I, S>(
    before: &AxValue,
    after: &AxValue,
    timeout: Duration,
    interval: Duration,
    mut read: R,
    value: V,
    mut interrupted: I,
    mut sleep: S,
) -> Result<T, String>
where
    R: FnMut() -> Result<T, String>,
    V: Fn(&T) -> Option<String>,
    I: FnMut() -> bool,
    S: FnMut(Duration),
{
    let deadline = Instant::now() + timeout;
    loop {
        if interrupted() {
            return Err(format!(
                "{NATIVE_SENT_UNVERIFIED}: observation was interrupted"
            ));
        }
        let current = read().map_err(|_| {
            format!("{NATIVE_SENT_UNVERIFIED}: declared observation could not be revalidated")
        })?;
        let actual = value(&current);
        if after.matches(actual.as_deref()) {
            return Ok(current);
        }
        if !before.matches(actual.as_deref()) {
            return Err(format!(
                "{NATIVE_SENT_UNVERIFIED}: declared observation changed to an unexpected value"
            ));
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(format!(
                "{NATIVE_SENT_UNVERIFIED}: declared observation did not reach the expected value before the deadline"
            ));
        }
        sleep(interval.min(remaining));
    }
}

fn poll_expected_observation(
    handle: &AppHandle,
    pid: i32,
    baseline: &ExpectedClick,
    interrupted: &mut dyn FnMut() -> bool,
) -> Result<SafariTarget, String> {
    poll_expected_value(
        &baseline.before,
        &baseline.after,
        EXPECTED_OBSERVATION_TIMEOUT,
        EXPECTED_OBSERVATION_INTERVAL,
        || {
            refresh_target_matching(
                handle,
                pid,
                &baseline.observe,
                baseline.observe.web_only,
                &baseline.observe_selector,
            )
        },
        |target| target.element.value.clone(),
        interrupted,
        std::thread::sleep,
    )
}

/// Perform exactly one guarded CGEvent click for a trusted action/observation
/// pair. Only the declared observation is polled afterwards; there is no AX
/// press, pixel fallback, generic tree comparison, or second input event.
#[allow(clippy::too_many_arguments)] // both nodes and both scopes are the pair's identity
pub(crate) fn click_target_expected(
    handle: &AppHandle,
    pid: i32,
    action_node: &Node,
    action_web_only: bool,
    observe_node: &Node,
    observe_web_only: bool,
    expectation: &ClickExpectation,
    scale: f64,
    interrupted: &mut dyn FnMut() -> bool,
) -> Result<SafariTarget, String> {
    let initial = prepare_expected_click(
        handle,
        pid,
        action_node,
        action_web_only,
        observe_node,
        observe_web_only,
        expectation,
    )?;
    let (x, y) = point(&initial.action.element.node, scale).map_err(sent)?;
    let mut baseline = initial;
    rustdive_mac::input::click_at_checked_phased(x, y, |phase| {
        use rustdive_mac::input::ClickGuardPhase;
        if phase == ClickGuardPhase::AfterDown {
            // The button pair is complete. Do not read the expected observation
            // here: its anticipated change is not a guard failure. Brake and
            // focus changes still remain visible as sent-unverified.
            if crate::serve::brake_is_set() {
                return Err(Refused::Braked);
            }
            if rustdive_mac::ax::frontmost_pid() != Some(pid) {
                report_frontmost_mismatch(pid);
                return Err(Refused::NotFrontmost);
            }
            return Ok(());
        }
        let (action, observe) = refresh_expected_pair(handle, pid, &baseline, x, y)?;
        if phase == ClickGuardPhase::BeforeDown {
            baseline.action = action;
            baseline.observe = observe;
        }
        Ok(())
    })
    .map_err(sent)?;
    poll_expected_observation(handle, pid, &baseline, interrupted)
}

/// Common post-effect proof for clicks and keys. No delta is not success.
fn verified_after(
    handle: &AppHandle,
    pid: i32,
    initial: &SafariTarget,
) -> Result<NativeClickOutcome, String> {
    let after_metadata = current_metadata(pid).map_err(|_| NATIVE_SENT_UNVERIFIED.to_string())?;
    if after_metadata.window == initial.metadata.window
        && after_metadata.tab == initial.metadata.tab
        && after_metadata.tab_pid == initial.metadata.tab_pid
        && initial.metadata.tab_count == 1
        && after_metadata.tab_count == 1
        && after_metadata.url != initial.metadata.url
    {
        // Safari exposes no persistent tab ID. Only a single-tab window makes
        // index+URL+web-process identity unambiguous across navigation; a
        // multi-tab navigation remains sent-unverified instead of guessed.
        let capture = handle
            .capture_native()
            .map_err(|_| NATIVE_SENT_UNVERIFIED.to_string())?;
        if !capture.tree.web_content_ready() {
            return Err(NATIVE_SENT_UNVERIFIED.into());
        }
        after_metadata
            .binds(&capture.binding, pid)
            .map_err(|_| NATIVE_SENT_UNVERIFIED.to_string())?;
        return Ok(NativeClickOutcome::Navigated(after_metadata));
    }

    let after = refresh_target(handle, pid, initial, initial.web_only)
        .map_err(|_| NATIVE_SENT_UNVERIFIED.to_string())?;
    // Proof may come from the target itself or from the page around it: an
    // "Add to cart" button does not change its own AX state, but the cart
    // list elsewhere on the page does. Both captures are strict walks of the
    // same focused window, so an intent-hash difference is a real page change
    // and not noise; when neither moved, nothing is proven and the outcome
    // stays sent-unverified.
    let target_changed = after.element.state_fingerprint != initial.element.state_fingerprint;
    let page_changed = after.element.tree_intent != initial.element.tree_intent;
    if !target_changed && !page_changed {
        return Err(format!(
            "{NATIVE_SENT_UNVERIFIED}: neither the target AX state nor the page tree changed; no proof the action took effect"
        ));
    }
    Ok(NativeClickOutcome::Same(Box::new(after)))
}

/// Press a key or chord only into the pending exact field, then require the
/// same post-effect proof as a click. Unknown focus never reaches CGEventPost.
pub(crate) fn key_target(
    handle: &AppHandle,
    pid: i32,
    pending: &PendingTyping,
    key: &str,
) -> Result<NativeClickOutcome, String> {
    let initial = focus_guard(handle, pid, &pending.target).map_err(sent)?;
    let mut baseline = initial;
    let mut guard = |phase: rustdive_mac::input::KeyGuardPhase| {
        let fresh = focus_guard(handle, pid, &baseline)?;
        if phase == rustdive_mac::input::KeyGuardPhase::BeforeDown {
            baseline = fresh;
        }
        Ok(())
    };
    let chord = key.contains('+');
    if chord {
        if rustdive_mac::input::chord(key).is_none() {
            return Err(format!("unknown key: {key}"));
        }
        rustdive_mac::input::press_chord_checked_phased(key, &mut guard).map_err(sent)?;
    } else {
        let key_value = rustdive_mac::input::Key::from_name(key)
            .ok_or_else(|| format!("unknown key: {key}"))?;
        rustdive_mac::input::press_key_checked_phased(key_value, &mut guard).map_err(sent)?;
    }
    verified_after(handle, pid, &baseline)
}

/// Type only into the pending exact field. The before value is captured at the
/// first Unicode `BeforeDown`, not at an earlier observation guard. Every
/// later chunk gets a fresh target and focus guard. Any partial post is
/// represented by `SentUnverified`, and the captured baseline is retained for
/// the subsequent verification decision.
pub(crate) fn type_text(
    handle: &AppHandle,
    pid: i32,
    pending: &mut PendingTyping,
    text: &str,
) -> Result<(), Refused> {
    if text.is_empty() || text.chars().count() > 4096 {
        return Err(Refused::NotPosted);
    }
    let initial = focus_guard(handle, pid, &pending.target)?;
    let mut current = initial;
    let mut before_value = None;
    let mut guard = |phase: rustdive_mac::input::KeyGuardPhase| {
        let fresh = focus_guard(handle, pid, &current)?;
        if phase == rustdive_mac::input::KeyGuardPhase::BeforeDown && before_value.is_none() {
            let Some(before) = fresh.element.value.clone() else {
                return Err(Refused::NotPosted);
            };
            before_value = Some(before);
        }
        if matches!(
            phase,
            rustdive_mac::input::KeyGuardPhase::BeforeChunk
                | rustdive_mac::input::KeyGuardPhase::BeforeDown
        ) {
            current = fresh;
        }
        Ok(())
    };
    let result = rustdive_mac::input::type_text_checked_phased(text, &mut guard);
    pending.before_value = before_value;
    pending.target = current;
    result
}

/// Verify the same target and the same focused element after typing. `None`
/// means unreadable/unknown, `Some(false)` is a real negative verification.
pub(crate) fn verify_typing(
    handle: &AppHandle,
    pid: i32,
    pending: &PendingTyping,
    text: &str,
) -> Result<Option<bool>, String> {
    let after = focus_guard(handle, pid, &pending.target)
        .map_err(|e| format!("{NATIVE_SENT_UNVERIFIED}: {}", e.message()))?;
    let outcome = crate::text::verification_outcome(
        pending.before_value.as_deref(),
        after.element.value.as_deref(),
        text,
    );
    Ok(outcome)
}

/// Capture one page generation for observation and effects. Readiness is
/// reported separately so an observe call can show a loading page without
/// turning it into a successful ready state.
pub(crate) fn capture_page(
    handle: &AppHandle,
    pid: i32,
) -> Result<(rustdive_mac::ax::AxTree, SafariMetadata), String> {
    let before = current_metadata(pid)?;
    let capture = handle
        .capture_native()
        .map_err(|e| format!("native AX page capture unavailable: {e}"))?;
    let after = current_metadata(pid)?;
    if before != after {
        return Err(NATIVE_TARGET_CHANGED.into());
    }
    after.binds(&capture.binding, pid)?;
    Ok((capture.tree, after))
}

/// Label of the pending field only while the exact application focus proof
/// still holds. This is observational; it never authorizes typing by itself.
pub(crate) fn focused_field_label(
    handle: &AppHandle,
    pid: i32,
    pending: &PendingTyping,
) -> Option<String> {
    let fresh = refresh_target(handle, pid, &pending.target, pending.target.web_only).ok()?;
    if handle.focus_proof(&fresh.element.element) != FocusProof::Confirmed {
        return None;
    }
    let label = fresh.element.node.label.trim();
    (!label.is_empty()).then(|| label.to_string())
}

/// Native page readiness and target metadata from one strict generation.
/// Non-tri-state AX tree hashes are deliberately not effect evidence and no
/// `document.readyState` JavaScript is used.
pub(crate) fn page_state_snapshot(
    handle: &AppHandle,
    pid: i32,
) -> Result<PageStateSnapshot, String> {
    let (tree, metadata) = capture_page(handle, pid)?;
    Ok(PageStateSnapshot::bound(metadata, tree.web_content_ready()))
}

/// Native page readiness: Safari URL metadata plus a complete, visible AX web
/// tree in the same generation. No `document.readyState` JavaScript is used.
pub(crate) fn page_state(handle: &AppHandle, pid: i32) -> Result<(String, bool), String> {
    let snapshot = page_state_snapshot(handle, pid)?;
    Ok((snapshot.url, snapshot.ready))
}

fn format_page_text(url: &str, text: String) -> Result<String, String> {
    if text.trim().is_empty() {
        return Err("the current Safari tab has no readable AX text".into());
    }
    let mut out = if url.trim().is_empty() {
        text
    } else {
        format!("URL: {}\n{}", url.trim(), text)
    };
    if out.chars().count() > 8000 {
        out = out.chars().take(8000).collect();
        out.push_str("\n… (truncated)");
    }
    Ok(out)
}

/// Read visible AX web text, never HTML source or DOM JavaScript. Secure
/// values stay redacted through `Node::public_value` and output is bounded.
pub(crate) fn page_text(handle: &AppHandle, pid: i32) -> Result<String, String> {
    let (tree, after) = capture_page(handle, pid)?;
    if !tree.web_content_ready() {
        return Err("native AX web content is not complete and ready".into());
    }
    let mut lines = Vec::new();
    for node in tree.web_nodes() {
        if node.bounds.area() <= 0.0 {
            continue;
        }
        let label = node.label.trim();
        let value = node.public_value();
        let value = value.trim();
        if !label.is_empty() {
            lines.push(label.to_string());
        }
        if !value.is_empty() && value != label {
            lines.push(value.to_string());
        }
    }
    format_page_text(&after.url, lines.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn metadata() -> SafariMetadata {
        SafariMetadata {
            window: 11,
            tab: 1,
            url: "https://example.com/".into(),
            tab_pid: 99,
            tab_title: "Example".into(),
            tab_count: 1,
            window_title: "Example".into(),
            bounds: Rect::new(10.0, 20.0, 800.0, 600.0),
            visible: true,
        }
    }

    #[test]
    fn page_text_formatting_is_bounded_and_preserves_source_whitespace() {
        assert!(format_page_text("", String::new()).is_err());
        assert!(format_page_text("", "  \n".into()).is_err());
        assert_eq!(
            format_page_text("", "  source whitespace  ".into()).unwrap(),
            "  source whitespace  "
        );
        assert_eq!(
            format_page_text("  https://example.com  ", "body".into()).unwrap(),
            "URL: https://example.com\nbody"
        );
        assert_eq!(format_page_text("", "body".into()).unwrap(), "body");

        let exact = "x".repeat(8000);
        assert_eq!(format_page_text("", exact.clone()).unwrap(), exact);
        let truncated = format_page_text("", "x".repeat(8001)).unwrap();
        assert!(truncated.ends_with("\n… (truncated)"), "{truncated:?}");
        assert_eq!(
            truncated
                .strip_suffix("\n… (truncated)")
                .unwrap()
                .chars()
                .count(),
            8000
        );
    }

    #[test]
    fn pid_parser_fails_closed_on_missing_or_malformed_records() {
        assert_eq!(parse_safari_pids("42\n99\n"), Ok(vec![42, 99]));
        for output in ["", " \n", "abc\n", "0\n", "-2\n", "42\nbad\n"] {
            assert!(parse_safari_pids(output).is_err(), "accepted {output:?}");
        }
    }

    #[test]
    fn metadata_parser_rejects_missing_identity_and_controls() {
        let good = format!(
            "11{US}1{US}https://example.com/{US}99{US}Example{US}1{US}Example{US}10{US}20{US}810{US}620{US}true"
        );
        let parsed = parse_metadata(&good).expect("valid metadata");
        assert_eq!(parsed.window, 11);
        assert_eq!(parsed.bounds, Rect::new(10.0, 20.0, 800.0, 600.0));
        assert!(parse_metadata("11\u{1f}1\u{1f}https://example.com/").is_err());
        let bad = good.replacen("Example", "Bad\nTitle", 1);
        assert!(parse_metadata(&bad).is_err());
    }

    fn point_node() -> Node {
        Node {
            id: rustdive_core::NodeId(1),
            role: "AXButton".into(),
            subrole: String::new(),
            label: "Save".into(),
            value: String::new(),
            identifier: String::new(),
            bounds: Rect::new(20.0, 40.0, 100.0, 30.0),
            actions: vec!["AXPress".into()],
            enabled: true,
            focused: false,
        }
    }

    #[test]
    fn invalid_scale_is_refused_instead_of_guessing_coordinates() {
        assert_eq!(point(&point_node(), f64::NAN), Err(Refused::NotFinite));
        assert_eq!(point(&point_node(), 0.0), Err(Refused::NotFinite));
        assert_eq!(point(&point_node(), -2.0), Err(Refused::NotFinite));
        assert_eq!(point(&point_node(), 2.0), Ok((35.0, 27.5)));
    }

    #[test]
    fn metadata_geometry_mismatch_is_not_an_identity_match() {
        let mut changed = metadata();
        changed.bounds.x += 20.0;
        assert!(!near(changed.bounds, metadata().bounds));
        changed = metadata();
        changed.bounds.x += 1.0;
        assert!(near(changed.bounds, metadata().bounds));
    }

    fn expectation_json() -> String {
        r#"{
            "action":{"id":1,"role":"AXButton","label":"Add Kaffee","identifier":"","web_only":true},
            "observe":{"id":2,"role":"AXStaticText","label":"","identifier":"","web_only":true},
            "before":{"kind":"value","value":"Cart (0)"},
            "after":{"kind":"value","value":"Cart (1)"}
        }"#
        .to_string()
    }

    #[test]
    fn expectation_json_is_strict_and_tri_state() {
        let parsed = parse_click_expectation(&expectation_json()).expect("valid expectation");
        assert_eq!(parsed.action.id, 1);
        assert_eq!(parsed.before, AxValue::Value("Cart (0)".into()));
        assert!(parsed.before.matches(Some("Cart (0)")));
        assert!(!parsed.before.matches(None));
        assert!(!parsed.before.matches(Some("")));
        assert!(AxValue::Absent.matches(None));
        assert!(!AxValue::Absent.matches(Some("")));

        let absent = expectation_json().replace(
            r#"{"kind":"value","value":"Cart (0)"}"#,
            r#"{"kind":"absent"}"#,
        );
        assert_eq!(
            parse_click_expectation(&absent)
                .expect("absent baseline")
                .before,
            AxValue::Absent
        );

        let invalid = [
            expectation_json().replace(r#""id":1"#, r#""id":0"#),
            expectation_json().replace("Cart (1)", "Cart (0)"),
            expectation_json().replace(
                r#"{"kind":"value","value":"Cart (1)"}"#,
                r#"{"kind":"value"}"#,
            ),
            expectation_json().replace(
                r#"{"kind":"value","value":"Cart (1)"}"#,
                r#"{"kind":"value","value":null}"#,
            ),
            expectation_json().replace(
                r#"{"kind":"value","value":"Cart (1)"}"#,
                r#"{"kind":"other","value":"Cart (1)"}"#,
            ),
            expectation_json().replace(r#""web_only":true}"#, r#""web_only":true,"extra":1}"#),
            expectation_json().replace(r#""id":1,"role"#, r#""id":1,"id":2,"role"#),
            expectation_json().replace("Add Kaffee", "Add\\nKaffee"),
        ];
        for raw in invalid {
            assert!(
                parse_click_expectation(&raw).is_err(),
                "accepted invalid expectation: {raw}"
            );
        }
        assert!(parse_click_expectation(&" ".repeat(16 * 1024 + 1)).is_err());
        let mut too_long: serde_json::Value = serde_json::from_str(&expectation_json()).unwrap();
        too_long["after"]["value"] = serde_json::Value::String("x".repeat(4097));
        assert!(parse_click_expectation(&too_long.to_string()).is_err());
    }

    #[test]
    fn selectors_match_every_identity_field_and_web_scope() {
        let node = point_node();
        let selector = AxSelector {
            id: 1,
            role: "AXButton".into(),
            label: "Save".into(),
            identifier: String::new(),
            web_only: true,
        };
        assert!(selector_matches(&selector, &node, true));
        assert!(!selector_matches(&selector, &node, false));
        for changed in [
            AxSelector {
                id: 2,
                ..selector.clone()
            },
            AxSelector {
                role: "AXLink".into(),
                ..selector.clone()
            },
            AxSelector {
                label: "Save note".into(),
                ..selector.clone()
            },
            AxSelector {
                identifier: "save".into(),
                ..selector.clone()
            },
            AxSelector {
                web_only: false,
                ..selector.clone()
            },
        ] {
            assert!(!selector_matches(&changed, &node, true));
        }
    }

    #[test]
    fn an_already_satisfied_or_unrelated_baseline_is_a_pre_click_refusal() {
        let expectation = parse_click_expectation(&expectation_json()).unwrap();
        assert!(validate_expected_baseline(&expectation, Some("Cart (0)")).is_ok());
        for actual in [Some("Cart (1)"), Some("Cart (9)"), Some(""), None] {
            assert!(
                validate_expected_baseline(&expectation, actual).is_err(),
                "accepted baseline {actual:?}"
            );
        }
    }

    #[test]
    fn delayed_observation_succeeds_after_one_synthetic_post() {
        use std::cell::Cell;
        use std::collections::VecDeque;
        let posts = Cell::new(1);
        let reads = Cell::new(0);
        let mut sequence = VecDeque::from([
            Ok(Some("0".to_string())),
            Ok(Some("0".to_string())),
            Ok(Some("1".to_string())),
        ]);
        let result = poll_expected_value(
            &AxValue::Value("0".into()),
            &AxValue::Value("1".into()),
            Duration::from_secs(1),
            Duration::ZERO,
            || {
                reads.set(reads.get() + 1);
                sequence.pop_front().expect("sequence")
            },
            |value| value.clone(),
            || false,
            |_| {},
        );
        assert_eq!(result, Ok(Some("1".to_string())));
        assert_eq!(reads.get(), 3);
        assert_eq!(posts.get(), 1, "polling must not post another effect");
    }

    #[test]
    fn wrong_absent_changed_and_interrupted_observations_never_verify() {
        use std::cell::Cell;
        use std::collections::VecDeque;
        let before = AxValue::Value("0".into());
        let after = AxValue::Value("1".into());
        for actual in [Some("2".to_string()), Some(String::new()), None] {
            let mut sequence = VecDeque::from([Ok(actual)]);
            let result = poll_expected_value(
                &before,
                &after,
                Duration::from_secs(1),
                Duration::ZERO,
                || sequence.pop_front().expect("sequence"),
                |value| value.clone(),
                || false,
                |_| {},
            );
            assert!(result.unwrap_err().contains(NATIVE_SENT_UNVERIFIED));
        }

        let identity_error = poll_expected_value(
            &before,
            &after,
            Duration::from_secs(1),
            Duration::ZERO,
            || Err::<Option<String>, _>("identity changed".into()),
            |value| value.clone(),
            || false,
            |_| {},
        );
        assert!(identity_error.unwrap_err().contains(NATIVE_SENT_UNVERIFIED));

        let reads = Cell::new(0);
        let interruptions = Cell::new(0);
        let mut sequence = VecDeque::from([Ok(Some("0".to_string())), Ok(Some("1".to_string()))]);
        let interrupted = poll_expected_value(
            &before,
            &after,
            Duration::from_secs(1),
            Duration::ZERO,
            || {
                reads.set(reads.get() + 1);
                sequence.pop_front().expect("sequence")
            },
            |value| value.clone(),
            || {
                interruptions.set(interruptions.get() + 1);
                interruptions.get() > 1
            },
            |_| {},
        );
        assert!(interrupted.unwrap_err().contains(NATIVE_SENT_UNVERIFIED));
        assert_eq!(reads.get(), 1, "no read may follow an interruption");
    }

    #[test]
    fn unrelated_sibling_changes_and_timeout_do_not_satisfy_the_observation() {
        use std::cell::Cell;
        let sibling_changes = Cell::new(0);
        let result = poll_expected_value(
            &AxValue::Value("0".into()),
            &AxValue::Value("1".into()),
            Duration::ZERO,
            Duration::ZERO,
            || {
                sibling_changes.set(sibling_changes.get() + 1);
                Ok(Some("0".to_string()))
            },
            |value| value.clone(),
            || false,
            |_| {},
        );
        assert!(result.unwrap_err().contains(NATIVE_SENT_UNVERIFIED));
        assert_eq!(sibling_changes.get(), 1);
    }
}
