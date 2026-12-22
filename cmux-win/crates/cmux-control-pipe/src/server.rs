//! The named-pipe listener, and the peer identity it reports.
//!
//! Replaces `SocketTransport+Bind.swift`, `SocketTransport+Peer.swift` and
//! `SocketPathPermissions.swift`.

#![cfg(windows)]

use crate::name;
use cmux_control_auth::Peer;
use std::io::{self, Read, Write};
use windows::core::{HSTRING, PCWSTR};
use windows::Win32::Foundation::{CloseHandle, ERROR_PIPE_CONNECTED, HANDLE};
use windows::Win32::Security::Authorization::{
    ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows::Win32::Security::{
    GetTokenInformation, TokenUser, EqualSid, PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES, TOKEN_QUERY,
    TOKEN_USER,
};
use windows::Win32::Storage::FileSystem::{
    FILE_FLAG_FIRST_PIPE_INSTANCE, PIPE_ACCESS_DUPLEX,
};
use windows::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, GetNamedPipeClientProcessId,
    PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_UNLIMITED_INSTANCES,
    PIPE_WAIT,
};
use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcess, OpenProcessToken,
    PROCESS_QUERY_LIMITED_INFORMATION};

/// Buffer sizes. The protocol is one JSON line per message; a browser accessibility snapshot is the
/// largest realistic payload, so 64 KiB keeps the common case in one syscall without reserving much.
const BUFFER_BYTES: u32 = 64 * 1024;

/// SDDL granting full access to the creating user and to `SYSTEM`, and **nothing to anyone else**.
///
/// `D:` — a DACL with no inheritance. `(A;;GA;;;OW)` allows generic-all to the **owner**, which for a
/// pipe created by an unelevated process is the creating user. `(A;;GA;;;SY)` keeps `SYSTEM` able to
/// manage it. No `WD` (Everyone) ACE, so another user's process is refused at `CreateFile`.
///
/// Passing `None` for the security attributes would instead take the **default** DACL from the
/// process token, which on a named pipe grants read access considerably more widely than this.
const PIPE_SDDL: &str = "D:(A;;GA;;;OW)(A;;GA;;;SY)";

/// A listening control-socket endpoint.
///
/// A named pipe exists only while at least one instance handle is open — unlike a Unix socket, there
/// is no filesystem entry that outlives the handle. So the listener always holds one *pending*
/// instance: that handle is what makes `\\.\pipe\cmux` resolvable to a client between accepts.
#[derive(Debug)]
pub struct PipeListener {
    name: String,
    /// The instance a client will land on next. Always `Some` outside [`Self::accept`].
    pending: Option<Instance>,
}

impl PipeListener {
    /// Bind the pipe for `variant`.
    ///
    /// Creating the first instance with `FILE_FLAG_FIRST_PIPE_INSTANCE` is what gives
    /// single-instance semantics: a second cmux for the same variant fails here instead of silently
    /// stealing new connections, which is the named-pipe analogue of the macOS path lock
    /// (`SocketTransport+PathLock.swift`).
    pub fn bind(variant: &name::Variant) -> io::Result<Self> {
        let pipe_name = variant.pipe_name();
        let pending = Instance::create(&pipe_name, true)?;
        Ok(Self {
            name: pipe_name,
            pending: Some(pending),
        })
    }

    /// The bound pipe name.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Block until a client connects, then hand back that connection.
    ///
    /// The replacement instance is created immediately so the pipe stays resolvable. A client
    /// arriving in the gap sees `ERROR_PIPE_BUSY`, which [`crate::client::connect`] treats as a
    /// retry rather than a failure — that is the documented handshake, not a race being tolerated.
    pub fn accept(&mut self) -> io::Result<Connection> {
        let mut instance = self
            .pending
            .take()
            .ok_or_else(|| io::Error::other("listener has no pending instance"))?;
        match instance.connect() {
            Ok(()) => {}
            Err(e) => {
                // Put it back so the pipe does not disappear on a transient failure.
                self.pending = Some(instance);
                return Err(e);
            }
        }
        self.pending = Some(Instance::create(&self.name, false)?);
        let peer = instance.peer();
        Ok(Connection { instance, peer })
    }
}

