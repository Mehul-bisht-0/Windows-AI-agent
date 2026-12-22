//! A terminal pane: ConPTY + VT engine + OSC tee, wired together.
//!
//! This is the unit a split holds and the renderer draws. It owns the three sprint-1 components and,
//! critically, the **write-back loop** between them.
//!
//! ## The loop, and why it is not optional
//!
//! ```text
//!   ConPTY ──output──▶ reader thread ──▶ Pane::pump
//!                                          ├─▶ VtEngine::advance   (grid state)
//!                                          ├─▶ OscTee::feed        (OSC 99 only)
//!                                          └─▶ take_pty_writes ──▶ ConPTY input
//! ```
//!
//! That last arrow is what makes a pane work at all. ConPTY opens with DSR-CPR (`ESC [ 6 n`) and
//! withholds **all** child output until something answers. Measured in sprint 1: without the reply a
//! read returns only those four bytes and blocks indefinitely; with it, the same exchange completes
//! in milliseconds. libghostty-vt generates the reply, but only if the loop carries it back.
//!
//! ## Division of labour for notifications
//!
//! libghostty-vt 1.1.0 delivers OSC 9 and OSC 777 natively via
//! `GHOSTTY_TERMINAL_OPT_DESKTOP_NOTIFICATION`, and OSC 9;4 progress via
//! `GHOSTTY_TERMINAL_OPT_PROGRESS_REPORT`. It does not implement OSC 99 (kitty). So the tee runs in
//! [`cmux_vt::Scope::KittyOnly`] and the two sources are merged here — if the tee ran in `All`, every
//! OSC 9 would be reported twice.

use std::io::{Read as _, Write};
use std::sync::mpsc::{Receiver, RecvTimeoutError, TryRecvError, channel};
use std::time::{Duration, Instant};

use anyhow::Context as _;
use cmux_pty::{Child, MasterPty, PtyCommand, grid_size, open};
use cmux_vt::{Notification, OscTee, Progress, VtEngine};
use cmux_vt_ghostty::GhosttyEngine;
pub use cmux_vt_ghostty::keys::{KeyEncoder, KeyPress, Mods, key};

/// How much PTY output to accept in a single `pump` before returning.
///
/// Bounds the work done per call so a chatty program cannot starve the caller's event loop.
const MAX_BYTES_PER_PUMP: usize = 256 * 1024;

/// A running terminal pane.
pub struct Pane {
    engine: GhosttyEngine,
    /// Encodes key presses using the terminal's own modes — see `cmux_vt_ghostty::keys`.
    keys: KeyEncoder,
    /// Set when the grid may have changed modes, so the encoder is resynced before the next key.
    keys_stale: bool,
    tee: OscTee,
    master: Box<dyn MasterPty + Send>,
    writer: Box<dyn Write + Send>,
    child: Box<dyn Child + Send + Sync>,
    output: Receiver<Vec<u8>>,
    notifications: Vec<Notification>,
    progress: Vec<Progress>,
    /// Set once the reader thread observes end-of-output.
    reader_finished: bool,
}

