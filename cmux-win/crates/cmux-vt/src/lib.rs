//! VT engine seam and the OSC notification tee.
//!
//! Two things live here, both mandated by
//! [ADR 0002](../../../cmux-port/DECISIONS/0002-vt-engine-pty-and-renderer.md):
//!
//! - [`VtEngine`] — the trait seam (binding condition 5) that keeps the VT engine replaceable. The
//!   chosen engine is `ghostty-vt`, but the Option-C fallback (`alacritty_terminal`) must remain a
//!   days-long change, not a rewrite.
//! - [`OscTee`] — the notification scanner. `libghostty-vt`'s embedder callback surface
//!   (`ghostty_vt::Callbacks`) has exactly three hooks — `on_pty_write`, `on_title_changed`,
//!   `on_bell` — and **no desktop-notification callback**. The Mac app receives notifications from
//!   `GHOSTTY_ACTION_DESKTOP_NOTIFICATION` on the `ghostty_app_t` layer, which `libghostty-vt` does
//!   not have. So OSC 9/777/99 must be recognised in Rust, in front of whichever engine is in use.
//!
//! The tee is deliberately *transparent*: it observes bytes on their way to the engine and never
//! consumes or rewrites them. cmux's own Rust already works this way — `terminal.rs` runs five such
//! byte-level side-channel trackers (`PromptSemanticTracker`, `ColorOverrideTracker`,
//! `CursorOverrideTracker`, `PaletteOverrideTracker`, `VtBoundaryTracker`) over the same buffer it
//! hands to `vt_write`. This is the sixth instance of that pattern.

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;

/// Upper bound on a single accumulated OSC payload.
///
/// Matches `MAX_COLOR_OSC_BYTES` in `cmux-tui/crates/ghostty-vt/src/terminal.rs:34`. A sequence that
/// exceeds this is dropped rather than truncated: a half-decoded notification is worse than none,
/// and an unbounded buffer is a denial-of-service vector for any process writing to a PTY.
pub const MAX_OSC_BYTES: usize = 16 * 1024;

/// Upper bound on a reassembled kitty (OSC 99) multi-chunk notification.
///
/// Kitty allows `d=0` to continue a notification across sequences. Without a cap, a sequence of
/// well-formed chunks that never terminates would grow without limit.
pub const MAX_KITTY_ASSEMBLED_BYTES: usize = 64 * 1024;

/// A desktop notification recovered from the byte stream.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Notification {
    /// Absent for OSC 9, which carries only a body. Callers substitute the pane or workspace title,
    /// which is what the macOS app does.
    pub title: Option<String>,
    pub body: String,
    /// Kitty's `i=` identifier, used to coalesce or replace an existing notification.
    pub id: Option<String>,
    pub source: OscSource,
}

/// Which escape sequence produced a [`Notification`]. Retained because cmux's notification policy
/// (mute, cooldown, `cmux.json` hooks) can treat sources differently.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum OscSource {
    /// `OSC 9 ; <body>` — iTerm2 style.
    #[default]
    Osc9,
    /// `OSC 777 ; notify ; <title> ; <body>` — urxvt style.
    Osc777,
    /// `OSC 99 ; <metadata> ; <payload>` — kitty style. A cmux fork addition to ghostty, and the
    /// reason this tee cannot be skipped.
    Osc99,
}

/// Progress reported by `OSC 9 ; 4 ; <state> ; <percent>` (ConEmu).
///
/// Split out explicitly: it shares OSC 9 with notifications and **must not** be reported as one, or
/// every progress tick from a build tool would light the notification ring.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Progress {
    pub state: u8,
    pub percent: Option<u8>,
}

/// Where the tee delivers what it finds.
pub trait NotificationSink {
    fn notify(&mut self, notification: Notification);

    /// Default-empty so a sink that only cares about notifications need not implement it.
    fn progress(&mut self, _progress: Progress) {}
}

/// Collects into a `Vec`. Used by tests and by headless socket reads.
#[derive(Debug, Default)]
pub struct CollectingSink {
    pub notifications: Vec<Notification>,
    pub progress: Vec<Progress>,
}

