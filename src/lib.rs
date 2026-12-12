//! tk-mcp — Tinkercad Circuits master MCP server.
//!
//! Library crate so integration tests can drive the same code the binary runs.

pub mod browser;
pub mod cdp;
pub mod devtools_http;
pub mod domain;
pub mod error;
pub mod job;
pub mod mcp;

pub use error::{TkError, TkResult};
