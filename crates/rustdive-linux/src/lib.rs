//! Linux-Backend.
//!
//! Existiert ab jetzt, damit `cargo check --target aarch64-unknown-linux-gnu`
//! in der CI laeuft und die DGX Spark nicht erst in Woche vier auffaellt.
//! Implementiert bewusst noch nichts: ein leeres Crate, das kompiliert, ist
//! ehrlicher als eine halbe AT-SPI-Anbindung.

use rustdive_core::{
    Action, ActionReceipt, InputSink, Platform, SceneSnapshot, SnapshotSource, SourceError,
};

pub struct LinuxSource;

impl SnapshotSource for LinuxSource {
    fn snapshot(&self) -> Result<SceneSnapshot, SourceError> {
        Err(SourceError::Unsupported(
            "AT-SPI2-Snapshot ist auf Linux noch nicht implementiert",
        ))
    }
}

pub struct LinuxSink;

impl InputSink for LinuxSink {
    fn perform(&self, _action: &Action) -> Result<ActionReceipt, SourceError> {
        Err(SourceError::Unsupported(
            "Eingabe-Injektion ist auf Linux noch nicht implementiert (libei/Portal)",
        ))
    }

    fn cancel(&self) {}
}

pub fn platform() -> Platform {
    Platform::Linux
}
