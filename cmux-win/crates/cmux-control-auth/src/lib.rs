//! Who may drive the control socket.
//!
//! Ports `SocketClientAuthorization.swift`, `SocketClientCapabilityCommand.swift` and
//! `SocketClientCapabilityEnvelope.swift`. Like the Swift, this is **pure policy** — the peer's
//! identity arrives as data and the descent test arrives as a closure, so the whole admission
//! decision is testable without a pipe, a process tree, or a job object.
//!
//! # ⚠️ `cmuxOnly` is weaker on Windows than on macOS
//!
//! On macOS, `cmuxOnly` is a tier *above* same-user: it discards `peer_has_same_user` and demands
//! proof of descent from cmux's process tree. On Windows that tier does not exist. A process holding
//! `PROCESS_CREATE_PROCESS` on cmux can create a child that inherits cmux's **job object** as well as
//! its reported parent — Microsoft documents `PROC_THREAD_ATTRIBUTE_PARENT_PROCESS` as inheriting
//! "handles, the device map, processor affinity, priority, quotas, the process token, and job
//! object" — so one technique defeats a PID-chain walk and `IsProcessInJob` identically. The
//! capability token does not close it either: a same-user process can read another's environment
//! block.
//!
//! So on Windows this module implements **accident prevention and defence in depth**, not a security
//! boundary. The boundary is the user account. See
//! [ADR 0005](../../../../cmux-port/DECISIONS/0005-control-socket-transport.md); the structure is
//! kept faithful so the macOS semantics are preserved where the platform can honour them, and the
//! gap is stated rather than hidden.

#![forbid(unsafe_code)]

/// How open the control socket is.
///
/// Ported from `SocketControlMode`. The default is [`AccessMode::CmuxOnly`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AccessMode {
    /// Refuse everything.
    Off,
    /// Only callers that descend from cmux's own process tree, or that present a valid capability.
    #[default]
    CmuxOnly,
    /// Any caller running as the same user.
    Automation,
    /// Same as [`AccessMode::Automation`] for admission; the password gates the UI, not the peer.
    Password,
    /// Any caller at all, including other local users.
    AllowAll,
}

/// What the transport learned about the connecting process.
///
/// Every field is optional because every probe can fail — a short-lived client may have exited
/// before the server asked. A failed probe must read as "unknown", never as "fine".
#[derive(Debug, Clone, Copy, Default)]
pub struct Peer {
    /// The peer's process id, if the transport could obtain one.
    pub process_id: Option<u32>,
    /// Whether the peer runs as the same user as cmux.
    ///
    /// `None` for an in-process call that has no socket peer at all — which is *not* the same as
    /// `Some(false)`, and [`Authorizer::admits_method`] depends on the difference.
    pub has_same_user: Option<bool>,
}

/// The capability-bearing wire envelope: `_cmux_capability_v1 <capability> <command>`.
///
/// Issued by cmux into a child's `CMUX_SOCKET_CAPABILITY` environment variable, so a terminal whose
/// process tree is later reparented by a multiplexer can still prove it came from cmux.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CapabilityCommand {
    /// The opaque capability the client presented. Not validated here.
    pub capability: String,
    /// The command with the envelope stripped.
    pub command: String,
}

impl CapabilityCommand {
    /// The wire prefix that marks a capability envelope.
    pub const WIRE_PREFIX: &'static str = "_cmux_capability_v1";

    /// The environment variable cmux exports into its own children.
    pub const ENVIRONMENT_KEY: &'static str = "CMUX_SOCKET_CAPABILITY";

    /// Parse an envelope **without** validating its signature.
    ///
    /// Returns `None` when the line is not an envelope at all, which is the common case — an
    /// ordinary command is passed through untouched.
    pub fn parse(line: &str) -> Option<Self> {
        let remainder = line.strip_prefix(Self::WIRE_PREFIX)?.strip_prefix(' ')?;
        let (capability, command) = remainder.split_once(' ')?;
        if capability.is_empty() || command.is_empty() {
            return None;
        }
        Some(Self {
            capability: capability.to_owned(),
            command: command.to_owned(),
        })
    }

