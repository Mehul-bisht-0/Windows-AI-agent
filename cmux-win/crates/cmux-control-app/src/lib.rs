//! The object model the control socket drives, and the handler families over it.
//!
//! `model` is Window → Workspace → Pane → Surface, from study 03 §2. `handlers` registers the
//! `system.*`, `window.*`, `workspace.*`, `pane.*` and `surface.*` families onto a
//! [`cmux_control_server::Dispatcher`].
//!
//! Each workspace owns one `cmux-layout` `SplitController`, so the socket and the GUI mutate the
//! *same* tree — `skills/cmux-shared-behavior` requires the CLI path and the GUI path to converge on
//! one implementation, and sharing the controller is what makes that true by construction rather
//! than by discipline.

#![forbid(unsafe_code)]

pub mod feed;
pub mod handlers;
pub mod model;
pub mod notifications;
#[cfg(windows)]
pub mod serve;

pub use handlers::{implemented_methods, register_all, SharedApp};
pub use model::{App, Surface, SurfaceKind, Window, Workspace};
#[cfg(windows)]
pub use serve::Server;
