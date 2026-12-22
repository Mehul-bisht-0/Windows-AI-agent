//! FFI for the subset of libghostty-vt 1.1.0 that cmux-win uses.
//!
//! Hand-written rather than bindgen-generated: bindgen needs libclang, a third toolchain dependency
//! after Rust and MSVC, and ADR 0002 credits this option partly for adding **zero** new build
//! requirements. The surface is small and the C ABI is stable from 1.0.
//!
//! ## Why the DLL is loaded explicitly rather than imported
//!
//! MSVC cannot link libghostty-vt's static archive ("rejects some of its symbols and sections"), so
//! the DLL is mandatory. A static import then requires `ghostty-vt.dll` to sit next to *every*
//! binary that uses it — and Cargo places unit-test executables in a build-script-relative directory
//! whose name is not known when the build script runs, so no copy strategy reaches it reliably.
//! Observed as `STATUS_DLL_NOT_FOUND` (0xc0000135) on every test.
//!
//! Loading with `LoadLibraryW`/`GetProcAddress` removes the placement problem outright: the path is
//! chosen at runtime. `portable-pty` already does exactly this for `conpty.dll`, so it is also the
//! established pattern in this dependency set.
//!
//! Resolution order:
//! 1. `CMUX_GHOSTTY_VT_DLL` at runtime — lets a packaged build point anywhere.
//! 2. The absolute path baked in at compile time by `build.rs`.
//! 3. Bare `ghostty-vt.dll`, i.e. the normal Windows search order, for an installed app.

use std::ffi::{CStr, OsStr, c_char, c_void};
use std::os::windows::ffi::OsStrExt as _;
use std::sync::OnceLock;

pub type GhosttyTerminal = *mut c_void;
pub type GhosttyKeyEncoder = *mut c_void;
pub type GhosttyKeyEvent = *mut c_void;
pub type GhosttyFormatter = *mut c_void;
pub type GhosttyAllocator = c_void;

/// `GhosttyResult` from `vt/types.h`. Success is zero; errors are negative.
pub type GhosttyResult = i32;

pub const GHOSTTY_SUCCESS: GhosttyResult = 0;
pub const GHOSTTY_OUT_OF_MEMORY: GhosttyResult = -1;
pub const GHOSTTY_INVALID_VALUE: GhosttyResult = -2;

/// `GhosttyTerminalOption` discriminants from `vt/terminal.h`.
///
/// Passed by value to `ghostty_terminal_set`, so the numbers are part of the ABI. Taken from the
/// pinned 1.1.0 header; an unknown option returns `GHOSTTY_UNSUPPORTED` rather than misbehaving,
/// which makes a wrong number loud instead of silent.
pub const OPT_USERDATA: i32 = 1;
pub const OPT_WRITE_PTY: i32 = 2;
pub const OPT_DESKTOP_NOTIFICATION: i32 = 30;
pub const OPT_PROGRESS_REPORT: i32 = 31;

/// `GhosttyKeyAction` from `vt/key/event.h`.
pub const KEY_ACTION_PRESS: i32 = 1;

/// `GhosttyKeyEncoderOption::GHOSTTY_KEY_ENCODER_OPT_WIN32_INPUT`.
///
/// Relevant because `portable-pty` creates the ConPTY with `PSEUDOCONSOLE_WIN32_INPUT_MODE`, so the
/// console expects win32-input-mode encoded keys rather than plain VT.
pub const KEY_ENCODER_OPT_WIN32_INPUT: i32 = 9;

/// `GhosttyString` — a borrowed byte slice. Frozen layout.
#[repr(C)]
pub struct GhosttyString {
    pub ptr: *const u8,
    pub len: usize,
}

impl GhosttyString {
    /// # Safety
    /// `ptr` must be valid for `len` bytes, or `len` must be zero.
    pub unsafe fn to_string_lossy(&self) -> String {
        if self.ptr.is_null() || self.len == 0 {
            return String::new();
        }
        // SAFETY: the caller guarantees the borrow is valid for the duration of the call.
        let bytes = unsafe { std::slice::from_raw_parts(self.ptr, self.len) };
        String::from_utf8_lossy(bytes).into_owned()
    }
}

/// `GhosttyTerminalDesktopNotification` — documented as a frozen 32-byte layout on 64-bit.
#[repr(C)]
pub struct GhosttyTerminalDesktopNotification {
    pub title: GhosttyString,
    pub body: GhosttyString,
}

/// `GhosttyTerminalProgressReport` — frozen 8-byte layout.
#[repr(C)]
pub struct GhosttyTerminalProgressReport {
    /// `GhosttyTerminalProgressState`: 0 remove, 1 set, 2 error, 3 indeterminate, 4 pause.
    pub state: i32,
    /// 0–100, or -1 when omitted.
    pub progress: i8,
}

// The callback signatures are written out at each `unsafe extern "C" fn` definition in lib.rs rather
// than as aliases here. `ghostty_terminal_set` takes the function pointer *by value* cast to
// `*const c_void`, so an alias would only be used to name a type we never actually spell.