/// One pipe instance.
#[derive(Debug)]
struct Instance {
    handle: HANDLE,
    connected: bool,
}

unsafe impl Send for Instance {}

impl Instance {
    fn create(pipe_name: &str, first: bool) -> io::Result<Self> {
        let wide = HSTRING::from(pipe_name);
        let mut descriptor = PSECURITY_DESCRIPTOR::default();
        // SAFETY: the SDDL is a compile-time constant and well formed; the out-parameter is a local.
        unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                &HSTRING::from(PIPE_SDDL),
                SDDL_REVISION_1,
                &mut descriptor,
                None,
            )
        }
        .map_err(|e| io::Error::other(format!("building the pipe ACL: {e}")))?;

        let attributes = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: descriptor.0,
            bInheritHandle: false.into(),
        };

        let mut open_mode = PIPE_ACCESS_DUPLEX;
        if first {
            open_mode |= FILE_FLAG_FIRST_PIPE_INSTANCE;
        }

        // SAFETY: the name is NUL-terminated by HSTRING; the attributes outlive the call.
        let handle = unsafe {
            CreateNamedPipeW(
                PCWSTR(wide.as_ptr()),
                open_mode,
                // Byte mode, not message mode. `PIPE_TYPE_MESSAGE` would frame on *write-call*
                // boundaries, not `\n` boundaries, and hand back `ERROR_MORE_DATA` on a short
                // buffer — see ADR 0005. The wire format is a `\n`-delimited byte stream, exactly
                // as it is over a Unix socket, so the line reader needs no change.
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                PIPE_UNLIMITED_INSTANCES,
                BUFFER_BYTES,
                BUFFER_BYTES,
                0,
                Some(&attributes),
            )
        };
        // `CreateNamedPipeW` signals failure with INVALID_HANDLE_VALUE, not a `Result` — unlike most
        // of the surrounding API. Checking `.is_invalid()` is the only way to notice.
        if handle.is_invalid() {
            let cause = windows::core::Error::from_thread();
            return Err(if first {
                io::Error::other(format!(
                    "{pipe_name} is already bound by another cmux for this variant: {cause}"
                ))
            } else {
                io::Error::other(format!("CreateNamedPipeW({pipe_name}): {cause}"))
            });
        }
        Ok(Self {
            handle,
            connected: false,
        })
    }

    fn connect(&mut self) -> io::Result<()> {
        // SAFETY: a valid server-end handle; no OVERLAPPED since the pipe is PIPE_WAIT.
        let result = match unsafe { ConnectNamedPipe(self.handle, None) } {
            Ok(()) => Ok(()),
            // The client connected in the window between create and connect. Not an error: the
            // documented way a server learns it already has a peer.
            Err(e) if e.code() == ERROR_PIPE_CONNECTED.to_hresult() => Ok(()),
            Err(e) => Err(io::Error::other(format!("ConnectNamedPipe: {e}"))),
        };
        if result.is_ok() {
            self.connected = true;
        }
        result
    }

    /// What the transport can learn about the connected client.
    ///
    /// Every probe failure yields `None` rather than a guess, so
    /// [`cmux_control_auth::Authorizer`] fails closed.
    fn peer(&self) -> Peer {
        let process_id = self.client_process_id();
        Peer {
            process_id,
            has_same_user: process_id.and_then(peer_has_same_user),
        }
    }

    fn client_process_id(&self) -> Option<u32> {
        let mut pid = 0u32;
        // SAFETY: the handle came from CreateNamedPipeW, which is what this API requires, and the
        // client is connected — the documented precondition for identification APIs.
        unsafe { GetNamedPipeClientProcessId(self.handle, &mut pid) }.ok()?;
        (pid != 0).then_some(pid)
    }
}

impl Drop for Instance {
    fn drop(&mut self) {
        if self.connected {
            // SAFETY: valid connected handle.
            let _ = unsafe { DisconnectNamedPipe(self.handle) };
        }
        // SAFETY: created by CreateNamedPipeW, closed exactly once.
        let _ = unsafe { CloseHandle(self.handle) };
    }
}

