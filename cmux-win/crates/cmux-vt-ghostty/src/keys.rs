//! Key encoding, delegated to libghostty-vt's own encoder.
//!
//! Hand-rolling VT key encoding is a trap: the correct bytes depend on terminal state the engine
//! already tracks — application-cursor mode, keypad mode, `modifyOtherKeys`, the kitty keyboard
//! protocol flags, and (on Windows specifically) win32-input-mode. Using
//! `ghostty_key_encoder_set_from_terminal` keeps cmux-win byte-identical to the macOS app, which is
//! most of why [ADR 0002](../../../cmux-port/DECISIONS/0002-vt-engine-pty-and-renderer.md) chose this
//! engine.
//!
//! ⚠️ `portable-pty` creates the ConPTY with `PSEUDOCONSOLE_WIN32_INPUT_MODE`, so the console expects
//! win32-input-mode key records rather than plain VT. The encoder has a matching
//! `GHOSTTY_KEY_ENCODER_OPT_WIN32_INPUT`; see [`KeyEncoder::set_win32_input`].

use crate::ffi;
use crate::{GhosttyError, check};

/// Logical keys, from `GhosttyKey` in `vt/key/event.h`.
///
/// Only the keys the shell currently maps. Printable characters do not need an entry: they travel as
/// UTF-8 on the event and the encoder derives the rest.
pub mod key {
    pub const BACKSPACE: u32 = 53;
    pub const ENTER: u32 = 58;
    pub const TAB: u32 = 64;
    pub const ESCAPE: u32 = 120;
    pub const DELETE: u32 = 68;
    pub const INSERT: u32 = 72;
    pub const HOME: u32 = 71;
    pub const END: u32 = 69;
    pub const PAGE_UP: u32 = 74;
    pub const PAGE_DOWN: u32 = 73;
    pub const ARROW_UP: u32 = 78;
    pub const ARROW_DOWN: u32 = 75;
    pub const ARROW_LEFT: u32 = 76;
    pub const ARROW_RIGHT: u32 = 77;
    pub const F1: u32 = 121;
    pub const F2: u32 = 122;
    pub const F3: u32 = 123;
    pub const F4: u32 = 124;
    pub const F5: u32 = 125;
    pub const F6: u32 = 126;
    pub const F7: u32 = 127;
    pub const F8: u32 = 128;
    pub const F9: u32 = 129;
    pub const F10: u32 = 130;
    pub const F11: u32 = 131;
    pub const F12: u32 = 132;
    pub const SPACE: u32 = 63;
}

/// Modifier bits, from the `GHOSTTY_MODS_*` constants.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Mods(pub u32);

impl Mods {
    pub const NONE: Self = Self(0);
    pub const SHIFT: Self = Self(1 << 0);
    pub const CTRL: Self = Self(1 << 1);
    pub const ALT: Self = Self(1 << 2);
    pub const SUPER: Self = Self(1 << 3);

    pub fn with(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    pub fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }
}

/// A key press to encode.
#[derive(Debug, Clone, Default)]
pub struct KeyPress {
    /// A `key::*` constant, or 0 when the press is purely textual.
    pub key: u32,
    pub mods: Mods,
    /// The text the key produces, if any — normally from `WM_CHAR`, which already reflects the
    /// keyboard layout and any dead-key or IME composition.
    pub text: Option<String>,
}

impl KeyPress {
    pub fn key(key: u32) -> Self {
        Self {
            key,
            ..Default::default()
        }
    }

    pub fn text(text: impl Into<String>) -> Self {
        Self {
            text: Some(text.into()),
            ..Default::default()
        }
    }

    pub fn with_mods(mut self, mods: Mods) -> Self {
        self.mods = mods;
        self
    }
}

/// Encodes key presses into the bytes a terminal expects.
pub struct KeyEncoder {
    api: &'static ffi::Api,
    encoder: ffi::GhosttyKeyEncoder,
}

// SAFETY: the handle is exclusively owned; the C API has no thread affinity. Not `Sync` — concurrent
// encoding through one encoder is unsound.
unsafe impl Send for KeyEncoder {}

impl KeyEncoder {
    pub fn new() -> Result<Self, GhosttyError> {
        let api = ffi::api().map_err(GhosttyError::Load)?;
        let mut encoder: ffi::GhosttyKeyEncoder = std::ptr::null_mut();
        // SAFETY: NULL allocator selects the library default; valid out-pointer.
        let code = unsafe { (api.key_encoder_new)(std::ptr::null(), &mut encoder) };
        check("ghostty_key_encoder_new", code)?;
        Ok(Self { api, encoder })
    }

    /// Adopt the terminal's current modes.
    ///
    /// Must be called after any `advance` that might have changed a mode, or arrow keys silently
    /// encode wrongly once a full-screen program enables application-cursor mode.
    pub fn sync_from(&mut self, terminal: &crate::GhosttyEngine) -> Result<(), GhosttyError> {
        // SAFETY: both handles are live.
        let code = unsafe {
            (self.api.key_encoder_set_from_terminal)(self.encoder, terminal.raw_terminal())
        };
        check("ghostty_key_encoder_set_from_terminal", code)
    }

    /// Enable or disable win32-input-mode encoding.
    pub fn set_win32_input(&mut self, enabled: bool) -> Result<(), GhosttyError> {
        let value: bool = enabled;
        // SAFETY: the option's documented input type is `bool`, passed by address.
        let code = unsafe {
            (self.api.key_encoder_set)(
                self.encoder,
                ffi::KEY_ENCODER_OPT_WIN32_INPUT,
                std::ptr::from_ref(&value).cast(),
            )
        };
        check("ghostty_key_encoder_set", code)
    }

