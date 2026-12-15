//! Linux backend.
//!
//! It exists from now on so that `cargo check --target aarch64-unknown-linux-gnu`
//! runs in CI and the DGX Spark does not only show up in week four.
//! Deliberately implements nothing yet: an empty crate that compiles is more
//! honest than half an AT-SPI binding.

use rustdive_core::{
    Action, ActionReceipt, InputSink, Platform, SceneSnapshot, SnapshotSource, SourceError,
};

pub struct LinuxSource;

impl SnapshotSource for LinuxSource {
    fn snapshot(&self) -> Result<SceneSnapshot, SourceError> {
        Err(SourceError::Unsupported(
            "AT-SPI2 snapshot is not implemented on Linux yet",
        ))
    }
}

pub struct LinuxSink;

impl InputSink for LinuxSink {
    fn perform(&self, _action: &Action) -> Result<ActionReceipt, SourceError> {
        Err(SourceError::Unsupported(
            "Input injection is not implemented on Linux yet (libei/Portal)",
        ))
    }

    fn cancel(&self) {}
}

pub fn platform() -> Platform {
    Platform::Linux
}
