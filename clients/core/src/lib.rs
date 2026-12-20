//! Shared core of the Freefall Windows and Linux clients.
//!
//! Everything here is OS-neutral and runs on any machine: the wire protocol,
//! the session, the command grammar and event planning, the safety and
//! privacy rules, and fake OS backends. The `freefall-windows` and
//! `freefall-linux` crates add the real capture, accessibility and input
//! backends behind the traits in [`backend`].

pub mod activity;
pub mod backend;
pub mod build_id;
pub mod confirm;
pub mod consent;
pub mod disclosure;
pub mod draw;
pub mod engine;
pub mod fakes;
pub mod lines;
pub mod live;
pub mod media;
pub mod owner;
pub mod plan;
pub mod privacy;
pub use freefall_protocol as protocol;
pub mod runner;
pub mod safety;
pub mod session;
pub mod sha256;
pub mod transport;

pub use session::{Client, ClientConfig};
