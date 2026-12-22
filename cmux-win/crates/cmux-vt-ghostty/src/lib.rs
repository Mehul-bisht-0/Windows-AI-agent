//! libghostty-vt backend for the [`VtEngine`] seam.
//!
//! Chosen in [ADR 0002](../../../cmux-port/DECISIONS/0002-vt-engine-pty-and-renderer.md): the same VT
//! engine family the macOS app uses, so grid semantics match, consumed from the **upstream** 1.1.0
//! release rather than the `manaflow-ai/ghostty` fork submodule — the fork's OSC 99 lives in the Zig
//! app layer above the C ABI and is unreachable from here anyway. Notifications are recovered
//! separately by [`cmux_vt::OscTee`].
//!
//! ## Why the engine must own the PTY write-back
//!
//! ConPTY opens a session with DSR-CPR (`ESC [ 6 n`) and **withholds all child output until it is
//! answered** — measured during sprint 1: a PTY read with no responder returned only those four
//! bytes and blocked for 20 s; answering dropped the same test to 0.13 s.
//!
//! libghostty-vt generates such replies itself, but it needs somewhere to put them. That is what
//! [`GhosttyEngine::take_pty_writes`] is for: drain it after every [`VtEngine::advance`] and write
//! the bytes back to the PTY master. A pane whose write-back is not wired will appear to hang.

mod ffi;
pub mod keys;

use cmux_vt::VtEngine;

pub use ffi::result_name;

/// The libghostty-vt version actually loaded, or `None` if the DLL could not be found.
///
/// The cheapest proof that resolution and the ABI are sound, which is why the smoke test leads with
/// it.
pub fn library_version() -> Option<String> {
    ffi::version()
}

/// Why the library could not be loaded, if it could not be.
pub fn load_error() -> Option<&'static str> {
    ffi::api().err()
}

/// Errors from the C API or from loading it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GhosttyError {
    /// The DLL could not be found or is missing an expected export.
    Load(&'static str),
    /// A call returned a non-success `GhosttyResult`.
    Call { op: &'static str, code: i32 },
}

impl std::fmt::Display for GhosttyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Load(msg) => write!(f, "libghostty-vt unavailable: {msg}"),
            Self::Call { op, code } => {
                write!(f, "{op} failed: {} ({code})", result_name(*code))
            }
        }
    }
}

impl std::error::Error for GhosttyError {}

pub(crate) fn check(op: &'static str, code: ffi::GhosttyResult) -> Result<(), GhosttyError> {
    if code == ffi::GHOSTTY_SUCCESS {
        Ok(())
    } else {
        Err(GhosttyError::Call { op, code })
    }
}

/// Side-channel state the C callbacks write into.
///
/// Lives in its own heap allocation reached **only** through a raw pointer. It is deliberately never
/// borrowed as `&mut` while a libghostty call is in flight: the callbacks fire synchronously from
/// inside `ghostty_terminal_vt_write`, so a live `&mut` across that call would alias.
#[derive(Default)]
struct Shared {
    /// Bytes the terminal wants written back to the PTY — DSR replies, mode query answers.
    pty_writes: Vec<u8>,
    /// OSC 9 / OSC 777 notifications, delivered natively by the engine.
    notifications: Vec<cmux_vt::Notification>,
    /// OSC 9;4 progress reports.
    progress: Vec<cmux_vt::Progress>,
}

/// Cap on buffered pty write-back, in case a caller never drains it.
///
/// A terminal answering queries into a buffer nobody reads would otherwise grow without bound.
const MAX_PENDING_PTY_WRITES: usize = 64 * 1024;

/// A terminal grid backed by libghostty-vt.
///
/// Not `Sync`: the underlying handle has no internal locking, so a grid belongs to one owner. It is
/// `Send` so a pane can be moved onto a worker thread, which the control socket's worker lane needs.
pub struct GhosttyEngine {
    api: &'static ffi::Api,
    terminal: ffi::GhosttyTerminal,
    cols: u16,
    rows: u16,
    dirty: bool,
    /// Owned heap allocation; freed in `Drop` after the terminal, so no callback can fire into it
    /// after it goes away.
    shared: *mut Shared,
}

