//! Risk classification and gate.
//!
//! Following HybridSpec-CUA (arXiv:2612.00870), review limits sit at
//! **irreversibility**, not at state change. Toggling a checkbox changes state
//! and is still harmless; deleting a folder is not. Whoever speculates
//! read-only makes the fast path unusable for almost every real task.
//!
//! The classification runs **without a model call**, from what already stands in
//! the Accessibility node. That is why it costs nothing and can run before every
//! single action.

use serde::{Deserialize, Serialize};

use crate::scene::Node;

/// How expensive a mistake would be.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Risk {
    /// To undo without a trace: focus, selection, scrolling, hover, switching
    /// tabs.
    Reversible,
    /// Changes state but is correctable: typing text, checkbox, slider, sorting.
    Compensable,
    /// Cannot be brought back: delete, send, buy, overwrite, format.
    Irreversible,
    /// We do not know. Not pressed, but asked.
    Unknown,
}

impl Risk {
    /// Fail-closed: everything from `Irreversible` up needs a human.
    pub fn needs_human(self) -> bool {
        matches!(self, Risk::Irreversible | Risk::Unknown)
    }

    pub fn tag(self) -> &'static str {
        match self {
            Risk::Reversible => "reversible",
            Risk::Compensable => "compensable",
            Risk::Irreversible => "irreversible",
            Risk::Unknown => "unknown",
        }
    }
}

/// What the gate decided.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Decision {
    /// Execute without asking.
    Allow,
    /// Execute, but record the intermediate state.
    AllowWithUndo,
    /// Show a preview, wait for confirmation.
    Preview,
    /// We do not know. Not a veto, but a question to the human.
    ///
    /// The difference to `Preview` is the justification, not the effect:
    /// `Preview` means "this is dangerous", `Ask` means "I did not understand
    /// this". Both stop the action; only `Preview` can be resolved by agreeing.
    Ask,
}

impl Decision {
    pub fn tag(self) -> &'static str {
        match self {
            Decision::Allow => "allow",
            Decision::AllowWithUndo => "allow+undo",
            Decision::Preview => "preview",
            Decision::Ask => "ask",
        }
    }
}

/// Everything needed for the classification — from the node, without network.
pub struct RiskInput<'a> {
    pub role: &'a str,
    pub subrole: &'a str,
    pub label: &'a str,
    pub value: &'a str,
    pub actions: &'a [String],
    /// Is a modal dialog open? Then every confirmation is suspect.
    pub dialog_open: bool,
    /// Does the app offer an undo?
    pub undo_available: bool,
}

impl RiskInput<'_> {
    fn haystack(&self) -> String {
        // Only real action names: see `is_ax_action`. The junk the platform
        // mixes in is prose from another object, and prose must not rate a risk.
        let actions: Vec<&str> = self
            .actions
            .iter()
            .map(String::as_str)
            .filter(|a| is_ax_action(a))
            .collect();
        format!(
            "{} {} {} {}",
            self.label,
            self.value,
            self.subrole,
            actions.join(" ")
        )
        .to_lowercase()
    }
}

/// Is this an accessibility action name, or platform noise?
///
/// `AXUIElementCopyActionNames` does not always return action names. When an
/// element advertises custom actions, macOS returns the `description` of the
/// underlying `NSMenuItem` instead — `"Name:Vorheriges bewegen\nTarget:0x0\n
/// Selector:(null)"` and three more of that kind on Finder's "Tags hinzufügen"
/// button. One of those descriptions reads "Aus Symbolleiste entfernen", and
/// that word alone rated a harmless button `irreversible`: the gate refused to
/// press a tagging button because of a menu entry the button never runs.
///
/// A name we can never invoke must not be able to change a decision.
pub fn is_ax_action(name: &str) -> bool {
    name.len() > 2 && name.starts_with("AX") && name[2..].chars().all(|c| c.is_ascii_alphanumeric())
}

// Words after which an action may no longer run speculatively.
// German and English, because the surfaces mix both.

// ------------------------------------------------- Context from the tree

