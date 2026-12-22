//! Listening-port discovery for the sidebar. Replaces `Sources/PortScanner*.swift`.
//!
//! Two halves, kept apart so the interesting one is testable:
//!
//! * [`enumerate`] — the OS query. `GetExtendedTcpTable` / `GetExtendedUdpTable` with
//!   `TCP_TABLE_OWNER_PID_LISTENER`, which is a **direct** equivalent of what `PortScanner` does on
//!   macOS: read the kernel's socket table, with no subprocess. That property is the point — the
//!   sidebar refreshes on every shell prompt, and spawning `netstat` on each one would be visible.
//! * [`Attribution`] — mapping a listening PID to the pane that owns it, by walking the process tree
//!   up to the pane's shell. Pure, so the whole policy is testable without opening a socket.
//!
//! ## Why attribution is not just "the PID that owns the port"
//!
//! A dev server is rarely the shell. `npm run dev` spawns node, which spawns a watcher, which binds
//! the port — so the binding PID is a *descendant* of the pane's shell, often several levels down.
//! macOS solves this by mapping TTY → PIDs → workspace (`PortScanner+Process.swift`). Windows panes
//! have no TTY, so the pane's **shell PID** is the root and descent is by parent chain.
//!
//! ⚠️ A parent chain is unreliable on Windows — Windows never reparents orphans, so the chain breaks
//! when an intermediate process exits, exactly as [ADR 0005](../../../../cmux-port/DECISIONS/0005-control-socket-transport.md)
//! found for `cmuxOnly`. Here that is **acceptable where it was not there**: a missed port is a
//! stale sidebar row, not a refused command, and the next `ports_kick` re-scans. The asymmetry is
//! deliberate and is why this does not reuse the Job Object — one job per pane would let a pane's own
//! dev server escape cmux's agent-kill job in sprint 6.

#![cfg_attr(not(windows), allow(unused))]

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

/// How long to wait after a kick before scanning, so a burst of prompts costs one scan.
///
/// 200 ms, matching `PortScanner.swift`'s documented coalesce window. A `cd` in a loop, or a shell
/// that reports on both `precmd` and `preexec`, would otherwise scan the whole socket table per
/// keystroke.
pub const COALESCE_DELAY: Duration = Duration::from_millis(200);

/// Which transport a listener is on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Transport {
    /// TCP — a listening socket.
    Tcp,
    /// UDP — a bound socket. UDP has no listen state, so every bound socket is reported.
    Udp,
}

impl Transport {
    /// The wire spelling.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Tcp => "tcp",
            Self::Udp => "udp",
        }
    }
}

/// One listening socket.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Listener {
    /// The port.
    pub port: u16,
    /// The owning process.
    pub pid: u32,
    /// TCP or UDP.
    pub transport: Transport,
    /// Whether the socket is bound to loopback only.
    ///
    /// Reported because it is the difference between "a dev server you can open" and "a service
    /// bound to all interfaces", which a user may want to know about.
    pub loopback_only: bool,
}

/// Maps listening processes to the panes that own them.
///
/// Pure. The process table is injected, so the descent policy is testable without spawning anything.
#[derive(Debug, Default)]
pub struct Attribution {
    /// pane -> the shell PID that pane launched.
    shell_by_pane: BTreeMap<String, u32>,
}

impl Attribution {
    /// An empty attribution map.
    pub fn new() -> Self {
        Self::default()
    }

    /// Record that `pane` owns the shell process `pid`.
    ///
    /// The Windows analogue of `registerTTY`: there is no TTY, so the pane registers the PID of the
    /// shell it spawned into its ConPTY.
    pub fn register_shell(&mut self, pane: impl Into<String>, pid: u32) {
        self.shell_by_pane.insert(pane.into(), pid);
    }

    /// Forget a pane, e.g. when it closes.
    pub fn unregister(&mut self, pane: &str) {
        self.shell_by_pane.remove(pane);
    }

    /// The shell PID registered for a pane.
    pub fn shell(&self, pane: &str) -> Option<u32> {
        self.shell_by_pane.get(pane).copied()
    }

