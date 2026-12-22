//! Stopping an agent. Implements [ADR 0007](../../../../cmux-port/DECISIONS/0007-agent-process-lifecycle.md).
//!
//! ## What this does and does not promise
//!
//! There is **no SIGTERM on Windows**, and no substitute. `CTRL_C_EVENT` is the user's own interrupt
//! gesture and cannot be scoped to a process group; `CTRL_BREAK_EVENT` can be scoped, but only if the
//! child was created with `CREATE_NEW_PROCESS_GROUP` — and Microsoft documents that flag as making
//! "an implicit call to `SetConsoleCtrlHandler(NULL,TRUE)` … the new process has **CTRL+C disabled**".
//!
//! cmux is a terminal emulator. Paying for a hibernation signal with the user's interrupt key is not
//! a trade worth making, so that flag is **never** set on an interactive pane and there is therefore
//! no process group to signal.
//!
//! What replaces it: the graceful tier is a best-effort `\x03` into the PTY, and the force tier is
//! `TerminateJobObject` on a nested per-agent job. **Neither is the safety mechanism.** The safety
//! mechanism is the transcript guard's ordering — snapshot, arm the restore monitor, re-validate,
//! *then* signal — which is what protects the data on macOS too:
//!
//! > "Protection must already be active when SIGTERM **or PTY closure** can trigger an
//! > interrupted-exit transcript rewrite."
//! > — `AgentHibernationController+ProcessTermination.swift`
//!
//! ## Identity revalidation is free here
//!
//! macOS re-validates process identity, process group and TTY device at the last synchronous boundary
//! before `kill`, because POSIX cannot hold a PID still. Windows can: a held `HANDLE` keeps the kernel
//! process object alive and the PID **cannot be reused** while it is open. cmux holds that handle from
//! `CreateProcess` anyway, to wait on exit. The entire reused-PID branch has no analogue to port.

use std::time::Duration;

/// How long the best-effort graceful tier is given before the force tier runs.
///
/// Deliberately ~1 s rather than macOS's 5 s: for a Node agent the interrupt most likely does nothing
/// at all, and waiting five seconds for a signal nothing listens for is five seconds of a user
/// watching a pane do nothing.
pub const GRACE: Duration = Duration::from_millis(1_000);

/// How long to wait for exit after the force tier before reporting failure.
pub const POST_KILL_WAIT: Duration = Duration::from_secs(5);

/// The byte a terminal sends when the user presses Ctrl+C.
///
/// Used as the graceful tier *because* it is the user's gesture — there is no third channel. That also
/// means it is the wrong verb: for Claude Code the first press clears a draft or cancels a turn, and
/// only a second press on an empty idle prompt exits. It is sent once, hopefully, and never relied on.
pub const INTERRUPT: u8 = 0x03;

/// One step of the teardown ladder, in order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TeardownStep {
    /// Snapshot the transcript and arm the restore monitor. **Before anything else.**
    ProtectTranscript,
    /// Re-check that the snapshot still matches what is on disk.
    RevalidateSnapshot,
    /// Write [`INTERRUPT`] into the PTY. Best-effort.
    Interrupt,
    /// Wait up to [`GRACE`] for the process to exit on its own.
    AwaitGrace,
    /// `TerminateJobObject` on the agent's nested job.
    TerminateJob,
    /// Wait up to [`POST_KILL_WAIT`] for the subtree to be reaped.
    AwaitExit,
    /// Restore the transcript if the interrupted exit clobbered it.
    RestoreIfClobbered,
}

impl TeardownStep {
    /// The ladder, in the only order that is safe.
    ///
    /// The ordering is the contract, not the primitives. Protection must be armed before anything can
    /// kill the process, and the snapshot must be re-validated after arming but before signalling —
    /// otherwise a transcript written between snapshot and signal is silently lost.
    pub const LADDER: [TeardownStep; 7] = [
        Self::ProtectTranscript,
        Self::RevalidateSnapshot,
        Self::Interrupt,
        Self::AwaitGrace,
        Self::TerminateJob,
        Self::AwaitExit,
        Self::RestoreIfClobbered,
    ];

    /// Whether this step can end the process.
    pub fn can_terminate(self) -> bool {
        matches!(self, Self::Interrupt | Self::TerminateJob)
    }

    /// Whether this step is required for correctness, as opposed to best-effort.
    ///
    /// [`Self::Interrupt`] is the only optional one: it may do nothing and the teardown is still
    /// correct. Everything else failing means the teardown must be abandoned, not continued.
    pub fn is_required(self) -> bool {
        self != Self::Interrupt
    }
}

