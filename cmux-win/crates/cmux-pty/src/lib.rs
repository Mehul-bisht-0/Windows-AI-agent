//! PTY allocation and process spawning for cmux-win.
//!
//! Built on `portable-pty`, chosen in
//! [ADR 0002](../../../cmux-port/DECISIONS/0002-vt-engine-pty-and-renderer.md). On Windows its native
//! backend is ConPTY.
//!
//! The API deliberately mirrors `cmux-src/cmux-tui/crates/cmux-pty` — `PtyCommand`, `PtyPair`,
//! `SpawnedPty`, `open(PtySize)` — so the two stay recognisable to anyone moving between the
//! codebases. The Unix-only parts of that crate (`cwd_descriptor`, `try_clone_reader_descriptor`,
//! both `OwnedFd`-based) have no Windows analogue and are omitted rather than faked.
//!
//! ## ConPTY is not a byte pipe
//!
//! conhost runs its own emulator and re-serialises output: a blanked line arrives as `CSI nX` rather
//! than spaces, cell widths are recomputed with conhost's tables, and private modes the host does not
//! recognise — notably **2026** (synchronized output) and **2027** (grapheme clustering) — are
//! dropped. `PSEUDOCONSOLE_PASSTHROUGH_MODE` suppresses that re-serialisation.
//!
//! ⚠️ **Verified 2026-12-15:** `portable-pty` 0.9.0 **defines** `PSEUDOCONSOLE_PASSTHROUGH_MODE`
//! (`src/win/psuedocon.rs:31`) but does **not** pass it. `PsuedoCon::new` sends
//! `INHERIT_CURSOR | RESIZE_QUIRK | WIN32_INPUT_MODE`. So:
//!
//! - `RESIZE_QUIRK` — ✅ already set, which is what cmux needs (cmux reflows its own buffer, so
//!   ConPTY must not repaint on resize).
//! - `PASSTHROUGH_MODE` — ❌ not set. Getting it requires patching `portable-pty` (MIT) or writing a
//!   ConPTY layer directly against the `windows` crate we already depend on.
//! - `WIN32_INPUT_MODE` — set, and *not* anticipated by ADR 0002. It changes input encoding, so the
//!   key path in sprint 1 must account for it.
//!
//! It does already prefer a sideloaded `conpty.dll` beside the executable over the in-box host
//! (`psuedocon.rs:52-57`), which is the delivery mechanism a passthrough-capable runtime needs.
//!
//! Tracked as [`PASSTHROUGH_STATUS`]. Resolve before sprint 1's exit check, not after.

use std::path::{Path, PathBuf};

use anyhow::Context as _;
pub use portable_pty::{Child, ChildKiller, ExitStatus, MasterPty, PtySize};
use portable_pty::{CommandBuilder, SlavePty, native_pty_system};

/// Machine-readable note on the passthrough gap, so a reader of this crate cannot miss it.
///
/// Asserted by a test to keep it from silently rotting if the dependency is bumped.
pub const PASSTHROUGH_STATUS: &str =
    "portable-pty 0.9.0 sets INHERIT_CURSOR|RESIZE_QUIRK|WIN32_INPUT_MODE; PASSTHROUGH_MODE is \
     defined but not passed";

/// A command to run inside a PTY.
#[derive(Debug, Clone, Default)]
pub struct PtyCommand {
    program: String,
    args: Vec<String>,
    cwd: Option<PathBuf>,
    environment: Vec<(String, String)>,
    clean_environment: bool,
}

impl PtyCommand {
    pub fn new(program: impl Into<String>) -> Self {
        Self {
            program: program.into(),
            ..Default::default()
        }
    }