pub fn result_name(code: GhosttyResult) -> &'static str {
    match code {
        GHOSTTY_SUCCESS => "GHOSTTY_SUCCESS",
        GHOSTTY_OUT_OF_MEMORY => "GHOSTTY_OUT_OF_MEMORY",
        GHOSTTY_INVALID_VALUE => "GHOSTTY_INVALID_VALUE",
        _ => "GHOSTTY_<unknown>",
    }
}

// kernel32 is linked by default on every MSVC target, so declaring these costs no dependency.
unsafe extern "system" {
    fn LoadLibraryW(path: *const u16) -> *mut c_void;
    fn GetProcAddress(module: *mut c_void, name: *const c_char) -> *mut c_void;
}

type VersionFn = unsafe extern "C" fn() -> *const c_char;
type TerminalNewFn =
    unsafe extern "C" fn(*const GhosttyAllocator, *mut GhosttyTerminal, u16, u16) -> GhosttyResult;
type TerminalFreeFn = unsafe extern "C" fn(GhosttyTerminal);
type TerminalVtWriteFn = unsafe extern "C" fn(GhosttyTerminal, *const u8, usize);
type TerminalResizeFn = unsafe extern "C" fn(GhosttyTerminal, u16, u16) -> GhosttyResult;
type TerminalResetFn = unsafe extern "C" fn(GhosttyTerminal);
type TerminalSetFn = unsafe extern "C" fn(GhosttyTerminal, i32, *const c_void) -> GhosttyResult;
type KeyEncoderNewFn =
    unsafe extern "C" fn(*const GhosttyAllocator, *mut GhosttyKeyEncoder) -> GhosttyResult;
type KeyEncoderFreeFn = unsafe extern "C" fn(GhosttyKeyEncoder);
type KeyEncoderSetFn =
    unsafe extern "C" fn(GhosttyKeyEncoder, i32, *const c_void) -> GhosttyResult;
type KeyEncoderSetFromTerminalFn =
    unsafe extern "C" fn(GhosttyKeyEncoder, GhosttyTerminal) -> GhosttyResult;
type KeyEncoderEncodeFn = unsafe extern "C" fn(
    GhosttyKeyEncoder,
    GhosttyKeyEvent,
    *mut u8,
    usize,
    *mut usize,
) -> GhosttyResult;
type KeyEventNewFn =
    unsafe extern "C" fn(*const GhosttyAllocator, *mut GhosttyKeyEvent) -> GhosttyResult;
type KeyEventFreeFn = unsafe extern "C" fn(GhosttyKeyEvent);
type KeyEventSetActionFn = unsafe extern "C" fn(GhosttyKeyEvent, i32) -> GhosttyResult;
type KeyEventSetKeyFn = unsafe extern "C" fn(GhosttyKeyEvent, u32) -> GhosttyResult;
type KeyEventSetModsFn = unsafe extern "C" fn(GhosttyKeyEvent, u32) -> GhosttyResult;
type KeyEventSetUtf8Fn = unsafe extern "C" fn(GhosttyKeyEvent, GhosttyString) -> GhosttyResult;
type FormatterNewFn = unsafe extern "C" fn(
    *const GhosttyAllocator,
    *mut GhosttyFormatter,
    GhosttyTerminal,
) -> GhosttyResult;
type FormatterFormatAllocFn = unsafe extern "C" fn(
    GhosttyFormatter,
    *const GhosttyAllocator,
    *mut *mut u8,
    *mut usize,
) -> GhosttyResult;
type FormatterFreeFn = unsafe extern "C" fn(GhosttyFormatter);
type FreeFn = unsafe extern "C" fn(*const GhosttyAllocator, *mut u8, usize);

/// Resolved entry points. Mirrors `include/ghostty/vt/*.h` from the pinned release.
pub struct Api {
    pub version: VersionFn,
    pub terminal_new: TerminalNewFn,
    pub terminal_free: TerminalFreeFn,
    pub terminal_vt_write: TerminalVtWriteFn,
    pub terminal_resize: TerminalResizeFn,
    pub terminal_reset: TerminalResetFn,
    pub terminal_set: TerminalSetFn,
    pub key_encoder_new: KeyEncoderNewFn,
    pub key_encoder_free: KeyEncoderFreeFn,
    pub key_encoder_set: KeyEncoderSetFn,
    pub key_encoder_set_from_terminal: KeyEncoderSetFromTerminalFn,
    pub key_encoder_encode: KeyEncoderEncodeFn,
    pub key_event_new: KeyEventNewFn,
    pub key_event_free: KeyEventFreeFn,
    pub key_event_set_action: KeyEventSetActionFn,
    pub key_event_set_key: KeyEventSetKeyFn,
    pub key_event_set_mods: KeyEventSetModsFn,
    pub key_event_set_utf8: KeyEventSetUtf8Fn,
    pub formatter_terminal_new: FormatterNewFn,
    pub formatter_format_alloc: FormatterFormatAllocFn,
    pub formatter_free: FormatterFreeFn,
    pub free: FreeFn,
}