impl Pane {
    /// Spawn `command` in a new ConPTY with an attached VT engine.
    pub fn spawn(command: PtyCommand, cols: u16, rows: u16) -> anyhow::Result<Self> {
        let engine = GhosttyEngine::new(cols, rows)
            .map_err(|err| anyhow::anyhow!("{err}"))
            .context("creating the VT engine")?;

        let pair = open(grid_size(cols, rows))?;
        let mut reader = pair.try_clone_reader()?;
        let writer = pair.take_writer()?;

        // The reader must live on its own thread: ConPTY keeps the master pipe open after the child
        // exits, so `read` never returns 0 and an inline poll would block forever.
        let (tx, output) = channel::<Vec<u8>>();
        std::thread::spawn(move || {
            let mut buf = [0u8; 8192];
            loop {
                match reader.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => {
                        if tx.send(buf[..n].to_vec()).is_err() {
                            break; // receiver dropped; the pane is gone
                        }
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(_) => break,
                }
            }
        });

        let spawned = pair.spawn(command)?;

        let mut keys = KeyEncoder::new().map_err(|err| anyhow::anyhow!("{err}"))?;
        // ConPTY is created with PSEUDOCONSOLE_WIN32_INPUT_MODE by portable-pty, but conhost still
        // accepts ordinary VT input and every program behind it expects VT. Leaving win32-input off
        // keeps the bytes portable; revisit if a program needs richer key records.
        keys.set_win32_input(false)
            .map_err(|err| anyhow::anyhow!("{err}"))?;
        keys.sync_from(&engine)
            .map_err(|err| anyhow::anyhow!("{err}"))?;

        Ok(Self {
            engine,
            keys,
            keys_stale: false,
            // KittyOnly: the engine already reports OSC 9/777 itself.
            tee: OscTee::kitty_only(),
            master: spawned.master,
            writer,
            child: spawned.child,
            output,
            notifications: Vec::new(),
            progress: Vec::new(),
            reader_finished: false,
        })
    }