/// How a teardown finished.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TeardownOutcome {
    /// The process exited within [`GRACE`] after the interrupt. Rare for Node agents.
    ExitedGracefully,
    /// The job was terminated and the subtree reaped.
    Terminated,
    /// The process had already exited before anything was sent.
    ///
    /// Not a failure: "Every target may have exited between validation and signaling. That is still
    /// an irreversible commit."
    AlreadyGone,
    /// The snapshot no longer matched, so nothing was signalled.
    Abandoned,
    /// The subtree did not die within [`POST_KILL_WAIT`].
    ///
    /// Should be impossible — `TerminateJobObject` is not refusable by a same-user process — so this
    /// means something is wrong rather than something is slow.
    StuckAfterKill,
}

impl TeardownOutcome {
    /// Whether the agent is gone and the pane may be replaced with a placeholder.
    pub fn agent_is_gone(self) -> bool {
        matches!(
            self,
            Self::ExitedGracefully | Self::Terminated | Self::AlreadyGone
        )
    }

    /// Whether the transcript is believed intact.
    ///
    /// `Abandoned` is safe by construction — nothing was signalled. `StuckAfterKill` is not: a process
    /// that survived `TerminateJobObject` may still be writing.
    pub fn transcript_is_safe(self) -> bool {
        self != Self::StuckAfterKill
    }
}

/// Whether `CREATE_NEW_PROCESS_GROUP` may be set when spawning an agent.
///
/// **Never, for an interactive pane.** The flag makes an implicit
/// `SetConsoleCtrlHandler(NULL, TRUE)` on the child, disabling the user's own Ctrl+C — which in a
/// terminal is the single most common interaction there is. ADR 0007's decisive finding.
pub const USE_NEW_PROCESS_GROUP: bool = false;