// SAFETY: the entries are immutable function pointers into a library that is never unloaded.
unsafe impl Send for Api {}
unsafe impl Sync for Api {}

static API: OnceLock<Result<Api, String>> = OnceLock::new();

/// Resolve the library, loading it on first call.
///
/// Returns `Err` with a diagnosable message instead of aborting: a missing DLL is a deployment
/// problem the caller should be able to report, not a panic deep inside a pane.
pub fn api() -> Result<&'static Api, &'static str> {
    match API.get_or_init(load) {
        Ok(api) => Ok(api),
        Err(err) => Err(err.as_str()),
    }
}

fn candidate_paths() -> Vec<String> {
    let mut candidates = Vec::new();
    if let Ok(path) = std::env::var("CMUX_GHOSTTY_VT_DLL") {
        candidates.push(path);
    }
    candidates.push(env!("CMUX_GHOSTTY_VT_DLL").to_string());
    candidates.push("ghostty-vt.dll".to_string());
    candidates
}

fn load() -> Result<Api, String> {
    let mut attempts = Vec::new();
    for candidate in candidate_paths() {
        let wide: Vec<u16> = OsStr::new(&candidate)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        // SAFETY: `wide` is a NUL-terminated UTF-16 path valid for the call.
        let module = unsafe { LoadLibraryW(wide.as_ptr()) };
        if module.is_null() {
            attempts.push(candidate);
            continue;
        }
        return unsafe { resolve(module) }.map_err(|missing| {
            format!("loaded {candidate} but it does not export {missing}; version mismatch?")
        });
    }
    Err(format!(
        "could not load ghostty-vt.dll (tried: {}). Fetch the prebuilt into vendor/, or set \
         CMUX_GHOSTTY_VT_DLL.",
        attempts.join(", ")
    ))
}

/// # Safety
/// `module` must be a live module handle from `LoadLibraryW`.
unsafe fn resolve(module: *mut c_void) -> Result<Api, &'static str> {
    /// Resolve one symbol, transmuting to the declared signature.
    macro_rules! sym {
        ($name:literal, $ty:ty) => {{
            // SAFETY: the literal is NUL-terminated and the signature matches the header.
            let ptr = unsafe { GetProcAddress(module, concat!($name, "\0").as_ptr().cast()) };
            if ptr.is_null() {
                return Err($name);
            }
            // SAFETY: `$ty` mirrors the declaration in include/ghostty/vt/*.h for this symbol.
            unsafe { std::mem::transmute::<*mut c_void, $ty>(ptr) }
        }};
    }

    Ok(Api {
        version: sym!("ghostty_version", VersionFn),
        terminal_new: sym!("ghostty_terminal_new", TerminalNewFn),
        terminal_free: sym!("ghostty_terminal_free", TerminalFreeFn),
        terminal_vt_write: sym!("ghostty_terminal_vt_write", TerminalVtWriteFn),
        terminal_resize: sym!("ghostty_terminal_resize", TerminalResizeFn),
        terminal_reset: sym!("ghostty_terminal_reset", TerminalResetFn),
        terminal_set: sym!("ghostty_terminal_set", TerminalSetFn),
        key_encoder_new: sym!("ghostty_key_encoder_new", KeyEncoderNewFn),
        key_encoder_free: sym!("ghostty_key_encoder_free", KeyEncoderFreeFn),
        key_encoder_set: sym!("ghostty_key_encoder_set", KeyEncoderSetFn),
        key_encoder_set_from_terminal: sym!(
            "ghostty_key_encoder_set_from_terminal",
            KeyEncoderSetFromTerminalFn
        ),
        key_encoder_encode: sym!("ghostty_key_encoder_encode", KeyEncoderEncodeFn),
        key_event_new: sym!("ghostty_key_event_new", KeyEventNewFn),
        key_event_free: sym!("ghostty_key_event_free", KeyEventFreeFn),
        key_event_set_action: sym!("ghostty_key_event_set_action", KeyEventSetActionFn),
        key_event_set_key: sym!("ghostty_key_event_set_key", KeyEventSetKeyFn),
        key_event_set_mods: sym!("ghostty_key_event_set_mods", KeyEventSetModsFn),
        key_event_set_utf8: sym!("ghostty_key_event_set_utf8", KeyEventSetUtf8Fn),
        formatter_terminal_new: sym!("ghostty_formatter_terminal_new", FormatterNewFn),
        formatter_format_alloc: sym!("ghostty_formatter_format_alloc", FormatterFormatAllocFn),
        formatter_free: sym!("ghostty_formatter_free", FormatterFreeFn),
        free: sym!("ghostty_free", FreeFn),
    })
}

/// The library's own version string, or `None` if it could not be loaded.
pub fn version() -> Option<String> {
    let api = api().ok()?;
    // SAFETY: returns a static NUL-terminated string owned by the library.
    let ptr = unsafe { (api.version)() };
    if ptr.is_null() {
        return None;
    }
    Some(unsafe { CStr::from_ptr(ptr) }.to_string_lossy().into_owned())
}