    /// Encode one key press.
    ///
    /// Returns an empty vector when the press produces no bytes — a bare modifier, for instance.
    pub fn encode(&self, press: &KeyPress) -> Result<Vec<u8>, GhosttyError> {
        let mut event: ffi::GhosttyKeyEvent = std::ptr::null_mut();
        // SAFETY: NULL allocator selects the default; valid out-pointer.
        let code = unsafe { (self.api.key_event_new)(std::ptr::null(), &mut event) };
        check("ghostty_key_event_new", code)?;

        struct EventGuard(&'static ffi::Api, ffi::GhosttyKeyEvent);
        impl Drop for EventGuard {
            fn drop(&mut self) {
                // SAFETY: freeing a handle we own exactly once.
                unsafe { (self.0.key_event_free)(self.1) };
            }
        }
        let guard = EventGuard(self.api, event);

        // SAFETY: `guard.1` is a live event for each of these setters.
        unsafe {
            check(
                "ghostty_key_event_set_action",
                (self.api.key_event_set_action)(guard.1, ffi::KEY_ACTION_PRESS),
            )?;
            check(
                "ghostty_key_event_set_key",
                (self.api.key_event_set_key)(guard.1, press.key),
            )?;
            check(
                "ghostty_key_event_set_mods",
                (self.api.key_event_set_mods)(guard.1, press.mods.0),
            )?;
        }

        // The text must outlive the encode call: GhosttyString borrows it.
        if let Some(text) = press.text.as_ref() {
            let bytes = text.as_bytes();
            let utf8 = ffi::GhosttyString {
                ptr: bytes.as_ptr(),
                len: bytes.len(),
            };
            // SAFETY: `bytes` is alive for the rest of this function.
            let code = unsafe { (self.api.key_event_set_utf8)(guard.1, utf8) };
            check("ghostty_key_event_set_utf8", code)?;
        }

        let mut buf = [0u8; 128];
        let mut written: usize = 0;
        // SAFETY: `buf` is writable for its full length; `written` is a valid out-pointer.
        let code = unsafe {
            (self.api.key_encoder_encode)(
                self.encoder,
                guard.1,
                buf.as_mut_ptr(),
                buf.len(),
                &mut written,
            )
        };
        check("ghostty_key_encoder_encode", code)?;
        Ok(buf[..written].to_vec())
    }
}

impl Drop for KeyEncoder {
    fn drop(&mut self) {
        // SAFETY: freeing a handle we own exactly once.
        unsafe { (self.api.key_encoder_free)(self.encoder) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::GhosttyEngine;
    use cmux_vt::VtEngine;

    #[test]
    fn enter_encodes_to_carriage_return() {
        let encoder = KeyEncoder::new().expect("encoder");
        assert_eq!(encoder.encode(&KeyPress::key(key::ENTER)).unwrap(), b"\r");
    }

    #[test]
    fn plain_text_passes_through() {
        let encoder = KeyEncoder::new().expect("encoder");
        assert_eq!(encoder.encode(&KeyPress::text("a")).unwrap(), b"a");
    }

    #[test]
    fn ctrl_c_encodes_to_etx() {
        // The interrupt every agent depends on.
        let encoder = KeyEncoder::new().expect("encoder");
        let press = KeyPress::text("c").with_mods(Mods::CTRL);
        assert_eq!(encoder.encode(&press).unwrap(), b"\x03");
    }

    #[test]
    fn arrows_encode_as_cursor_sequences() {
        let encoder = KeyEncoder::new().expect("encoder");
        assert_eq!(
            encoder.encode(&KeyPress::key(key::ARROW_UP)).unwrap(),
            b"\x1b[A"
        );
        assert_eq!(
            encoder.encode(&KeyPress::key(key::ARROW_RIGHT)).unwrap(),
            b"\x1b[C"
        );
    }

    #[test]
    fn backspace_and_tab() {
        let encoder = KeyEncoder::new().expect("encoder");
        assert_eq!(
            encoder.encode(&KeyPress::key(key::BACKSPACE)).unwrap(),
            b"\x7f"
        );
        assert_eq!(encoder.encode(&KeyPress::key(key::TAB)).unwrap(), b"\t");
    }

    /// Application-cursor mode changes what arrows encode to. Getting this wrong breaks every
    /// full-screen program — which is why the encoder is synced from the terminal rather than
    /// hand-rolled.
    #[test]
    fn application_cursor_mode_changes_arrow_encoding() {
        let mut engine = GhosttyEngine::new(80, 24).expect("engine");
        let mut encoder = KeyEncoder::new().expect("encoder");

        encoder.sync_from(&engine).expect("sync");
        let normal = encoder.encode(&KeyPress::key(key::ARROW_UP)).unwrap();
        assert_eq!(normal, b"\x1b[A");

        // DECCKM on — what vim and htop send.
        engine.advance(b"\x1b[?1h");
        encoder.sync_from(&engine).expect("resync");
        let application = encoder.encode(&KeyPress::key(key::ARROW_UP)).unwrap();

        assert_eq!(
            application, b"\x1bOA",
            "application cursor mode must switch CSI to SS3"
        );
        assert_ne!(normal, application);
    }

    #[test]
    fn mods_compose() {
        let both = Mods::CTRL.with(Mods::SHIFT);
        assert!(both.contains(Mods::CTRL));
        assert!(both.contains(Mods::SHIFT));
        assert!(!both.contains(Mods::ALT));
    }

    #[test]
    fn win32_input_mode_is_settable() {
        // portable-pty creates the ConPTY with PSEUDOCONSOLE_WIN32_INPUT_MODE, so this option has to
        // exist and be accepted or the two halves disagree about key encoding.
        let mut encoder = KeyEncoder::new().expect("encoder");
        encoder.set_win32_input(true).expect("enable");
        encoder.set_win32_input(false).expect("disable");
    }
}
