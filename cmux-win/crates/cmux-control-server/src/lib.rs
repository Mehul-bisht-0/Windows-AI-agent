//! Control-socket admission control and dispatch.
//!
//! Sits between [`cmux_control_pipe`](../cmux_control_pipe/index.html)'s transport and the command
//! handlers. Three concerns, each ported from its macOS counterpart:
//!
//! | Concern | Swift | Here |
//! |---|---|---|
//! | Answering a connection the server cannot serve | `ControlOverloadResponder.swift` | [`overload`] |
//! | Per-connection polling backpressure | `ControlClientRateLimiter.swift` | [`ratelimit`] |
//! | Lane routing, deadline, check ordering | `ControlCommandCoordinator`, `ControlClientLineReader` | [`dispatch`] |
//!
//! The load-bearing idea across all three: **a refusal is a reply.** Closing a connection instead of
//! answering it is what produced the `Broken pipe, errno 32` reports in upstream issue #13369 — a
//! dropped connection is indistinguishable from a crashed server, so clients reported cmux as broken
//! when they had merely hit a busy moment. The single exception is an unroutable line, documented at
//! [`dispatch::ROUTING_PREFIX_BYTES`].

#![forbid(unsafe_code)]

pub mod dispatch;
pub mod overload;
pub mod ratelimit;

pub use dispatch::{
    Dispatcher, Handler, PreauthLimits, Refusal, MAIN_ACTOR_DEADLINE_MS, ROUTING_PREFIX_BYTES,
};
pub use overload::{
    timeout_response, timeout_response_v1, OverloadConfig, OverloadReason, OverloadResponder,
    OVERLOAD_ERROR_CODE, PENDING_SLOT_LIMIT_MS, TIMEOUT_ERROR_CODE,
};
pub use ratelimit::{Decision, RateLimitConfig, RateLimiter};
