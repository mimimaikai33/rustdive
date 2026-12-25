//! RustDive as a library.
//!
//! The reason for this split is not tidiness: two programs now need the same
//! code. `rustdive` is the command line tool, `RustDive` is the program inside
//! the app bundle. Only the latter has its own identity and therefore its own
//! permissions — and only one program can be the main program of a bundle.
//!
//! The modules therefore live here instead of in the program: `crate::` now
//! points at this library, and both programs use the same one.

pub mod adapter;
pub mod bench;
pub mod cache;
pub mod chat;
pub mod config;
pub mod doctor;
pub mod dump;
pub mod embed;
pub mod fastpath;
pub mod guard;
pub mod intent;
pub mod jobs;
pub mod keychain;
pub mod latency;
pub mod live;
pub mod llm;
pub mod mail;
pub mod models;
pub mod native;
pub mod net;
pub mod plan;
pub mod planner;
pub mod pointer;
pub mod postcondition;
pub mod press;
pub mod probe;
pub mod rate;
pub mod read_ahead;
pub mod relay;
pub mod replay;
pub mod run;
pub mod safety;
pub mod say;
pub mod see;
pub mod serve;
pub mod session;
pub mod skills;
mod store;
pub mod stream;
pub mod task;
pub mod text;
pub mod voice;
pub mod watch;
pub mod workflows;