unsafe extern "C" fn on_write_pty(
    _terminal: ffi::GhosttyTerminal,
    userdata: *mut std::ffi::c_void,
    data: *const u8,
    len: usize,
) {
    if userdata.is_null() || data.is_null() || len == 0 {
        return;
    }
    // SAFETY: `userdata` is the pointer we installed via OPT_USERDATA and is valid until Drop.
    let shared = unsafe { &mut *userdata.cast::<Shared>() };
    if shared.pty_writes.len() + len > MAX_PENDING_PTY_WRITES {
        return;
    }
    // SAFETY: the library guarantees `len` readable bytes for the duration of the call.
    shared
        .pty_writes
        .extend_from_slice(unsafe { std::slice::from_raw_parts(data, len) });
}

unsafe extern "C" fn on_desktop_notification(
    _terminal: ffi::GhosttyTerminal,
    userdata: *mut std::ffi::c_void,
    notification: *const ffi::GhosttyTerminalDesktopNotification,
) {
    if userdata.is_null() || notification.is_null() {
        return;
    }
    // SAFETY: both pointers are valid for the duration of this synchronous callback.
    let shared = unsafe { &mut *userdata.cast::<Shared>() };
    let notification = unsafe { &*notification };
    let title = unsafe { notification.title.to_string_lossy() };
    let body = unsafe { notification.body.to_string_lossy() };
    shared.notifications.push(cmux_vt::Notification {
        // The header says title is "an empty string when the protocol omits it" — which is how OSC 9
        // arrives, since it carries only a body.
        title: (!title.is_empty()).then_some(title),
        body,
        id: None,
        source: cmux_vt::OscSource::Osc9,
    });
}

unsafe extern "C" fn on_progress_report(
    _terminal: ffi::GhosttyTerminal,
    userdata: *mut std::ffi::c_void,
    report: *const ffi::GhosttyTerminalProgressReport,
) {
    if userdata.is_null() || report.is_null() {
        return;
    }
    // SAFETY: both pointers are valid for the duration of this synchronous callback.
    let shared = unsafe { &mut *userdata.cast::<Shared>() };
    let report = unsafe { &*report };
    shared.progress.push(cmux_vt::Progress {
        state: report.state.clamp(0, u8::MAX as i32) as u8,
        // -1 means "omitted" per the header.
        percent: (report.progress >= 0).then_some(report.progress as u8),
    });
}

// SAFETY: the handle is exclusively owned by this struct and the C API has no thread-affinity
// requirement. `Sync` is deliberately NOT implemented: concurrent `vt_write` is unsound.
unsafe impl Send for GhosttyEngine {}

impl GhosttyEngine {
    /// Create a grid. `cols` and `rows` must both be non-zero.
    pub fn new(cols: u16, rows: u16) -> Result<Self, GhosttyError> {
        let api = ffi::api().map_err(GhosttyError::Load)?;
        if cols == 0 || rows == 0 {
            return Err(GhosttyError::Call {
                op: "ghostty_terminal_new",
                code: ffi::GHOSTTY_INVALID_VALUE,
            });
        }
        let mut terminal: ffi::GhosttyTerminal = std::ptr::null_mut();
        // SAFETY: NULL allocator selects the library default; `terminal` is a valid out-pointer.
        let code = unsafe { (api.terminal_new)(std::ptr::null(), &mut terminal, cols, rows) };
        check("ghostty_terminal_new", code)?;
        assert!(!terminal.is_null(), "GHOSTTY_SUCCESS with a null terminal");

        let shared = Box::into_raw(Box::new(Shared::default()));
        let engine = Self {
            api,
            terminal,
            cols,
            rows,
            dirty: false,
            shared,
        };

        // Install userdata first: every other callback receives it, so a callback firing before it
        // is set would have nowhere to write.
        engine.set_raw(ffi::OPT_USERDATA, shared.cast())?;
        engine.set_raw(ffi::OPT_WRITE_PTY, on_write_pty as *const std::ffi::c_void)?;
        engine.set_raw(
            ffi::OPT_DESKTOP_NOTIFICATION,
            on_desktop_notification as *const std::ffi::c_void,
        )?;
        engine.set_raw(
            ffi::OPT_PROGRESS_REPORT,
            on_progress_report as *const std::ffi::c_void,
        )?;

        Ok(engine)
    }

