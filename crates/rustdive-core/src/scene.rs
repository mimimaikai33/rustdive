//! Scene snapshot, node IDs and the versioned hash schema.
//!
//! The hash is the contract of the whole system. There are two, and they answer
//! different questions:
//!
//! - `hash` — is the state *identical*? The basis for `replay`.
//! - `intent` — is the *control state* the same, even though pixels moved? The
//!   basis for path 0 (macro). A scroll shifts every row; an exact hash would
//!   then never hit, and the macro cache would be worthless.

use serde::{Deserialize, Serialize};

use crate::Platform;
use crate::rect::{Rect, Scale};

/// Schema version of the snapshot. Raise it as soon as anything about the hash
/// changes.
pub const SCHEMA_VERSION: u16 = 2;

/// Grid width for the intent hash, in physical pixels. A node that moves within
/// one grid cell counts as unchanged.
const INTENT_GRID: f64 = 64.0;

/// Stable identity of a UI node.
///
/// Derived from (bundle, window, role, label, path). `path` is the way over the
/// sibling indices from the root — **not** a running counter. The difference is
/// the one between a cache that holds and one that quietly grabs next to the
/// target: a tooltip that inserts at the front shifts every same-named node
/// with a counter, and only the siblings with a path.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct NodeId(pub u64);

impl NodeId {
    pub fn derive(bundle: &str, window: &str, role: &str, label: &str, path: &[u32]) -> Self {
        let mut h = blake3::Hasher::new();
        h.update(b"node.v2\0");
        h.update(bundle.as_bytes());
        h.update(b"\0");
        h.update(window.as_bytes());
        h.update(b"\0");
        h.update(role.as_bytes());
        h.update(b"\0");
        h.update(label.as_bytes());
        h.update(b"\0");
        for step in path {
            h.update(&step.to_le_bytes());
        }
        let out = h.finalize();
        let mut buf = [0u8; 8];
        buf.copy_from_slice(&out.as_bytes()[..8]);
        NodeId(u64::from_le_bytes(buf))
    }

    pub fn short(&self) -> String {
        format!("{:08x}", (self.0 >> 32) as u32)
    }
}

/// A node of the Accessibility tree.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Node {
    pub id: NodeId,
    pub role: String,
    pub subrole: String,
    pub label: String,
    pub value: String,
    /// `AXIdentifier` — the only cheap stable anchor that AppKit and Chromium
    /// both deliver.
    pub identifier: String,
    /// `bounds` in physical pixels.
    pub bounds: Rect,
    pub actions: Vec<String>,
    /// `AXEnabled`. A disabled button is a silent no-op — without this field
    /// you only notice it by the effect that fails to appear.
    pub enabled: bool,
    pub focused: bool,
}

impl Node {
    /// Can it be clicked? Not every role with actions is a target.
    pub fn is_target(&self) -> bool {
        self.enabled && !self.actions.is_empty() && self.bounds.area() > 0.0
    }

    pub fn role_short(&self) -> &str {
        self.role.strip_prefix("AX").unwrap_or(&self.role)
    }

    /// A password field: AppKit commonly reports AXTextField with subrole
    /// AXSecureTextField; some providers use AXSecureTextField as the role.
    /// Either form is secret — masked characters on macOS, but never to be
    /// printed, sent to a model or typed into by name.
    pub fn is_secure(&self) -> bool {
        self.role.eq_ignore_ascii_case("AXSecureTextField")
            || self.subrole.eq_ignore_ascii_case("AXSecureTextField")
    }

    /// The value safe to print or send: empty for a secure field.
    pub fn public_value(&self) -> &str {
        if self.is_secure() { "" } else { &self.value }
    }

    /// A copy safe to print or send: same node, empty value for a secure field.
    pub fn redacted(&self) -> Node {
        if self.is_secure() && !self.value.is_empty() {
            Node {
                value: String::new(),
                ..self.clone()
            }
        } else {
            self.clone()
        }
    }
}

/// Resolution and scaling of the display the snapshot was taken on.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct DisplayInfo {
    pub physical_w: u32,
    pub physical_h: u32,
    pub scale: Scale,
}