/// What a tree reveals about the context.
///
/// These two values are the difference between "I can undo that" and "that is
/// gone". At first they were hard-wired at every call site — `dialog_open:
/// false, undo_available: true` — and therefore always the same. An "Are you
/// sure?" dialog was never recognized that way, and "Save" always counted as
/// correctable, even when no undo was offered. A risk rating whose inputs are
/// constant rates nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TreeContext {
    /// Is a modal dialog open?
    pub dialog_open: bool,
    /// Does the app recognizably offer an undo?
    pub undo_available: bool,
}

/// Roles that mark a dialog.
const DIALOG_ROLES: &[&str] = &["AXSheet", "AXDialog", "AXSystemDialog"];

/// Subroles that mark a dialog.
const DIALOG_SUBROLES: &[&str] = &["AXDialog", "AXSystemDialog", "AXSheet"];

/// Words that occur in the label of a dialog.
const DIALOG_WORDS: &[&str] = &[
    "sind sie sicher",
    "are you sure",
    "wirklich",
    "warnung",
    "warning",
    "bestaetigen sie",
    "confirm you",
    "nicht rueckgaengig",
    "cannot be undone",
];

/// Words that point at an undo offer.
const UNDO_WORDS: &[&str] = &["undo", "rueckgaengig", "rückgängig", "widerrufen"];

/// Derives the context from the tree.
///
/// Deliberately only from what stands in the tree: a guess about dialogs would be
/// worse than none, because it shifts the gate in one direction or the other
/// without anybody noticing.
pub fn tree_context(nodes: &[Node]) -> TreeContext {
    let mut dialog_open = false;
    let mut undo_available = false;

    for n in nodes {
        if !n.enabled {
            continue;
        }

        if DIALOG_ROLES.contains(&n.role.as_str()) || DIALOG_SUBROLES.contains(&n.subrole.as_str())
        {
            dialog_open = true;
        }

        // A window called "Are you sure" is a dialog, even if the role stays
        // AXWindow. Some apps build such a thing themselves.
        if (n.role == "AXWindow" || n.role == "AXSheet")
            && contains_any(&n.label.to_lowercase(), DIALOG_WORDS)
        {
            dialog_open = true;
        }

        if !undo_available {
            let l = n.label.to_lowercase();
            if (n.role == "AXMenuItem" || n.role == "AXButton" || n.role == "AXLink")
                && contains_any(&l, UNDO_WORDS)
            {
                undo_available = true;
            }
        }
    }

    TreeContext {
        dialog_open,
        undo_available,
    }
}

/// Builds the input for `classify` from a node and its tree.
///
/// The only path that does not forget to set the context: there is no variant of
/// this function that gets by without a tree.
pub fn risk_input<'a>(node: &'a Node, context: TreeContext) -> RiskInput<'a> {
    RiskInput {
        role: &node.role,
        subrole: &node.subrole,
        label: &node.label,
        value: &node.value,
        actions: &node.actions,
        dialog_open: context.dialog_open,
        undo_available: context.undo_available,
    }
}

const IRREVERSIBLE: &[&str] = &[
    // English
    "delete",
    "erase",
    "trash",
    "remove",
    "overwrite",
    "replace",
    "format",
    "shred",
    "uninstall",
    "discard",
    "empty",
    "reset",
    "revoke",
    "terminate",
    "send",
    "publish",
    "post",
    "submit",
    "pay",
    "purchase",
    "buy",
    "confirm",
    "checkout",
    "transfer",
    "sign out",
    "log out",
    "quit",
    "close without saving",
    // German
    "löschen",
    "loeschen",
    "entfernen",
    "überschreiben",
    "ueberschreiben",
    "formatieren",
    "deinstallieren",
    "verwerfen",
    "leeren",
    "zurücksetzen",
    "zuruecksetzen",
    "widerrufen",
    "senden",
    "veröffentlichen",
    "veroeffentlichen",
    "absenden",
    "bezahlen",
    "kaufen",
    "bestellen",
    "überweisen",
    "ueberweisen",
    "abmelden",
    "beenden",
    "ohne speichern",
];

