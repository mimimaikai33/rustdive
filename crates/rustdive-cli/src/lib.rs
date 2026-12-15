//! RustDive als Bibliothek.
//!
//! Der Grund fuer diese Trennung ist nicht Ordnungsliebe: es gibt jetzt zwei
//! Programme, die denselben Code brauchen. `rustdive` ist das Werkzeug auf der
//! Kommandozeile, `RustDive` ist das Programm im App-Bundle. Nur letzteres hat
//! eine eigene Identitaet und damit eigene Berechtigungen — und nur ein
//! Programm kann der Hauptprogramm eines Bundles sein.
//!
//! Die Module liegen deshalb hier und nicht mehr im Programm: `crate::` zeigt
//! jetzt auf diese Bibliothek, und beide Programme benutzen dieselben.

pub mod bench;
pub mod cache;
pub mod doctor;
pub mod dump;
pub mod embed;
pub mod latency;
pub mod models;
pub mod net;
pub mod plan;
pub mod postcondition;
pub mod press;
pub mod probe;
pub mod replay;
pub mod run;
pub mod serve;
pub mod task;
pub mod watch;
