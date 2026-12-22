//! The Feed — the fourth notification ingress source, and the agent work queue behind it.
//!
//! - [`item`] — the entry model, ported from `WorkstreamItem.swift`, with its two constructor
//!   invariants enforced rather than documented.
//! - [`lane`] — bounded admission with per-key ordering, ported from `FeedIngressDeliveryLane.swift`
//!   as a pure scheduler so its five rules are unit-testable.
//! - [`store`] — the items themselves, grouped by workstream, with read state and jump resolution.
//! - [`workstream`] — the base64 `cmux-feed-v1:` identity, plus legacy resolution that fails closed
//!   on an ambiguous `<agent>-<session>` id.

pub mod item;
pub mod lane;
pub mod store;
pub mod workstream;

pub use item::{Decision, ExitPlanMode, Item, Kind, PermissionMode, Reply, Source, Status};
pub use lane::{Admission, Class, Importance, Key, Lane, Rejected};
pub use store::{FeedStore, Filter, PushRejection};
pub use workstream::{Target, WorkstreamId};