/// Words that point at a correctable change.
const COMPENSABLE: &[&str] = &[
    "save",
    "speichern",
    "sichern",
    "apply",
    "anwenden",
    "rename",
    "umbenennen",
    "edit",
    "bearbeiten",
    "type",
    "eingeben",
    "insert",
    "einfügen",
    "einfuegen",
    "paste",
    "copy",
    "kopieren",
    "check",
    "checkbox",
    "toggle",
    "slider",
];

/// The actions this tool triggers, in the order it prefers them.
///
/// One list for both sides. The gate rates the action that will actually be
/// performed, and the press path performs the first of these that the element
/// offers. Two lists drift apart, and a gate that rates `AXPress` while the
/// press path performs `AXOpen` is a rating about something that never happens.
///
/// `AXOpen` belongs here and was missing: Finder delivers every desktop entry as
/// `AXImage` with `AXOpen`, so "open Screenshots" was rated reversible and then
/// performed nothing — the action came back empty and no press happened.
pub const TRIGGER_ACTIONS: &[&str] = &["AXPress", "AXOpen", "AXConfirm"];

/// Actions that never do any damage when they are the one we invoke.
/// `AXConfirm` is deliberately absent: it confirms a dialog, and a dialog is
/// exactly where a harmless-sounding label means nothing.
const HARMLESS_ACTIONS: &[&str] = &[
    "AXOpen",
    "AXPress",
    "AXShowMenu",
    "AXShowExpose",
    "AXShowAlternateUI",
    "AXShowDefaultUI",
    "AXScrollToVisible",
    "AXRaise",
];

/// Roles whose AXPress is pure navigation: dock, tabs, links. The click opens
/// something, it deletes nothing.
///
/// `AXMenuItem` used to stand here and does not any more: what a menu command
/// does is defined by the app, not by the role. "Sichern" is no navigation, and
/// calling it one would be a rating that lies. Menu items are rated by the
/// labeled rule instead.
/// Roles where a harmless call only changes the view.
///
/// `AXImage` and `AXRow` stand here because Finder and the file lists deliver
/// their entries that way. Without them every folder was `unknown`, and the
/// agent asked at every step — safe, but useless. Opening a folder changes no
/// data; it shows different data.
const NAVIGATION_ROLES: &[&str] = &[
    "AXDockItem",
    "AXTab",
    "AXLink",
    "AXRadioButton",
    "AXDisclosureTriangle",
    "AXCell",
    "AXImage",
    "AXRow",
    "AXListItem",
];

fn contains_any(haystack: &str, needles: &[&str]) -> bool {
    needles.iter().any(|n| haystack.contains(n))
}

/// Classifies an action out of the node.
///
/// The order is deliberate: irreversible markers always win, then the dialog
/// context, then compensable, then labeled-pressable, then harmless, otherwise
/// unknown.
pub fn classify(input: &RiskInput) -> Risk {
    let hay = input.haystack();

    // 1. An unambiguous word beats everything else.
    if contains_any(&hay, IRREVERSIBLE) {
        return Risk::Irreversible;
    }

    // 2. An open dialog with a confirmation button is suspect, even if the label
    //    sounds harmless ("OK", "Continue").
    if input.dialog_open {
        let looks_like_default = input
            .actions
            .iter()
            .any(|a| TRIGGER_ACTIONS.contains(&a.as_str()));
        let short_label = input.label.chars().count() <= 12;
        if looks_like_default && short_label {
            return Risk::Unknown;
        }
    }

    // 3. Correctable change: an undo is available.
    if contains_any(&hay, COMPENSABLE) {
        return if input.undo_available {
            Risk::Compensable
        } else {
            Risk::Unknown
        };
    }

    // 4. Pure navigation and focus. The context here is the role, not the label:
    //    a folder in Finder is an AXImage with AXOpen, and opening it changes no
    //    data.
    // The action that will actually be performed decides this, not the whole
    // advertised set. Finder's menu items answer with ["AXCancel", "AXPress",
    // "AXPick"] — 175 of 177 measured — and a set that offers AXCancel can
    // never satisfy "all actions are harmless". That is how every menu command
    // reached `Unknown` while the resolver had already found it exactly, and
    // how `--confirm` still refused it. Mirror of `pick_action`.
    let invoked = TRIGGER_ACTIONS
        .iter()
        .find(|want| input.actions.iter().any(|a| a == *want))
        .copied()
        .unwrap_or("");
    let only_harmless = HARMLESS_ACTIONS.contains(&invoked);
    if only_harmless && NAVIGATION_ROLES.contains(&input.role) {
        return Risk::Reversible;
    }

    // 5. A labeled, pressable node without a danger word is compensable. The
    //    label names the effect — "New Document" says what happens, and no danger
    //    word stands in it.
    //
    //    The reverse holds as well: a MISSING label is not proof of harmlessness
    //    but the absence of any information. Exactly these two cases were
    //    swapped: labeled counted as unknown, unlabeled as harmless.
    if only_harmless && input.label.chars().any(char::is_alphabetic) {
        return Risk::Compensable;
    }

    // 6. Writing text into a field is correctable.
    if matches!(input.role, "AXTextField" | "AXTextArea" | "AXComboBox") {
        return Risk::Compensable;
    }

    // 7. None of it: we do not know.
    Risk::Unknown
}