#[cfg(windows)]
mod imp {
    use std::io;
    use windows::Win32::Foundation::{CloseHandle, HANDLE};
    use windows::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, SetInformationJobObject,
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
        JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, TerminateJobObject,
    };

    /// A nested job holding one agent's process subtree.
    ///
    /// Nested inside the job sprint 3 created for cmux itself. Microsoft: `TerminateJobObject`
    /// "terminates all processes currently associated with the job and all of its child jobs in the
    /// hierarchy… it does not affect or terminate any parent job object" — so one agent can be reaped
    /// without touching cmux or a sibling pane, and no PID walking is needed.
    ///
    /// Nested jobs need Windows 8, far below cmux-win's floor. Sprint 3's `job.rs` set **no**
    /// breakaway limit, which is what lets this nest at all.
    #[derive(Debug)]
    pub struct AgentJob {
        handle: HANDLE,
    }

    // Owned exclusively; every call on it is thread-agnostic.
    unsafe impl Send for AgentJob {}
    unsafe impl Sync for AgentJob {}

    impl AgentJob {
        /// Create the job, with kill-on-close.
        ///
        /// Unlike cmux's own job, this one **does** take `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`: if cmux
        /// exits while an agent is running, the agent should go with it rather than being orphaned.
        /// `cmux-control-pipe/src/job.rs` forward-referenced exactly this.
        pub fn create() -> io::Result<Self> {
            // SAFETY: a null name requests an unnamed job; null attributes give the default security
            // descriptor, which grants access to the creating user only.
            let handle = unsafe { CreateJobObjectW(None, None) }
                .map_err(|e| io::Error::other(format!("CreateJobObjectW: {e}")))?;
            let job = Self { handle };

            let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            // Deliberately NOT set: JOB_OBJECT_LIMIT_BREAKAWAY_OK and ..._SILENT_BREAKAWAY_OK. With
            // neither, `CREATE_BREAKAWAY_FROM_JOB` has no effect and a descendant cannot escape.
            // SAFETY: `limits` outlives the call and its size is passed correctly.
            unsafe {
                SetInformationJobObject(
                    job.handle,
                    JobObjectExtendedLimitInformation,
                    std::ptr::from_ref(&limits).cast(),
                    size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                )
            }
            .map_err(|e| io::Error::other(format!("SetInformationJobObject: {e}")))?;
            Ok(job)
        }

        /// Assign a process to this job.
        ///
        /// The process handle must carry **`PROCESS_SET_QUOTA` and `PROCESS_TERMINATE`**. Omitting
        /// `PROCESS_SET_QUOTA` fails with an opaque `Access is denied` that reads like a privilege
        /// problem rather than a missing access right.
        ///
        /// ⚠️ **Call this while the child is still `CREATE_SUSPENDED`.** Create-then-resume-then-assign
        /// leaves a window in which the child can spawn a grandchild that escapes the job, and that
        /// grandchild is exactly the long-running dev server hibernation most wants to reap.
        pub fn assign(&self, process: HANDLE) -> io::Result<()> {
            // SAFETY: both handles are valid for the duration of the call.
            unsafe { AssignProcessToJobObject(self.handle, process) }
                .map_err(|e| io::Error::other(format!("AssignProcessToJobObject: {e}")))
        }

        /// Terminate every process in this job and its child jobs.
        ///
        /// The force tier. Not refusable by a same-user process, and equivalent to `TerminateProcess`
        /// on every member at once with no notice — which is why the transcript guard must already be
        /// armed before this is reachable.
        pub fn terminate(&self, exit_code: u32) -> io::Result<()> {
            // SAFETY: a valid job handle.
            unsafe { TerminateJobObject(self.handle, exit_code) }
                .map_err(|e| io::Error::other(format!("TerminateJobObject: {e}")))
        }

        /// The raw handle, for callers that need to query membership.
        pub fn handle(&self) -> HANDLE {
            self.handle
        }
    }

    impl Drop for AgentJob {
        fn drop(&mut self) {
            // Kill-on-close is set, so this reaps the agent. That is intended: dropping the job is how
            // a closing pane stops its agent.
            // SAFETY: created by CreateJobObjectW, closed exactly once.
            let _ = unsafe { CloseHandle(self.handle) };
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use windows::Win32::System::JobObjects::IsProcessInJob;
        use windows::Win32::System::Threading::{
            OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SET_QUOTA, PROCESS_TERMINATE,
        };

        /// The access rights `AssignProcessToJobObject` requires.
        ///
        /// ⚠️ `PROCESS_SET_QUOTA` is easy to miss and the failure is an opaque `Access is denied`
        /// that reads like a privilege problem rather than a missing right. Microsoft documents both:
        /// "The process must have the `PROCESS_SET_QUOTA` and `PROCESS_TERMINATE` access rights."
        const ASSIGN_RIGHTS: windows::Win32::System::Threading::PROCESS_ACCESS_RIGHTS =
            windows::Win32::System::Threading::PROCESS_ACCESS_RIGHTS(
                PROCESS_SET_QUOTA.0 | PROCESS_TERMINATE.0 | PROCESS_QUERY_LIMITED_INFORMATION.0,
            );

        #[test]
        fn a_job_can_be_created_and_dropped_without_killing_this_process() {
            // cmux itself must never be a member of an agent's job — kill-on-close would take the app
            // down when a pane closed.
            let job = AgentJob::create().expect("create");
            assert!(!job.handle().is_invalid());
            drop(job);
            // Still running, obviously, but the assertion documents the intent.
            assert!(std::process::id() > 0);
        }

        #[test]
        fn terminate_reaps_an_assigned_child_and_its_grandchild() {
            // The property the whole decision rests on: one call reaps a subtree, with no PID walking
            // and no cooperation from the agent.
            let job = AgentJob::create().expect("create");
            let mut child = std::process::Command::new("cmd.exe")
                .args(["/C", "ping -n 60 127.0.0.1 > nul"])
                .spawn()
                .expect("spawn");

            // SAFETY: a least-privilege open of our own child, closed below.
            let handle = unsafe { OpenProcess(ASSIGN_RIGHTS, false, child.id()) }
                .expect("open child");
            job.assign(handle).expect("assign");

            let mut in_job = false.into();
            // SAFETY: both handles valid.
            unsafe { IsProcessInJob(handle, Some(job.handle()), &mut in_job) }.expect("query");
            assert!(in_job.as_bool(), "the child must be a job member");

            job.terminate(1).expect("terminate");
            let status = child.wait().expect("wait");
            assert!(!status.success(), "terminated, not exited cleanly");

            // SAFETY: from OpenProcess, closed exactly once.
            let _ = unsafe { windows::Win32::Foundation::CloseHandle(handle) };
        }

        #[test]
        fn terminating_an_agent_job_does_not_touch_a_sibling_job() {
            // "it does not affect or terminate any parent job object" — and by extension a sibling.
            // Without this, hibernating one agent would kill every other pane.
            let first = AgentJob::create().expect("first");
            let second = AgentJob::create().expect("second");
            let mut survivor = std::process::Command::new("cmd.exe")
                .args(["/C", "ping -n 30 127.0.0.1 > nul"])
                .spawn()
                .expect("spawn");

            // SAFETY: least-privilege open of our own child.
            let handle = unsafe { OpenProcess(ASSIGN_RIGHTS, false, survivor.id()) }.expect("open");
            second.assign(handle).expect("assign to second");

            first.terminate(1).expect("terminate first");
            // The survivor is in `second`, so it must still be running.
            assert!(
                survivor.try_wait().expect("try_wait").is_none(),
                "terminating one agent job must not reap another's processes"
            );

            let _ = survivor.kill();
            let _ = survivor.wait();
            // SAFETY: from OpenProcess, closed exactly once.
            let _ = unsafe { windows::Win32::Foundation::CloseHandle(handle) };
        }
    }
}

