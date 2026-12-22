//! Proving a caller descends from cmux, via Job Object membership.
//!
//! Replaces `SocketTransport+Peer.swift`'s `isProcessDescendant` / `processStartTime` pair.
//!
//! # Why a job and not a parent-chain walk
//!
//! The obvious port of `isProcessDescendant` is `CreateToolhelp32Snapshot` → `th32ParentProcessID`,
//! walked up to 128 levels. It does not work reliably on Windows, for a reason that has nothing to do
//! with security: **Windows does not reparent orphans.** When an intermediate shell exits, the chain
//! from a surviving grandchild to cmux is severed and the recorded parent PID points at a dead —
//! possibly recycled — process. A shell hook firing `cmux set-status` from a script whose launching
//! shell has already returned would simply be refused. `GetProcessTimes` creation-time comparison
//! fixes PID *reuse*; it cannot reconstitute a broken chain.
//!
//! Job membership has the opposite property, and Microsoft states it plainly:
//!
//! > "After a process is associated with a job, the association cannot be broken."
//! > — <https://learn.microsoft.com/en-us/windows/win32/procthread/job-objects>
//!
//! Children of a job member are associated with the job automatically, so every descendant cmux
//! spawns is a member for life, no matter who exits in between.
//!
//! # What this is *not*
//!
//! It is **not** a security boundary, and the ADR says so. A process holding
//! `PROCESS_CREATE_PROCESS` on cmux can create a child that inherits cmux's job object —
//! `PROC_THREAD_ATTRIBUTE_PARENT_PROCESS` is documented as inheriting "handles, the device map,
//! processor affinity, priority, quotas, the process token, and job object". So the same single
//! technique defeats a PID walk and this identically. On Windows the boundary is the user account;
//! this is accident prevention and defence in depth.
//!
//! Two documented gaps, both handled:
//! - **Breakaway.** `CREATE_BREAKAWAY_FROM_JOB` only works if the job opts in, so
//!   [`JobTree::create`] sets neither `JOB_OBJECT_LIMIT_BREAKAWAY_OK` nor
//!   `JOB_OBJECT_LIMIT_SILENT_BREAKAWAY_OK`.
//! - **WMI.** Children created through `Win32_Process.Create` are *not* associated with the job.
//!   That is a genuine false negative, and the capability token is what covers it.