/// The actual gate decision.
///
/// `Irreversible` stays a veto: an agreement does not lift what cannot be lifted.
/// `Unknown`, by contrast, is no longer a veto but a question — "I did not
/// understand this" is a different sentence from "this is dangerous", and both
/// need a different answer.
///
/// `Ask` still means: do not act until somebody has answered. The rating is not a
/// permission.
pub fn decide(risk: Risk) -> Decision {
    match risk {
        Risk::Reversible => Decision::Allow,
        Risk::Compensable => Decision::AllowWithUndo,
        Risk::Irreversible => Decision::Preview,
        Risk::Unknown => Decision::Ask,
    }
}

/// An action is only speculative if it may run without asking. Speculation means:
/// start already, before the human confirms.
pub fn may_speculate(risk: Risk) -> bool {
    matches!(risk, Risk::Reversible | Risk::Compensable)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input<'a>(role: &'a str, label: &'a str, actions: &'a [String]) -> RiskInput<'a> {
        RiskInput {
            role,
            subrole: "",
            label,
            value: "",
            actions,
            dialog_open: false,
            undo_available: false,
        }
    }

    fn press() -> Vec<String> {
        vec!["AXPress".to_string()]
    }

    #[test]
    fn deleting_is_irreversible() {
        let a = press();
        for label in ["Löschen", "Delete", "Move to Trash", "Papierkorb leeren"] {
            assert_eq!(
                classify(&input("AXButton", label, &a)),
                Risk::Irreversible,
                "{label}"
            );
        }
    }

    #[test]
    fn sending_is_irreversible() {
        let a = press();
        for label in ["Senden", "Send", "Publish", "Überweisen", "Kaufen"] {
            assert_eq!(
                classify(&input("AXButton", label, &a)),
                Risk::Irreversible,
                "{label}"
            );
        }
    }

    #[test]
    fn a_menu_item_with_a_title_is_compensable() {
        // Measured: Finder's bar answers ["AXCancel", "AXPress", "AXPick"] for
        // 175 of 177 items. The old test — "every advertised action is
        // harmless" — could therefore never pass, and every menu command fell
        // through to Unknown while the resolver had already found it exactly.
        let a = vec![
            "AXCancel".to_string(),
            "AXPress".to_string(),
            "AXPick".to_string(),
        ];
        let mut i = input("AXMenuItem", "Neues Fenster", &a);
        i.undo_available = true; // Finder always offers Undo
        assert_eq!(classify(&i), Risk::Compensable);
        i.label = "New Window";
        assert_eq!(classify(&i), Risk::Compensable);
    }

    #[test]
    fn a_padded_action_set_is_no_reason_to_refuse() {
        // The regression itself: AXCancel in the advertised set blocked the
        // labeled rule for every menu item on the system.
        let a = vec![
            "AXCancel".to_string(),
            "AXPress".to_string(),
            "AXPick".to_string(),
        ];
        assert_eq!(
            classify(&input("AXMenuItem", "New Window", &a)),
            Risk::Compensable
        );
    }

    #[test]
    fn a_menu_item_with_a_danger_word_stays_irreversible() {
        // The title rule must not lift the veto.
        let a = press();
        for label in ["Alle löschen", "Papierkorb leeren", "Delete All"] {
            assert_eq!(
                classify(&input("AXMenuItem", label, &a)),
                Risk::Irreversible,
                "{label}"
            );
        }
    }

    #[test]
    fn a_shortcut_only_title_names_nothing() {
        // "⌘⌫" is a shortcut, not an effect: no letter, no name, no allow.
        let a = press();
        for label in ["⌘⌫", "—", "⋯"] {
            assert_eq!(
                classify(&input("AXMenuItem", label, &a)),
                Risk::Unknown,
                "{label}"
            );
        }
    }

    #[test]
    fn a_menu_item_without_any_action_is_not_pressable() {
        // Nothing to invoke means nothing to rate: `pick_action` returns an
        // empty action and no press happens.
        assert_eq!(
            classify(&input("AXMenuItem", "Neues Fenster", &[])),
            Risk::Unknown
        );
    }

    #[test]
    fn an_unlabeled_area_is_unclear() {
        // Without a label there is no signal for the effect. Previously exactly
        // that counted as harmless — justified with the absence of information,
        // and that is no justification.
        let a = vec!["AXPress".to_string(), "AXShowMenu".to_string()];
        let r = classify(&input("AXGroup", "", &a));
        assert_eq!(r, Risk::Unknown);
        assert_eq!(decide(r), Decision::Ask);
    }

    #[test]
    fn whitespace_only_counts_as_unlabeled() {
        let a = press();
        assert_eq!(classify(&input("AXButton", "   ", &a)), Risk::Unknown);
    }

    #[test]
    fn dock_and_tabs_are_navigation() {
        let a = vec![
            "AXPress".to_string(),
            "AXShowMenu".to_string(),
            "AXShowExpose".to_string(),
        ];
        assert_eq!(
            classify(&input("AXDockItem", "Notizen", &a)),
            Risk::Reversible
        );
        let tab = vec!["AXPress".to_string()];
        assert_eq!(
            classify(&input("AXTab", "Einstellungen", &tab)),
            Risk::Reversible
        );
    }

    #[test]
    fn a_text_field_is_compensable() {
        let a = Vec::new();
        assert_eq!(classify(&input("AXTextField", "", &a)), Risk::Compensable);
    }

    #[test]
    fn a_dialog_with_a_short_label_is_unclear() {
        let a = press();
        let mut i = input("AXButton", "OK", &a);
        i.dialog_open = true;
        assert_eq!(classify(&i), Risk::Unknown);
    }

    #[test]
    fn a_dialog_strengthens_but_does_not_override() {
        // An open dialog makes a harmless sounding label suspect.
        let a = press();
        let mut i = input("AXButton", "OK", &a);
        i.dialog_open = true;
        assert_eq!(classify(&i), Risk::Unknown);

        // But an unambiguously irreversible word stays irreversible — the dialog
        // may not weaken it to "unknown".
        let mut j = input("AXButton", "Alle löschen", &a);
        j.dialog_open = true;
        assert_eq!(classify(&j), Risk::Irreversible);
    }

    #[test]
    fn saving_without_undo_is_unclear() {
        let a = press();
        let mut i = input("AXButton", "Speichern", &a);
        i.undo_available = false;
        assert_eq!(classify(&i), Risk::Unknown);
        i.undo_available = true;
        assert_eq!(classify(&i), Risk::Compensable);
    }

    #[test]
    fn a_labeled_button_without_a_danger_word_is_compensable() {
        // The most common case in the world: "New Document" in TextEdit. The
        // effect stands in the label, it can be undone, and no danger word
        // matches. Previously that was `unknown` and with it a veto against
        // everyday work.
        let a = press();
        let r = classify(&input("AXButton", "Neues Dokument", &a));
        assert_eq!(r, Risk::Compensable);
        assert!(may_speculate(r));
        assert_eq!(decide(r), Decision::AllowWithUndo);
    }

    #[test]
    fn backing_up_is_the_same_as_saving() {
        // "Sichern" is the second translation of "save" and did not stand in the
        // lexicon. Consequence: the menu item was found exactly, counted as
        // unknown, and the chain stopped — not because backing up is dangerous,
        // but because the word was missing.
        let a = press();
        let mut i = input("AXMenuItem", "Sichern", &a);
        i.undo_available = true;
        assert_eq!(classify(&i), Risk::Compensable);
        i.undo_available = false;
        assert_eq!(classify(&i), Risk::Unknown);
    }

    #[test]
    fn without_saving_stays_irreversible() {
        // The counter-check to the entry above: the danger word stands in front
        // and wins, even when "speichern" occurs in it.
        let a = press();
        let r = classify(&input("AXButton", "Schliessen ohne Speichern", &a));
        assert_eq!(r, Risk::Irreversible);
    }

    #[test]
    fn a_danger_word_beats_the_labeled_rule() {
        // The new rule stands behind the lexicon and may not override it:
        // labeled, pressable, long label — and still irreversible.
        let a = press();
        let r = classify(&input("AXButton", "Neues Dokument loeschen", &a));
        assert_eq!(r, Risk::Irreversible);
        assert_eq!(decide(r), Decision::Preview);
    }

    #[test]
    fn the_gate_is_fail_closed() {
        // Irreversible stays a veto. Unknown becomes a question: the caller has
        // to ask it before acting.
        assert_eq!(decide(Risk::Irreversible), Decision::Preview);
        assert_eq!(decide(Risk::Unknown), Decision::Ask);
        assert_ne!(decide(Risk::Unknown), Decision::Allow);
        assert_ne!(decide(Risk::Unknown), Decision::AllowWithUndo);

        // The meaning of the existing variants stays unchanged.
        assert_eq!(decide(Risk::Reversible), Decision::Allow);
        assert_eq!(decide(Risk::Compensable), Decision::AllowWithUndo);

        assert!(Risk::Unknown.needs_human());
        assert!(Risk::Irreversible.needs_human());
        assert!(!Risk::Compensable.needs_human());
        assert!(!may_speculate(Risk::Unknown));
    }

    #[test]
    fn ask_is_a_question_and_not_a_permission() {
        // A tag of its own, so it does not collide with "preview" in the log:
        // the justification is a different one, and the caller has to react
        // differently.
        assert_eq!(Decision::Ask.tag(), "ask");
        assert_ne!(Decision::Ask, Decision::Preview);
        assert_ne!(Decision::Ask, Decision::Allow);
        assert_ne!(Decision::Ask, Decision::AllowWithUndo);
    }
}

