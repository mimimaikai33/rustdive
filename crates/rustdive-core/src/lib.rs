//! Plattformunabhaengiger Kern von rustdive.
//!
//! Hier liegt alles, was den Hash beeinflusst: Koordinatenraum, Knoten-IDs,
//! das Snapshot-Schema und die beiden Seams zur Plattform. Bewusst frei von
//! Objective-C- und libc-Links, damit derselbe Code auf macOS und auf
//! aarch64-Linux baut.

pub mod clocks;
pub mod expect;
pub mod gate;
pub mod journal;
pub mod kill;
pub mod rect;
pub mod scene;
pub mod seam;
pub mod vector;

pub use expect::{Expect, ExpectContext};
pub use gate::{
    Decision, Risk, RiskInput, TreeContext, classify, decide, may_speculate, risk_input,
    tree_context,
};
pub use journal::{Broken, Entry, Journal, Kind};
pub use kill::{ESCAPE_WINDOW, EVENT_TAG, InputArbiter, KillSwitch, Origin, StopReason};
pub use rect::{Point, Rect, Scale};
pub use scene::{DisplayInfo, Node, NodeId, SCHEMA_VERSION, SceneSnapshot};
pub use seam::{Action, ActionReceipt, InputSink, SnapshotSource, SourceError};
pub use vector::{Confidence, Embedding, Scored, Thresholds, assess, cosine, rank};

/// Herkunft der Daten.
///
/// Geht in den Snapshot-Hash ein. Ohne diesen Tag wuerden Trajektorien von
/// zwei Plattformen als identisch gelten, sobald ihre Bounding-Boxen zufaellig
/// gleich sind — und die CI auf einem zweiten Host wuerde stillschweigend
/// abweichen statt zu scheitern.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum Platform {
    MacOs,
    Linux,
    Windows,
}

impl Platform {
    pub const fn tag(self) -> &'static str {
        match self {
            Platform::MacOs => "macos",
            Platform::Linux => "linux",
            Platform::Windows => "windows",
        }
    }

    pub fn current() -> Self {
        #[cfg(target_os = "macos")]
        {
            Platform::MacOs
        }
        #[cfg(target_os = "linux")]
        {
            Platform::Linux
        }
        #[cfg(target_os = "windows")]
        {
            Platform::Windows
        }
        #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
        {
            Platform::Linux
        }
    }
}