    /// Set a pointer-valued option.
    ///
    /// ⚠️ For pointer and callback options, `ghostty_terminal_set` takes the pointer **itself** as
    /// `value` — not a pointer to it. The header's own example is explicit:
    ///
    /// ```c
    /// ghostty_terminal_set(terminal, GHOSTTY_TERMINAL_OPT_USERDATA, records);
    /// ghostty_terminal_set(terminal, GHOSTTY_TERMINAL_OPT_WRITE_PTY, (const void*)on_write_pty);
    /// ```
    ///
    /// An earlier version of this wrapper passed `&value`, so the library retained the address of a
    /// stack temporary and dereferenced it on the next callback — which presented as
    /// `STATUS_ACCESS_VIOLATION` in an unrelated later test while every test passed in isolation.
    fn set_raw(&self, option: i32, value: *const std::ffi::c_void) -> Result<(), GhosttyError> {
        // SAFETY: `value` is either a live heap pointer we own or a function pointer with static
        // lifetime, matching the option's documented input type.
        let code = unsafe { (self.api.terminal_set)(self.terminal, option, value) };
        check("ghostty_terminal_set", code)
    }

    /// Borrow the callback side-channel.
    ///
    /// Safe because no libghostty call is in flight at any point this is used — the callbacks only
    /// fire synchronously from within `vt_write` and friends.
    fn shared_mut(&mut self) -> &mut Shared {
        // SAFETY: `self.shared` is a live allocation we own until `Drop`.
        unsafe { &mut *self.shared }
    }

    /// Take OSC 9 / OSC 777 notifications the engine reported natively.
    ///
    /// These arrive through `GHOSTTY_TERMINAL_OPT_DESKTOP_NOTIFICATION`, which is why
    /// [`cmux_vt::OscTee`] should run in [`cmux_vt::Scope::KittyOnly`] alongside this engine —
    /// otherwise each OSC 9 would be reported twice.
    pub fn take_notifications(&mut self) -> Vec<cmux_vt::Notification> {
        std::mem::take(&mut self.shared_mut().notifications)
    }

    /// Take OSC 9;4 progress reports.
    pub fn take_progress(&mut self) -> Vec<cmux_vt::Progress> {
        std::mem::take(&mut self.shared_mut().progress)
    }

    pub fn size(&self) -> (u16, u16) {
        (self.cols, self.rows)
    }

    /// The raw handle, for sibling APIs that take a terminal (the key encoder's
    /// `set_from_terminal`). Not public beyond the crate: handing the handle out would let callers
    /// bypass the invariants `GhosttyEngine` maintains.
    pub(crate) fn raw_terminal(&self) -> ffi::GhosttyTerminal {
        self.terminal
    }

    /// Clear the grid and all state.
    pub fn reset(&mut self) {
        // SAFETY: `self.terminal` is non-null for the lifetime of `self`.
        unsafe { (self.api.terminal_reset)(self.terminal) };
        self.dirty = true;
    }

