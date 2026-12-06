//! The engine behind Norrlog: feed it an EverQuest log a line at a time and
//! ask it what happened.
//!
//! [`norrlog_core`] turns a line into an [`Event`](norrlog_core::Event) and
//! keeps the separate trackers (fights, experience, tasks, lockouts and so
//! on). This crate wires them together into one [`Engine`], the same one the
//! Norrlog daemon runs, so that anything else reading the same logs gets the
//! same answers.

mod engine;
pub mod record;
pub mod stored;

pub use engine::*;
