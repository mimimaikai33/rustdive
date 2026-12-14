//! Szenen-Snapshot, Knoten-IDs und das versionierte Hash-Schema.
//!
//! Der Hash ist der Vertrag des ganzen Systems: Pfad 0 (Makro) darf nur
//! ausgefuehrt werden, wenn der Hash des aktuellen Zustands zu dem passt, unter
//! dem die Trajektorie aufgenommen wurde. Aendert sich das Schema, sind alle
//! vorhandenen Trajektorien ungueltig — deshalb traegt der Hash seine Version
//! und die Plattform mit.

use serde::{Deserialize, Serialize};

use crate::Platform;
use crate::rect::{Rect, Scale};

/// Schema-Version des Snapshots. Erhoehen, sobald sich etwas am Hash aendert.
pub const SCHEMA_VERSION: u16 = 1;

/// Stabile Identitaet eines UI-Knotens.
///
/// Abgeleitet aus (Bundle, Rolle, Label, Pfadindex) und **nicht** aus der
/// Position: ein Knoten, der sich um 2 px verschiebt, soll dieselbe ID
/// behalten, sonst greift kein Makro-Cache und kein Replay.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct NodeId(pub u64);

impl NodeId {
    pub fn derive(bundle: &str, role: &str, label: &str, path: u32) -> Self {
        let mut h = blake3::Hasher::new();
        h.update(b"node.v1\0");
        h.update(bundle.as_bytes());
        h.update(b"\0");
        h.update(role.as_bytes());
        h.update(b"\0");
        h.update(label.as_bytes());
        h.update(b"\0");
        h.update(&path.to_le_bytes());
        let out = h.finalize();
        let mut buf = [0u8; 8];
        buf.copy_from_slice(&out.as_bytes()[..8]);
        NodeId(u64::from_le_bytes(buf))
    }

    pub fn short(&self) -> String {
        format!("{:08x}", (self.0 >> 32) as u32)
    }
}

/// Ein Knoten des Accessibility-Trees, so wie ihn das Modell und die
/// Heuristik zu sehen bekommen. `bounds` in physischen Pixeln.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Node {
    pub id: NodeId,
    pub role: String,
    pub label: String,
    pub value: String,
    pub bounds: Rect,
    pub actions: Vec<String>,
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
    pub hash: [u8; 32],
}

impl SceneSnapshot {
    /// Baut einen Snapshot und versiegelt ihn mit dem kanonischen Hash.
    pub fn seal(platform: Platform, display: Option<DisplayInfo>, mut nodes: Vec<Node>) -> Self {
        nodes.sort_by_key(|n| n.id);
        nodes.dedup_by_key(|n| n.id);
        let hash = canonical_hash(platform, display, &nodes);
        Self {
            platform,
            display,
            nodes,
            hash,
        }
    }

    pub fn hash_hex(&self) -> String {
        self.hash.iter().map(|b| format!("{b:02x}")).collect()
    }

    pub fn hash_short(&self) -> String {
        self.hash_hex()[..16].to_string()
    }

    /// Nur die Knoten, die ueberhaupt eine Aktion tragen. Das ist die Menge,
    /// ueber die Pfad 1 rankt — meist 5-15 % des Baums.
    pub fn actionable(&self) -> impl Iterator<Item = &Node> {
        self.nodes.iter().filter(|n| !n.actions.is_empty())
    }
}

fn canonical_hash(platform: Platform, display: Option<DisplayInfo>, nodes: &[Node]) -> [u8; 32] {
    let mut h = blake3::Hasher::new();
    h.update(b"snapshot.v");
    h.update(&SCHEMA_VERSION.to_le_bytes());
    h.update(b"\0");
    h.update(platform.tag().as_bytes());
    h.update(b"\0");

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
        h.update(n.role.as_bytes());
        h.update(b"\0");
        h.update(n.label.as_bytes());
        h.update(b"\0");
        h.update(n.value.as_bytes());
        h.update(b"\0");
        for c in n.bounds.quantized() {
            h.update(&c.to_le_bytes());
        }
        for a in &n.actions {
            h.update(a.as_bytes());
            h.update(b"\0");
        }
        h.update(b"\n");
    }

    *h.finalize().as_bytes()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rect::Rect;

    fn node(role: &str, label: &str, path: u32, bounds: Rect) -> Node {
        Node {
            id: NodeId::derive("com.example", role, label, path),
            role: role.into(),
            label: label.into(),
            value: String::new(),
            bounds,
            actions: vec!["AXPress".into()],
        }
    }

    #[test]
    fn hash_ist_reihenfolge_unabhaengig() {
        let a = node("button", "Speichern", 1, Rect::new(1.0, 2.0, 3.0, 4.0));
        let b = node("button", "Abbrechen", 2, Rect::new(5.0, 6.0, 7.0, 8.0));
        let s1 = SceneSnapshot::seal(Platform::MacOs, None, vec![a.clone(), b.clone()]);
        let s2 = SceneSnapshot::seal(Platform::MacOs, None, vec![b, a]);
        assert_eq!(s1.hash, s2.hash);
    }

    #[test]
    fn hash_enthaelt_die_plattform() {
        let n = node("button", "OK", 0, Rect::new(0.0, 0.0, 10.0, 10.0));
        let mac = SceneSnapshot::seal(Platform::MacOs, None, vec![n.clone()]);
        let lin = SceneSnapshot::seal(Platform::Linux, None, vec![n]);
        assert_ne!(mac.hash, lin.hash);
    }

    #[test]
    fn subpixel_zittern_aendert_den_hash_nicht() {
        let a = node("button", "OK", 0, Rect::new(10.2, 20.2, 30.0, 30.0));
        let b = node("button", "OK", 0, Rect::new(10.4, 20.4, 30.0, 30.0));
        let s1 = SceneSnapshot::seal(Platform::MacOs, None, vec![a]);
        let s2 = SceneSnapshot::seal(Platform::MacOs, None, vec![b]);
        assert_eq!(s1.hash, s2.hash);
    }

    #[test]
    fn label_aenderung_aendert_den_hash() {
        let a = node("button", "Speichern", 0, Rect::new(0.0, 0.0, 10.0, 10.0));
        let b = node("button", "Gespeichert", 0, Rect::new(0.0, 0.0, 10.0, 10.0));
        let s1 = SceneSnapshot::seal(Platform::MacOs, None, vec![a]);
        let s2 = SceneSnapshot::seal(Platform::MacOs, None, vec![b]);
        assert_ne!(s1.hash, s2.hash);
    }

    #[test]
    fn display_geht_in_den_hash_ein() {
        let n = node("button", "OK", 0, Rect::new(0.0, 0.0, 10.0, 10.0));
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