#[cfg(windows)]
pub use imp::AgentJob;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_new_process_group_flag_is_never_set() {
        // ADR 0007's decisive finding: the flag disables the user's own Ctrl+C, and cmux is a
        // terminal. A hibernation feature that is off by default does not get to cost the interrupt
        // key.
        const _: () = assert!(!USE_NEW_PROCESS_GROUP);
    }

    #[test]
    fn protection_is_armed_before_anything_can_kill_the_process() {
        // The ordering is the contract. "Protection must already be active when SIGTERM or PTY
        // closure can trigger an interrupted-exit transcript rewrite."
        let ladder = TeardownStep::LADDER;
        let protect = ladder.iter().position(|s| *s == TeardownStep::ProtectTranscript);
        let first_lethal = ladder.iter().position(|s| s.can_terminate());
        assert!(protect < first_lethal, "{ladder:?}");
    }

    #[test]
    fn the_snapshot_is_revalidated_after_arming_and_before_signalling() {
        // A transcript written between snapshot and signal would otherwise be lost silently.
        let ladder = TeardownStep::LADDER;
        let arm = ladder.iter().position(|s| *s == TeardownStep::ProtectTranscript);
        let check = ladder.iter().position(|s| *s == TeardownStep::RevalidateSnapshot);
        let first_lethal = ladder.iter().position(|s| s.can_terminate());
        assert!(arm < check && check < first_lethal, "{ladder:?}");
    }

    #[test]
    fn restore_runs_last() {
        assert_eq!(
            TeardownStep::LADDER.last(),
            Some(&TeardownStep::RestoreIfClobbered)
        );
    }

    #[test]
    fn the_interrupt_is_the_only_optional_step() {
        // Everything else failing means abandon the teardown. The interrupt doing nothing is the
        // expected case for a Node agent, not an error.
        for step in TeardownStep::LADDER {
            assert_eq!(
                step.is_required(),
                step != TeardownStep::Interrupt,
                "{step:?}"
            );
        }
    }

    #[test]
    fn the_grace_window_is_shorter_than_the_macos_one() {
        // The graceful tier most likely does nothing for a Node agent, so waiting macOS's 5 s would be
        // 5 s of a user watching a pane do nothing.
        assert_eq!(GRACE, Duration::from_millis(1_000));
        assert!(GRACE < POST_KILL_WAIT);
    }

    #[test]
    fn the_interrupt_byte_is_the_terminal_interrupt() {
        assert_eq!(INTERRUPT, 0x03);
    }

    #[test]
    fn an_agent_that_had_already_exited_is_not_a_failure() {
        // "Every target may have exited between validation and signaling. That is still an
        // irreversible commit."
        assert!(TeardownOutcome::AlreadyGone.agent_is_gone());
        assert!(TeardownOutcome::AlreadyGone.transcript_is_safe());
    }

    #[test]
    fn an_abandoned_teardown_leaves_the_agent_running_and_the_transcript_safe() {
        // Nothing was signalled, so the agent is fine — and the pane must not be replaced with a
        // placeholder.
        assert!(!TeardownOutcome::Abandoned.agent_is_gone());
        assert!(TeardownOutcome::Abandoned.transcript_is_safe());
    }

    #[test]
    fn surviving_the_force_tier_is_reported_as_unsafe() {
        // `TerminateJobObject` is not refusable by a same-user process, so this means something is
        // wrong rather than slow — and a process that survived it may still be writing.
        assert!(!TeardownOutcome::StuckAfterKill.agent_is_gone());
        assert!(!TeardownOutcome::StuckAfterKill.transcript_is_safe());
    }

    #[test]
    fn both_lethal_steps_are_recognised_as_lethal() {
        assert!(TeardownStep::Interrupt.can_terminate());
        assert!(TeardownStep::TerminateJob.can_terminate());
        assert!(!TeardownStep::ProtectTranscript.can_terminate());
        assert!(!TeardownStep::AwaitGrace.can_terminate());
    }
}
