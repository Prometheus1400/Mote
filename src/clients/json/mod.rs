//! A session driven by another program: one JSON object per line in both
//! directions (`mote --headless --json`). The lines are documented in
//! `docs/design/session-runtime-and-agent-loop.md`.
//!
//! The program can do what the terminal can do with a session, through the
//! same [`crate::clients::port::SessionPort`], and gets the same snapshot and live events.
//! [`client`] is the other end.

pub mod client;
pub mod protocol;
pub mod server;