    /// Process pending output, then flush any replies the terminal owes the PTY.
    ///
    /// Waits up to `timeout` for the *first* chunk, then drains whatever else is already queued
    /// without blocking. Returns whether any bytes were processed.
    pub fn pump(&mut self, timeout: Duration) -> anyhow::Result<bool> {
        let mut processed = 0usize;

        match self.output.recv_timeout(timeout) {
            Ok(chunk) => {
                processed += chunk.len();
                self.ingest(&chunk);
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => self.reader_finished = true,
        }

        while processed < MAX_BYTES_PER_PUMP {
            match self.output.try_recv() {
                Ok(chunk) => {
                    processed += chunk.len();
                    self.ingest(&chunk);
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    self.reader_finished = true;
                    break;
                }
            }
        }

        // Always flush, even when nothing was read: a previous pump may have queued a reply.
        self.flush_pty_writes()?;
        Ok(processed > 0)
    }

    /// Feed one chunk to both the engine and the tee.
    fn ingest(&mut self, chunk: &[u8]) {
        self.engine.advance(chunk);
        // Output can flip modes the encoder depends on (application cursor, kitty flags), so the
        // next key press must re-read them.
        self.keys_stale = true;
        let mut sink = cmux_vt::CollectingSink::default();
        self.tee.feed(chunk, &mut sink);
        self.notifications.append(&mut sink.notifications);
        self.progress.append(&mut sink.progress);
        // Natively-reported OSC 9/777 and OSC 9;4 arrive through the engine's callbacks.
        self.notifications.extend(self.engine.take_notifications());
        self.progress.extend(self.engine.take_progress());
    }

    /// Write the terminal's pending query responses back to the PTY.
    fn flush_pty_writes(&mut self) -> anyhow::Result<()> {
        let pending = self.engine.take_pty_writes();
        if pending.is_empty() {
            return Ok(());
        }
        self.writer
            .write_all(&pending)
            .context("writing terminal query responses back to the PTY")?;
        self.writer.flush().ok();
        Ok(())
    }

    /// Encode a key press with the terminal's current modes and send it.
    ///
    /// Resyncs the encoder first when output since the last press may have changed a mode — getting
    /// this wrong is what makes arrow keys misbehave inside `vim`.
    pub fn send_key(&mut self, press: &KeyPress) -> anyhow::Result<()> {
        if self.keys_stale {
            self.keys
                .sync_from(&self.engine)
                .map_err(|err| anyhow::anyhow!("{err}"))?;
            self.keys_stale = false;
        }
        let bytes = self
            .keys
            .encode(press)
            .map_err(|err| anyhow::anyhow!("{err}"))?;
        if bytes.is_empty() {
            return Ok(());
        }
        self.send_input(&bytes)
    }

    /// Send user input (keystrokes, pasted text) to the child.
    pub fn send_input(&mut self, bytes: &[u8]) -> anyhow::Result<()> {
        self.writer.write_all(bytes).context("writing pane input")?;
        self.writer.flush().ok();
        Ok(())
    }

    /// Resize both the grid and the PTY.
    ///
    /// Order matters: the engine reflows first so a read racing the resize sees the new geometry,
    /// and ConPTY is told last. `PSEUDOCONSOLE_RESIZE_QUIRK` (set by `portable-pty`) stops ConPTY
    /// repainting, because cmux owns reflow.
    pub fn resize(&mut self, cols: u16, rows: u16) -> anyhow::Result<()> {
        self.engine.resize(cols, rows);
        self.master
            .resize(grid_size(cols, rows))
            .context("resizing the ConPTY")?;
        Ok(())
    }

    /// Pump until `predicate` holds over the screen text, or `budget` elapses.
    ///
    /// The building block for the control socket's `wait_text_change`, and for tests that must not
    /// hang when a program never produces what was expected.
    pub fn pump_until(
        &mut self,
        budget: Duration,
        mut predicate: impl FnMut(&str) -> bool,
    ) -> anyhow::Result<bool> {
        let deadline = Instant::now() + budget;
        loop {
            let text = self.screen_text().join("\n");
            if predicate(&text) {
                return Ok(true);
            }
            if Instant::now() >= deadline {
                return Ok(false);
            }
            self.pump(Duration::from_millis(50))?;
        }
    }

    pub fn screen_text(&self) -> Vec<String> {
        self.engine.screen_text()
    }

    /// Current grid geometry as `(cols, rows)`.
    pub fn size(&self) -> (u16, u16) {
        self.engine.size()
    }

    pub fn is_dirty(&self) -> bool {
        self.engine.is_dirty()
    }

    pub fn clear_dirty(&mut self) {
        self.engine.clear_dirty();
    }

    /// True once the child's output stream has ended.
    pub fn is_finished(&self) -> bool {
        self.reader_finished
    }

    pub fn take_notifications(&mut self) -> Vec<Notification> {
        std::mem::take(&mut self.notifications)
    }

    pub fn take_progress(&mut self) -> Vec<Progress> {
        std::mem::take(&mut self.progress)
    }

    /// Terminate the child.
    ///
    /// Sprint 6 replaces this with the Job Object + `CTRL_BREAK_EVENT` sequence that agent
    /// hibernation needs; this is the blunt version.
    pub fn kill(&mut self) -> anyhow::Result<()> {
        self.child.kill().context("killing the pane's child")?;
        Ok(())
    }
}

impl Drop for Pane {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shell(script: &str) -> PtyCommand {
        let mut command = PtyCommand::new("cmd.exe");
        command.args(["/c", script]);
        command
    }

    /// The sprint-1 vertical slice: a real child process, through ConPTY, into the VT grid.
    ///
    /// Passing proves the DSR-CPR write-back loop works — without it ConPTY never releases the
    /// child's output and this times out.
    #[test]
    fn child_output_reaches_the_grid() {
        let mut pane = Pane::spawn(shell("echo pane-vertical-slice"), 80, 24).expect("spawn");
        let found = pane
            .pump_until(Duration::from_secs(20), |text| {
                text.contains("pane-vertical-slice")
            })
            .expect("pump");
        assert!(
            found,
            "child output never reached the grid; screen was {:?}",
            pane.screen_text()
        );
    }

