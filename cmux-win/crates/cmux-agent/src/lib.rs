//! Agent integration: who the agents are, and when one may be hibernated.
//!
//! [`hibernation`] is the eligibility policy — pure, clock-free and transport-free, because
//! hibernation kills a user's running agent and "may this one be killed, right now?" should be
//! answerable without a Windows API in the room.
//!
//! [`registry`] is the agent catalogue, extracted from `docs/agent-hooks.md` rather than
//! hand-copied, so a new integration upstream shows up as a test failure instead of a silent gap.

// `hibernation` and `registry` are pure; only `lifecycle`'s Job Object calls need `unsafe`, and each
// one carries a SAFETY note. Not `forbid`, because that would be a lie about this crate.
#![deny(unsafe_op_in_unsafe_fn)]

pub mod hibernation;
pub mod lifecycle;
pub mod registry;
pub mod sanitize;
pub mod sessions;

pub use hibernation::{
    confirmation_holds, may_hibernate, select, AgentTerminal, Fingerprint, HibernationConfig,
    Lifecycle, Refusal, Trigger, WakeOutcome, WAKE_DEADLINE,
};
pub use lifecycle::{TeardownOutcome, TeardownStep, GRACE, INTERRUPT, POST_KILL_WAIT, USE_NEW_PROCESS_GROUP};
#[cfg(windows)]
pub use lifecycle::AgentJob;
pub use registry::{Agent, WrapperForm, AGENTS, WRAPPERS};
