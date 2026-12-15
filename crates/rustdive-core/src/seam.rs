//! Die beiden Seams zur Plattform.
//!
//! Mehr gibt es nicht: `SnapshotSource` liefert den Zustand, `InputSink`
//! fuehrt aus. Alles andere ist bewusst nicht abstrahiert — eine dritte
//! Abstraktion waere eine Wette auf eine Zukunft, die wir nicht kennen.

use serde::{Deserialize, Serialize};

use crate::scene::{NodeId, SceneSnapshot};

/// Warum eine Plattformoperation nicht ging.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SourceError {
    /// Auf dieser Plattform (noch) nicht implementiert.
    Unsupported(&'static str),
    /// Die TCC-Berechtigung fehlt.
    PermissionDenied(&'static str),
    /// Der Aufruf lief in einen Fehler des Betriebssystems.
    Os(String),
}

impl std::fmt::Display for SourceError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SourceError::Unsupported(what) => write!(f, "nicht unterstuetzt: {what}"),
            SourceError::PermissionDenied(what) => write!(f, "Berechtigung fehlt: {what}"),
            SourceError::Os(msg) => write!(f, "Betriebssystem: {msg}"),
        }
    }
}

impl std::error::Error for SourceError {}

/// Liefert den aktuellen Bildschirmzustand.
pub trait SnapshotSource {
    fn snapshot(&self) -> Result<SceneSnapshot, SourceError>;
}

/// Eine Absicht, die ausgefuehrt werden soll.
///
/// Der Agent liefert Absichten mit Ziel-Selektor, keine Pixelkoordinaten.
/// Das ist die Voraussetzung dafuer, dass das Gate in konstanter Zeit pruefen
/// kann und dass ein Knoten, der sich verschiebt, trotzdem getroffen wird.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum Action {
    Click {
        target: NodeId,
    },
    Type {
        target: Option<NodeId>,
        text: String,
    },
    Key {
        chord: String,
    },
    Scroll {
        target: NodeId,
        dy: i32,
    },
}

impl Action {
    /// Irreversible Aktionen brauchen Preview und Halte-Bestaetigung.
    pub fn is_irreversible(&self) -> bool {
        match self {
            Action::Key { chord } => {
                let c = chord.to_ascii_lowercase();
                c.contains("cmd+delete") || c.contains("cmd+backspace")
            }
            _ => false,
        }
    }
}

/// Was nach einer Aktion beobachtet wurde.
///
/// `postcondition_ok` ist die vorher deklarierte Nachbedingung, geprueft
/// gegen den frischen Zustand. Genau daran haengt die Sichtbarkeit im
/// Overlay: gruen oder rot, pro Schritt, ohne Modellaufruf.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ActionReceipt {
    pub postcondition_ok: bool,
    pub observed_hash: [u8; 32],
    pub elapsed_ms: f64,
}

/// Fuehrt Absichten aus.
pub trait InputSink {
    fn perform(&self, action: &Action) -> Result<ActionReceipt, SourceError>;

    /// Bricht eine laufende Sequenz ab. Muss in unter 10 ms greifen.
    fn cancel(&self);
}