impl NotificationSink for CollectingSink {
    fn notify(&mut self, notification: Notification) {
        self.notifications.push(notification);
    }

    fn progress(&mut self, progress: Progress) {
        self.progress.push(progress);
    }
}

/// The engine seam. Implemented over `ghostty-vt` in `cmux-vt-ghostty`.
///
/// Intentionally minimal — only what the shell and the control socket need. Anything engine-specific
/// (kitty graphics, sixel) stays behind the concrete type, so this trait does not become a lowest
/// common denominator that blocks using the chosen engine's strengths.
pub trait VtEngine {
    /// Feed PTY output. Implementations must tolerate escape sequences split across calls.
    fn advance(&mut self, bytes: &[u8]);

    /// Resize the grid. Reflow is the engine's responsibility.
    fn resize(&mut self, cols: u16, rows: u16);

    /// Visible rows as plain text, for `read_screen` / `capture-pane`.
    fn screen_text(&self) -> Vec<String>;

    /// Rows in scrollback, excluding the visible screen.
    fn scrollback_rows(&self) -> usize;

    /// Whether anything changed since the last [`VtEngine::clear_dirty`]. Gates presentation: an
    /// unchanged pane must issue no draw calls, which is what makes dozens of panes affordable.
    fn is_dirty(&self) -> bool;

    fn clear_dirty(&mut self);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    Ground,
    /// Saw ESC.
    Esc,
    /// Inside `ESC ]`, accumulating.
    Osc,
    /// Saw ESC while inside an OSC — candidate String Terminator.
    OscEsc,
}

/// Transparent OSC 9 / 777 / 99 scanner.
///
/// Feed it the same bytes you feed the VT engine. It never modifies or withholds them.
///
/// Handles sequences split across arbitrary write boundaries, which matters because PTY reads chop
/// output at arbitrary offsets — a notification straddling two 8 KiB reads is the common case, not
/// an edge case.
#[derive(Debug)]
pub struct OscTee {
    state: State,
    payload: Vec<u8>,
    /// Set when `payload` hit [`MAX_OSC_BYTES`]; the sequence is dropped at its terminator.
    overflowed: bool,
    /// Partially assembled kitty notification, keyed by nothing: kitty permits only one incomplete
    /// notification at a time.
    kitty: Option<KittyAssembly>,
    /// Which sequences this tee is responsible for.
    scope: Scope,
}

/// Which OSC numbers a tee reports.
///
/// Exists because the engine may already handle some of them. libghostty-vt 1.1.0 delivers **OSC 9
/// and OSC 777** natively through `GHOSTTY_TERMINAL_OPT_DESKTOP_NOTIFICATION` ("called synchronously
/// when the terminal receives OSC 9 or OSC 777") and OSC 9;4 progress through
/// `GHOSTTY_TERMINAL_OPT_PROGRESS_REPORT`. It does **not** implement OSC 99 (kitty) — upstream lists
/// it as parsed but unimplemented, and there is no kitty-notification option in the enum.
///
/// So against that engine the tee must be [`Scope::KittyOnly`], or every OSC 9 would notify twice:
/// once from the engine and once from here.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Scope {
    /// Report OSC 9, 777 and 99. Correct for an engine with no notification callback of its own.
    #[default]
    All,
    /// Report only OSC 99. Correct for libghostty-vt, which covers 9 and 777 itself.
    KittyOnly,
}

#[derive(Debug, Default)]
struct KittyAssembly {
    id: Option<String>,
    title: Vec<u8>,
    body: Vec<u8>,
    overflowed: bool,
}

impl Default for OscTee {
    fn default() -> Self {
        Self::new()
    }
}

impl OscTee {
    /// A tee responsible for OSC 9, 777 and 99.
    pub fn new() -> Self {
        Self::with_scope(Scope::All)
    }

    /// A tee responsible for OSC 99 only — use with libghostty-vt, which handles 9 and 777 itself.
    pub fn kitty_only() -> Self {
        Self::with_scope(Scope::KittyOnly)
    }