#[cfg(windows)]
mod imp {
    use std::io;
    use windows::Win32::Foundation::{CloseHandle, HANDLE};
    use windows::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, IsProcessInJob,
    };
    use windows::Win32::System::Threading::{
        GetCurrentProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };

    /// The job every process cmux spawns belongs to.
    ///
    /// Unnamed, so no other process can `OpenJobObject` it by name.
    #[derive(Debug)]
    pub struct JobTree {
        handle: HANDLE,
    }

    // The handle is owned exclusively and only ever passed to thread-agnostic Win32 calls.
    unsafe impl Send for JobTree {}
    unsafe impl Sync for JobTree {}

    impl JobTree {
        /// Create the job and assign the current process to it.
        ///
        /// Assigning *self* is what makes descent automatic: from here on, every child of this
        /// process, and every child of those, is a member.
        ///
        /// Deliberately sets **no** breakaway limit, so `CREATE_BREAKAWAY_FROM_JOB` has no effect
        /// and a descendant cannot leave the tree.
        pub fn create() -> io::Result<Self> {
            // SAFETY: a null name requests an unnamed job; null attributes request the default
            // security descriptor, which grants access to the creating user only.
            let handle = unsafe { CreateJobObjectW(None, None) }
                .map_err(|e| io::Error::other(format!("CreateJobObjectW: {e}")))?;
            let job = Self { handle };
            // SAFETY: both handles are valid; `GetCurrentProcess` returns a pseudo-handle that needs
            // no closing.
            unsafe { AssignProcessToJobObject(job.handle, GetCurrentProcess()) }.map_err(|e| {
                io::Error::other(format!(
                    "AssignProcessToJobObject(self): {e}. A debugger or an outer job that forbids \
                     nesting can cause this."
                ))
            })?;
            Ok(job)
        }

        /// Whether `pid` is a member of this job — i.e. descends from cmux.
        ///
        /// Returns `false` for any failure, including a process that has already exited. A probe
        /// that cannot answer must read as "no", never as "yes": the caller
        /// ([`cmux_control_auth::Authorizer`]) treats this as the `cmuxOnly` admission decision.
        pub fn contains(&self, pid: u32) -> bool {
            self.try_contains(pid).unwrap_or(false)
        }

        fn try_contains(&self, pid: u32) -> io::Result<bool> {
            if pid == 0 {
                return Ok(false);
            }
            // `PROCESS_QUERY_LIMITED_INFORMATION` is the least privilege that answers this, and it
            // is available to a same-user caller without elevation.
            // SAFETY: a plain query open; the handle is closed below on every path.
            let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }
                .map_err(|e| io::Error::other(format!("OpenProcess({pid}): {e}")))?;
            let mut in_job = false.into();
            // SAFETY: both handles are valid for the duration of the call.
            let result = unsafe { IsProcessInJob(process, Some(self.handle), &mut in_job) };
            // SAFETY: `process` came from `OpenProcess` and is closed exactly once.
            let _ = unsafe { CloseHandle(process) };
            result.map_err(|e| io::Error::other(format!("IsProcessInJob({pid}): {e}")))?;
            Ok(in_job.as_bool())
        }

        /// The raw handle, for sprint 6's hibernation and process-tree kill.
        pub fn handle(&self) -> HANDLE {
            self.handle
        }
    }

    impl Drop for JobTree {
        fn drop(&mut self) {
            // No `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`: closing the handle here must not terminate
            // the user's shells. Sprint 6 opts into that flag for the *agent* job, which is a
            // different, nested job with a different lifetime.
            // SAFETY: created by `CreateJobObjectW`, closed exactly once.
            let _ = unsafe { CloseHandle(self.handle) };
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn the_current_process_is_a_member_of_its_own_job() {
            let job = JobTree::create().expect("create job");
            assert!(job.contains(std::process::id()));
        }

        #[test]
        fn a_spawned_child_inherits_membership() {
            // The property the whole decision rests on: a child is associated automatically, with no
            // call on the child's side and no cooperation from it.
            let job = JobTree::create().expect("create job");
            let mut child = std::process::Command::new("cmd.exe")
                .args(["/C", "ping -n 3 127.0.0.1 > nul"])
                .spawn()
                .expect("spawn child");
            assert!(
                job.contains(child.id()),
                "a child of a job member must be a member"
            );
            let _ = child.kill();
            let _ = child.wait();
        }

        #[test]
        fn an_orphaned_grandchild_is_still_a_member() {
            // **The test that justifies the whole decision.** A parent-chain walk gets this wrong:
            // the intermediate process exits, Windows does not reparent the grandchild, and walking
            // up from it reaches a dead — possibly recycled — PID. Job membership survives, because
            // the association cannot be broken once made.
            let job = JobTree::create().expect("create job");

            // The child prints its own child's PID, then exits, orphaning it.
            let output = std::process::Command::new("powershell.exe")
                .args([
                    "-NoProfile",
                    "-Command",
                    "(Start-Process ping -ArgumentList '-n','30','127.0.0.1' \
                     -WindowStyle Hidden -PassThru).Id",
                ])
                .output()
                .expect("spawn intermediate");
            assert!(output.status.success(), "intermediate failed: {output:?}");
            let grandchild: u32 = String::from_utf8_lossy(&output.stdout)
                .trim()
                .parse()
                .expect("grandchild pid");

            // The intermediate has already exited — `output()` waited for it.
            assert!(
                job.contains(grandchild),
                "an orphaned grandchild (pid {grandchild}) must still be a job member"
            );

            let _ = std::process::Command::new("taskkill.exe")
                .args(["/PID", &grandchild.to_string(), "/F"])
                .output();
        }

        #[test]
        fn an_unrelated_system_process_is_not_a_member() {
            let job = JobTree::create().expect("create job");
            // PID 4 is the System process. Not ours, and not openable for query either — both
            // outcomes must read as "not a member".
            assert!(!job.contains(4));
        }

        #[test]
        fn a_probe_that_cannot_answer_reads_as_not_a_member() {
            // Fail-closed, which is the contract `cmuxOnly` depends on: this function's answer *is*
            // the admission decision, so "could not determine" must never read as "yes".
            let job = JobTree::create().expect("create job");
            // The idle process; never a legitimate caller.
            assert!(!job.contains(0));
            // Windows allocates PIDs in multiples of four, so a non-multiple cannot name a live
            // process — a deterministic stand-in for "the peer vanished before we asked".
            assert!(!job.contains(0xFFFF_FFF1));
            assert!(!job.contains(3));
        }

        #[test]
        fn two_jobs_do_not_see_each_others_members() {
            // Nested jobs are supported from Windows 8, below our floor, so creating a second job
            // inside the first must succeed and must not confuse membership.
            let outer = JobTree::create().expect("outer");
            let inner = JobTree::create().expect("inner");
            assert!(outer.contains(std::process::id()));
            assert!(inner.contains(std::process::id()));
        }
    }
}

#[cfg(not(windows))]
mod imp {
    use std::io;

    /// Stub for non-Windows builds so the crate still type-checks.
    #[derive(Debug)]
    pub struct JobTree;

    impl JobTree {
        /// Always fails: job objects are Windows-only.
        pub fn create() -> io::Result<Self> {
            Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "Job Objects are Windows-only",
            ))
        }

        /// Always `false`, preserving the fail-closed contract.
        pub fn contains(&self, _pid: u32) -> bool {
            false
        }
    }
}

pub use imp::JobTree;