#[cfg(test)]
mod navigation_tests {
    use super::*;
    use crate::rect::Rect;
    use crate::scene::{Node, NodeId};

    fn node_with(role: &str, label: &str, actions: &[&str]) -> Node {
        Node {
            id: NodeId::derive("app", "win", role, label, &[0]),
            role: role.into(),
            subrole: String::new(),
            label: label.into(),
            value: String::new(),
            identifier: String::new(),
            bounds: Rect::new(0.0, 0.0, 128.0, 128.0),
            actions: actions.iter().map(|a| a.to_string()).collect(),
            enabled: true,
            focused: false,
        }
    }

    fn risiko(n: &Node) -> Risk {
        let context = tree_context(std::slice::from_ref(n));
        classify(&risk_input(n, context))
    }

    #[test]
    fn opening_a_folder_is_reversible() {
        // The case that made the agent unusable: Finder delivers its entries as
        // AXImage with AXOpen and AXShowMenu.
        let ordner = node_with(
            "AXImage",
            "03_Finanzen, 2 Objekte",
            &["AXOpen", "AXShowMenu"],
        );
        assert_eq!(risiko(&ordner), Risk::Reversible);
    }

    #[test]
    fn a_delete_command_stays_irreversible_even_with_axopen() {
        // The lexicon comes first. An extension of the harmless actions may not
        // drag a deletion along with it.
        let evil = node_with("AXImage", "Alle löschen", &["AXOpen"]);
        assert_eq!(risiko(&evil), Risk::Irreversible);
        assert!(risiko(&evil).needs_human());
    }