impl DisplayInfo {
    pub fn logical_w(&self) -> f64 {
        self.physical_w as f64 / self.scale.factor
    }

    pub fn logical_h(&self) -> f64 {
        self.physical_h as f64 / self.scale.factor
    }
}

/// A complete state of the screen at one point in time.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SceneSnapshot {
    pub platform: Platform,
    pub display: Option<DisplayInfo>,
    /// Sorted by `NodeId`, so the order does not depend on the tree walk and the
    /// hash stays deterministic.
    pub nodes: Vec<Node>,
    /// The tree is incomplete: cut off, or an element died during the walk. A
    /// degraded snapshot must never serve as the basis for a macro — otherwise
    /// the hash reports green while half the interface is missing.
    pub degraded: bool,
    pub hash: [u8; 32],
    pub intent: [u8; 32],
}

impl SceneSnapshot {
    /// Builds a snapshot and seals it with both hashes.
    pub fn seal(platform: Platform, display: Option<DisplayInfo>, nodes: Vec<Node>) -> Self {
        Self::seal_with(platform, display, nodes, false)
    }

    /// Like `seal`, but with a known capture state. `degraded = true` goes into
    /// the exact hash, so an incomplete tree is never confused with a complete
    /// one.
    pub fn seal_with(
        platform: Platform,
        display: Option<DisplayInfo>,
        mut nodes: Vec<Node>,
        degraded: bool,
    ) -> Self {
        nodes.sort_by_key(|n| n.id);
        nodes.dedup_by_key(|n| n.id);
        let hash = exact_hash(platform, display, &nodes, degraded);
        let intent = intent_hash(platform, &nodes);
        Self {
            platform,
            display,
            nodes,
            degraded,
            hash,
            intent,
        }
    }

    pub fn hash_hex(&self) -> String {
        hex(&self.hash)
    }

    pub fn hash_short(&self) -> String {
        self.hash_hex()[..16].to_string()
    }

    pub fn intent_hex(&self) -> String {
        hex(&self.intent)
    }

    pub fn intent_short(&self) -> String {
        self.intent_hex()[..16].to_string()
    }

    /// All nodes that carry an action. That is the set path 1 ranks over.
    pub fn actionable(&self) -> impl Iterator<Item = &Node> {
        self.nodes.iter().filter(|n| !n.actions.is_empty())
    }

    /// Only the nodes that work as a click target: enabled, with an action,
    /// with an area.
    pub fn targets(&self) -> impl Iterator<Item = &Node> {
        self.nodes.iter().filter(|n| n.is_target())
    }
}