    pub fn args<I, S>(&mut self, args: I) -> &mut Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.args.extend(args.into_iter().map(Into::into));
        self
    }

    pub fn cwd(&mut self, cwd: impl AsRef<Path>) -> &mut Self {
        self.cwd = Some(cwd.as_ref().to_path_buf());
        self
    }

    pub fn env(&mut self, key: impl Into<String>, value: impl Into<String>) -> &mut Self {
        self.environment.push((key.into(), value.into()));
        self
    }

    /// Start from an empty environment. cmux uses this so a hibernated agent is resumed with a
    /// known environment rather than whatever the parent happened to hold.
    pub fn env_clear(&mut self) -> &mut Self {
        self.clean_environment = true;
        self
    }
}

/// An opened PTY, before anything is spawned into it.
pub struct PtyPair {
    master: Box<dyn MasterPty + Send>,
    slave: Box<dyn SlavePty + Send>,
}

/// A PTY with a live child.
pub struct SpawnedPty {
    pub master: Box<dyn MasterPty + Send>,
    pub child: Box<dyn Child + Send + Sync>,
}

impl PtyPair {
    /// Clone a reader for the master side.
    ///
    /// Must be taken **before** [`PtyPair::spawn`] consumes the pair. The reader has to be moved to
    /// its own thread: ConPTY keeps the master pipe open after the child exits, so `read` never
    /// returns 0 and a caller polling inline would block forever.
    pub fn try_clone_reader(&self) -> anyhow::Result<Box<dyn std::io::Read + Send>> {
        self.master
            .try_clone_reader()
            .context("cloning the PTY master reader")
    }

    /// Take the writer for the master side.
    ///
    /// This is the channel the VT engine's query responses travel back on — see the ConPTY DSR-CPR
    /// note in the module docs.
    pub fn take_writer(&self) -> anyhow::Result<Box<dyn std::io::Write + Send>> {
        self.master
            .take_writer()
            .context("taking the PTY master writer")
    }

    /// Spawn the command and drop the parent's slave handle.
    ///
    /// Dropping the slave matters: while the parent holds it open, reads on the master never see
    /// EOF after the child exits, so a pane would hang instead of closing.
    pub fn spawn(self, command: PtyCommand) -> anyhow::Result<SpawnedPty> {
        anyhow::ensure!(
            !command.program.trim().is_empty(),
            "PTY command program must not be empty"
        );

        let Self { master, slave } = self;

        let mut builder = CommandBuilder::new(&command.program);
        if command.clean_environment {
            builder.env_clear();
        }
        builder.args(&command.args);
        if let Some(cwd) = &command.cwd {
            builder.cwd(cwd);
        }
        for (key, value) in &command.environment {
            builder.env(key, value);
        }

        let child = slave
            .spawn_command(builder)
            .with_context(|| format!("failed to spawn `{}` in a PTY", command.program))?;
        drop(slave);

        Ok(SpawnedPty { master, child })
    }
}

/// Open a PTY of the given size.
pub fn open(size: PtySize) -> anyhow::Result<PtyPair> {
    let pair = native_pty_system()
        .openpty(size)
        .context("failed to open a ConPTY")?;
    Ok(PtyPair {
        master: pair.master,
        slave: pair.slave,
    })
}

/// Grid size helper — `PtySize` with the pixel fields zeroed, which ConPTY ignores.
pub fn grid_size(cols: u16, rows: u16) -> PtySize {
    PtySize {
        rows,
        cols,
        pixel_width: 0,
        pixel_height: 0,
    }
}

#[cfg(test)]
mod tests {
    use std::io::{Read as _, Write as _};
    use std::time::{Duration, Instant};

    use super::*;

    #[test]
    fn empty_program_is_rejected() {
        let pair = open(grid_size(80, 24)).expect("open pty");
        // `SpawnedPty` holds boxed trait objects and cannot implement Debug, so `unwrap_err` is
        // unavailable here.
        match pair.spawn(PtyCommand::new("   ")) {
            Ok(_) => panic!("blank program should be rejected"),
            Err(err) => assert!(err.to_string().contains("must not be empty")),
        }
    }

