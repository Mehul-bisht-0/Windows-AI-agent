//! The OS notification banner, and the claimed-address resolution that makes clicking one correct.
//!
//! Settled by [ADR 0008](../../../cmux-port/DECISIONS/0008-notification-banner.md): WinRT
//! `Windows.UI.Notifications.ToastNotification` from the unpackaged binary, reached through
//! `tauri-winrt-notification` on the already-pinned `windows` 0.62 line.
//!
//! The debate's real finding was that the OS API barely matters. Two modules:
//!
//! - [`activation`] — the claim a banner carries and how it re-resolves to a *live* surface. Pure
//!   logic, fully tested, identical under every candidate API.
//! - [`presenter`] — the one-method seam, with a `Recorder` for headless use and `WinToast` for real.

pub mod activation;
pub mod presenter;

pub use activation::{resolve, Activation, Resolution};
pub use presenter::{Banner, Presenter, Recorder, RECORDER_CAPACITY};
#[cfg(windows)]
pub use presenter::WinToast;
