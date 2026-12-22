//! Notifications: where they come from, what is fit to show, and what is unread.
//!
//! Deliberately **OS-API-independent**. Whatever raises the banner — `AppNotificationManager`, a
//! WinRT toast, a tray balloon — the store, the four ingress sources, the machine-payload filter and
//! the unread indexes are the same code. That is also most of the work: `TerminalNotificationStore`
//! is 3,099 lines before any platform call.

#![forbid(unsafe_code)]

pub mod payload;
pub mod store;

pub use payload::{is_machine_payload, Origin};
pub use store::{Entry, MuteState, Notification, Rejection, Source, Store, CAPACITY};
