//! What has to be visible after a step.
//!
//! The difference to `postcondition` is the one between a claim and an
//! observation. There you measure whether something moved — that is enough for
//! a single act. Chain steps together and it is too little: a click that opens
//! the wrong menu also moves the tree, and the next step then builds on a state
//! nobody wanted. The first wrong step poisons every following one, and because
//! it "moved", every report still lists it as a success.
//!
//! An `Expect` says **beforehand** what should stand there afterwards. It is
//! set before acting, and checked against the new tree afterwards. That makes a
//! chain of steps checkable without any model being involved — the check is a
//! look into data that has already been read anyway.
//!
//! What an `Expect` is not: a proof that the action was right. It only says
//! whether the state is the expected one. A wrong step that happens to produce
//! exactly this state passes it. That is the limit, and the reason why the raw
//! signals from `postcondition` keep being recorded alongside.
//!
//! These types used to live as `Guard` in `rustdive-policy`, in a crate that
//! was wired in nowhere. A predicate without a caller is not a capability but
//! an intention — it belongs where it gets checked. `Guard` therefore becomes
//! `Expect`, and `Context` becomes `ExpectContext`; the latter only because
//! `TreeContext` in `gate` already means something else, and two types called
//! `Context` in the same crate would be a trap.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::scene::{NodeId, SceneSnapshot};

/// A condition on a state, checked in the tree itself.
///
/// All variants are deliberately cheap: hash comparison, set test, counter
/// range. None of them needs a model call, a node ID lookup through the AX API,
/// or an allocation beyond the two maps that `ExpectContext::build` creates
/// anyway.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Expect {
    /// The state is exactly the same as when it was captured.
    ExactHash([u8; 32]),
    /// The *control state* is the same, even though pixels moved. That is the
    /// expectation that survives a scroll.
    IntentHash([u8; 32]),
    /// A given node is there (e.g. "the dialog is open").
    NodePresent(NodeId),
    /// A given node is gone (e.g. "the dialog is closed").
    NodeAbsent(NodeId),
    /// The number of nodes of a role lies in the range. For "3 results instead
    /// of 0", or "the table count has changed".
    RoleCount { role: String, min: u16, max: u16 },
    /// A role has the focus. The cheapest expectation for keyboard input.
    FocusedRole(String),
}

/// A precomputed view of a snapshot. Built ONCE per state and then shared by all
/// expectations.
pub struct ExpectContext<'a> {
    exact: [u8; 32],
    intent: [u8; 32],
    ids: HashMap<u64, ()>,
    roles: HashMap<&'a str, u16>,
    focused_role: Option<&'a str>,
}

impl<'a> ExpectContext<'a> {
    pub fn build(snapshot: &'a SceneSnapshot) -> Self {
        let mut ids = HashMap::with_capacity(snapshot.nodes.len());
        let mut roles: HashMap<&'a str, u16> = HashMap::with_capacity(24);
        let mut focused_role = None;

        for n in &snapshot.nodes {
            ids.insert(n.id.0, ());
            *roles.entry(n.role.as_str()).or_insert(0) += 1;
            if n.focused && focused_role.is_none() {
                focused_role = Some(n.role.as_str());
            }
        }

        Self {
            exact: snapshot.hash,
            intent: snapshot.intent,
            ids,
            roles,
            focused_role,
        }
    }
}

impl Expect {
    /// Does the condition hold against a prepared context?
    pub fn holds(&self, ctx: &ExpectContext<'_>) -> bool {
        match self {
            Expect::ExactHash(h) => &ctx.exact == h,
            Expect::IntentHash(h) => &ctx.intent == h,
            Expect::NodePresent(id) => ctx.ids.contains_key(&id.0),
            Expect::NodeAbsent(id) => !ctx.ids.contains_key(&id.0),
            Expect::RoleCount { role, min, max } => {
                let c = ctx.roles.get(role.as_str()).copied().unwrap_or(0);
                c >= *min && c <= *max
            }
            Expect::FocusedRole(role) => ctx.focused_role == Some(role.as_str()),
        }
    }

