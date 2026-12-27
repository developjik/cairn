//! Cairn local UI server library.
//!
//! The `cairnd` binary is the only process that serves the embedded web UI and
//! its loopback HTTP/SSE API. It shares the domain layer with the `cairn` CLI
//! through `cairn-core` and never contains CLI parsing.

pub mod server;
