//! Strict, target-bound Accessibility captures for native effects.
//!
//! The ordinary tree reader is intentionally forgiving: a background read may
//! fall back to all windows and may omit a node that stopped answering. An
//! effect needs the opposite contract. This module keeps that contract beside
//! the reader instead of weakening the reader for every caller.
//!
//! No private `_AXUIElementGetWindow` symbol is used. The AX window is bound to
//! a CGWindow by public hit-testing at several points, together with the
//! window-server's front-to-back order, owner PID, layer, and geometry. If that
//! proof is absent or ambiguous, capture fails closed.

use std::hash::{Hash, Hasher};
use std::sync::atomic::{AtomicU64, Ordering};

use rustdive_core::{Node, NodeId, Rect, SourceError};

use super::{
    AppHandle, AxTree, Cf, StrictAttr, attr_result, attr_strict, axvalue_point, axvalue_size,
};
use crate::screen::{WindowInfo, WindowRef};

type AXUIElementRef = *const std::ffi::c_void;
type AXError = i32;
type Pid = i32;

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn AXUIElementCreateSystemWide() -> AXUIElementRef;
    fn AXUIElementSetMessagingTimeout(element: AXUIElementRef, seconds: f32) -> AXError;
    fn AXUIElementCopyElementAtPosition(
        application: AXUIElementRef,
        x: f32,
        y: f32,
        element: *mut AXUIElementRef,
    ) -> AXError;
}

static NEXT_GENERATION: AtomicU64 = AtomicU64::new(1);

fn generation() -> u64 {
    NEXT_GENERATION.fetch_add(1, Ordering::Relaxed)
}

fn os(message: impl Into<String>) -> SourceError {
    SourceError::Os(message.into())
}