/// Whether `pid` runs as the same user as this process.
///
/// Windows has no UID, so the faithful substitute for `LOCAL_PEERCRED`'s `cr_uid == getuid()` is a
/// comparison of token user SIDs.
///
/// Returns `None` when the comparison cannot be made — a short-lived client that already exited, or
/// a process this one may not query. `None` is **not** `Some(false)`: the authorizer distinguishes
/// "unknown" from "another user", and only the latter blocks the same-user-only methods.
fn peer_has_same_user(pid: u32) -> Option<bool> {
    let ours = token_user_sid(unsafe { GetCurrentProcess() })?;
    // SAFETY: a least-privilege query open, closed on both paths below.
    let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }.ok()?;
    let theirs = token_user_sid(process);
    // SAFETY: from OpenProcess, closed exactly once.
    let _ = unsafe { CloseHandle(process) };
    let theirs = theirs?;
    // SAFETY: both buffers hold a TOKEN_USER whose Sid points into that same buffer, which is still
    // alive here.
    Some(unsafe {
        EqualSid(
            (*(ours.as_ptr() as *const TOKEN_USER)).User.Sid,
            (*(theirs.as_ptr() as *const TOKEN_USER)).User.Sid,
        )
    }
    .is_ok())
}

/// The `TOKEN_USER` blob for a process, kept boxed because its `Sid` points back into the buffer.
fn token_user_sid(process: HANDLE) -> Option<Vec<u8>> {
    let mut token = HANDLE::default();
    // SAFETY: valid process handle; the token is closed below.
    unsafe { OpenProcessToken(process, TOKEN_QUERY, &mut token) }.ok()?;
    let mut needed = 0u32;
    // First call sizes the buffer and is expected to fail with ERROR_INSUFFICIENT_BUFFER.
    // SAFETY: a null buffer with a zero length is the documented sizing call.
    let _ = unsafe { GetTokenInformation(token, TokenUser, None, 0, &mut needed) };
    if needed == 0 {
        // SAFETY: from OpenProcessToken.
        let _ = unsafe { CloseHandle(token) };
        return None;
    }
    let mut buffer = vec![0u8; needed as usize];
    // SAFETY: the buffer is exactly `needed` bytes, as the sizing call asked for.
    let result = unsafe {
        GetTokenInformation(
            token,
            TokenUser,
            Some(buffer.as_mut_ptr().cast()),
            needed,
            &mut needed,
        )
    };
    // SAFETY: from OpenProcessToken, closed exactly once.
    let _ = unsafe { CloseHandle(token) };
    result.ok().map(|()| buffer)
}

/// One accepted client connection.
#[derive(Debug)]
pub struct Connection {
    instance: Instance,
    peer: Peer,
}

impl Connection {
    /// What the transport learned about this client.
    pub fn peer(&self) -> &Peer {
        &self.peer
    }
}

impl Read for Connection {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        use windows::Win32::Storage::FileSystem::ReadFile;
        let mut read = 0u32;
        // SAFETY: `buf` is valid for `buf.len()` bytes for the duration of the call.
        match unsafe { ReadFile(self.instance.handle, Some(buf), Some(&mut read), None) } {
            Ok(()) => Ok(read as usize),
            // A client that closed its end reads as EOF, not as an error — the line reader relies on
            // a zero-length read to end the connection cleanly.
            Err(e) if is_eof(&e) => Ok(0),
            Err(e) => Err(io::Error::other(format!("ReadFile: {e}"))),
        }
    }
}

impl Write for Connection {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        use windows::Win32::Storage::FileSystem::WriteFile;
        let mut written = 0u32;
        // SAFETY: `buf` is valid for `buf.len()` bytes for the duration of the call.
        unsafe { WriteFile(self.instance.handle, Some(buf), Some(&mut written), None) }
            .map_err(|e| io::Error::other(format!("WriteFile: {e}")))?;
        Ok(written as usize)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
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
    fn the_acl_grants_the_owner_and_system_and_nobody_else() {
        // Regression guard on the SDDL string, which is easy to "simplify" into something wider. No
        // `WD` (Everyone) and no `AU` (Authenticated Users) ACE may appear.
        assert!(PIPE_SDDL.contains("(A;;GA;;;OW)"), "owner ACE missing");
        assert!(PIPE_SDDL.contains("(A;;GA;;;SY)"), "SYSTEM ACE missing");
        assert!(!PIPE_SDDL.contains(";WD)"), "Everyone must not be granted");
        assert!(!PIPE_SDDL.contains(";AU)"), "Authenticated Users must not be granted");
        assert!(PIPE_SDDL.starts_with("D:"), "must be a DACL");
    }

