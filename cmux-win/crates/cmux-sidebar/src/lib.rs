//! The sidebar: what v1 telemetry reports, and where it lands.
//!
//! Study [03](../../../../cmux-study/03-macos-app-modules.md) §4. Three parts:
//!
//! * [`routing`] — which workspace and surface a command addresses, with the legacy error strings
//!   reproduced verbatim because the existing shell integrations see them on the wire.
//! * [`store`] — per-workspace state, with bounded log and metadata-block capacity.
//! * [`handlers`] — the 30 `sidebarTelemetryV1Commands` bodies.
//!
//! Every handler is `socketWorker` lane and `main_thread_callable`, which
//! `skills/cmux-socket-policy` treats as a **performance contract** rather than an implementation
//! detail: these fire on every shell prompt, so they must never touch the UI thread.

#![forbid(unsafe_code)]

pub mod handlers;
pub mod routing;
pub mod store;

pub use handlers::{handle, option_mode_for, StaticResolver, WorkspaceResolver};
pub use routing::{optional_panel_id, tab_target, PanelResolution, TabResolution, TabTarget};
pub use store::{GitState, PrState, Progress, SidebarStore, WorkspaceTelemetry};
