//! The Windows named-pipe transport for the cmux control socket.
//!
//! Chosen in [ADR 0005](../../../../cmux-port/DECISIONS/0005-control-socket-transport.md) over
//! AF_UNIX-on-Windows, 35 points to 25. Three things that decision turned on, each enforced by a
//! test in this crate rather than left as prose:
//!
//! 1. **Byte mode, not message mode.** `PIPE_TYPE_MESSAGE` frames on *write-call* boundaries, not
//!    `\n` boundaries. The wire format is a `\n`-delimited byte stream, so byte mode is what lets the
//!    line reader port unchanged. See [`server`].
//! 2. **Job Object membership, not a parent-chain walk.** Windows never reparents orphans, so a PID
//!    walk breaks for legitimate callers whenever an intermediate shell exits. See [`job`].
//! 3. **An explicit per-user ACL.** Passing no security attributes takes the token's *default* DACL,
//!    which is wider than this needs. See [`server`].
//!
//! ⚠️ **`cmuxOnly` is weaker here than on macOS**, and that is recorded rather than hidden — see
//! [`cmux_control_auth`]'s crate docs and `PARITY.md`. On Windows the security boundary is the user
//! account; this layer is accident prevention and defence in depth.

#![cfg_attr(not(windows), allow(unused))]

pub mod name;

#[cfg(windows)]
pub mod client;
pub mod job;
#[cfg(windows)]
pub mod server;

pub use name::{Resolution, Source, Variant};

#[cfg(windows)]
pub use client::{accepts_connections, connect, PipeClient};
#[cfg(windows)]
pub use server::{Connection, PipeListener};

pub use job::JobTree;