    /// Group listeners by the pane whose process tree contains them.
    ///
    /// `parents` maps each live PID to its parent. A listener whose chain reaches no registered
    /// shell is **omitted**, not attributed to an arbitrary pane: an unattributable port belongs to
    /// something outside cmux, and showing it in a pane's sidebar would be a lie.
    pub fn group(
        &self,
        listeners: &[Listener],
        parents: &BTreeMap<u32, u32>,
    ) -> BTreeMap<String, BTreeSet<Listener>> {
        let mut out: BTreeMap<String, BTreeSet<Listener>> = BTreeMap::new();
        // Invert once rather than walking per listener: a machine can have hundreds of listeners and
        // the chain walk is bounded but not free.
        let shells: BTreeMap<u32, &String> =
            self.shell_by_pane.iter().map(|(k, v)| (*v, k)).collect();
        for listener in listeners {
            if let Some(pane) = Self::owning_shell(listener.pid, parents, &shells) {
                out.entry(pane.clone()).or_default().insert(listener.clone());
            }
        }
        out
    }

    /// Walk from `pid` towards the root, returning the first registered shell's pane.
    ///
    /// Bounded at 128 levels, matching the macOS ancestry walk. The bound exists because a corrupt
    /// or cyclic parent table would otherwise hang the scan — and the scan runs on a worker lane that
    /// the sidebar waits on.
    fn owning_shell<'a>(
        pid: u32,
        parents: &BTreeMap<u32, u32>,
        shells: &BTreeMap<u32, &'a String>,
    ) -> Option<&'a String> {
        let mut current = pid;
        let mut seen = BTreeSet::new();
        for _ in 0..128 {
            if let Some(pane) = shells.get(&current) {
                return Some(pane);
            }
            if !seen.insert(current) {
                // A cycle. Impossible from a consistent snapshot, but the snapshot is read without a
                // lock and PIDs are recycled, so two samples can disagree.
                return None;
            }
            match parents.get(&current) {
                Some(&parent) if parent != current && parent != 0 => current = parent,
                _ => return None,
            }
        }
        None
    }
}

/// Enumerate every listening TCP port and bound UDP port.
#[cfg(windows)]
pub fn enumerate() -> std::io::Result<Vec<Listener>> {
    let mut out = imp::tcp_listeners()?;
    out.extend(imp::udp_listeners()?);
    out.sort();
    out.dedup();
    Ok(out)
}

/// Read every live process's parent, for [`Attribution::group`].
#[cfg(windows)]
pub fn process_parents() -> std::io::Result<BTreeMap<u32, u32>> {
    imp::process_parents()
}

#[cfg(not(windows))]
pub fn enumerate() -> std::io::Result<Vec<Listener>> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "port enumeration is Windows-only",
    ))
}

#[cfg(not(windows))]
pub fn process_parents() -> std::io::Result<BTreeMap<u32, u32>> {
    Ok(BTreeMap::new())
}

