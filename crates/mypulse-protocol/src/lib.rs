//! MyPulse Work Event Protocol v1.
//!
//! This crate is the single source of truth for the wire contract shared by the
//! client daemon, the reference server and third-party integrations.

pub mod api;
pub mod events;
pub mod graph;
pub mod models;
pub mod remote;
pub mod time;

pub use api::*;
pub use events::*;
pub use graph::*;
pub use models::*;
pub use remote::*;

/// Current protocol schema version.
pub const SCHEMA_VERSION: u8 = 1;

/// Maximum number of events accepted in a single batch.
pub const MAX_BATCH_EVENTS: usize = 100;

/// Maximum accepted serialized size of one event payload (bytes).
pub const MAX_PAYLOAD_BYTES: usize = 64 * 1024;
/// Maximum size of the free-form text in a `summary.generated` event.
pub const MAX_SUMMARY_TEXT_BYTES: usize = 8 * 1024;

/// Percent-encode a string for use in a URL query or path segment.
pub fn url_encode(input: &str) -> String {
    let mut out = String::with_capacity(input.len() * 2);
    for b in input.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// Protocol-level errors.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum ProtocolError {
    #[error("unsupported schema_version {0}")]
    UnsupportedVersion(u8),
    #[error("invalid field: {0}")]
    InvalidField(&'static str),
    #[error("payload does not match event_type")]
    EventTypeMismatch,
    #[error("batch contains too many events: {0} > {1}")]
    BatchTooLarge(usize, usize),
    #[error("payload too large: {0} > {1}")]
    PayloadTooLarge(usize, usize),
}
