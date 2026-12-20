//! Platform-independent core of RustDive.
//!
//! Everything that affects the hash lives here: the coordinate space, node IDs,
//! the snapshot schema and the two seams to the platform. Deliberately free of
//! Objective-C and libc links, so the same code builds on macOS and on
//! aarch64 Linux.

pub mod clocks;
pub mod expect;
pub mod gate;
pub mod journal;
pub mod kill;
pub mod policy;
pub mod rect;
pub mod scene;
pub mod seam;
pub mod vector;

pub use expect::{Expect, ExpectContext};
pub use gate::{
    Decision, Risk, RiskInput, TRIGGER_ACTIONS, TreeContext, classify, decide, decide_with,
    decide_with_policy, may_speculate, risk_input, tree_context,
};
pub use journal::{Broken, Entry, Journal, Kind};
pub use kill::{ESCAPE_WINDOW, EVENT_TAG, InputArbiter, KillSwitch, Origin, StopReason};
pub use policy::Policy;
pub use rect::{Point, Rect, Scale};
pub use scene::{DisplayInfo, Node, NodeId, SCHEMA_VERSION, SceneSnapshot};
pub use seam::{Action, ActionReceipt, InputSink, SnapshotSource, SourceError};
pub use vector::{Confidence, Embedding, Scored, Thresholds, assess, cosine, rank};

/// Where the data came from.
///
/// Goes into the snapshot hash. Without this tag, trajectories from two
/// platforms would count as identical as soon as their bounding boxes happen
/// to match — and the CI on a second host would silently drift instead of
/// failing.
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