    /// Does the condition hold against a whole snapshot?
    ///
    /// Builds the context itself. For a single expectation this is the
    /// convenient form; whoever checks several builds the context once and
    /// calls `holds` — otherwise every condition builds two maps over the tree.
    pub fn holds_snapshot(&self, snapshot: &SceneSnapshot) -> bool {
        self.holds(&ExpectContext::build(snapshot))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{DisplayInfo, Node, Platform, Rect, Scale};

    fn node(role: &str, label: &str, path: &[u32], x: f64, focused: bool) -> Node {
        Node {
            id: NodeId::derive("app", "win", role, label, path),
            role: role.into(),
            subrole: String::new(),
            label: label.into(),
            value: String::new(),
            identifier: String::new(),
            bounds: Rect::new(x, 100.0, 80.0, 24.0),
            actions: vec!["AXPress".into()],
            enabled: true,
            focused,
        }
    }

    fn snapshot(nodes: Vec<Node>) -> SceneSnapshot {
        SceneSnapshot::seal(
            Platform::MacOs,
            Some(DisplayInfo {
                physical_w: 3024,
                physical_h: 1964,
                scale: Scale::new(2.0),
            }),
            nodes,
        )
    }

    #[test]
    fn exact_expectation_only_holds_for_the_same_state() {
        let s = snapshot(vec![node("AXButton", "Next", &[0], 10.0, false)]);
        let expect = Expect::ExactHash(s.hash);
        assert!(expect.holds_snapshot(&s));

        let other = snapshot(vec![node("AXButton", "Back", &[0], 10.0, false)]);
        assert!(!expect.holds_snapshot(&other));
    }

    #[test]
    fn intent_expectation_survives_a_scroll() {
        let before = snapshot(vec![node("AXButton", "Next", &[0], 100.0, false)]);
        let after = snapshot(vec![node("AXButton", "Next", &[0], 120.0, false)]);
        assert_ne!(before.hash, after.hash, "the exact hash has to flip");

        let expect = Expect::IntentHash(before.intent);
        assert!(
            expect.holds_snapshot(&after),
            "the intent expectation has to survive a scroll"
        );
    }

    #[test]
    fn node_present_and_absent() {
        let n = node("AXButton", "Delete", &[0], 10.0, false);
        let s = snapshot(vec![n.clone()]);

        assert!(Expect::NodePresent(n.id).holds_snapshot(&s));
        assert!(!Expect::NodeAbsent(n.id).holds_snapshot(&s));

        let empty = snapshot(vec![]);
        assert!(!Expect::NodePresent(n.id).holds_snapshot(&empty));
        assert!(Expect::NodeAbsent(n.id).holds_snapshot(&empty));
    }

    #[test]
    fn role_count_and_focus() {
        let s = snapshot(vec![
            node("AXTextField", "", &[0], 10.0, true),
            node("AXButton", "OK", &[1], 10.0, false),
            node("AXButton", "Cancel", &[2], 10.0, false),
        ]);

        let zwei = Expect::RoleCount {
            role: "AXButton".into(),
            min: 2,
            max: 2,
        };
        let drei = Expect::RoleCount {
            role: "AXButton".into(),
            min: 3,
            max: 3,
        };
        assert!(zwei.holds_snapshot(&s));
        assert!(!drei.holds_snapshot(&s));

        assert!(Expect::FocusedRole("AXTextField".into()).holds_snapshot(&s));
        assert!(!Expect::FocusedRole("AXButton".into()).holds_snapshot(&s));
    }

    /// The case the rebuild is about: the tree moved, the expectation still did
    /// not come true. This is exactly where the old postcondition reported
    /// green.
    #[test]
    fn a_moved_tree_is_not_a_met_expectation() {
        let weiter = node("AXButton", "Next", &[0], 10.0, false);
        let before = snapshot(vec![weiter.clone()]);
        // A node is added: the control state is a different one, the pressed
        // button is not.
        let after = snapshot(vec![
            weiter.clone(),
            node("AXButton", "New", &[1], 10.0, false),
        ]);
        assert_ne!(before.intent, after.intent, "the tree has moved");

        let erwartet = Expect::NodeAbsent(weiter.id);
        assert!(
            !erwartet.holds_snapshot(&after),
            "the node is still there, the expectation must not hold"
        );
    }
}