    pub fn with_scope(scope: Scope) -> Self {
        Self {
            state: State::Ground,
            payload: Vec::new(),
            overflowed: false,
            kitty: None,
            scope,
        }
    }

    pub fn scope(&self) -> Scope {
        self.scope
    }

    /// Observe a chunk of PTY output.
    pub fn feed(&mut self, bytes: &[u8], sink: &mut dyn NotificationSink) {
        for &byte in bytes {
            self.step(byte, sink);
        }
    }

    fn step(&mut self, byte: u8, sink: &mut dyn NotificationSink) {
        const ESC: u8 = 0x1b;
        const BEL: u8 = 0x07;

        match self.state {
            State::Ground => {
                if byte == ESC {
                    self.state = State::Esc;
                }
            }
            State::Esc => match byte {
                b']' => {
                    self.payload.clear();
                    self.overflowed = false;
                    self.state = State::Osc;
                }
                // ESC ESC keeps us waiting for the introducer rather than losing it.
                ESC => {}
                _ => self.state = State::Ground,
            },
            State::Osc => match byte {
                BEL => {
                    self.finish(sink);
                }
                ESC => self.state = State::OscEsc,
                // A C0 control other than BEL/ESC cannot appear in a well-formed OSC payload;
                // treating it as an abort keeps a malformed sequence from swallowing the stream.
                0x00..=0x06 | 0x08..=0x1a | 0x1c..=0x1f => {
                    self.payload.clear();
                    self.state = State::Ground;
                }
                _ => self.push(byte),
            },
            State::OscEsc => {
                if byte == b'\\' {
                    // ESC \ — String Terminator.
                    self.finish(sink);
                } else {
                    // Not a terminator after all. Abort: re-interpreting the byte here risks
                    // desynchronising, and a dropped notification is cheaper than a wedged scanner.
                    self.payload.clear();
                    self.state = State::Ground;
                    if byte == ESC {
                        self.state = State::Esc;
                    }
                }
            }
        }
    }

    fn push(&mut self, byte: u8) {
        if self.payload.len() >= MAX_OSC_BYTES {
            self.overflowed = true;
            return;
        }
        self.payload.push(byte);
    }

    fn finish(&mut self, sink: &mut dyn NotificationSink) {
        self.state = State::Ground;
        let payload = std::mem::take(&mut self.payload);
        let overflowed = std::mem::replace(&mut self.overflowed, false);
        if overflowed {
            // Also abandon any kitty assembly: a lost chunk makes the rest meaningless.
            self.kitty = None;
            return;
        }
        self.dispatch(&payload, sink);
    }

    fn dispatch(&mut self, payload: &[u8], sink: &mut dyn NotificationSink) {
        let Some(sep) = payload.iter().position(|&b| b == b';') else {
            return;
        };
        let (code, rest) = payload.split_at(sep);
        let rest = &rest[1..];

        let all = self.scope == Scope::All;
        match code {
            b"9" if all => self.dispatch_osc9(rest, sink),
            b"777" if all => dispatch_osc777(rest, sink),
            b"99" => self.dispatch_osc99(rest, sink),
            _ => {}
        }
    }

    /// `OSC 9 ; <body>` is a notification, but `OSC 9 ; 4 ; ...` is ConEmu progress.
    fn dispatch_osc9(&mut self, rest: &[u8], sink: &mut dyn NotificationSink) {
        if let Some(progress) = parse_conemu_progress(rest) {
            sink.progress(progress);
            return;
        }
        let body = String::from_utf8_lossy(rest).into_owned();
        if body.is_empty() {
            return;
        }
        sink.notify(Notification {
            title: None,
            body,
            id: None,
            source: OscSource::Osc9,
        });
    }

