//! The client end. Replaces `SocketTransport+ClientSocket.swift` and `UnixSocketConnectProbe`.

#![cfg(windows)]

use std::io::{self, Read, Write};
use windows::core::{HSTRING, PCWSTR};
use windows::Win32::Foundation::{CloseHandle, ERROR_PIPE_BUSY, HANDLE};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_GENERIC_READ, FILE_GENERIC_WRITE, FILE_SHARE_MODE, OPEN_EXISTING,
};
use windows::Win32::System::Pipes::WaitNamedPipeW;

/// A connected client end.
#[derive(Debug)]
pub struct PipeClient {
    handle: HANDLE,
}

unsafe impl Send for PipeClient {}

/// Connect to `pipe_name`, waiting up to `timeout_ms` for a free instance.
///
/// `ERROR_PIPE_BUSY` means the server exists but every instance is taken, so
/// [`WaitNamedPipeW`] is the documented retry — it is **not** a failure, and treating it as one
/// would make the CLI flaky exactly when cmux is busiest.
pub fn connect(pipe_name: &str, timeout_ms: u32) -> io::Result<PipeClient> {
    let wide = HSTRING::from(pipe_name);
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(timeout_ms.into());
    loop {
        // SAFETY: a NUL-terminated name from HSTRING; all out-params are None.
        let handle = unsafe {
            CreateFileW(
                PCWSTR(wide.as_ptr()),
                (FILE_GENERIC_READ | FILE_GENERIC_WRITE).0,
                FILE_SHARE_MODE(0),
                None,
                OPEN_EXISTING,
                Default::default(),
                None,
            )
        };
        match handle {
            Ok(handle) => return Ok(PipeClient { handle }),
            Err(e) if e.code() == ERROR_PIPE_BUSY.to_hresult() => {
                if std::time::Instant::now() >= deadline {
                    return Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        format!("{pipe_name} is busy and did not free an instance in {timeout_ms} ms"),
                    ));
                }
                let remaining = deadline.saturating_duration_since(std::time::Instant::now());
                // SAFETY: a NUL-terminated name; the timeout is in milliseconds.
                let _ = unsafe {
                    WaitNamedPipeW(PCWSTR(wide.as_ptr()), remaining.as_millis().min(u128::from(u32::MAX)) as u32)
                };
            }
            Err(e) => {
                return Err(io::Error::other(format!("connecting to {pipe_name}: {e}")));
            }
        }
    }
}

/// Whether a pipe currently accepts connections.
///
/// The role `UnixSocketConnectProbe.acceptsConnections(atPath:)` plays in `CLISocketPathResolver`:
/// discovery must never hand on a name that merely *exists*. `ERROR_PIPE_BUSY` counts as alive — a
/// busy server is a running server.
pub fn accepts_connections(pipe_name: &str) -> bool {
    let wide = HSTRING::from(pipe_name);
    // SAFETY: NUL-terminated name, no out-params.
    let handle = unsafe {
        CreateFileW(
            PCWSTR(wide.as_ptr()),
            (FILE_GENERIC_READ | FILE_GENERIC_WRITE).0,
            FILE_SHARE_MODE(0),
            None,
            OPEN_EXISTING,
            Default::default(),
            None,
        )
    };
    match handle {
        Ok(handle) => {
            // SAFETY: from CreateFileW, closed exactly once.
            let _ = unsafe { CloseHandle(handle) };
            true
        }
        Err(e) => e.code() == ERROR_PIPE_BUSY.to_hresult(),
    }
}

impl Read for PipeClient {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        use windows::Win32::Storage::FileSystem::ReadFile;
        let mut read = 0u32;
        // SAFETY: `buf` is valid for its own length for the duration of the call.
        match unsafe { ReadFile(self.handle, Some(buf), Some(&mut read), None) } {
            Ok(()) => Ok(read as usize),
            Err(e) if is_eof(&e) => Ok(0),
            Err(e) => Err(io::Error::other(format!("ReadFile: {e}"))),
        }
    }
}

impl Write for PipeClient {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        use windows::Win32::Storage::FileSystem::WriteFile;
        let mut written = 0u32;
        // SAFETY: `buf` is valid for its own length for the duration of the call.
        unsafe { WriteFile(self.handle, Some(buf), Some(&mut written), None) }
            .map_err(|e| io::Error::other(format!("WriteFile: {e}")))?;
        Ok(written as usize)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Drop for PipeClient {
    fn drop(&mut self) {
        // SAFETY: from CreateFileW, closed exactly once.
        let _ = unsafe { CloseHandle(self.handle) };
    }
}

fn is_eof(error: &windows::core::Error) -> bool {
    use windows::Win32::Foundation::{ERROR_BROKEN_PIPE, ERROR_PIPE_NOT_CONNECTED};
    let code = error.code();
    code == ERROR_BROKEN_PIPE.to_hresult() || code == ERROR_PIPE_NOT_CONNECTED.to_hresult()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pipe_that_does_not_exist_is_not_alive() {
        // Discovery depends on this: a name that nothing is serving must not be selected.
        let name = format!(r"\\.\pipe\cmux-absent-{}", std::process::id());
        assert!(!accepts_connections(&name));
        assert!(connect(&name, 50).is_err());
    }

    #[test]
    fn a_bound_pipe_is_alive() {
        let variant = crate::name::Variant::Dev(Some(format!("live{}", std::process::id())));
        let listener = crate::server::PipeListener::bind(&variant).expect("bind");
        assert!(accepts_connections(listener.name()));
    }

    #[test]
    fn connecting_to_an_absent_pipe_fails_fast_rather_than_waiting_out_the_timeout() {
        // `ERROR_FILE_NOT_FOUND` is not `ERROR_PIPE_BUSY`, so it must not enter the retry loop. A CLI
        // invocation from a shell hook cannot afford to block for the full timeout on every prompt
        // when cmux simply is not running.
        let name = format!(r"\\.\pipe\cmux-absent2-{}", std::process::id());
        let started = std::time::Instant::now();
        assert!(connect(&name, 10_000).is_err());
        assert!(
            started.elapsed() < std::time::Duration::from_secs(1),
            "took {:?}; the absent case must not retry",
            started.elapsed()
        );
    }
}