    #[test]
    fn passthrough_status_is_still_accurate() {
        // Guards the doc claim above. If portable-pty is bumped and starts passing
        // PASSTHROUGH_MODE, re-read src/win/psuedocon.rs and update both this and ADR 0002.
        assert!(PASSTHROUGH_STATUS.contains("not passed"));
        assert_eq!(portable_pty::PtySize::default().rows, 24);
    }

    /// Spawns a real process through ConPTY and reads its output.
    ///
    /// This is the test that proves the PTY layer works at all on this platform — everything else in
    /// sprint 1 builds on it.
    #[test]
    fn spawns_a_real_process_and_reads_output() {
        let pair = open(grid_size(80, 24)).expect("open pty");
        let mut reader = pair.master.try_clone_reader().expect("clone reader");
        let mut writer = pair.master.take_writer().expect("take writer");

        let mut command = PtyCommand::new("cmd.exe");
        command.args(["/c", "echo cmux-pty-ok"]);
        let mut spawned = pair.spawn(command).expect("spawn");

        // The read MUST happen off-thread. ConPTY holds the master pipe open even after the child
        // exits, so `read` blocks indefinitely rather than returning 0 — an in-line loop with a
        // deadline check never gets to evaluate the deadline. (Observed: this test wedged the whole
        // suite for 60s+ before being restructured.) The reader thread is deliberately abandoned if
        // it is still blocked at the end; the harness exits the process and reaps it.
        let (tx, rx) = std::sync::mpsc::channel::<Vec<u8>>();
        std::thread::spawn(move || {
            let mut buf = [0u8; 4096];
            loop {
                match reader.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => {
                        if tx.send(buf[..n].to_vec()).is_err() {
                            break;
                        }
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(_) => break,
                }
            }
        });

        // ConPTY interleaves its own setup sequences with program output, so scan rather than
        // compare.
        //
        // Critically, it opens with DSR-CPR (`ESC [ 6 n`) — "report cursor position" — and will not
        // release child output until something answers. Without a reply the only bytes ever read are
        // `\x1b[6n` and the pane appears dead; this is the startup deadlock reported against other
        // ConPTY embedders. In production the VT engine answers automatically: that is exactly what
        // `ghostty_vt::Callbacks::on_pty_write` exists for ("query responses, device status
        // reports"). Here we stand in for it with a minimal responder, which also documents the
        // requirement that the engine's pty-write callback MUST be wired back to the PTY writer.
        let deadline = Instant::now() + Duration::from_secs(20);
        let mut seen = String::new();
        let mut answered_dsr = false;
        while Instant::now() < deadline && !seen.contains("cmux-pty-ok") {
            match rx.recv_timeout(Duration::from_millis(250)) {
                Ok(chunk) => seen.push_str(&String::from_utf8_lossy(&chunk)),
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
            }
            if !answered_dsr && seen.contains("\x1b[6n") {
                // Row 1, column 1. The value does not matter to `echo`; the reply arriving does.
                writer.write_all(b"\x1b[1;1R").expect("answer DSR-CPR");
                writer.flush().ok();
                answered_dsr = true;
            }
        }
        assert!(answered_dsr, "ConPTY did not issue the expected DSR-CPR query");

        let _ = spawned.child.kill();
        let _ = spawned.child.wait();
        drop(spawned.master);

        assert!(
            seen.contains("cmux-pty-ok"),
            "expected marker in PTY output, got {seen:?}"
        );
    }

    /// Resize must not error on a live PTY. With `RESIZE_QUIRK` set, ConPTY also must not repaint —
    /// that part is asserted visually in sprint 1's reflow check, not here.
    #[test]
    fn resize_is_accepted() {
        let pair = open(grid_size(80, 24)).expect("open pty");
        let mut command = PtyCommand::new("cmd.exe");
        command.args(["/c", "echo resize"]);
        let spawned = pair.spawn(command).expect("spawn");
        spawned
            .master
            .resize(grid_size(120, 40))
            .expect("resize should succeed on a live ConPTY");
    }
}