    /// `OSC 99 ; <k=v,...> ; <payload>` — kitty. Chunked when `d=0`.
    fn dispatch_osc99(&mut self, rest: &[u8], sink: &mut dyn NotificationSink) {
        // The metadata/payload split is the first ';'; the payload itself may contain ';'.
        let (meta_bytes, data) = match rest.iter().position(|&b| b == b';') {
            Some(i) => (&rest[..i], &rest[i + 1..]),
            None => (rest, &b""[..]),
        };

        let mut id = None;
        let mut more_chunks = false;
        let mut is_body = false;
        let mut encoded = false;
        for field in meta_bytes.split(|&b| b == b',') {
            let Some(eq) = field.iter().position(|&b| b == b'=') else {
                continue;
            };
            let (key, value) = (&field[..eq], &field[eq + 1..]);
            match key {
                b"i" => id = Some(String::from_utf8_lossy(value).into_owned()),
                // d=0 means "more chunks follow". Default (absent) is a complete notification.
                b"d" => more_chunks = value == b"0",
                b"p" => is_body = value == b"body",
                b"e" => encoded = value == b"1",
                _ => {}
            }
        }

        let decoded = if encoded {
            match BASE64.decode(data) {
                Ok(bytes) => bytes,
                // A corrupt chunk invalidates the whole assembly rather than producing mojibake.
                Err(_) => {
                    self.kitty = None;
                    return;
                }
            }
        } else {
            data.to_vec()
        };

        let assembly = self.kitty.get_or_insert_with(KittyAssembly::default);
        if id.is_some() {
            assembly.id = id;
        }
        let target = if is_body {
            &mut assembly.body
        } else {
            &mut assembly.title
        };
        if target.len() + decoded.len() > MAX_KITTY_ASSEMBLED_BYTES {
            assembly.overflowed = true;
        } else {
            target.extend_from_slice(&decoded);
        }

        if more_chunks {
            return;
        }

        let assembly = self.kitty.take().unwrap_or_default();
        if assembly.overflowed {
            return;
        }
        let title = String::from_utf8_lossy(&assembly.title).into_owned();
        let body = String::from_utf8_lossy(&assembly.body).into_owned();
        // Kitty sends the title first and the body as a `p=body` continuation. A notification with
        // only a title is legitimate — promote it to the body so the ring has something to show.
        let (title, body) = if body.is_empty() {
            (None, title)
        } else {
            (Some(title), body)
        };
        if body.is_empty() && title.is_none() {
            return;
        }
        sink.notify(Notification {
            title,
            body,
            id: assembly.id,
            source: OscSource::Osc99,
        });
    }
}

/// `OSC 777 ; notify ; <title> ; <body>` — urxvt. Other 777 extensions are ignored.
fn dispatch_osc777(rest: &[u8], sink: &mut dyn NotificationSink) {
    let mut parts = rest.splitn(3, |&b| b == b';');
    let Some(kind) = parts.next() else {
        return;
    };
    if kind != b"notify" {
        return;
    }
    let title = parts.next().unwrap_or_default();
    let body = parts.next().unwrap_or_default();
    if title.is_empty() && body.is_empty() {
        return;
    }
    sink.notify(Notification {
        title: Some(String::from_utf8_lossy(title).into_owned()),
        body: String::from_utf8_lossy(body).into_owned(),
        id: None,
        source: OscSource::Osc777,
    });
}