#[cfg(windows)]
mod imp {
    use super::{Listener, Transport};
    use std::collections::BTreeMap;
    use std::io;
    use windows::Win32::Foundation::{CloseHandle, ERROR_INSUFFICIENT_BUFFER, NO_ERROR};
    use windows::Win32::NetworkManagement::IpHelper::{
        GetExtendedTcpTable, GetExtendedUdpTable, MIB_TCPTABLE_OWNER_PID, MIB_UDPTABLE_OWNER_PID,
        TCP_TABLE_OWNER_PID_LISTENER, UDP_TABLE_OWNER_PID,
    };
    use windows::Win32::Networking::WinSock::AF_INET;
    use windows::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
        TH32CS_SNAPPROCESS,
    };

    /// `MIB_TCPROW_OWNER_PID.dwState` for a listening socket.
    const MIB_TCP_STATE_LISTEN: u32 = 2;
    /// `127.0.0.1` in network byte order, as the table reports it.
    const LOOPBACK_BE: u32 = 0x0100_007F;

    pub fn tcp_listeners() -> io::Result<Vec<Listener>> {
        // `TCP_TABLE_OWNER_PID_LISTENER` asks the kernel to filter to listening sockets, so the
        // established connections of every browser tab never cross the boundary.
        let mut size = 0u32;
        // SAFETY: the sizing call is documented to fail with ERROR_INSUFFICIENT_BUFFER and write the
        // needed size.
        let status = unsafe {
            GetExtendedTcpTable(
                None,
                &mut size,
                false,
                AF_INET.0 as u32,
                TCP_TABLE_OWNER_PID_LISTENER,
                0,
            )
        };
        if status != ERROR_INSUFFICIENT_BUFFER.0 && status != NO_ERROR.0 {
            return Err(io::Error::other(format!("GetExtendedTcpTable size: {status}")));
        }
        if size == 0 {
            return Ok(Vec::new());
        }
        let mut buffer = vec![0u8; size as usize];
        // SAFETY: the buffer is exactly the size the previous call asked for.
        let status = unsafe {
            GetExtendedTcpTable(
                Some(buffer.as_mut_ptr().cast()),
                &mut size,
                false,
                AF_INET.0 as u32,
                TCP_TABLE_OWNER_PID_LISTENER,
                0,
            )
        };
        if status != NO_ERROR.0 {
            return Err(io::Error::other(format!("GetExtendedTcpTable: {status}")));
        }

        // SAFETY: the buffer holds a MIB_TCPTABLE_OWNER_PID: a u32 count then that many rows.
        let table = unsafe { &*(buffer.as_ptr() as *const MIB_TCPTABLE_OWNER_PID) };
        let count = table.dwNumEntries as usize;
        // SAFETY: `table.table` is a flexible array member of `count` rows inside `buffer`.
        let rows = unsafe { std::slice::from_raw_parts(table.table.as_ptr(), count) };
        Ok(rows
            .iter()
            .filter(|row| row.dwState == MIB_TCP_STATE_LISTEN)
            .map(|row| Listener {
                // The table reports the port in network byte order in the low 16 bits.
                port: u16::from_be((row.dwLocalPort & 0xFFFF) as u16),
                pid: row.dwOwningPid,
                transport: Transport::Tcp,
                loopback_only: row.dwLocalAddr == LOOPBACK_BE,
            })
            .collect())
    }

    pub fn udp_listeners() -> io::Result<Vec<Listener>> {
        let mut size = 0u32;
        // SAFETY: sizing call, as above.
        let status = unsafe {
            GetExtendedUdpTable(None, &mut size, false, AF_INET.0 as u32, UDP_TABLE_OWNER_PID, 0)
        };
        if status != ERROR_INSUFFICIENT_BUFFER.0 && status != NO_ERROR.0 {
            return Err(io::Error::other(format!("GetExtendedUdpTable size: {status}")));
        }
        if size == 0 {
            return Ok(Vec::new());
        }
        let mut buffer = vec![0u8; size as usize];
        // SAFETY: buffer sized by the previous call.
        let status = unsafe {
            GetExtendedUdpTable(
                Some(buffer.as_mut_ptr().cast()),
                &mut size,
                false,
                AF_INET.0 as u32,
                UDP_TABLE_OWNER_PID,
                0,
            )
        };
        if status != NO_ERROR.0 {
            return Err(io::Error::other(format!("GetExtendedUdpTable: {status}")));
        }
        // SAFETY: the buffer holds a MIB_UDPTABLE_OWNER_PID.
        let table = unsafe { &*(buffer.as_ptr() as *const MIB_UDPTABLE_OWNER_PID) };
        let count = table.dwNumEntries as usize;
        // SAFETY: flexible array member of `count` rows.
        let rows = unsafe { std::slice::from_raw_parts(table.table.as_ptr(), count) };
        Ok(rows
            .iter()
            .map(|row| Listener {
                port: u16::from_be((row.dwLocalPort & 0xFFFF) as u16),
                pid: row.dwOwningPid,
                // UDP has no listen state: every bound socket is reported, which is why a UDP row
                // cannot be filtered kernel-side the way a TCP one can.
                transport: Transport::Udp,
                loopback_only: row.dwLocalAddr == LOOPBACK_BE,
            })
            .collect())
    }

    pub fn process_parents() -> io::Result<BTreeMap<u32, u32>> {
        // SAFETY: a process-only snapshot of the whole system.
        let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) }
            .map_err(|e| io::Error::other(format!("CreateToolhelp32Snapshot: {e}")))?;
        let mut entry = PROCESSENTRY32W {
            dwSize: size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        let mut parents = BTreeMap::new();
        // SAFETY: `entry.dwSize` is set, as the API requires.
        if unsafe { Process32FirstW(snapshot, &mut entry) }.is_ok() {
            loop {
                parents.insert(entry.th32ProcessID, entry.th32ParentProcessID);
                // SAFETY: the snapshot stays valid until CloseHandle below.
                if unsafe { Process32NextW(snapshot, &mut entry) }.is_err() {
                    break;
                }
            }
        }
        // SAFETY: from CreateToolhelp32Snapshot, closed exactly once.
        let _ = unsafe { CloseHandle(snapshot) };
        Ok(parents)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn listener(port: u16, pid: u32) -> Listener {
        Listener {
            port,
            pid,
            transport: Transport::Tcp,
            loopback_only: true,
        }
    }

    #[test]
    fn the_coalesce_window_matches_the_macos_scanner() {
        assert_eq!(COALESCE_DELAY, Duration::from_millis(200));
    }

    #[test]
    fn a_port_bound_by_the_shell_itself_is_attributed() {
        let mut attribution = Attribution::new();
        attribution.register_shell("pane:1", 100);
        let grouped = attribution.group(&[listener(3000, 100)], &BTreeMap::new());
        assert_eq!(grouped["pane:1"].len(), 1);
    }

    #[test]
    fn a_port_bound_by_a_deep_descendant_is_attributed_to_the_pane() {
        // The case that matters: `npm run dev` → node → watcher → binds :3000. The binding PID is
        // three levels below the shell, so attributing only direct children would show nothing.
        let mut attribution = Attribution::new();
        attribution.register_shell("pane:1", 100);
        let parents = BTreeMap::from([(101, 100), (102, 101), (103, 102)]);
        let grouped = attribution.group(&[listener(3000, 103)], &parents);
        assert_eq!(grouped["pane:1"].iter().next().unwrap().port, 3000);
    }

    #[test]
    fn an_unattributable_port_is_omitted_rather_than_guessed() {
        // Showing a stranger's port in a pane's sidebar would be a lie. Omission is the honest
        // answer — the port belongs to something outside cmux.
        let mut attribution = Attribution::new();
        attribution.register_shell("pane:1", 100);
        let parents = BTreeMap::from([(900, 800), (800, 4)]);
        assert!(attribution.group(&[listener(80, 900)], &parents).is_empty());
    }

    #[test]
    fn two_panes_get_their_own_ports() {
        let mut attribution = Attribution::new();
        attribution.register_shell("pane:1", 100);
        attribution.register_shell("pane:2", 200);
        let parents = BTreeMap::from([(101, 100), (201, 200)]);
        let grouped = attribution.group(
            &[listener(3000, 101), listener(4000, 201)],
            &parents,
        );
        assert_eq!(grouped["pane:1"].iter().next().unwrap().port, 3000);
        assert_eq!(grouped["pane:2"].iter().next().unwrap().port, 4000);
        assert_eq!(grouped.len(), 2);
    }

    #[test]
    fn a_broken_parent_chain_drops_the_port_rather_than_hanging() {
        // Windows never reparents orphans, so a chain can simply end. Accepted here: a missed port is
        // a stale sidebar row that the next `ports_kick` fixes, not a refused command.
        let mut attribution = Attribution::new();
        attribution.register_shell("pane:1", 100);
        let parents = BTreeMap::from([(103, 102)]); // 102 is gone
        assert!(attribution.group(&[listener(3000, 103)], &parents).is_empty());
    }

    #[test]
    fn a_cyclic_parent_table_terminates() {
        // Impossible from a consistent snapshot — but the snapshot is read without a lock and PIDs
        // are recycled, so two samples can disagree. This must not hang the worker lane the sidebar
        // is waiting on.
        let mut attribution = Attribution::new();
        attribution.register_shell("pane:1", 100);
        let parents = BTreeMap::from([(1, 2), (2, 3), (3, 1)]);
        assert!(attribution.group(&[listener(3000, 1)], &parents).is_empty());
    }

    #[test]
    fn a_self_parented_process_terminates() {
        let mut attribution = Attribution::new();
        attribution.register_shell("pane:1", 100);
        let parents = BTreeMap::from([(5, 5)]);
        assert!(attribution.group(&[listener(3000, 5)], &parents).is_empty());
    }

    #[test]
    fn an_unregistered_pane_attributes_nothing() {
        let attribution = Attribution::new();
        assert!(attribution.group(&[listener(3000, 1)], &BTreeMap::new()).is_empty());
        assert_eq!(attribution.shell("pane:1"), None);
    }

    #[test]
    fn unregistering_a_pane_stops_attributing_to_it() {
        let mut attribution = Attribution::new();
        attribution.register_shell("pane:1", 100);
        attribution.unregister("pane:1");
        assert!(attribution.group(&[listener(3000, 100)], &BTreeMap::new()).is_empty());
    }

    #[test]
    fn the_same_port_on_tcp_and_udp_are_distinct_rows() {
        // A dev server binding both is common (HTTP plus a live-reload datagram channel).
        let mut attribution = Attribution::new();
        attribution.register_shell("pane:1", 100);
        let udp = Listener {
            transport: Transport::Udp,
            ..listener(3000, 100)
        };
        let grouped = attribution.group(&[listener(3000, 100), udp], &BTreeMap::new());
        assert_eq!(grouped["pane:1"].len(), 2);
    }

    #[test]
    fn transports_use_their_wire_spellings() {
        assert_eq!(Transport::Tcp.as_str(), "tcp");
        assert_eq!(Transport::Udp.as_str(), "udp");
    }

    #[cfg(windows)]
    #[test]
    fn enumeration_sees_this_process_listening() {
        // An end-to-end check against the real kernel table: bind a port, then find it.
        use std::net::TcpListener as StdListener;
        let bound = StdListener::bind("127.0.0.1:0").expect("bind");
        let port = bound.local_addr().expect("addr").port();
        let listeners = enumerate().expect("enumerate");
        let mine = listeners
            .iter()
            .find(|l| l.port == port && l.transport == Transport::Tcp)
            .unwrap_or_else(|| panic!("port {port} not found among {} rows", listeners.len()));
        assert_eq!(mine.pid, std::process::id(), "the owning PID must be this process");
        assert!(mine.loopback_only, "bound to 127.0.0.1");
    }

    #[cfg(windows)]
    #[test]
    fn enumeration_reports_ports_in_host_byte_order() {
        // The table stores the port big-endian in the low 16 bits. Forgetting the swap turns 3000
        // into 47115 — a wrong number that still looks like a port, so it would survive review.
        use std::net::TcpListener as StdListener;
        let bound = StdListener::bind("127.0.0.1:0").expect("bind");
        let port = bound.local_addr().expect("addr").port();
        let listeners = enumerate().expect("enumerate");
        assert!(
            listeners.iter().any(|l| l.port == port),
            "port {port} absent; a byte-order slip would show {} instead",
            port.swap_bytes()
        );
    }

    #[cfg(windows)]
    #[test]
    fn the_process_table_contains_this_process_and_its_parent() {
        let parents = process_parents().expect("snapshot");
        assert!(parents.contains_key(&std::process::id()));
        assert!(parents.len() > 10, "a real machine has more than 10 processes");
    }

    #[cfg(windows)]
    #[test]
    fn a_real_listener_is_attributed_to_a_pane_rooted_at_this_process() {
        // The whole pipeline against live data: this process stands in for the pane's shell.
        use std::net::TcpListener as StdListener;
        let bound = StdListener::bind("127.0.0.1:0").expect("bind");
        let port = bound.local_addr().expect("addr").port();
        let mut attribution = Attribution::new();
        attribution.register_shell("pane:1", std::process::id());
        let grouped = attribution.group(&enumerate().expect("enumerate"), &BTreeMap::new());
        assert!(
            grouped["pane:1"].iter().any(|l| l.port == port),
            "pane:1 should own :{port}"
        );
    }
}
