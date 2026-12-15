//! Szenen-Snapshot, Knoten-IDs und das versionierte Hash-Schema.
//!
//! Der Hash ist der Vertrag des ganzen Systems. Es gibt zwei, und sie
//! beantworten verschiedene Fragen:
//!
//! - `hash` — ist der Zustand *identisch*? Grundlage fuer `replay`.
//! - `intent` — ist der *Bedienzustand* gleich, obwohl sich Pixel bewegt
//!   haben? Grundlage fuer Pfad 0 (Makro). Ein Scroll verschiebt jede Zeile;
//!   ein exakter Hash traefe dann nie, und der Makro-Cache waere wertlos.

use serde::{Deserialize, Serialize};

use crate::Platform;
use crate::rect::{Rect, Scale};

/// Schema-Version des Snapshots. Erhoehen, sobald sich etwas am Hash aendert.
pub const SCHEMA_VERSION: u16 = 2;

/// Rasterweite fuer den Intent-Hash, in physischen Pixeln. Ein Knoten, der
/// sich innerhalb einer Rasterzelle verschiebt, gilt als unveraendert.
const INTENT_GRID: f64 = 64.0;

/// Stabile Identitaet eines UI-Knotens.
///
/// Abgeleitet aus (Bundle, Fenster, Rolle, Label, Pfad). `path` ist der Weg
/// ueber die Geschwisterindizes von der Wurzel — **kein** laufender Zaehler.
/// Der Unterschied ist der zwischen einem Cache, der haelt, und einem, der
/// still danebengreift: ein Tooltip, der vorne einfuegt, verschiebt bei einem
/// Zaehler alle gleichnamigen Knoten, beim Pfad nur die Geschwister.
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

/// Ein Knoten des Accessibility-Trees.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Node {
    pub id: NodeId,
    pub role: String,
    pub subrole: String,
    pub label: String,
    pub value: String,
    /// `AXIdentifier` — der einzige billige stabile Anker, den AppKit und
    /// Chromium beide liefern.
    pub identifier: String,
    /// `bounds` in physischen Pixeln.
    pub bounds: Rect,
    pub actions: Vec<String>,
    /// `AXEnabled`. Ein deaktivierter Button ist ein stiller No-Op — ohne
    /// dieses Feld merkt man es erst am ausbleibenden Effekt.
    pub enabled: bool,
    pub focused: bool,
}

impl Node {
    /// Kann man darauf klicken? Nicht jede Rolle mit Aktionen ist ein Ziel.
    pub fn is_target(&self) -> bool {
        self.enabled && !self.actions.is_empty() && self.bounds.area() > 0.0
    }

    pub fn role_short(&self) -> &str {
        self.role.strip_prefix("AX").unwrap_or(&self.role)
    }
}

/// Aufloesung und Skalierung des Displays, auf dem aufgenommen wurde.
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

/// Ein vollstaendiger Zustand des Bildschirms zu einem Zeitpunkt.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SceneSnapshot {
    pub platform: Platform,
    pub display: Option<DisplayInfo>,
    /// Nach `NodeId` sortiert, damit die Reihenfolge nicht vom Tree-Walk
    /// abhaengt und der Hash deterministisch bleibt.
    pub nodes: Vec<Node>,
    /// Der Baum ist unvollstaendig: abgeschnitten, oder ein Element ist
    /// waehrend des Walks gestorben. Ein degradierter Snapshot darf nie als
    /// Grundlage fuer ein Makro dienen — sonst meldet der Hash gruen, obwohl
    /// die halbe Oberflaeche fehlt.
    pub degraded: bool,
    pub hash: [u8; 32],
    pub intent: [u8; 32],
}

impl SceneSnapshot {
    /// Baut einen Snapshot und versiegelt ihn mit beiden Hashes.
    pub fn seal(platform: Platform, display: Option<DisplayInfo>, nodes: Vec<Node>) -> Self {
        Self::seal_with(platform, display, nodes, false)
    }

    /// Wie `seal`, aber mit bekanntem Erfassungszustand. `degraded = true`
    /// geht in den exakten Hash ein, damit ein unvollstaendiger Baum niemals
    /// mit einem vollstaendigen verwechselt wird.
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

    /// Alle Knoten, die eine Aktion tragen. Das ist die Menge, ueber die
    /// Pfad 1 rankt.
    pub fn actionable(&self) -> impl Iterator<Item = &Node> {
        self.nodes.iter().filter(|n| !n.actions.is_empty())
    }

    /// Nur die Knoten, die als Klickziel taugen: aktiviert, mit Aktion,
    /// mit Flaeche.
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

/// Merkle ueber die Kette der Zielknoten: Rollen, Labels, Identifier und
/// grob gerasterte Positionen. Absichtlich ohne `value` — ein blinkender
/// Cursor oder eine laufende Uhr soll ein Makro nicht invalidieren.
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
        // floor statt round: eine Zelle hat damit eine feste linke Kante,
        // und ob ein Knoten in ihr liegt, ist aus der Position allein
        // vorhersagbar. Mit round haengt es davon ab, auf welcher Seite der
        // Knopf relativ zur halben Zelle sitzt — und ein Makro greift scheinbar
        // zufaellig.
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
    fn hash_ist_reihenfolge_unabhaengig() {
        let a = node(
            "button",
            "Speichern",
            &[1],
            Rect::new(10.0, 20.0, 30.0, 40.0),
        );
        let b = node(
            "button",
            "Abbrechen",
            &[2],
            Rect::new(50.0, 60.0, 70.0, 80.0),
        );
        let s1 = SceneSnapshot::seal(Platform::MacOs, None, vec![a.clone(), b.clone()]);
        let s2 = SceneSnapshot::seal(Platform::MacOs, None, vec![b, a]);
        assert_eq!(s1.hash, s2.hash);
        assert_eq!(s1.intent, s2.intent);
    }