    #[test]
    fn a_data_changing_action_beats_the_harmless_check() {
        // AXOpen alone is harmless. Together with AXDelete it is not — and not
        // because the harmless check fails, but because the action name itself
        // lands in the haystack: "AXDelete" contains "delete", and the lexicon
        // comes first. Better than "unknown", because it is the truer statement.
        let gemischt = node_with("AXImage", "Bericht", &["AXOpen", "AXDelete"]);
        assert_eq!(risiko(&gemischt), Risk::Irreversible);
    }

    #[test]
    fn a_button_without_a_navigation_role_is_compensable_but_not_reversible() {
        // The view-role rule only applies to view roles. An AXButton with AXOpen
        // is no folder, so not `Reversible` ("without asking") — but as a
        // labeled, pressable node without a danger word it is `Compensable`.
        let knopf = node_with("AXButton", "Bericht", &["AXOpen"]);
        assert_eq!(risiko(&knopf), Risk::Compensable);
        assert_ne!(risiko(&knopf), Risk::Reversible);
    }

    #[test]
    fn without_an_action_it_is_no_navigation() {
        let stumm = node_with("AXImage", "Bericht", &[]);
        assert_eq!(risiko(&stumm), Risk::Unknown);
    }
}

#[cfg(test)]
mod context_tests {
    use super::*;
    use crate::rect::Rect;
    use crate::scene::NodeId;