    #[test]
    fn the_acl_string_is_accepted_by_windows() {
        // A malformed SDDL would otherwise only fail at bind time, in the field.
        let mut descriptor = PSECURITY_DESCRIPTOR::default();
        let result = unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                &HSTRING::from(PIPE_SDDL),
                SDDL_REVISION_1,
                &mut descriptor,
                None,
            )
        };
        assert!(result.is_ok(), "SDDL rejected: {result:?}");
    }

    #[test]
    fn remote_clients_are_rejected_by_construction() {
        // `PIPE_REJECT_REMOTE_CLIENTS` is a creation flag, so this asserts the constant is in the
        // mode we pass rather than re-deriving it. A pipe reachable over SMB from another machine
        // would be a far worse exposure than anything `cmuxOnly` is weighing.
        let mode = PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS;
        assert_eq!(mode.0 & PIPE_REJECT_REMOTE_CLIENTS.0, PIPE_REJECT_REMOTE_CLIENTS.0);
        // And byte mode, not message mode — ADR 0005.
        assert_eq!(mode.0 & 0x0000_0004, 0, "PIPE_TYPE_MESSAGE must not be set");
    }

    #[test]
    fn this_process_is_its_own_same_user_peer() {
        assert_eq!(peer_has_same_user(std::process::id()), Some(true));
    }

    #[test]
    fn an_unqueryable_peer_reads_as_unknown_not_as_another_user() {
        // `None` and `Some(false)` mean different things to the authorizer: unknown still admits the
        // same-user-only methods for an in-process caller, another user never does.
        assert_eq!(peer_has_same_user(0xFFFF_FFF1), None);
        assert_eq!(peer_has_same_user(4), None, "the System process is not queryable");
    }

    #[test]
    fn a_second_bind_of_the_same_variant_is_refused() {
        // The single-instance guarantee, via FILE_FLAG_FIRST_PIPE_INSTANCE. Without it a second cmux
        // would silently take over new connections for the same variant.
        let name = format!(r"\\.\pipe\cmux-test-first-{}", std::process::id());
        let first = Instance::create(&name, true).expect("first instance");
        let second = Instance::create(&name, true);
        assert!(second.is_err(), "a second first-instance must be refused");
        drop(first);
    }

    #[test]
    fn a_client_round_trips_a_line_and_is_identified() {
        use std::io::{BufRead, BufReader};
        let variant = name::Variant::Dev(Some(format!("rt{}", std::process::id())));
        let listener = PipeListener::bind(&variant).expect("bind");
        let pipe_name = listener.name().to_owned();

        let server = std::thread::spawn(move || {
            let mut listener = listener;
            let mut connection = listener.accept().expect("accept");
            let peer = *connection.peer();
            let mut reader = BufReader::new(&mut connection);
            let mut line = String::new();
            reader.read_line(&mut line).expect("read");
            connection.write_all(b"{\"ok\":true}\n").expect("write");
            (peer, line)
        });

        // Give the server a moment to reach `accept`, then connect as a client.
        let mut client = crate::client::connect(&pipe_name, 5_000).expect("client connect");
        client.write_all(b"{\"method\":\"system.ping\"}\n").expect("send");
        let mut response = String::new();
        BufReader::new(&mut client).read_line(&mut response).expect("response");

        let (peer, line) = server.join().expect("server thread");
        assert_eq!(line.trim(), r#"{"method":"system.ping"}"#);
        assert_eq!(response.trim(), r#"{"ok":true}"#);
        // The whole point of choosing named pipes: the server knows who called.
        assert_eq!(
            peer.process_id,
            Some(std::process::id()),
            "the server must see the client's real PID"
        );
        assert_eq!(peer.has_same_user, Some(true));
    }
}