    #[test]
    fn hash_enthaelt_die_plattform() {
        let n = node("button", "OK", &[0], Rect::new(0.0, 0.0, 10.0, 10.0));
        let mac = SceneSnapshot::seal(Platform::MacOs, None, vec![n.clone()]);
        let lin = SceneSnapshot::seal(Platform::Linux, None, vec![n]);
        assert_ne!(mac.hash, lin.hash);
        assert_ne!(mac.intent, lin.intent);
    }

    #[test]
    fn subpixel_zittern_aendert_keinen_hash() {
        let a = node("button", "OK", &[0], Rect::new(10.2, 20.2, 30.0, 30.0));
        let b = node("button", "OK", &[0], Rect::new(10.4, 20.4, 30.0, 30.0));
        let s1 = SceneSnapshot::seal(Platform::MacOs, None, vec![a]);
        let s2 = SceneSnapshot::seal(Platform::MacOs, None, vec![b]);
        assert_eq!(s1.hash, s2.hash);
    }

    #[test]
    fn label_aenderung_aendert_den_hash() {
        let a = node("button", "Speichern", &[0], Rect::new(0.0, 0.0, 10.0, 10.0));
        let b = node(
            "button",
            "Gespeichert",
            &[0],
            Rect::new(0.0, 0.0, 10.0, 10.0),
        );
        let s1 = SceneSnapshot::seal(Platform::MacOs, None, vec![a]);
        let s2 = SceneSnapshot::seal(Platform::MacOs, None, vec![b]);
        assert_ne!(s1.hash, s2.hash);
        assert_ne!(s1.intent, s2.intent);
    }

    #[test]
    fn kleiner_scroll_haelt_den_intent_stabil() {
        // 20 px Verschiebung innerhalb derselben Rasterzelle: der exakte Hash
        // kippt, der Intent-Hash nicht.
        // Zelle 4 sind y 256..320. Beide Mittelpunkte (272 und 287) liegen
        // darin, also darf der Intent-Hash nicht kippen.
        let a = node(
            "button",
            "Weiter",
            &[0],
            Rect::new(100.0, 260.0, 80.0, 24.0),
        );
        let b = node(
            "button",
            "Weiter",
            &[0],
            Rect::new(100.0, 275.0, 80.0, 24.0),
        );
        let s1 = SceneSnapshot::seal(Platform::MacOs, None, vec![a]);
        let s2 = SceneSnapshot::seal(Platform::MacOs, None, vec![b]);
        assert_ne!(s1.hash, s2.hash, "exakter Hash muss die Bewegung sehen");
        assert_eq!(s1.intent, s2.intent, "Intent-Hash darf sie ignorieren");
    }

    #[test]
    fn rastergrenze_kippt_den_intent_bewusst() {
        // Ueber eine Zellgrenze hinweg greift das Makro nicht mehr. Das ist
        // gewollt: ein Miss kostet einen Pfad-1-Schritt, nicht die Korrektheit.
        let a = node(
            "button",
            "Weiter",
            &[0],
            Rect::new(100.0, 300.0, 80.0, 24.0),
        );
        let b = node(
            "button",
            "Weiter",
            &[0],
            Rect::new(100.0, 420.0, 80.0, 24.0),
        );
        let s1 = SceneSnapshot::seal(Platform::MacOs, None, vec![a]);
        let s2 = SceneSnapshot::seal(Platform::MacOs, None, vec![b]);
        assert_ne!(s1.intent, s2.intent);
    }

    #[test]
    fn grosser_sprung_kippt_den_intent() {
        let a = node(
            "button",
            "Weiter",
            &[0],
            Rect::new(100.0, 300.0, 80.0, 24.0),
        );
        let b = node(
            "button",
            "Weiter",
            &[0],
            Rect::new(100.0, 700.0, 80.0, 24.0),
        );
        let s1 = SceneSnapshot::seal(Platform::MacOs, None, vec![a]);
        let s2 = SceneSnapshot::seal(Platform::MacOs, None, vec![b]);
        assert_ne!(s1.intent, s2.intent);
    }

    #[test]
    fn deaktivierter_knoten_ist_kein_ziel_und_zaehlt_nicht_im_intent() {
        let mut a = node("button", "Senden", &[0], Rect::new(0.0, 0.0, 10.0, 10.0));
        a.enabled = false;
        let s = SceneSnapshot::seal(Platform::MacOs, None, vec![a]);
        assert_eq!(s.targets().count(), 0);
        // Actions sind noch da, actionable bleibt also nicht leer.
        assert_eq!(s.actionable().count(), 1);
    }

    #[test]
    fn pfad_statt_zaehler_haelt_ids_bei_einfuegung_stabil() {
        let before = NodeId::derive("app", "win", "button", "OK", &[2, 1]);
        let after = NodeId::derive("app", "win", "button", "OK", &[2, 1]);
        assert_eq!(before, after);
        let shifted = NodeId::derive("app", "win", "button", "OK", &[3, 1]);
        assert_ne!(before, shifted);
    }

    #[test]
    fn fenster_scope_trennt_gleiche_knoten() {
        let a = NodeId::derive("app", "win:1", "button", "OK", &[0]);
        let b = NodeId::derive("app", "win:2", "button", "OK", &[0]);
        assert_ne!(a, b);
    }

    #[test]
    fn display_geht_in_den_hash_ein() {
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
