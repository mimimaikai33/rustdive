//! The two seams to the platform.
//!
//! There is nothing more: `SnapshotSource` delivers the state, `InputSink`
//! acts. Everything else is deliberately not abstracted — a third abstraction
//! would be a bet on a future we do not know.

use serde::{Deserialize, Serialize};

use crate::scene::{NodeId, SceneSnapshot};

/// Why a platform operation did not work.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SourceError {
    /// Not (yet) implemented on this platform.
    Unsupported(&'static str),
    /// The TCC permission is missing.
    PermissionDenied(&'static str),
    /// The call ran into an operating system error.
    Os(String),
}

impl std::fmt::Display for SourceError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SourceError::Unsupported(what) => write!(f, "unsupported: {what}"),
            SourceError::PermissionDenied(what) => write!(f, "permission missing: {what}"),
            SourceError::Os(msg) => write!(f, "operating system: {msg}"),
        }
    }
}

impl std::error::Error for SourceError {}

/// Delivers the current screen state.
pub trait SnapshotSource {
    fn snapshot(&self) -> Result<SceneSnapshot, SourceError>;
}

/// An intent that is to be carried out.
///
/// The agent delivers intents with a target selector, not pixel coordinates.
/// That is the precondition for the gate being able to check in constant time
/// and for a node that moves still being hit.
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
    /// Irreversible actions need a preview and a hold confirmation.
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

/// What was observed after an action.
///
/// `postcondition_ok` is the postcondition declared beforehand, checked against
/// the fresh state. The visibility in the overlay hangs on exactly this: green
/// or red, per step, without a model call.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ActionReceipt {
    pub postcondition_ok: bool,
    pub observed_hash: [u8; 32],
    pub elapsed_ms: f64,
}

/// Carries out intents.
pub trait InputSink {
    fn perform(&self, action: &Action) -> Result<ActionReceipt, SourceError>;

    /// Aborts a running sequence. Has to take effect in under 10 ms.
    fn cancel(&self);
}