    /// Several panes at once, each with its own PTY and grid.
    #[test]
    fn panes_are_independent() {
        let mut a = Pane::spawn(shell("echo alpha-pane"), 60, 20).expect("spawn a");
        let mut b = Pane::spawn(shell("echo beta-pane"), 60, 20).expect("spawn b");

        assert!(
            a.pump_until(Duration::from_secs(20), |t| t.contains("alpha-pane"))
                .expect("pump a")
        );
        assert!(
            b.pump_until(Duration::from_secs(20), |t| t.contains("beta-pane"))
                .expect("pump b")
        );

        assert!(!a.screen_text().join("\n").contains("beta-pane"));
        assert!(!b.screen_text().join("\n").contains("alpha-pane"));
    }

    /// A notification emitted by a real child, end to end.
    #[test]
    fn osc9_from_a_child_process_is_captured() {
        // `cmd /c echo` cannot emit a raw ESC portably, so use PowerShell's escape.
        let mut command = PtyCommand::new("powershell.exe");
        command.args([
            "-NoProfile",
            "-Command",
            "[Console]::Out.Write(\"$([char]27)]9;agent needs input$([char]7)\")",
        ]);
        let mut pane = Pane::spawn(command, 80, 24).expect("spawn");

        let mut captured = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(25);
        while Instant::now() < deadline && captured.is_empty() {
            pane.pump(Duration::from_millis(100)).expect("pump");
            captured.extend(pane.take_notifications());
        }

        assert!(
            captured.iter().any(|n| n.body.contains("agent needs input")),
            "expected an OSC 9 notification from the child, got {captured:?}"
        );
    }

    /// Keys typed into the pane reach the child and come back as output.
    #[test]
    fn typed_keys_reach_the_child() {
        let mut command = PtyCommand::new("powershell.exe");
        command.args([
            "-NoProfile",
            "-Command",
            "$line = [Console]::In.ReadLine(); [Console]::Out.Write(\"typed-$line\")",
        ]);
        let mut pane = Pane::spawn(command, 80, 24).expect("spawn");

        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline && !pane.pump(Duration::from_millis(200)).expect("pump") {}

        for ch in "abc".chars() {
            pane.send_key(&KeyPress::text(ch.to_string())).expect("send char");
        }
        pane.send_key(&KeyPress::key(key::ENTER)).expect("send enter");

        let found = pane
            .pump_until(Duration::from_secs(25), |t| t.contains("typed-abc"))
            .expect("pump");
        assert!(found, "keys did not reach the child; screen {:?}", pane.screen_text());
    }

    #[test]
    fn resize_is_applied_to_grid_and_pty() {
        let mut pane = Pane::spawn(shell("pause"), 80, 24).expect("spawn");
        assert_eq!(pane.size(), (80, 24));

        // Succeeding means ConPTY accepted the new size; `size()` confirms the grid reflowed.
        // `screen_text()` line count is deliberately NOT asserted: the formatter trims trailing
        // blank rows, so a mostly-empty 40-row grid yields far fewer than 40 lines.
        pane.resize(120, 40).expect("resize");
        assert_eq!(pane.size(), (120, 40));
    }

    #[test]
    fn input_reaches_the_child() {
        // PowerShell rather than `cmd`: in a single `cmd /c` command line `%x%` is expanded at parse
        // time, before `set /p` has run, so the classic `set /p x= & echo %x%` idiom always echoes
        // empty unless delayed expansion (`cmd /v:on` + `!x!`) is enabled.
        let mut command = PtyCommand::new("powershell.exe");
        command.args([
            "-NoProfile",
            "-Command",
            "$line = [Console]::In.ReadLine(); [Console]::Out.Write(\"got-$line\")",
        ]);
        let mut pane = Pane::spawn(command, 80, 24).expect("spawn");

        // Let the child start and reach its read before writing to it.
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline && !pane.pump(Duration::from_millis(200)).expect("pump") {}
        pane.send_input(b"roundtrip\r\n").expect("send");

        let found = pane
            .pump_until(Duration::from_secs(25), |t| t.contains("got-roundtrip"))
            .expect("pump");
        assert!(
            found,
            "input did not round-trip; screen was {:?}",
            pane.screen_text()
        );
    }
}
