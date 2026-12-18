//! Windows backend.
//!
//! The scaffold exists so the platform boundary is real on all three targets
//! the core names: UI Automation is the snapshot source, SendInput the input
//! sink. Deliberately implements nothing yet — an honest `Unsupported` beats
//! a half-working binding.

use rustdive_core::{
    Action, ActionReceipt, InputSink, Platform, SceneSnapshot, SnapshotSource, SourceError,
};

pub struct WindowsSource;

impl SnapshotSource for WindowsSource {
    fn snapshot(&self) -> Result<SceneSnapshot, SourceError> {
        Err(SourceError::Unsupported(
            "UI Automation snapshot is not implemented on Windows yet",
        ))
    }
}

pub struct WindowsSink;

impl InputSink for WindowsSink {
    fn perform(&self, _action: &Action) -> Result<ActionReceipt, SourceError> {
        Err(SourceError::Unsupported(
            "SendInput injection is not implemented on Windows yet",
        ))
    }

    fn cancel(&self) {}
}

pub fn platform() -> Platform {
    Platform::Windows
}