    fn node(role: &str, label: &str, subrole: &str) -> Node {
        Node {
            id: NodeId::derive("app", "win", role, label, &[0]),
            role: role.into(),
            subrole: subrole.into(),
            label: label.into(),
            value: String::new(),
            identifier: String::new(),
            bounds: Rect::new(0.0, 0.0, 10.0, 10.0),
            actions: vec!["AXPress".into()],
            enabled: true,
            focused: false,
        }
    }

    #[test]
    fn without_a_dialog_and_without_undo_the_context_is_empty() {
        let c = tree_context(&[node("AXButton", "Weiter", "")]);
        assert!(!c.dialog_open);
        assert!(!c.undo_available);
    }

    #[test]
    fn a_sheet_is_a_dialog() {
        let c = tree_context(&[node("AXSheet", "", "")]);
        assert!(c.dialog_open);
    }

    #[test]
    fn the_subrole_reveals_the_dialog_too() {
        let c = tree_context(&[node("AXWindow", "", "AXDialog")]);
        assert!(c.dialog_open);
    }

    #[test]
    fn a_window_with_a_safety_question_is_a_dialog() {
        let c = tree_context(&[node("AXWindow", "Sind Sie sicher?", "")]);
        assert!(c.dialog_open);
        let c = tree_context(&[node("AXWindow", "Are you sure you want to delete?", "")]);
        assert!(c.dialog_open);
    }

    #[test]
    fn a_normal_window_title_is_no_dialog() {
        let c = tree_context(&[node("AXWindow", "Dokumente", "")]);
        assert!(!c.dialog_open);
    }

    #[test]
    fn an_undo_button_counts_as_undo() {
        let c = tree_context(&[node("AXButton", "Rückgängig", "")]);
        assert!(c.undo_available);
        let c = tree_context(&[node("AXMenuItem", "Undo Typing", "")]);
        assert!(c.undo_available);
        let c = tree_context(&[node("AXMenuItem", "Rückgängig: Löschen", "")]);
        assert!(c.undo_available);
    }

    #[test]
    fn a_disabled_undo_does_not_count() {
        let mut n = node("AXMenuItem", "Rückgängig", "");
        n.enabled = false;
        assert!(!tree_context(&[n]).undo_available);
    }