/// `4 ; <state> [; <percent>]` per ConEmu's OSC 9;4 progress extension.
fn parse_conemu_progress(rest: &[u8]) -> Option<Progress> {
    let mut parts = rest.split(|&b| b == b';');
    if parts.next()? != b"4" {
        return None;
    }
    let state = std::str::from_utf8(parts.next()?).ok()?.trim().parse().ok()?;
    let percent = parts
        .next()
        .and_then(|p| std::str::from_utf8(p).ok())
        .and_then(|p| p.trim().parse().ok());
    Some(Progress { state, percent })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scan(input: &[u8]) -> CollectingSink {
        let mut tee = OscTee::new();
        let mut sink = CollectingSink::default();
        tee.feed(input, &mut sink);
        sink
    }

    #[test]
    fn osc9_bel_terminated() {
        let sink = scan(b"\x1b]9;hello\x07");
        assert_eq!(sink.notifications.len(), 1);
        assert_eq!(sink.notifications[0].body, "hello");
        assert_eq!(sink.notifications[0].title, None);
        assert_eq!(sink.notifications[0].source, OscSource::Osc9);
    }

    #[test]
    fn osc9_st_terminated() {
        // This is the exact sequence from trace exercise #2 in cmux-study/11-reading-order.md.
        let sink = scan(b"\x1b]9;hello\x1b\\");
        assert_eq!(sink.notifications.len(), 1);
        assert_eq!(sink.notifications[0].body, "hello");
    }

    #[test]
    fn osc9_progress_is_not_a_notification() {
        // Regression guard: build tools emit these continuously. If they became notifications the
        // ring would light on every percent tick.
        let sink = scan(b"\x1b]9;4;1;42\x07");
        assert!(sink.notifications.is_empty(), "progress must not notify");
        assert_eq!(sink.progress, vec![Progress { state: 1, percent: Some(42) }]);
    }

    #[test]
    fn osc9_progress_without_percent() {
        let sink = scan(b"\x1b]9;4;0\x07");
        assert_eq!(sink.progress, vec![Progress { state: 0, percent: None }]);
    }

    #[test]
    fn osc777_title_and_body() {
        let sink = scan(b"\x1b]777;notify;Build;done\x1b\\");
        assert_eq!(sink.notifications.len(), 1);
        assert_eq!(sink.notifications[0].title.as_deref(), Some("Build"));
        assert_eq!(sink.notifications[0].body, "done");
        assert_eq!(sink.notifications[0].source, OscSource::Osc777);
    }

    #[test]
    fn osc777_non_notify_extension_ignored() {
        let sink = scan(b"\x1b]777;precmd;something\x07");
        assert!(sink.notifications.is_empty());
    }

    #[test]
    fn osc99_simple() {
        let sink = scan(b"\x1b]99;i=1;Build done\x1b\\");
        assert_eq!(sink.notifications.len(), 1);
        assert_eq!(sink.notifications[0].body, "Build done");
        assert_eq!(sink.notifications[0].id.as_deref(), Some("1"));
        assert_eq!(sink.notifications[0].source, OscSource::Osc99);
    }

    #[test]
    fn osc99_title_then_body() {
        let mut tee = OscTee::new();
        let mut sink = CollectingSink::default();
        tee.feed(b"\x1b]99;i=7,d=0;Agent\x1b\\", &mut sink);
        assert!(sink.notifications.is_empty(), "d=0 must not emit yet");
        tee.feed(b"\x1b]99;i=7,p=body;needs input\x1b\\", &mut sink);
        assert_eq!(sink.notifications.len(), 1);
        assert_eq!(sink.notifications[0].title.as_deref(), Some("Agent"));
        assert_eq!(sink.notifications[0].body, "needs input");
    }

    #[test]
    fn osc99_base64_payload() {
        // base64("done") == "ZG9uZQ=="
        let sink = scan(b"\x1b]99;e=1;ZG9uZQ==\x1b\\");
        assert_eq!(sink.notifications.len(), 1);
        assert_eq!(sink.notifications[0].body, "done");
    }

    #[test]
    fn osc99_corrupt_base64_drops_assembly() {
        let sink = scan(b"\x1b]99;e=1;!!!not-base64!!!\x1b\\");
        assert!(sink.notifications.is_empty());
    }

    #[test]
    fn split_across_write_boundaries() {
        // The common case for PTY reads, not an edge case: a notification straddling two reads.
        let mut tee = OscTee::new();
        let mut sink = CollectingSink::default();
        for chunk in [&b"\x1b]7"[..], b"77;notify;Ti", b"tle;Bo", b"dy\x1b", b"\\"] {
            tee.feed(chunk, &mut sink);
        }
        assert_eq!(sink.notifications.len(), 1);
        assert_eq!(sink.notifications[0].title.as_deref(), Some("Title"));
        assert_eq!(sink.notifications[0].body, "Body");
    }

    #[test]
    fn byte_at_a_time_matches_bulk() {
        let input = b"\x1b]9;alpha\x07text\x1b]777;notify;T;B\x1b\\more";
        let bulk = scan(input);
        let mut tee = OscTee::new();
        let mut drip = CollectingSink::default();
        for &b in input {
            tee.feed(&[b], &mut drip);
        }
        assert_eq!(bulk.notifications, drip.notifications);
    }

    #[test]
    fn oversized_payload_is_dropped_not_truncated() {
        let mut input = b"\x1b]9;".to_vec();
        input.extend(std::iter::repeat_n(b'x', MAX_OSC_BYTES + 100));
        input.push(0x07);
        let sink = scan(&input);
        assert!(sink.notifications.is_empty(), "overflow must drop, not truncate");
    }

    #[test]
    fn tee_recovers_after_overflow() {
        let mut input = b"\x1b]9;".to_vec();
        input.extend(std::iter::repeat_n(b'x', MAX_OSC_BYTES + 10));
        input.push(0x07);
        input.extend_from_slice(b"\x1b]9;after\x07");
        let sink = scan(&input);
        assert_eq!(sink.notifications.len(), 1);
        assert_eq!(sink.notifications[0].body, "after");
    }

    #[test]
    fn unrelated_osc_ignored() {
        // OSC 0/2 (title) is the engine's job via on_title_changed, not ours.
        let sink = scan(b"\x1b]0;window title\x07\x1b]4;1;#ff0000\x07");
        assert!(sink.notifications.is_empty());
        assert!(sink.progress.is_empty());
    }

    #[test]
    fn embedded_control_aborts_cleanly() {
        let sink = scan(b"\x1b]9;par\ntial\x07\x1b]9;good\x07");
        assert_eq!(sink.notifications.len(), 1, "aborted sequence must not leak");
        assert_eq!(sink.notifications[0].body, "good");
    }

    #[test]
    fn esc_not_followed_by_backslash_does_not_wedge() {
        let sink = scan(b"\x1b]9;abc\x1bX\x1b]9;recovered\x07");
        assert_eq!(sink.notifications.len(), 1);
        assert_eq!(sink.notifications[0].body, "recovered");
    }

    #[test]
    fn empty_body_ignored() {
        let sink = scan(b"\x1b]9;\x07");
        assert!(sink.notifications.is_empty());
    }

    #[test]
    fn kitty_only_scope_defers_osc9_and_777_to_the_engine() {
        // Against libghostty-vt, OSC 9/777 arrive via GHOSTTY_TERMINAL_OPT_DESKTOP_NOTIFICATION.
        // Reporting them here too would notify twice for every sequence.
        let mut tee = OscTee::kitty_only();
        let mut sink = CollectingSink::default();
        tee.feed(b"\x1b]9;from-engine\x07", &mut sink);
        tee.feed(b"\x1b]777;notify;T;B\x1b\\", &mut sink);
        assert!(
            sink.notifications.is_empty(),
            "kitty-only scope must not duplicate engine-handled sequences"
        );
        assert!(sink.progress.is_empty(), "OSC 9;4 is the engine's too");

        // OSC 99 is still ours: libghostty-vt parses but does not implement it.
        tee.feed(b"\x1b]99;i=1;kitty\x1b\\", &mut sink);
        assert_eq!(sink.notifications.len(), 1);
        assert_eq!(sink.notifications[0].body, "kitty");
        assert_eq!(sink.notifications[0].source, OscSource::Osc99);
    }

    #[test]
    fn default_scope_is_all() {
        assert_eq!(OscTee::new().scope(), Scope::All);
        assert_eq!(OscTee::kitty_only().scope(), Scope::KittyOnly);
    }

    #[test]
    fn utf8_payload_survives() {
        let sink = scan("\x1b]777;notify;ビルド;完了\x1b\\".as_bytes());
        assert_eq!(sink.notifications[0].title.as_deref(), Some("ビルド"));
        assert_eq!(sink.notifications[0].body, "完了");
    }
}
