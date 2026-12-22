//! The cmux v2 control-protocol wire format.
//!
//! Everything in this crate is **transport-agnostic**. Named pipes, AF_UNIX and TCP all carry the
//! same bytes, so the format is settled by the frozen contract rather than by sprint 3's transport
//! decision, and this crate can exist before that ADR lands.
//!
//! Ported from `cmux-src/Packages/macOS/CmuxControlSocket/Sources/CmuxControlSocket/Wire/`:
//!
//! | Swift | Rust |
//! |---|---|
//! | `ControlRequest.swift` | [`ControlRequest`] |
//! | `ControlRequestParser.swift` | [`parse_strict`], [`parse_lenient`] |
//! | `ControlRequestParseError.swift` | [`ParseError`] |
//! | `ControlRequestLine.swift` | [`encode_request_line`] |
//! | `ControlResponseEncoder.swift` | [`ResponseEncoder`] |
//! | `ControlHandleKind.swift` | [`HandleKind`] |
//! | `ControlHandleRegistry.swift` | [`HandleRegistry`] |
//! | `ControlCommandExecutionPolicy.swift` | [`ExecutionPolicy`] |
//!
//! The contract is reproduced, not redesigned. Where the Swift does something that looks odd — the
//! `method`-key-first encoding, the narrow alias rejection, ordinals that are never reused — the
//! reason is recorded at the relevant item and a test pins it.

#![forbid(unsafe_code)]

mod handles;
mod policy;
mod request;
mod response;

pub use handles::{HandleKind, HandleRegistry};
pub use policy::{
    is_known_method, is_polling_method, known_methods, scale, serves_from_published_read_snapshot,
    ContractScale, ExecutionPolicy, POLLING_METHODS, READ_SNAPSHOT_METHODS, WORKER_PREFIXES,
};
pub use request::{
    encode_request_line, parse_lenient, parse_strict, parse_strict_bytes, ControlRequest, ParseError,
};
pub use response::{CallResult, ResponseEncoder};

/// The JSON value type used across the wire.
///
/// `serde_json` with `preserve_order`, so emitted objects keep insertion order instead of a
/// per-process hash order. The Swift encoder uses `JSONSerialization` with default options and
/// therefore emits responses in hash order; clients parse JSON so order is not contractual there,
/// but deterministic output makes the tests in this crate meaningful.
pub type Json = serde_json::Value;

/// A JSON object's backing map.
pub type JsonMap = serde_json::Map<String, Json>;