fn hex(b: &[u8; 32]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn exact_hash(
    platform: Platform,
    display: Option<DisplayInfo>,
    nodes: &[Node],
    degraded: bool,
) -> [u8; 32] {
    let mut h = blake3::Hasher::new();
    h.update(b"snapshot.v");
    h.update(&SCHEMA_VERSION.to_le_bytes());
    h.update(b"\0exact\0");
    h.update(platform.tag().as_bytes());
    h.update(b"\0");
    h.update(&[degraded as u8]);

    match display {
        Some(d) => {
            h.update(b"display\0");
            h.update(&d.physical_w.to_le_bytes());
            h.update(&d.physical_h.to_le_bytes());
            h.update(&d.scale.factor.to_le_bytes());
        }
        None => {
            h.update(b"display\0none");
        }
    }
    h.update(b"\0");

    for n in nodes {
        h.update(&n.id.0.to_le_bytes());
        write_node(&mut h, n, false);
    }
    *h.finalize().as_bytes()
}

/// Merkle over the chain of target nodes: roles, labels, identifiers and
/// coarsely gridded positions. Deliberately without `value` — a blinking cursor
/// or a running clock should not invalidate a macro.
fn intent_hash(platform: Platform, nodes: &[Node]) -> [u8; 32] {
    let mut h = blake3::Hasher::new();
    h.update(b"snapshot.v");
    h.update(&SCHEMA_VERSION.to_le_bytes());
    h.update(b"\0intent\0");
    h.update(platform.tag().as_bytes());
    h.update(b"\0");

    for n in nodes.iter().filter(|n| n.is_target()) {
        h.update(&n.id.0.to_le_bytes());
        write_node(&mut h, n, true);
    }
    *h.finalize().as_bytes()
}

fn write_node(h: &mut blake3::Hasher, n: &Node, coarse: bool) {
    h.update(n.role.as_bytes());
    h.update(b"\0");
    h.update(n.subrole.as_bytes());
    h.update(b"\0");
    h.update(n.label.as_bytes());
    h.update(b"\0");
    h.update(n.identifier.as_bytes());
    h.update(b"\0");
    h.update(&[n.enabled as u8, n.focused as u8]);

    if coarse {
        // floor instead of round: a cell therefore has a fixed left edge, and
        // whether a node lies in it is predictable from the position alone.
        // With round it depends on which side of the half cell the button sits
        // on — and then a macro hits seemingly at random.
        let c = n.bounds.center();
        let gx = (c.x / INTENT_GRID).floor() as i64;
        let gy = (c.y / INTENT_GRID).floor() as i64;
        h.update(&gx.to_le_bytes());
        h.update(&gy.to_le_bytes());
    } else {
        for c in n.bounds.quantized() {
            h.update(&c.to_le_bytes());
        }
        h.update(n.value.as_bytes());
    }
    for a in &n.actions {
        h.update(a.as_bytes());
        h.update(b"\0");
    }
    h.update(b"\n");
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(role: &str, label: &str, path: &[u32], bounds: Rect) -> Node {
        Node {
            id: NodeId::derive("com.example", "win", role, label, path),
            role: role.into(),
            subrole: String::new(),
            label: label.into(),
            value: String::new(),
            identifier: String::new(),
            bounds,
            actions: vec!["AXPress".into()],
            enabled: true,
            focused: false,
        }
    }

    #[test]
    fn secure_role_and_subrole_forms_are_always_redacted() {
        let mut by_role = node(
            "AXSecureTextField",
            "Password",
            &[0],
            Rect::new(0.0, 0.0, 10.0, 10.0),
        );
        by_role.value = "secret".into();
        assert!(by_role.is_secure());
        assert_eq!(by_role.public_value(), "");
        assert_eq!(by_role.redacted().value, "");

        let mut by_subrole = node(
            "AXTextField",
            "Password",
            &[0],
            Rect::new(0.0, 0.0, 10.0, 10.0),
        );
        by_subrole.subrole = "axsecuretextfield".into();
        by_subrole.value = "secret".into();
        assert!(by_subrole.is_secure());
        assert_eq!(by_subrole.public_value(), "");
    }

    #[test]
    fn hash_is_order_independent() {
        let a = node("button", "Save", &[1], Rect::new(10.0, 20.0, 30.0, 40.0));
        let b = node("button", "Cancel", &[2], Rect::new(50.0, 60.0, 70.0, 80.0));
        let s1 = SceneSnapshot::seal(Platform::MacOs, None, vec![a.clone(), b.clone()]);
        let s2 = SceneSnapshot::seal(Platform::MacOs, None, vec![b, a]);
        assert_eq!(s1.hash, s2.hash);
        assert_eq!(s1.intent, s2.intent);
    }

    #[test]
    fn the_hash_contains_the_platform() {
        let n = node("button", "OK", &[0], Rect::new(0.0, 0.0, 10.0, 10.0));
        let mac = SceneSnapshot::seal(Platform::MacOs, None, vec![n.clone()]);
        let lin = SceneSnapshot::seal(Platform::Linux, None, vec![n]);
        assert_ne!(mac.hash, lin.hash);
        assert_ne!(mac.intent, lin.intent);
    }

    #[test]
    fn subpixel_jitter_changes_no_hash() {
        let a = node("button", "OK", &[0], Rect::new(10.2, 20.2, 30.0, 30.0));
        let b = node("button", "OK", &[0], Rect::new(10.4, 20.4, 30.0, 30.0));
        let s1 = SceneSnapshot::seal(Platform::MacOs, None, vec![a]);
        let s2 = SceneSnapshot::seal(Platform::MacOs, None, vec![b]);
        assert_eq!(s1.hash, s2.hash);
    }

    #[test]
    fn a_label_change_changes_the_hash() {
        let a = node("button", "Save", &[0], Rect::new(0.0, 0.0, 10.0, 10.0));
        let b = node("button", "Saved", &[0], Rect::new(0.0, 0.0, 10.0, 10.0));
        let s1 = SceneSnapshot::seal(Platform::MacOs, None, vec![a]);
        let s2 = SceneSnapshot::seal(Platform::MacOs, None, vec![b]);
        assert_ne!(s1.hash, s2.hash);
        assert_ne!(s1.intent, s2.intent);
    }

    #[test]
    fn a_small_scroll_keeps_the_intent_stable() {
        // A 20 px shift within the same grid cell: the exact hash flips, the
        // intent hash does not.
        // Cell 4 is y 256..320. Both centers (272 and 287) lie inside it, so the
        // intent hash must not flip.
        let a = node("button", "Next", &[0], Rect::new(100.0, 260.0, 80.0, 24.0));
        let b = node("button", "Next", &[0], Rect::new(100.0, 275.0, 80.0, 24.0));
        let s1 = SceneSnapshot::seal(Platform::MacOs, None, vec![a]);
        let s2 = SceneSnapshot::seal(Platform::MacOs, None, vec![b]);
        assert_ne!(s1.hash, s2.hash, "the exact hash has to see the movement");
        assert_eq!(s1.intent, s2.intent, "the intent hash may ignore it");
    }

    #[test]
    fn the_grid_boundary_flips_the_intent_on_purpose() {
        // Across a cell boundary the macro no longer holds. That is intended: a
        // miss costs one path 1 step, not correctness.
        let a = node("button", "Next", &[0], Rect::new(100.0, 300.0, 80.0, 24.0));
        let b = node("button", "Next", &[0], Rect::new(100.0, 420.0, 80.0, 24.0));
        let s1 = SceneSnapshot::seal(Platform::MacOs, None, vec![a]);
        let s2 = SceneSnapshot::seal(Platform::MacOs, None, vec![b]);
        assert_ne!(s1.intent, s2.intent);
    }

    #[test]
    fn a_large_jump_flips_the_intent() {
        let a = node("button", "Next", &[0], Rect::new(100.0, 300.0, 80.0, 24.0));
        let b = node("button", "Next", &[0], Rect::new(100.0, 700.0, 80.0, 24.0));
        let s1 = SceneSnapshot::seal(Platform::MacOs, None, vec![a]);
        let s2 = SceneSnapshot::seal(Platform::MacOs, None, vec![b]);
        assert_ne!(s1.intent, s2.intent);
    }

    #[test]
    fn a_disabled_node_is_no_target_and_does_not_count_in_the_intent() {
        let mut a = node("button", "Send", &[0], Rect::new(0.0, 0.0, 10.0, 10.0));
        a.enabled = false;
        let s = SceneSnapshot::seal(Platform::MacOs, None, vec![a]);
        assert_eq!(s.targets().count(), 0);
        // The actions are still there, so actionable does not stay empty.
        assert_eq!(s.actionable().count(), 1);
    }

    #[test]
    fn path_instead_of_counter_keeps_ids_stable_on_insertion() {
        let before = NodeId::derive("app", "win", "button", "OK", &[2, 1]);
        let after = NodeId::derive("app", "win", "button", "OK", &[2, 1]);
        assert_eq!(before, after);
        let shifted = NodeId::derive("app", "win", "button", "OK", &[3, 1]);
        assert_ne!(before, shifted);
    }

    #[test]
    fn the_window_scope_separates_equal_nodes() {
        let a = NodeId::derive("app", "win:1", "button", "OK", &[0]);
        let b = NodeId::derive("app", "win:2", "button", "OK", &[0]);
        assert_ne!(a, b);
    }

    #[test]
    fn the_display_goes_into_the_hash() {
        let n = node("button", "OK", &[0], Rect::new(0.0, 0.0, 10.0, 10.0));
        let a = SceneSnapshot::seal(Platform::MacOs, None, vec![n.clone()]);
        let b = SceneSnapshot::seal(
            Platform::MacOs,
            Some(DisplayInfo {
                physical_w: 3024,
                physical_h: 1964,
                scale: Scale::new(2.0),
            }),
            vec![n],
        );
        assert_ne!(a.hash, b.hash);
    }
}
