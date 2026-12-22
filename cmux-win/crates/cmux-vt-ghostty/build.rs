//! Locates the libghostty-vt prebuilt and bakes its path in, with no Zig and no submodule.
//!
//! Implements ADR 0002 binding condition 1. The upstream `ghostty-vt-sys` build script shells out to
//! `zig build` against the `ghostty` submodule; this one consumes the published release archive.
//!
//! No `rustc-link-lib` is emitted: MSVC cannot link the static archive ("rejects some of its symbols
//! and sections"), and a static import of the DLL would require `ghostty-vt.dll` to sit beside every
//! binary — including unit-test executables, which Cargo places in a directory this script cannot
//! predict. `src/ffi.rs` loads the DLL with `LoadLibraryW` instead, so all this script has to do is
//! find it and verify the archive is intact.
//!
//! Override the archive location with `CMUX_GHOSTTY_VT_PREBUILT=<unpacked dir>`.

use std::path::{Path, PathBuf};
use std::{env, fs};

/// Pinned so a silent upstream bump cannot change VT semantics underneath us.
const VERSION: &str = "1.1.0";

fn main() {
    println!("cargo:rerun-if-env-changed=CMUX_GHOSTTY_VT_PREBUILT");

    let root = resolve_prebuilt();
    let dll = root.join("bin").join("ghostty-vt.dll");

    assert!(
        dll.exists(),
        "missing {}\n\n\
         Fetch and unpack the prebuilt release:\n  \
         mkdir -p vendor/libghostty-vt && cd vendor/libghostty-vt\n  \
         curl -fsSLO https://release.files.ghostty.org/libghostty-vt/{VERSION}/ghostty-vt-{VERSION}-x86_64-windows-gnu.zip\n  \
         unzip ghostty-vt-{VERSION}-x86_64-windows-gnu.zip\n\n\
         Or set CMUX_GHOSTTY_VT_PREBUILT to an unpacked release directory.",
        dll.display()
    );

    // The headers are not parsed (the FFI is hand-written) but their absence means a truncated or
    // wrong archive, which is worth catching here rather than at the first GetProcAddress failure.
    let header = root.join("include").join("ghostty").join("vt.h");
    assert!(
        header.exists(),
        "prebuilt at {} has bin/ but no include/ghostty/vt.h — archive looks incomplete",
        root.display()
    );

    println!("cargo:rerun-if-changed={}", dll.display());

    let dll = fs::canonicalize(&dll).unwrap_or(dll);
    // Strip the \\?\ prefix canonicalize adds on Windows; LoadLibraryW accepts it, but a plain path
    // is far easier to read in the error message when loading fails.
    let dll = dll.to_string_lossy().replace(r"\\?\", "");
    println!("cargo:rustc-env=CMUX_GHOSTTY_VT_DLL={dll}");
    println!("cargo:include={}", root.join("include").display());
}

fn resolve_prebuilt() -> PathBuf {
    if let Ok(dir) = env::var("CMUX_GHOSTTY_VT_PREBUILT") {
        let dir = PathBuf::from(dir);
        assert!(
            dir.join("bin").is_dir(),
            "CMUX_GHOSTTY_VT_PREBUILT={} has no bin/ subdirectory",
            dir.display()
        );
        return dir;
    }

    // Default: the vendored archive at <workspace>/vendor/libghostty-vt/.
    let manifest = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let workspace = manifest
        .parent()
        .and_then(Path::parent)
        .expect("crate is nested at <workspace>/crates/<name>");
    workspace
        .join("vendor")
        .join("libghostty-vt")
        .join(format!("ghostty-vt-{VERSION}-x86_64-windows-gnu"))
}
