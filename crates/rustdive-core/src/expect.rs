//! Was nach einem Schritt zu sehen sein muss.
//!
//! Der Unterschied zu `postcondition` ist der zwischen einer Behauptung und
//! einer Beobachtung. Dort wird gemessen, ob sich etwas bewegt hat — fuer
//! einen Einzelakt genuegt das. Verkettet man Schritte, ist es zu wenig: ein
//! Klick, der das falsche Menue oeffnet, bewegt den Baum ebenfalls, und der
//! naechste Schritt baut dann auf einem Zustand auf, den niemand wollte. Der
//! erste falsche Schritt vergiftet alle folgenden, und weil er "bewegt" war,
//! meldet ihn auch noch jeder Bericht als Erfolg.
//!
//! Ein `Expect` sagt **vorher**, was hinterher dastehen soll. Er wird gesetzt,
//! bevor gehandelt wird, und danach gegen den neuen Baum geprueft. Damit ist
//! eine Kette von Schritten pruefbar, ohne dass irgendwo ein Modell beteiligt
//! waere — die Pruefung ist ein Blick in Daten, die ohnehin schon gelesen
//! wurden.
//!
//! Was ein `Expect` nicht ist: ein Beweis, dass die Handlung richtig war. Er
//! sagt nur, ob der Zustand der erwartete ist. Ein falscher Schritt, der
//! zufaellig genau diesen Zustand herstellt, besteht ihn. Das ist die Grenze
//! und der Grund, warum daneben die Rohsignale aus `postcondition` weiter
//! mitgeschrieben werden.
//!
//! Die Typen standen vorher als `Guard` in `rustdive-policy`, in einem Crate,
//! der nirgends eingebunden war. Ein Praedikat ohne Aufrufer ist keine
//! Faehigkeit, sondern eine Absicht — es gehoert dorthin, wo es geprueft wird.
//! Aus `Guard` wird deshalb `Expect`, aus `Context` `ExpectContext`; Letzteres
//! nur, weil `TreeContext` in `gate` bereits etwas anderes bedeutet und zwei
//! Typen namens `Context` im selben Crate eine Falle waeren.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::scene::{NodeId, SceneSnapshot};

/// Eine Bedingung an einen Zustand, die im Baum selbst geprueft wird.
///
/// Alle Varianten sind bewusst billig: Hash-Vergleich, Mengen-Test,
/// Zaehler-Bereich. Nichts davon braucht einen Modellaufruf, eine
/// Node-ID-Suche ueber die AX-API oder eine Allokation mehr als die zwei
/// Karten, die `ExpectContext::build` ohnehin anlegt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Expect {
    /// Der Zustand ist exakt derselbe wie beim Aufnehmen.
    ExactHash([u8; 32]),
    /// Der *Bedienzustand* ist derselbe, obwohl sich Pixel bewegt haben.
    /// Das ist die Erwartung, die einen Scroll ueberlebt.
    IntentHash([u8; 32]),
    /// Ein bestimmter Knoten ist da (z. B. "der Dialog ist offen").
    NodePresent(NodeId),
    /// Ein bestimmter Knoten ist weg (z. B. "der Dialog ist geschlossen").
    NodeAbsent(NodeId),
    /// Die Anzahl Knoten einer Rolle liegt im Bereich. Fuer "3 Ergebnisse
    /// statt 0" oder "Tabellenzahl hat sich geaendert".
    RoleCount { role: String, min: u16, max: u16 },
    /// Eine Rolle hat den Fokus. Die billigste Erwartung fuer Tastatureingaben.
    FocusedRole(String),
}

/// Vorberechneter Blick auf einen Snapshot. Wird EINMAL pro Zustand gebaut
/// und dann von allen Erwartungen geteilt.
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
    /// Haelt die Bedingung gegen einen vorbereiteten Kontext?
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

    /// Haelt die Bedingung gegen einen ganzen Snapshot?
    ///
    /// Baut den Kontext selbst. Fuer eine einzelne Erwartung ist das die
    /// bequeme Form; wer mehrere prueft, baut den Kontext einmal und ruft
    /// `holds` — sonst entstehen je Bedingung zwei Karten ueber den Baum.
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
    fn exakte_erwartung_greift_nur_bei_gleichem_zustand() {
        let s = snapshot(vec![node("AXButton", "Weiter", &[0], 10.0, false)]);
        let expect = Expect::ExactHash(s.hash);
        assert!(expect.holds_snapshot(&s));

        let other = snapshot(vec![node("AXButton", "Zurueck", &[0], 10.0, false)]);
        assert!(!expect.holds_snapshot(&other));
    }

    #[test]
    fn intent_erwartung_ueberlebt_einen_scroll() {
        let before = snapshot(vec![node("AXButton", "Weiter", &[0], 100.0, false)]);
        let after = snapshot(vec![node("AXButton", "Weiter", &[0], 120.0, false)]);
        assert_ne!(before.hash, after.hash, "exakter Hash muss kippen");

        let expect = Expect::IntentHash(before.intent);
        assert!(
            expect.holds_snapshot(&after),
            "Intent-Erwartung muss einen Scroll ueberleben"
        );
    }

    #[test]
    fn node_present_und_absent() {
        let n = node("AXButton", "Loeschen", &[0], 10.0, false);
        let s = snapshot(vec![n.clone()]);

        assert!(Expect::NodePresent(n.id).holds_snapshot(&s));
        assert!(!Expect::NodeAbsent(n.id).holds_snapshot(&s));

        let empty = snapshot(vec![]);
        assert!(!Expect::NodePresent(n.id).holds_snapshot(&empty));
        assert!(Expect::NodeAbsent(n.id).holds_snapshot(&empty));
    }

    #[test]
    fn role_count_und_fokus() {
        let s = snapshot(vec![
            node("AXTextField", "", &[0], 10.0, true),
            node("AXButton", "OK", &[1], 10.0, false),
            node("AXButton", "Abbrechen", &[2], 10.0, false),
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

    /// Der Fall, um den es beim Umbau geht: der Baum hat sich bewegt, die
    /// Erwartung ist trotzdem nicht eingetreten. Genau hier haette die alte
    /// Nachbedingung gruen gemeldet.
    #[test]
    fn bewegter_baum_ist_keine_erfuellte_erwartung() {
        let weiter = node("AXButton", "Weiter", &[0], 10.0, false);
        let before = snapshot(vec![weiter.clone()]);
        // Ein Knoten kommt dazu: der Bedienzustand ist ein anderer, der
        // gedrueckte Knopf ist es nicht.
        let after = snapshot(vec![
            weiter.clone(),
            node("AXButton", "Neu", &[1], 10.0, false),
        ]);
        assert_ne!(before.intent, after.intent, "der Baum hat sich bewegt");

        let erwartet = Expect::NodeAbsent(weiter.id);
        assert!(
            !erwartet.holds_snapshot(&after),
            "der Knoten ist noch da, die Erwartung darf nicht halten"
        );
    }
}