    /// Take the bytes the terminal wants sent back to the PTY.
    ///
    /// **Must** be drained after every [`VtEngine::advance`] and written to the PTY master — see the
    /// module docs on ConPTY's DSR-CPR handshake.
    pub fn take_pty_writes(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.shared_mut().pty_writes)
    }

    /// Format the grid as text via `ghostty_formatter_*`.
    fn format_text(&self) -> Result<String, GhosttyError> {
        let mut formatter: ffi::GhosttyFormatter = std::ptr::null_mut();
        // SAFETY: valid terminal handle and out-pointer; NULL allocator = library default.
        let code = unsafe {
            (self.api.formatter_terminal_new)(std::ptr::null(), &mut formatter, self.terminal)
        };
        check("ghostty_formatter_terminal_new", code)?;

        /// Frees the formatter on every exit path, including the `?` below.
        struct FormatterGuard(&'static ffi::Api, ffi::GhosttyFormatter);
        impl Drop for FormatterGuard {
            fn drop(&mut self) {
                // SAFETY: freeing a handle we own exactly once.
                unsafe { (self.0.formatter_free)(self.1) };
            }
        }
        let guard = FormatterGuard(self.api, formatter);

        let mut out_ptr: *mut u8 = std::ptr::null_mut();
        let mut out_len: usize = 0;
        // SAFETY: both out-pointers are valid; the library allocates with the default allocator.
        let code = unsafe {
            (self.api.formatter_format_alloc)(guard.1, std::ptr::null(), &mut out_ptr, &mut out_len)
        };
        check("ghostty_formatter_format_alloc", code)?;

        if out_ptr.is_null() || out_len == 0 {
            return Ok(String::new());
        }
        // SAFETY: the library guarantees `out_len` readable bytes at `out_ptr` on success.
        let bytes = unsafe { std::slice::from_raw_parts(out_ptr, out_len) }.to_vec();
        // SAFETY: returning the block to the same allocator that produced it, with its exact length.
        unsafe { (self.api.free)(std::ptr::null(), out_ptr, out_len) };

        Ok(String::from_utf8_lossy(&bytes).into_owned())
    }
}

impl Drop for GhosttyEngine {
    fn drop(&mut self) {
        // Order matters: free the terminal first so no callback can fire into `shared` after it is
        // deallocated.
        // SAFETY: freeing a handle we own exactly once; the C API tolerates NULL.
        unsafe { (self.api.terminal_free)(self.terminal) };
        // SAFETY: `shared` came from `Box::into_raw` and is reclaimed exactly once here.
        drop(unsafe { Box::from_raw(self.shared) });
    }
}

impl VtEngine for GhosttyEngine {
    fn advance(&mut self, bytes: &[u8]) {
        if bytes.is_empty() {
            return;
        }
        // SAFETY: `bytes` is a valid slice for the duration of the call; the library copies what it
        // needs and tolerates arbitrary split points across calls.
        unsafe { (self.api.terminal_vt_write)(self.terminal, bytes.as_ptr(), bytes.len()) };
        self.dirty = true;
    }

    fn resize(&mut self, cols: u16, rows: u16) {
        if cols == 0 || rows == 0 || (cols, rows) == (self.cols, self.rows) {
            return;
        }
        // SAFETY: valid handle, non-zero dimensions.
        let code = unsafe { (self.api.terminal_resize)(self.terminal, cols, rows) };
        if code == ffi::GHOSTTY_SUCCESS {
            self.cols = cols;
            self.rows = rows;
            self.dirty = true;
        }
        // A failed resize keeps the previous geometry rather than desynchronising the grid from
        // what the renderer believes; the next resize retries.
    }

    fn screen_text(&self) -> Vec<String> {
        match self.format_text() {
            Ok(text) => text.lines().map(str::to_owned).collect(),
            Err(_) => Vec::new(),
        }
    }

    fn scrollback_rows(&self) -> usize {
        // Requires the grid_ref/screen APIs; wired up with the renderer in the next step, when there
        // is a consumer that needs it. Returning 0 is honest: no scrollback is exposed yet.
        0
    }

    fn is_dirty(&self) -> bool {
        self.dirty
    }