    /// Wrap a command in an envelope presenting `capability`.
    ///
    /// Returns `None` for an empty capability or one containing whitespace: the wire format is
    /// space-delimited, so a capability with a space in it would be silently truncated and the rest
    /// parsed as the command.
    pub fn wrap(capability: &str, command: &str) -> Option<String> {
        if capability.is_empty() || capability.chars().any(char::is_whitespace) {
            return None;
        }
        Some(format!("{} {capability} {command}", Self::WIRE_PREFIX))
    }
}

/// Decides whether a peer may run a command.
#[derive(Debug, Clone, Copy, Default)]
pub struct Authorizer;

impl Authorizer {
    /// Methods only a peer of the same user may call, **in every access mode** — including
    /// `AllowAll`, which otherwise admits other local users.
    ///
    /// These drive the user's own browser profile and files, so a peer of another user is refused
    /// regardless of how open the socket is.
    pub const SAME_USER_ONLY_METHODS: &'static [&'static str] = &[
        "browser.repl.eval",
        "browser.repl.reset",
        "browser.repl.list",
    ];

    /// Whether a peer may use `cmuxOnly` operations.
    ///
    /// **Fails closed on an unknown PID.** A caller that cannot be tied to a concrete process is
    /// refused, and `peer.has_same_user` is deliberately ignored here — that is what makes
    /// `cmuxOnly` a different tier from [`AccessMode::Automation`] on macOS.
    pub fn is_cmux_only_client_allowed(
        &self,
        peer: &Peer,
        is_descendant: impl Fn(u32) -> bool,
    ) -> bool {
        match peer.process_id {
            Some(pid) => is_descendant(pid),
            None => false,
        }
    }

    /// The command carried by an authorized request, or `None` if the peer is refused.
    ///
    /// Two independent paths, matching the Swift:
    /// 1. A descendant is admitted and its envelope, if any, is unwrapped without verification.
    /// 2. Otherwise the peer must be same-user **and** present a capability the authority verifies.
    pub fn authorized_command(
        &self,
        command: &str,
        mode: AccessMode,
        peer: &Peer,
        verifies_capability: impl Fn(&str) -> bool,
        is_descendant: impl Fn(u32) -> bool,
    ) -> Option<String> {
        match mode {
            AccessMode::Off => None,
            AccessMode::CmuxOnly => {
                self.cmux_only_command(command, peer, verifies_capability, is_descendant)
            }
            AccessMode::Automation | AccessMode::Password => {
                // Same-user is sufficient here, which is exactly the distinction `cmuxOnly` exists
                // to draw.
                if peer.has_same_user == Some(false) {
                    return None;
                }
                Some(Self::unwrapped(command))
            }
            AccessMode::AllowAll => Some(Self::unwrapped(command)),
        }
    }

    fn cmux_only_command(
        &self,
        command: &str,
        peer: &Peer,
        verifies_capability: impl Fn(&str) -> bool,
        is_descendant: impl Fn(u32) -> bool,
    ) -> Option<String> {
        if let Some(pid) = peer.process_id
            && is_descendant(pid)
        {
            return Some(Self::unwrapped(command));
        }
        // Not a descendant: the capability is the only remaining route, and it requires same-user.
        if peer.has_same_user != Some(true) {
            return None;
        }
        let envelope = CapabilityCommand::parse(command)?;
        if !verifies_capability(&envelope.capability) {
            return None;
        }
        Some(envelope.command)
    }

    /// Whether a peer the access mode admitted may call `method`.
    ///
    /// The access mode decides *who may connect*; it does not widen *what a caller reaches*.
    ///
    /// Note the `!= Some(false)` shape: an in-process caller with no socket peer
    /// (`has_same_user == None`) is admitted, a peer known to be another user is not.
    pub fn admits_method(&self, method: &str, peer_has_same_user: Option<bool>) -> bool {
        peer_has_same_user != Some(false)
            || !Self::SAME_USER_ONLY_METHODS.contains(&method)
    }

    /// Strip a capability envelope if present, else return the line unchanged.
    fn unwrapped(command: &str) -> String {
        CapabilityCommand::parse(command).map_or_else(|| command.to_owned(), |e| e.command)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const AUTH: Authorizer = Authorizer;
    const NEVER_DESCENDANT: fn(u32) -> bool = |_| false;
    const ALWAYS_DESCENDANT: fn(u32) -> bool = |_| true;
    const NO_CAPABILITY: fn(&str) -> bool = |_| false;
    const ANY_CAPABILITY: fn(&str) -> bool = |_| true;

    fn descendant() -> Peer {
        Peer {
            process_id: Some(4242),
            has_same_user: Some(true),
        }
    }

    fn stranger() -> Peer {
        Peer {
            process_id: Some(99),
            has_same_user: Some(true),
        }
    }

    #[test]
    fn cmux_only_is_the_default_mode() {
        assert_eq!(AccessMode::default(), AccessMode::CmuxOnly);
    }

    #[test]
    fn cmux_only_fails_closed_when_the_pid_is_unknown() {
        // The load-bearing one. A caller that cannot be tied to a concrete process is refused, even
        // though it is the same user — which on macOS would satisfy `automation` mode.
        let unknown = Peer {
            process_id: None,
            has_same_user: Some(true),
        };
        assert!(!AUTH.is_cmux_only_client_allowed(&unknown, ALWAYS_DESCENDANT));
        assert_eq!(
            AUTH.authorized_command("ping", AccessMode::CmuxOnly, &unknown, NO_CAPABILITY, ALWAYS_DESCENDANT),
            None
        );
    }

    #[test]
    fn cmux_only_ignores_same_user_for_the_ancestry_check() {
        // `peerHasSameUID` is spelled `_` in the Swift. Honouring it here would silently collapse
        // cmuxOnly into automation mode — the exact regression ADR 0005 was written to avoid.
        let same_user_stranger = Peer {
            process_id: Some(7),
            has_same_user: Some(true),
        };
        assert!(!AUTH.is_cmux_only_client_allowed(&same_user_stranger, NEVER_DESCENDANT));
    }

    #[test]
    fn a_descendant_is_admitted_in_cmux_only_mode() {
        assert!(AUTH.is_cmux_only_client_allowed(&descendant(), ALWAYS_DESCENDANT));
        assert_eq!(
            AUTH.authorized_command(
                "list_panes",
                AccessMode::CmuxOnly,
                &descendant(),
                NO_CAPABILITY,
                ALWAYS_DESCENDANT
            )
            .as_deref(),
            Some("list_panes")
        );
    }

    #[test]
    fn a_descendants_envelope_is_unwrapped_without_verification() {
        // Path 1 does not consult the authority at all: descent already settled it.
        let wrapped = CapabilityCommand::wrap("tok", "list_panes").unwrap();
        assert_eq!(
            AUTH.authorized_command(
                &wrapped,
                AccessMode::CmuxOnly,
                &descendant(),
                NO_CAPABILITY,
                ALWAYS_DESCENDANT
            )
            .as_deref(),
            Some("list_panes")
        );
    }

    #[test]
    fn a_non_descendant_needs_a_verified_capability() {
        let wrapped = CapabilityCommand::wrap("tok", "list_panes").unwrap();
        // Right token, wrong authority verdict.
        assert_eq!(
            AUTH.authorized_command(
                &wrapped,
                AccessMode::CmuxOnly,
                &stranger(),
                NO_CAPABILITY,
                NEVER_DESCENDANT
            ),
            None
        );
        // Verified.
        assert_eq!(
            AUTH.authorized_command(
                &wrapped,
                AccessMode::CmuxOnly,
                &stranger(),
                ANY_CAPABILITY,
                NEVER_DESCENDANT
            )
            .as_deref(),
            Some("list_panes")
        );
        // No envelope at all: refused, not passed through.
        assert_eq!(
            AUTH.authorized_command(
                "list_panes",
                AccessMode::CmuxOnly,
                &stranger(),
                ANY_CAPABILITY,
                NEVER_DESCENDANT
            ),
            None
        );
    }

    #[test]
    fn the_capability_path_also_requires_same_user() {
        // A verified token from another user is still refused: the token proves lineage, not identity.
        let other_user = Peer {
            process_id: Some(99),
            has_same_user: Some(false),
        };
        let wrapped = CapabilityCommand::wrap("tok", "ping").unwrap();
        assert_eq!(
            AUTH.authorized_command(
                &wrapped,
                AccessMode::CmuxOnly,
                &other_user,
                ANY_CAPABILITY,
                NEVER_DESCENDANT
            ),
            None
        );
    }

    #[test]
    fn off_refuses_everyone_including_descendants() {
        assert_eq!(
            AUTH.authorized_command(
                "ping",
                AccessMode::Off,
                &descendant(),
                ANY_CAPABILITY,
                ALWAYS_DESCENDANT
            ),
            None
        );
    }

    #[test]
    fn automation_accepts_any_same_user_caller() {
        // This is the tier cmuxOnly must stay above.
        assert_eq!(
            AUTH.authorized_command(
                "ping",
                AccessMode::Automation,
                &stranger(),
                NO_CAPABILITY,
                NEVER_DESCENDANT
            )
            .as_deref(),
            Some("ping")
        );
        let other_user = Peer {
            process_id: Some(99),
            has_same_user: Some(false),
        };
        assert_eq!(
            AUTH.authorized_command(
                "ping",
                AccessMode::Automation,
                &other_user,
                NO_CAPABILITY,
                NEVER_DESCENDANT
            ),
            None
        );
    }

    #[test]
    fn allow_all_accepts_other_users_too() {
        let other_user = Peer {
            process_id: Some(99),
            has_same_user: Some(false),
        };
        assert_eq!(
            AUTH.authorized_command(
                "ping",
                AccessMode::AllowAll,
                &other_user,
                NO_CAPABILITY,
                NEVER_DESCENDANT
            )
            .as_deref(),
            Some("ping")
        );
    }

    #[test]
    fn the_browser_repl_is_same_user_only_in_every_mode() {
        // Including AllowAll — these methods drive the user's own browser profile and files.
        for method in Authorizer::SAME_USER_ONLY_METHODS {
            assert!(!AUTH.admits_method(method, Some(false)), "{method}");
            assert!(AUTH.admits_method(method, Some(true)), "{method}");
            // An in-process caller has no socket peer, which is not "another user".
            assert!(AUTH.admits_method(method, None), "{method}");
        }
        assert!(AUTH.admits_method("system.ping", Some(false)));
    }

    #[test]
    fn an_envelope_round_trips() {
        let wrapped = CapabilityCommand::wrap("abc123", "send_key Enter").unwrap();
        assert_eq!(wrapped, "_cmux_capability_v1 abc123 send_key Enter");
        let parsed = CapabilityCommand::parse(&wrapped).unwrap();
        assert_eq!(parsed.capability, "abc123");
        // The command keeps its own spaces: only the first two tokens are the envelope.
        assert_eq!(parsed.command, "send_key Enter");
    }

    #[test]
    fn a_capability_containing_whitespace_is_refused_at_wrap_time() {
        // The wire format is space-delimited. Wrapping "a b" would produce a line that parses back
        // as capability "a" and command "b <command>" — a silent corruption.
        assert_eq!(CapabilityCommand::wrap("a b", "ping"), None);
        assert_eq!(CapabilityCommand::wrap("a\tb", "ping"), None);
        assert_eq!(CapabilityCommand::wrap("", "ping"), None);
    }

    #[test]
    fn non_envelope_lines_parse_as_none() {
        for line in [
            "ping",
            "_cmux_capability_v1",
            "_cmux_capability_v1 ",
            "_cmux_capability_v1 tok",     // no command
            "_cmux_capability_v1  ping",   // empty capability
            "_cmux_capability_v2 tok ping", // wrong version
            "x_cmux_capability_v1 tok ping",
        ] {
            assert_eq!(CapabilityCommand::parse(line), None, "{line:?}");
        }
    }

    #[test]
    fn an_envelope_with_an_empty_trailing_command_is_refused() {
        assert_eq!(CapabilityCommand::parse("_cmux_capability_v1 tok "), None);
    }
}