fn string_attr(element: &Cf, name: &str) -> Result<Option<String>, SourceError> {
    unsafe {
        match attr_result(element.raw(), name)? {
            Some(value) => value
                .as_string()
                .map(Some)
                .ok_or_else(|| os(format!("AX attribute {name} is not a string"))),
            None => Ok(None),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum StrictText {
    Absent,
    Present(String),
    Null,
}

/// Read a string attribute without collapsing authoritative absence and an
/// anomalous successful null. AX errors remain errors and never become an
/// empty, trusted string.
fn strict_text_attr(element: &Cf, name: &str) -> Result<StrictText, SourceError> {
    unsafe {
        match attr_strict(element.raw(), name)? {
            StrictAttr::Absent => Ok(StrictText::Absent),
            StrictAttr::Null => Ok(StrictText::Null),
            StrictAttr::Present(value) => value
                .as_string()
                .map(StrictText::Present)
                .ok_or_else(|| os(format!("AX attribute {name} is not a string"))),
        }
    }
}

/// Authorize the only value read used for native effect evidence. Bulk
/// subrole evidence is a warning that can never be overridden by a later
/// strict read; strict errors/null and role conflicts refuse the target.
fn validate_value_read(
    node: &Node,
    strict_role: &StrictText,
    strict_subrole: &StrictText,
) -> Result<(), SourceError> {
    let StrictText::Present(strict_role) = strict_role else {
        return Err(os(
            "strict AXRole is absent or anomalous; native effect refused",
        ));
    };
    if strict_role.eq_ignore_ascii_case("AXSecureTextField") || node.is_secure() {
        return Err(os("secure native target refused before AXValue read"));
    }
    if strict_role.is_empty() || !strict_role.eq_ignore_ascii_case(&node.role) {
        return Err(os(
            "strict AXRole conflicts with the bulk target; native effect refused",
        ));
    }
    match strict_subrole {
        StrictText::Null => Err(os(
            "strict AXSubrole returned anomalous null; native effect refused",
        )),
        StrictText::Present(subrole) if subrole.eq_ignore_ascii_case("AXSecureTextField") => {
            Err(os("secure native target refused before AXValue read"))
        }
        // kAXErrorNoValue is authoritative absence. Ordinary text fields may
        // have no subrole and still have a real, empty AXValue baseline.
        StrictText::Absent | StrictText::Present(_) => Ok(()),
    }
}

/// Keep the security decision and the value read in one ordered boundary so a
/// refused target cannot accidentally read or fingerprint a secure value.
fn strict_target_value(
    node: &Node,
    strict_role: &StrictText,
    strict_subrole: &StrictText,
    read_value: impl FnOnce() -> Result<Option<String>, SourceError>,
) -> Result<Option<String>, SourceError> {
    validate_value_read(node, strict_role, strict_subrole)?;
    read_value()
}

fn role(element: &Cf) -> Result<String, SourceError> {
    Ok(string_attr(element, "AXRole")?.unwrap_or_default())
}

/// The element frame in logical screen points, before the tree's pixel scale.
fn frame(element: &Cf) -> Result<Rect, SourceError> {
    unsafe {
        let position = attr_result(element.raw(), "AXPosition")?
            .ok_or_else(|| os("AX element has no AXPosition"))?;
        let size =
            attr_result(element.raw(), "AXSize")?.ok_or_else(|| os("AX element has no AXSize"))?;
        let (x, y) = axvalue_point(&position).ok_or_else(|| os("AXPosition is not a point"))?;
        let (w, h) = axvalue_size(&size).ok_or_else(|| os("AXSize is not a size"))?;
        let rect = Rect::new(x, y, w, h);
        if !rect.x.is_finite()
            || !rect.y.is_finite()
            || !rect.w.is_finite()
            || !rect.h.is_finite()
            || rect.w <= 0.0
            || rect.h <= 0.0
        {
            return Err(os("AX element has no finite, positive frame"));
        }
        Ok(rect)
    }
}

fn parent(element: &Cf) -> Result<Option<Cf>, SourceError> {
    // An element that does not support AXParent (error -25205, attribute
    // unsupported) simply has no provable parent: the chain ends here. The
    // callers already treat None as "not inside" / "no web root", so this
    // stays fail-closed — but one unsupported attribute no longer crashes
    // the whole capture with "tree not readable".
    match unsafe { attr_result(element.raw(), "AXParent") } {
        Err(e) if e.to_string().contains("-25205") => Ok(None),
        other => other,
    }
}

/// Is `element` the ancestor itself or one of its descendants? The walk is
/// bounded and uses CFEqual at every step, never a title or a pointer value.
fn within(element: &Cf, ancestor: &Cf) -> Result<bool, SourceError> {
    let mut current = element.clone();
    for _ in 0..40 {
        if current.same_object(ancestor) {
            return Ok(true);
        }
        // Do not walk out of the window and accidentally accept an element
        // from another window with a similar role or title.
        if role(&current)? == "AXWindow" {
            return Ok(false);
        }
        let Some(next) = parent(&current)? else {
            return Ok(false);
        };
        if next.same_object(&current) {
            return Err(os("AXParent cycle while proving element identity"));
        }
        current = next;
    }
    Err(os(
        "AXParent chain is too deep while proving element identity",
    ))
}

fn ancestor_with_role(element: &Cf, wanted: &str) -> Result<Option<Cf>, SourceError> {
    let mut current = element.clone();
    for _ in 0..40 {
        if role(&current)? == wanted {
            return Ok(Some(current));
        }
        if role(&current)? == "AXWindow" {
            return Ok(None);
        }
        let Some(next) = parent(&current)? else {
            return Ok(None);
        };
        if next.same_object(&current) {
            return Err(os("AXParent cycle while looking for web content"));
        }
        current = next;
    }
    Err(os(
        "AXParent chain is too deep while looking for web content",
    ))
}

fn hit_element(x: f64, y: f64) -> Result<Cf, SourceError> {
    if !x.is_finite()
        || !y.is_finite()
        || x < f32::MIN as f64
        || x > f32::MAX as f64
        || y < f32::MIN as f64
        || y > f32::MAX as f64
    {
        return Err(os("hit-test coordinate is not representable"));
    }
    unsafe {
        let system = Cf::new(AXUIElementCreateSystemWide())
            .ok_or_else(|| os("system-wide AX element cannot be created"))?;
        AXUIElementSetMessagingTimeout(system.raw(), 0.25);
        let mut raw: AXUIElementRef = std::ptr::null();
        let code = AXUIElementCopyElementAtPosition(system.raw(), x as f32, y as f32, &mut raw);
        if code != 0 {
            return Err(os(format!("AX hit-test failed with error {code}")));
        }
        Cf::new(raw).ok_or_else(|| os("AX hit-test returned no element"))
    }
}

fn contains(rect: Rect, x: f64, y: f64) -> bool {
    rect.w > 0.0
        && rect.h > 0.0
        && x >= rect.x
        && x <= rect.x + rect.w
        && y >= rect.y
        && y <= rect.y + rect.h
}

fn window_rect(window: &WindowRef) -> Rect {
    Rect::new(
        window.origin.x,
        window.origin.y,
        window.size.0,
        window.size.1,
    )
}

fn intersection(a: Rect, b: Rect) -> Option<Rect> {
    let left = a.x.max(b.x);
    let top = a.y.max(b.y);
    let right = (a.x + a.w).min(b.x + b.w);
    let bottom = (a.y + a.h).min(b.y + b.h);
    (right > left && bottom > top).then(|| Rect::new(left, top, right - left, bottom - top))
}

fn top_window_at(infos: &[WindowInfo], x: f64, y: f64) -> Option<&WindowInfo> {
    infos
        .iter()
        .find(|info| contains(window_rect(&info.window), x, y))
}

/// Points are deliberately away from the edges and from the tab-strip strip at
/// the top of Safari. A candidate needs two independent successful hit tests;
/// one lucky coordinate is not an identity proof.
fn proof_points(rect: Rect) -> [(f64, f64); 4] {
    [
        (rect.x + rect.w * 0.50, rect.y + rect.h * 0.55),
        (rect.x + rect.w * 0.35, rect.y + rect.h * 0.65),
        (rect.x + rect.w * 0.65, rect.y + rect.h * 0.65),
        (rect.x + rect.w * 0.50, rect.y + rect.h * 0.85),
    ]
}

/// Bind one focused AX window to one CGWindow using only public APIs.
fn bind_cg_window(pid: Pid, ax_window: &Cf) -> Result<WindowRef, SourceError> {
    if role(ax_window)? != "AXWindow" {
        return Err(os("AXFocusedWindow is not an AXWindow"));
    }
    if ax_window.owner_pid() != Some(pid) {
        return Err(os("AXFocusedWindow belongs to a different process"));
    }
    let ax_rect = frame(ax_window)?;
    let infos =
        crate::screen::window_infos().map_err(|e| os(format!("CGWindow list unreadable: {e}")))?;
    let mut proven: Vec<WindowRef> = Vec::new();

    for candidate in infos
        .iter()
        .filter(|info| info.window.pid == pid && info.layer == 0)
    {
        let Some(area) = intersection(ax_rect, window_rect(&candidate.window)) else {
            continue;
        };
        let mut successes = 0usize;
        let mut possible = false;
        let mut rejected = false;
        for (x, y) in proof_points(area) {
            let Some(top) = top_window_at(&infos, x, y) else {
                continue;
            };
            if top.window.id != candidate.window.id || top.window.pid != pid || top.layer != 0 {
                // This coordinate is covered by another window. It proves
                // nothing about the candidate; lower points may still prove it.
                continue;
            }
            possible = true;
            let hit = match hit_element(x, y) {
                Ok(hit) => hit,
                Err(_) => {
                    rejected = true;
                    break;
                }
            };
            if hit.owner_pid() != Some(pid) || !within(&hit, ax_window)? {
                rejected = true;
                break;
            }
            successes += 1;
        }
        if !rejected && possible && successes >= 2 {
            proven.push(candidate.window.clone());
        }
    }

    match proven.len() {
        1 => Ok(proven.remove(0)),
        0 => Err(os(
            "no unambiguous public AX-to-CGWindow hit-test proof; native capture refused",
        )),
        _ => Err(os(
            "multiple CGWindows match the focused AX window; native capture refused",
        )),
    }
}

/// The stable identity shared by fresh captures of one target. `generation` is
/// fresh evidence for each capture; it is intentionally not compared for
/// equality across captures. All identity fields below must match instead.
#[derive(Clone, Debug)]
pub struct Binding {
    pub generation: u64,
    pub pid: Pid,
    pub ax_window: Cf,
    pub ax_frame: Rect,
    pub ax_title: String,
    pub cg_window: WindowRef,
    pub web_root: Option<Cf>,
}

impl Binding {
    pub fn same_identity(&self, other: &Binding) -> bool {
        self.pid == other.pid
            && self.cg_window.same_place(&other.cg_window)
            && self.ax_window.same_object(&other.ax_window)
            && self.ax_frame.quantized() == other.ax_frame.quantized()
            && self.ax_title == other.ax_title
            && match (&self.web_root, &other.web_root) {
                (None, None) => true,
                (Some(a), Some(b)) => a.same_object(b),
                _ => false,
            }
    }
}

/// A strict tree and the window identity proved for that exact walk.
pub struct NativeCapture {
    pub tree: AxTree,
    pub binding: Binding,
}

/// Fingerprint only the stable target ID and its fresh tri-state value.
/// Every other AX attribute is excluded from effect evidence: bulk attribute
/// reads do not distinguish every optional empty value from a read failure.
/// `same_identity` separately validates the stable identity fields, and any
/// mismatch refuses the refresh instead of manufacturing a successful delta.
/// Missing/unreadable and an actual empty value remain distinct.
pub fn target_fingerprint(node: &Node, value: Option<&str>) -> String {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    node.id.hash(&mut hasher);
    value.hash(&mut hasher);
    format!("{:016x}", hasher.finish())
}

/// One exact element from one strict walk, including its web-root identity and
/// its tri-state value read. `value == None` means missing/unreadable, not empty.
#[derive(Clone, Debug)]
pub struct NativeElement {
    pub binding: Binding,
    pub element: Cf,
    pub node: Node,
    pub value: Option<String>,
    pub state_fingerprint: String,
    /// Intent hash of the whole strict tree this element was captured from.
    /// Two captures of an unchanged page hash equal (scroll-stable, like
    /// `SceneSnapshot::intent`); a change anywhere on the page changes it.
    /// This is the page-level evidence a post-effect proof may cite when the
    /// target element itself did not change (an "Add to cart" button whose
    /// cart list updated elsewhere).
    pub tree_intent: [u8; 32],
}

impl NativeElement {
    pub fn same_identity(&self, other: &NativeElement) -> bool {
        self.binding.same_identity(&other.binding)
            && self.element.same_object(&other.element)
            && self.node.id == other.node.id
            && self.node.role == other.node.role
            && self.node.label == other.node.label
            && self.node.identifier == other.node.identifier
            && self.node.bounds.quantized() == other.node.bounds.quantized()
    }
}

/// A trusted, exact locator for an expected native observation. It is checked
/// against the fresh tree before AXValue is read, not only against a stale
/// caller-side node. `web_only` describes actual membership in the fresh web
/// tree, rather than merely a requested capture scope.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NativeSelector {
    pub id: NodeId,
    pub role: String,
    pub label: String,
    pub identifier: String,
    pub web_only: bool,
}

impl NativeSelector {
    pub fn matches(&self, node: &Node, web_only: bool) -> bool {
        self.id == node.id
            && self.role == node.role
            && self.label == node.label
            && self.identifier == node.identifier
            && self.web_only == web_only
    }
}

/// Application-reported focus is tri-state. Only CFEqual with the exact target
/// handle is Confirmed; a successfully read different element is Different;
/// missing, wrong-PID, or failed reads are Unknown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FocusProof {
    Confirmed,
    Different,
    Unknown,
}

impl FocusProof {
    pub fn from_identity(identity: Option<bool>) -> Self {
        match identity {
            Some(true) => Self::Confirmed,
            Some(false) => Self::Different,
            None => Self::Unknown,
        }
    }
}

impl AppHandle {
    /// Capture a complete focused tree and prove its CGWindow binding.
    pub fn capture_native(&self) -> Result<NativeCapture, SourceError> {
        let tree = self.capture_strict()?;
        if tree.degraded || tree.truncated || tree.windows_read != 1 {
            return Err(os("strict AX tree is incomplete; native capture refused"));
        }
        let ax_window = tree
            .ax_root
            .clone()
            .ok_or_else(|| os("strict AX capture has no retained window root"))?;
        let cg_window = bind_cg_window(self.pid(), &ax_window)?;
        let ax_frame = frame(&ax_window)?;
        let ax_title = string_attr(&ax_window, "AXTitle")?.unwrap_or_default();
        Ok(NativeCapture {
            tree,
            binding: Binding {
                generation: generation(),
                pid: self.pid(),
                ax_window,
                ax_frame,
                ax_title,
                cg_window,
                web_root: None,
            },
        })
    }

    /// Resolve an element in a fresh strict walk and bind that same walk to a
    /// CGWindow. No cached `element()` lookup is accepted for a native effect.
    pub fn capture_native_element(
        &self,
        target: NodeId,
        web_only: bool,
    ) -> Result<NativeElement, SourceError> {
        self.capture_native_element_inner(target, web_only, None)
    }

    /// Resolve an element only when the fresh node exactly matches a trusted
    /// selector. The check happens before the strict AXValue read.
    pub fn capture_native_element_matching(
        &self,
        target: NodeId,
        web_only: bool,
        selector: &NativeSelector,
    ) -> Result<NativeElement, SourceError> {
        self.capture_native_element_inner(target, web_only, Some(selector))
    }

    fn capture_native_element_inner(
        &self,
        target: NodeId,
        web_only: bool,
        selector: Option<&NativeSelector>,
    ) -> Result<NativeElement, SourceError> {
        let (tree, element) = self.capture_element_strict(target)?;
        if tree.degraded || tree.truncated || tree.windows_read != 1 {
            return Err(os(
                "strict element tree is incomplete; native effect refused",
            ));
        }
        let node = tree
            .nodes
            .iter()
            .find(|node| node.id == target)
            .cloned()
            .ok_or_else(|| os("target node disappeared from the strict AX walk"))?;
        if let Some(selector) = selector {
            let actual_web_only = tree.web_node_ids.contains(&target);
            if selector.web_only != web_only || !selector.matches(&node, actual_web_only) {
                return Err(os("native target selector mismatch; AXValue read refused"));
            }
        }
        if element.owner_pid() != Some(self.pid()) {
            return Err(os("target AX element belongs to a different process"));
        }
        let ax_window = tree
            .ax_root
            .clone()
            .ok_or_else(|| os("strict element capture has no window root"))?;
        if !within(&element, &ax_window)? {
            return Err(os("target element is outside the focused AX window"));
        }
        let web_root = ancestor_with_role(&element, "AXWebArea")?;
        if web_only {
            if web_root.is_none() || !tree.web_node_ids.contains(&target) {
                return Err(os("target is not inside readable AX web content"));
            }
            if !tree.web_content_ready() {
                return Err(os("AX web content is not complete and ready"));
            }
        }
        let cg_window = bind_cg_window(self.pid(), &ax_window)?;
        let ax_frame = frame(&ax_window)?;
        let ax_title = string_attr(&ax_window, "AXTitle")?.unwrap_or_default();
        // Establish role and subrole strictly before any AXValue read. Secure
        // evidence from either read, an AX error, anomalous null, or a role
        // conflict refuses the whole target before focus/click/key/type.
        let strict_role = strict_text_attr(&element, "AXRole")?;
        let strict_subrole = strict_text_attr(&element, "AXSubrole")?;
        let value = strict_target_value(&node, &strict_role, &strict_subrole, || {
            super::value_of(&element)
        })?;
        let state_fingerprint = target_fingerprint(&node, value.as_deref());
        let tree_intent = rustdive_core::SceneSnapshot::seal_with(
            rustdive_core::Platform::MacOs,
            None,
            tree.nodes.clone(),
            tree.degraded || tree.truncated,
        )
        .intent;
        Ok(NativeElement {
            binding: Binding {
                generation: generation(),
                pid: self.pid(),
                ax_window,
                ax_frame,
                ax_title,
                cg_window,
                web_root,
            },
            element,
            node,
            value,
            state_fingerprint,
            tree_intent,
        })
    }

    /// Read focus without converting an error or missing attribute into a
    /// boolean false. Unknown stops every subsequent native way/event.
    pub fn focus_proof(&self, target: &Cf) -> FocusProof {
        let identity = match self.focused_handle() {
            Ok(Some(focused)) => {
                if focused.owner_pid() != Some(self.pid()) {
                    None
                } else {
                    Some(focused.same_object(target))
                }
            }
            Ok(None) | Err(_) => None,
        };
        FocusProof::from_identity(identity)
    }

    /// Prove that the current topmost AX hit at a point belongs to the exact
    /// target element (or one of its children), not merely to the same window.
    pub fn hit_within(&self, target: &NativeElement, x: f64, y: f64) -> Result<bool, SourceError> {
        let hit = hit_element(x, y)?;
        if hit.owner_pid() != Some(self.pid()) {
            return Ok(false);
        }
        within(&hit, &target.element)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustdive_core::Point;

    #[test]
    fn focus_is_not_a_boolean() {
        assert_eq!(FocusProof::from_identity(Some(true)), FocusProof::Confirmed);
        assert_eq!(
            FocusProof::from_identity(Some(false)),
            FocusProof::Different
        );
        assert_eq!(FocusProof::from_identity(None), FocusProof::Unknown);
    }

    #[test]
    fn window_identity_includes_geometry_and_pid() {
        let a = WindowRef {
            pid: 42,
            id: 7,
            title: String::new(),
            origin: Point::new(10.0, 20.0),
            size: (800.0, 600.0),
        };
        let mut moved = a.clone();
        moved.origin.x += 1.0;
        assert!(!a.same_place(&moved));
        let mut other = a.clone();
        other.id = 8;
        assert!(!a.same_window(&other));
    }

    fn fingerprint_node(id: u64, label: &str) -> Node {
        Node {
            id: NodeId(id),
            role: "AXButton".into(),
            subrole: String::new(),
            label: label.into(),
            value: String::new(),
            identifier: format!("target-{id}"),
            bounds: Rect::new(10.0, 20.0, 100.0, 30.0),
            actions: vec!["AXPress".into()],
            enabled: true,
            focused: false,
        }
    }

    #[test]
    fn target_fingerprint_uses_only_stable_id_and_tri_state_value() {
        let target = fingerprint_node(1, "Save");
        let other = fingerprint_node(2, "Clock");
        let baseline = target_fingerprint(&target, Some("same"));
        assert_eq!(baseline, target_fingerprint(&target, Some("same")));
        assert_ne!(baseline, target_fingerprint(&other, Some("same")));

        let mut focused = target.clone();
        focused.focused = true;
        focused.bounds.x += 500.0;
        assert_eq!(baseline, target_fingerprint(&focused, Some("same")));

        let mut actions = target.clone();
        actions.actions.push("AXConfirm".into());
        assert_eq!(
            baseline,
            target_fingerprint(&actions, Some("same")),
            "an action-list read artifact is not effect evidence"
        );

        let mut subrole = target.clone();
        subrole.subrole = "AXUnknown".into();
        assert_eq!(baseline, target_fingerprint(&subrole, Some("same")));
        let mut enabled = target.clone();
        enabled.enabled = false;
        assert_eq!(baseline, target_fingerprint(&enabled, Some("same")));
        let mut role = target.clone();
        role.role = "AXUnknown".into();
        assert_eq!(baseline, target_fingerprint(&role, Some("same")));
        let mut label = target.clone();
        label.label = "Changed".into();
        assert_eq!(baseline, target_fingerprint(&label, Some("same")));
        let mut identifier = target.clone();
        identifier.identifier = "changed".into();
        assert_eq!(baseline, target_fingerprint(&identifier, Some("same")));

        assert_ne!(baseline, target_fingerprint(&target, Some("changed")));
        assert_ne!(
            target_fingerprint(&target, None),
            target_fingerprint(&target, Some(""))
        );
    }

    fn present(text: &str) -> StrictText {
        StrictText::Present(text.to_string())
    }

    fn text_field() -> Node {
        let mut node = fingerprint_node(9, "Password");
        node.role = "AXTextField".into();
        node
    }

    #[test]
    fn ordinary_field_with_authoritative_absent_subrole_keeps_empty_baseline() {
        let calls = std::cell::Cell::new(0);
        let value = strict_target_value(
            &text_field(),
            &present("AXTextField"),
            &StrictText::Absent,
            || {
                calls.set(calls.get() + 1);
                Ok(Some(String::new()))
            },
        )
        .expect("an ordinary field may be read");
        assert_eq!(value, Some(String::new()));
        assert_eq!(calls.get(), 1);
    }

    #[test]
    fn secure_and_anomalous_targets_never_reach_the_value_read() {
        let calls = std::cell::Cell::new(0);
        let read = || {
            calls.set(calls.get() + 1);
            Ok(Some("secret".to_string()))
        };
        let ordinary = text_field();
        assert!(
            strict_target_value(&ordinary, &present("AXTextField"), &StrictText::Null, read)
                .is_err()
        );
        assert!(
            strict_target_value(
                &ordinary,
                &present("AXTextField"),
                &present("AXSecureTextField"),
                read,
            )
            .is_err()
        );

        let mut bulk_secure = ordinary.clone();
        bulk_secure.subrole = "AXSecureTextField".into();
        assert!(
            strict_target_value(
                &bulk_secure,
                &present("AXTextField"),
                &StrictText::Absent,
                read,
            )
            .is_err()
        );
        assert!(
            strict_target_value(
                &bulk_secure,
                &present("AXTextField"),
                &present("AXSearchField"),
                read,
            )
            .is_err()
        );
        assert_eq!(calls.get(), 0, "no refused target may read AXValue");
    }

    #[test]
    fn strict_role_artifacts_refuse_before_the_value_read() {
        let calls = std::cell::Cell::new(0);
        let read = || {
            calls.set(calls.get() + 1);
            Ok(Some("secret".to_string()))
        };
        let node = text_field();
        for role in [
            StrictText::Absent,
            StrictText::Null,
            present("AXButton"),
            present(""),
        ] {
            assert!(
                strict_target_value(&node, &role, &StrictText::Absent, read).is_err(),
                "accepted strict role {role:?}"
            );
        }
        assert_eq!(calls.get(), 0);
    }

    #[test]
    fn secure_role_form_is_refused_even_with_an_absent_subrole() {
        let calls = std::cell::Cell::new(0);
        let mut node = text_field();
        node.role = "AXSecureTextField".into();
        node.subrole.clear();
        let result = strict_target_value(
            &node,
            &present("axsecuretextfield"),
            &StrictText::Absent,
            || {
                calls.set(calls.get() + 1);
                Ok(Some("secret".to_string()))
            },
        );
        assert!(result.is_err());
        assert_eq!(calls.get(), 0);
    }

    #[test]
    fn null_after_a_baseline_cannot_produce_an_after_fingerprint() {
        let node = text_field();
        let baseline =
            strict_target_value(&node, &present("AXTextField"), &StrictText::Absent, || {
                Ok(Some("x".to_string()))
            })
            .expect("baseline");
        let baseline_fingerprint = target_fingerprint(&node, baseline.as_deref());
        let after =
            strict_target_value(&node, &present("AXTextField"), &StrictText::Absent, || {
                crate::ax::value_from_strict(StrictAttr::Null)
            });
        assert!(after.is_err());
        let after_fingerprint = after
            .as_ref()
            .ok()
            .map(|value| target_fingerprint(&node, value.as_deref()));
        assert!(after_fingerprint.is_none());
        assert_eq!(baseline_fingerprint, target_fingerprint(&node, Some("x")));
    }

    #[test]
    fn a_secure_first_capture_cannot_be_reinterpreted_as_a_noop_delta() {
        let calls = std::cell::Cell::new(0);
        let mut node = text_field();
        node.subrole = "AXSecureTextField".into();
        let first = strict_target_value(
            &node,
            &present("AXTextField"),
            &present("AXSecureTextField"),
            || {
                calls.set(calls.get() + 1);
                Ok(None)
            },
        );
        assert!(first.is_err());
        // The refused first capture creates no NativeElement or baseline. A
        // later bulk subrole artifact therefore has no pending fingerprint to
        // turn into a successful effect.
        assert_eq!(calls.get(), 0);
    }

    #[test]
    fn intersection_rejects_empty_and_disjoint_areas() {
        let a = Rect::new(0.0, 0.0, 100.0, 100.0);
        assert_eq!(intersection(a, Rect::new(200.0, 200.0, 10.0, 10.0)), None);
        assert_eq!(
            intersection(a, Rect::new(90.0, 90.0, 30.0, 30.0)),
            Some(Rect::new(90.0, 90.0, 10.0, 10.0))
        );
    }
}