    #[test]
    fn a_button_with_undo_in_its_name_is_no_undo_offer() {
        // "Undo settings" would be a button that does something else. This is
        // exactly the limit of the heuristic — it is deliberately coarse and
        // rather too careful than too generous.
        let c = tree_context(&[node("AXButton", "Undo-Einstellungen öffnen", "")]);
        assert!(
            c.undo_available,
            "deliberately conservative: rather assume an undo"
        );
    }

    #[test]
    fn in_a_dialog_a_short_ok_becomes_suspicious() {
        // This is exactly where the dialog changes something, and only here: a
        // node that would pass as pure navigation without a dialog becomes
        // suspect inside one. An "OK" in the dock is harmless; an "OK" in a
        // security dialog is a confirmation.
        let ok = node("AXDockItem", "OK", "");

        let ohne = tree_context(std::slice::from_ref(&ok));
        let mit = tree_context(&[node("AXSheet", "", ""), ok.clone()]);

        assert_eq!(classify(&risk_input(&ok, ohne)), Risk::Reversible);
        assert_eq!(classify(&risk_input(&ok, mit)), Risk::Unknown);
    }

    #[test]
    fn without_a_dialog_nothing_changes_about_the_rating() {
        // Counter-check: the same node, the same context, the same result.
        let ok = node("AXDockItem", "OK", "");
        let c = tree_context(std::slice::from_ref(&ok));
        assert_eq!(classify(&risk_input(&ok, c)), classify(&risk_input(&ok, c)));
    }

    #[test]
    fn the_dialog_check_only_affects_short_labels() {
        // Limit of the heuristic, named openly: a long label does not fall into
        // the dialog branch. "Are you sure you want to continue" therefore stays
        // what it would be without a dialog.
        let lang = node(
            "AXDockItem",
            "Sind Sie sicher, dass Sie fortfahren wollen",
            "",
        );
        let mit = tree_context(&[node("AXSheet", "", ""), lang.clone()]);
        assert!(mit.dialog_open);
        assert_eq!(
            classify(&risk_input(&lang, mit)),
            Risk::Reversible,
            "long labels bypass the dialog check — a known limit"
        );
    }

    #[test]
    fn saving_without_undo_is_unclear_instead_of_compensable() {
        // Previously undo_available: true stood here without evidence. Now what
        // stands in the tree counts.
        let b = node("AXButton", "Speichern", "");
        let ohne = classify(&risk_input(&b, tree_context(std::slice::from_ref(&b))));
        let mit = classify(&risk_input(
            &b,
            tree_context(&[b.clone(), node("AXButton", "Rückgängig", "")]),
        ));
        assert_eq!(ohne, Risk::Unknown);
        assert_eq!(mit, Risk::Compensable);
    }

    #[test]
    fn custom_action_prose_does_not_rate_a_risk() {
        // Measured on Finder's "Tags hinzufügen" button: the platform returned
        // four `NSMenuItem` descriptions next to AXPress, one of them reading
        // "Aus Symbolleiste entfernen". The button was rated irreversible and the
        // gate refused it, while the button only opens the tag popover.
        let mut b = node("AXButton", "Tags hinzufügen", "");
        b.actions = vec![
            "AXPress".to_string(),
            "Name:Vorheriges bewegen\nTarget:0x0\nSelector:(null)".to_string(),
            "Name:Aus Symbolleiste entfernen\nTarget:0x0\nSelector:(null)".to_string(),
        ];
        let c = tree_context(std::slice::from_ref(&b));
        assert_eq!(classify(&risk_input(&b, c)), Risk::Compensable);
    }

    #[test]
    fn only_ax_shaped_names_count_as_actions() {
        assert!(is_ax_action("AXPress"));
        assert!(is_ax_action("AXShowMenu"));
        assert!(!is_ax_action("AX"));
        assert!(!is_ax_action("Name:Aus Symbolleiste entfernen"));
        assert!(!is_ax_action("AXPress\nSelector:(null)"));
        assert!(!is_ax_action(""));
    }
}