    fn clear_dirty(&mut self) {
        self.dirty = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The MSVC-links-a-gnu-ABI-DLL smoke test that ADR 0002 required in week 1.
    ///
    /// If this passes, the whole prebuilt strategy is sound: no Zig, no submodule, no static-archive
    /// problem.
    #[test]
    fn dll_loads_and_reports_its_version() {
        let version = library_version().unwrap_or_else(|| {
            panic!("could not load libghostty-vt: {:?}", load_error())
        });
        assert_eq!(
            version, "1.1.0",
            "loaded libghostty-vt should be the pinned 1.1.0, got {version:?}"
        );
    }

    #[test]
    fn rejects_zero_dimensions() {
        assert!(GhosttyEngine::new(0, 24).is_err());
        assert!(GhosttyEngine::new(80, 0).is_err());
    }

    #[test]
    fn plain_text_reaches_the_grid() {
        let mut engine = GhosttyEngine::new(80, 24).expect("new");
        assert!(!engine.is_dirty(), "a fresh grid is clean");
        engine.advance(b"hello cmux");
        assert!(engine.is_dirty(), "advance must mark the grid dirty");

        let text = engine.screen_text().join("\n");
        assert!(
            text.contains("hello cmux"),
            "expected written text in the grid, got {text:?}"
        );
    }

    #[test]
    fn dirty_flag_round_trips() {
        let mut engine = GhosttyEngine::new(20, 5).expect("new");
        engine.advance(b"x");
        assert!(engine.is_dirty());
        engine.clear_dirty();
        assert!(!engine.is_dirty(), "an unchanged pane must issue no draws");
        engine.advance(b"y");
        assert!(engine.is_dirty());
    }

    #[test]
    fn empty_advance_is_a_noop() {
        let mut engine = GhosttyEngine::new(20, 5).expect("new");
        engine.advance(b"");
        assert!(!engine.is_dirty(), "empty write must not dirty the grid");
    }

    #[test]
    fn resize_updates_geometry() {
        let mut engine = GhosttyEngine::new(80, 24).expect("new");
        assert_eq!(engine.size(), (80, 24));
        engine.resize(120, 40);
        assert_eq!(engine.size(), (120, 40));
        // Degenerate sizes are ignored rather than propagated to the grid.
        engine.resize(0, 10);
        assert_eq!(engine.size(), (120, 40));
    }

    #[test]
    fn csi_is_interpreted_not_echoed() {
        // Proves bytes are being parsed as VT rather than inserted literally: the cursor-position
        // sequence must not appear in the text dump.
        let mut engine = GhosttyEngine::new(40, 10).expect("new");
        engine.advance(b"\x1b[3;5Hplaced");
        let text = engine.screen_text().join("\n");
        assert!(text.contains("placed"), "got {text:?}");
        assert!(
            !text.contains("\x1b["),
            "escape sequence leaked into the grid: {text:?}"
        );
    }

    #[test]
    fn sequences_split_across_writes_still_parse() {
        // PTY reads chop output at arbitrary offsets, so this is the normal case.
        let mut whole = GhosttyEngine::new(40, 10).expect("new");
        whole.advance(b"\x1b[2;3Hsplit");

        let mut split = GhosttyEngine::new(40, 10).expect("new");
        for chunk in [&b"\x1b"[..], b"[2;", b"3H", b"spl", b"it"] {
            split.advance(chunk);
        }

        assert_eq!(whole.screen_text(), split.screen_text());
    }

    #[test]
    fn reset_clears_the_grid() {
        let mut engine = GhosttyEngine::new(40, 10).expect("new");
        engine.advance(b"transient");
        assert!(engine.screen_text().join("\n").contains("transient"));
        engine.reset();
        assert!(!engine.screen_text().join("\n").contains("transient"));
    }

    /// The finding that mattered most in sprint 1: ConPTY withholds child output until DSR-CPR is
    /// answered, and the engine is what answers it. If this regresses, every pane hangs blank.
    #[test]
    fn dsr_cursor_position_query_produces_a_pty_reply() {
        let mut engine = GhosttyEngine::new(80, 24).expect("new");
        assert!(engine.take_pty_writes().is_empty(), "nothing queued yet");

        engine.advance(b"\x1b[6n");
        let reply = engine.take_pty_writes();

        assert!(
            !reply.is_empty(),
            "engine must answer DSR-CPR or ConPTY never releases output"
        );
        let text = String::from_utf8_lossy(&reply);
        assert!(
            text.starts_with("\x1b[") && text.ends_with('R'),
            "expected a CPR report (ESC [ row ; col R), got {text:?}"
        );
        // Draining must be idempotent.
        assert!(engine.take_pty_writes().is_empty());
    }

    #[test]
    fn device_attributes_query_also_replies() {
        // Programs commonly probe with DA1 before drawing; an unanswered probe stalls them too.
        let mut engine = GhosttyEngine::new(80, 24).expect("new");
        engine.advance(b"\x1b[c");
        assert!(
            !engine.take_pty_writes().is_empty(),
            "DA1 (CSI c) should produce a response"
        );
    }

    #[test]
    fn osc9_is_delivered_natively_by_the_engine() {
        // Proves the 1.1.0 header's claim and ADR 0002's amendment: OSC 9/777 need no tee.
        let mut engine = GhosttyEngine::new(80, 24).expect("new");
        engine.advance(b"\x1b]9;build finished\x07");
        let notifications = engine.take_notifications();
        assert_eq!(notifications.len(), 1, "got {notifications:?}");
        assert_eq!(notifications[0].body, "build finished");
        assert!(engine.take_notifications().is_empty(), "drain is idempotent");
    }

    #[test]
    fn osc777_is_delivered_natively_with_a_title() {
        let mut engine = GhosttyEngine::new(80, 24).expect("new");
        engine.advance(b"\x1b]777;notify;Agent;needs input\x1b\\");
        let notifications = engine.take_notifications();
        assert_eq!(notifications.len(), 1, "got {notifications:?}");
        assert_eq!(notifications[0].title.as_deref(), Some("Agent"));
        assert_eq!(notifications[0].body, "needs input");
    }

    #[test]
    fn osc9_4_arrives_as_progress_not_notification() {
        let mut engine = GhosttyEngine::new(80, 24).expect("new");
        engine.advance(b"\x1b]9;4;1;73\x07");
        assert!(
            engine.take_notifications().is_empty(),
            "progress must not light the notification ring"
        );
        let progress = engine.take_progress();
        assert_eq!(progress.len(), 1, "got {progress:?}");
        assert_eq!(progress[0].percent, Some(73));
    }

    #[test]
    fn osc99_is_not_handled_by_the_engine() {
        // The reason OscTee still exists. If this ever starts passing, upstream has implemented
        // kitty notifications and the tee can be deleted — see ADR 0002's reversal trigger 5.
        let mut engine = GhosttyEngine::new(80, 24).expect("new");
        engine.advance(b"\x1b]99;i=1;kitty notification\x1b\\");
        assert!(
            engine.take_notifications().is_empty(),
            "libghostty-vt 1.1.0 parses but does not implement OSC 99; if this fails, revisit \
             ADR 0002 and drop OscTee"
        );
    }

    /// Regression guard for the callback-registration bug.
    ///
    /// `ghostty_terminal_set` takes a pointer/callback **by value**, not by address. Passing
    /// `&value` made the library retain the address of a stack temporary; the corruption only
    /// surfaced once a later engine fired a callback, so every test passed in isolation while the
    /// suite died with `STATUS_ACCESS_VIOLATION`. Build, format, drop, rebuild, fire a callback is
    /// the minimal reproduction.
    #[test]
    fn callbacks_survive_an_earlier_engine_being_dropped() {
        let mut first = GhosttyEngine::new(40, 10).expect("new first");
        first.advance(b"\x1b[3;5Hplaced");
        let _ = first.screen_text();
        drop(first);

        let mut second = GhosttyEngine::new(80, 24).expect("new second");
        second.advance(b"\x1b[c");
        assert!(
            !second.take_pty_writes().is_empty(),
            "a fresh engine's callbacks must not depend on a dropped engine's stack"
        );
    }

    /// Several engines alive at once must each receive their own userdata.
    #[test]
    fn concurrent_engines_keep_separate_state() {
        let mut a = GhosttyEngine::new(40, 10).expect("new a");
        let mut b = GhosttyEngine::new(40, 10).expect("new b");

        a.advance(b"\x1b]9;from-a\x07");
        b.advance(b"\x1b]9;from-b\x07");

        let a_notes = a.take_notifications();
        let b_notes = b.take_notifications();
        assert_eq!(a_notes.len(), 1, "a: {a_notes:?}");
        assert_eq!(b_notes.len(), 1, "b: {b_notes:?}");
        assert_eq!(a_notes[0].body, "from-a");
        assert_eq!(b_notes[0].body, "from-b");
    }

    #[test]
    fn engine_is_send() {
        // The control socket's worker lane moves panes between threads.
        fn assert_send<T: Send>() {}
        assert_send::<GhosttyEngine>();
    }
}
