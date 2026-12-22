//! The Feed's entry model — a port of `CMUXAgentLaunch/Workstream/WorkstreamItem.swift`.
//!
//! Two invariants are enforced in the constructor rather than left to callers, exactly as the Swift
//! initializer does. Both matter, and both are tested:
//!
//! 1. **A non-actionable kind is always `Telemetry`**, whatever status was requested. Otherwise a
//!    `sessionStart` could arrive marked `pending` and sit in the Feed forever as a card nobody can
//!    answer.
//! 2. **An all-whitespace `source_id` becomes `None`.** It is the fallback identity for agents not in
//!    [`Source`], so an empty string would read as "a custom agent with no name" rather than "no
//!    custom agent".

use uuid::Uuid;

/// The agent that produced an item.
///
/// Raw values match the `_source` field on the wire frame that cmux hooks and the OpenCode plugin
/// emit. An unrecognised value is **not** an error: it is retained verbatim in [`Item::source_id`] so
/// a newly registered agent round-trips losslessly instead of being dropped.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Source {
    Claude,
    Codex,
    Pi,
    Amp,
    Cursor,
    Opencode,
    Gemini,
    Grok,
    HermesAgent,
    Copilot,
    Codebuddy,
    Factory,
    Qoder,
}

impl Source {
    /// Every source, in the order the Swift `CaseIterable` conformance yields them.
    pub const ALL: [Source; 13] = [
        Source::Claude,
        Source::Codex,
        Source::Pi,
        Source::Amp,
        Source::Cursor,
        Source::Opencode,
        Source::Gemini,
        Source::Grok,
        Source::HermesAgent,
        Source::Copilot,
        Source::Codebuddy,
        Source::Factory,
        Source::Qoder,
    ];

    /// The wire value. Note `hermes-agent` is hyphenated where the others are bare.
    pub fn as_str(self) -> &'static str {
        match self {
            Source::Claude => "claude",
            Source::Codex => "codex",
            Source::Pi => "pi",
            Source::Amp => "amp",
            Source::Cursor => "cursor",
            Source::Opencode => "opencode",
            Source::Gemini => "gemini",
            Source::Grok => "grok",
            Source::HermesAgent => "hermes-agent",
            Source::Copilot => "copilot",
            Source::Codebuddy => "codebuddy",
            Source::Factory => "factory",
            Source::Qoder => "qoder",
        }
    }

    /// Parse a wire `_source`. Unknown values yield `None` by design — see [`Source`].
    pub fn from_wire(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|s| s.as_str() == name)
    }

    /// The agent's name as the Activity panel shows it. Brand names, so never localized.
    pub fn display_name(self) -> &'static str {
        match self {
            Source::Claude => "Claude",
            Source::Codex => "Codex",
            Source::Pi => "Pi",
            Source::Amp => "Amp",
            Source::Cursor => "Cursor",
            Source::Opencode => "OpenCode",
            Source::Gemini => "Gemini",
            Source::Grok => "Grok",
            Source::HermesAgent => "Hermes Agent",
            Source::Copilot => "Copilot",
            Source::Codebuddy => "CodeBuddy",
            Source::Factory => "Factory",
            Source::Qoder => "Qoder",
        }
    }
}

/// What an item is. Actionable kinds show by default; telemetry is stored but hidden behind "All".
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Kind {
    // Actionable.
    PermissionRequest,
    ExitPlan,
    Question,
    // Telemetry.
    ToolUse,
    ToolResult,
    UserPrompt,
    AssistantMessage,
    SessionStart,
    SessionEnd,
    Stop,
    Todos,
}

impl Kind {
    pub const ALL: [Kind; 11] = [
        Kind::PermissionRequest,
        Kind::ExitPlan,
        Kind::Question,
        Kind::ToolUse,
        Kind::ToolResult,
        Kind::UserPrompt,
        Kind::AssistantMessage,
        Kind::SessionStart,
        Kind::SessionEnd,
        Kind::Stop,
        Kind::Todos,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Kind::PermissionRequest => "permissionRequest",
            Kind::ExitPlan => "exitPlan",
            Kind::Question => "question",
            Kind::ToolUse => "toolUse",
            Kind::ToolResult => "toolResult",
            Kind::UserPrompt => "userPrompt",
            Kind::AssistantMessage => "assistantMessage",
            Kind::SessionStart => "sessionStart",
            Kind::SessionEnd => "sessionEnd",
            Kind::Stop => "stop",
            Kind::Todos => "todos",
        }
    }

    pub fn from_wire(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|k| k.as_str() == name)
    }

    /// Exactly three kinds can be answered by a user.
    pub fn is_actionable(self) -> bool {
        matches!(self, Kind::PermissionRequest | Kind::ExitPlan | Kind::Question)
    }
}

/// How the user answered a permission request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PermissionMode {
    Once,
    Always,
    All,
    Bypass,
    Deny,
}

impl PermissionMode {
    pub fn as_str(self) -> &'static str {
        match self {
            PermissionMode::Once => "once",
            PermissionMode::Always => "always",
            PermissionMode::All => "all",
            PermissionMode::Bypass => "bypass",
            PermissionMode::Deny => "deny",
        }
    }

    pub fn from_wire(name: &str) -> Option<Self> {
        [
            PermissionMode::Once,
            PermissionMode::Always,
            PermissionMode::All,
            PermissionMode::Bypass,
            PermissionMode::Deny,
        ]
        .into_iter()
        .find(|m| m.as_str() == name)
    }

    /// Whether this mode lets the tool call proceed.
    ///
    /// `Deny` is the only refusal. Kept as a method rather than inlined at call sites so a future
    /// mode cannot be silently treated as an approval by an `!= Deny` test somewhere.
    pub fn approves(self) -> bool {
        !matches!(self, PermissionMode::Deny)
    }
}

/// How the user answered a plan-mode exit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExitPlanMode {
    Ultraplan,
    BypassPermissions,
    AutoAccept,
    Manual,
    Deny,
}

impl ExitPlanMode {
    pub fn as_str(self) -> &'static str {
        match self {
            ExitPlanMode::Ultraplan => "ultraplan",
            ExitPlanMode::BypassPermissions => "bypassPermissions",
            ExitPlanMode::AutoAccept => "autoAccept",
            ExitPlanMode::Manual => "manual",
            ExitPlanMode::Deny => "deny",
        }
    }

    pub fn from_wire(name: &str) -> Option<Self> {
        [
            ExitPlanMode::Ultraplan,
            ExitPlanMode::BypassPermissions,
            ExitPlanMode::AutoAccept,
            ExitPlanMode::Manual,
            ExitPlanMode::Deny,
        ]
        .into_iter()
        .find(|m| m.as_str() == name)
    }

    pub fn approves(self) -> bool {
        !matches!(self, ExitPlanMode::Deny)
    }
}

/// The user's decision on a resolved actionable item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Decision {
    Permission(PermissionMode),
    /// `feedback` carries the user's "Tell Claude what to change" text.
    ///
    /// When present the hook translates into `{decision: block, reason: feedback}` so Claude refines
    /// its plan rather than proceeding — so a non-empty feedback inverts the meaning of an otherwise
    /// approving mode. See [`Decision::approves`].
    ExitPlan {
        mode: ExitPlanMode,
        feedback: Option<String>,
    },
    Question {
        selections: Vec<String>,
    },
}

impl Decision {
    /// Whether the agent should proceed.
    ///
    /// ⚠️ An `ExitPlan` carrying feedback does **not** approve, even with an approving mode: the hook
    /// turns it into a `block` so the agent revises. Getting this backwards would let "tell Claude
    /// what to change" silently read as "go ahead".
    pub fn approves(&self) -> bool {
        match self {
            Decision::Permission(mode) => mode.approves(),
            Decision::ExitPlan { mode, feedback } => {
                mode.approves() && feedback.as_deref().is_none_or(str::is_empty)
            }
            // A question is informational: answering it is never a refusal.
            Decision::Question { .. } => true,
        }
    }
}

/// Lifecycle state of an [`Item`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Status {
    /// Actionable and awaiting the user. Only valid for the three actionable kinds.
    Pending,
    /// The user answered.
    Resolved { decision: Decision, at_ms: u64 },
    /// It timed out, or its agent process died, before the user acted.
    Expired { at_ms: u64 },
    /// Non-actionable. Always starts and stays here.
    Telemetry,
}

impl Status {
    pub fn is_pending(&self) -> bool {
        matches!(self, Status::Pending)
    }

    /// Whether no further transition is possible.
    pub fn is_terminal(&self) -> bool {
        matches!(self, Status::Resolved { .. } | Status::Expired { .. })
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Status::Pending => "pending",
            Status::Resolved { .. } => "resolved",
            Status::Expired { .. } => "expired",
            Status::Telemetry => "telemetry",
        }
    }
}

/// A free-text response sent to the terminal for a completed feed event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reply {
    pub text: String,
    pub created_at_ms: u64,
}

/// A single Feed entry.
///
/// `workstream_id` groups items belonging to one agent session (`claude-<sessionId>`,
/// `opencode-<sessionId>`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    pub id: Uuid,
    pub workstream_id: String,
    pub source: Option<Source>,
    /// The raw producer id when the wire source is not in [`Source`]. See that type.
    pub source_id: Option<String>,
    pub kind: Kind,
    pub created_at_ms: u64,
    pub updated_at_ms: u64,
    pub cwd: Option<String>,
    pub title: Option<String>,
    pub status: Status,
    /// The tool-input or message body, as the producer sent it.
    pub payload: String,
    /// The terminal response for this exact event, when one came from mobile or a remote surface.
    pub reply: Option<Reply>,
    /// PID of the **agent** process that emitted the event — the hook's parent, never the hook
    /// subprocess itself.
    ///
    /// When set, a pending item is expired as soon as that process is gone: a crashed `claude` would
    /// otherwise leave an actionable card waiting forever.
    ///
    /// 📈 **Windows is stronger than macOS here.** The Swift comment describes checking whether the
    /// PID is gone, which races against PID reuse. Sprint 3 established that holding the process
    /// `HANDLE` pins the kernel object so the id cannot be recycled while we hold it, so
    /// "is this agent gone?" has no false positives on Windows. See `cmux-agent`.
    pub agent_pid: Option<u32>,
}

impl Item {
    /// Build an item, applying the two constructor invariants described at the module level.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        workstream_id: impl Into<String>,
        source: Option<Source>,
        source_id: Option<String>,
        kind: Kind,
        created_at_ms: u64,
        payload: impl Into<String>,
    ) -> Self {
        let source_id = source_id
            .map(|raw| raw.trim().to_owned())
            .filter(|trimmed| !trimmed.is_empty());
        Self {
            id: Uuid::new_v4(),
            workstream_id: workstream_id.into(),
            source,
            source_id,
            kind,
            created_at_ms,
            updated_at_ms: created_at_ms,
            cwd: None,
            title: None,
            // Invariant 1: a telemetry kind can never be pending.
            status: if kind.is_actionable() {
                Status::Pending
            } else {
                Status::Telemetry
            },
            payload: payload.into(),
            reply: None,
            agent_pid: None,
        }
    }

    /// Whether this item is an unanswered card the user can act on.
    pub fn is_awaiting_user(&self) -> bool {
        self.kind.is_actionable() && self.status.is_pending()
    }

    /// Record the user's decision. Returns `false` if the item was already terminal.
    ///
    /// Refusing to overwrite a terminal status is the single most important rule in this file: a
    /// retried hook must never be able to re-grant a permission the user already answered, and an
    /// expiry must not be undone by a late reply.
    pub fn resolve(&mut self, decision: Decision, at_ms: u64) -> bool {
        if !self.kind.is_actionable() || self.status.is_terminal() {
            return false;
        }
        self.status = Status::Resolved { decision, at_ms };
        self.updated_at_ms = at_ms;
        true
    }

    /// Expire a pending item. Returns `false` if it was already terminal.
    pub fn expire(&mut self, at_ms: u64) -> bool {
        if !self.kind.is_actionable() || self.status.is_terminal() {
            return false;
        }
        self.status = Status::Expired { at_ms };
        self.updated_at_ms = at_ms;
        true
    }

    /// The identity to show for this item's producer.
    pub fn producer_name(&self) -> &str {
        match (&self.source, &self.source_id) {
            (Some(source), _) => source.display_name(),
            (None, Some(raw)) => raw,
            (None, None) => "Unknown",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(kind: Kind) -> Item {
        Item::new("claude-s1", Some(Source::Claude), None, kind, 1_000, "{}")
    }

    #[test]
    fn a_telemetry_kind_can_never_be_pending() {
        for kind in Kind::ALL.into_iter().filter(|k| !k.is_actionable()) {
            assert_eq!(item(kind).status, Status::Telemetry, "{}", kind.as_str());
        }
    }

    #[test]
    fn an_actionable_kind_starts_pending() {
        for kind in Kind::ALL.into_iter().filter(|k| k.is_actionable()) {
            assert!(item(kind).status.is_pending(), "{}", kind.as_str());
        }
    }

    #[test]
    fn exactly_three_kinds_are_actionable() {
        assert_eq!(Kind::ALL.iter().filter(|k| k.is_actionable()).count(), 3);
    }

    #[test]
    fn a_blank_source_id_becomes_none() {
        let built = Item::new(
            "x-1",
            None,
            Some("   ".to_owned()),
            Kind::ToolUse,
            0,
            "{}",
        );
        assert_eq!(built.source_id, None);
    }

    #[test]
    fn a_source_id_is_trimmed_but_kept() {
        let built = Item::new(
            "x-1",
            None,
            Some("  my-agent \n".to_owned()),
            Kind::ToolUse,
            0,
            "{}",
        );
        assert_eq!(built.source_id.as_deref(), Some("my-agent"));
    }

    #[test]
    fn every_wire_source_round_trips() {
        for source in Source::ALL {
            assert_eq!(Source::from_wire(source.as_str()), Some(source));
        }
        // The one hyphenated value, called out because it is the easy one to get wrong.
        assert_eq!(Source::from_wire("hermes-agent"), Some(Source::HermesAgent));
        assert_eq!(Source::from_wire("hermesAgent"), None);
    }

    #[test]
    fn every_wire_kind_round_trips() {
        for kind in Kind::ALL {
            assert_eq!(Kind::from_wire(kind.as_str()), Some(kind));
        }
    }

    #[test]
    fn an_unknown_source_is_not_an_error() {
        assert_eq!(Source::from_wire("some-new-agent"), None);
        let built = Item::new(
            "some-new-agent-1",
            None,
            Some("some-new-agent".to_owned()),
            Kind::ToolUse,
            0,
            "{}",
        );
        assert_eq!(built.producer_name(), "some-new-agent");
    }

    #[test]
    fn resolving_twice_is_refused() {
        let mut card = item(Kind::PermissionRequest);
        assert!(card.resolve(Decision::Permission(PermissionMode::Once), 2_000));
        // A retried hook must not be able to grant permission a second time.
        assert!(!card.resolve(Decision::Permission(PermissionMode::All), 3_000));
        assert_eq!(
            card.status,
            Status::Resolved {
                decision: Decision::Permission(PermissionMode::Once),
                at_ms: 2_000
            }
        );
    }

    #[test]
    fn an_expired_item_cannot_be_resolved_late() {
        let mut card = item(Kind::PermissionRequest);
        assert!(card.expire(2_000));
        assert!(!card.resolve(Decision::Permission(PermissionMode::All), 3_000));
    }

    #[test]
    fn a_resolved_item_cannot_be_expired() {
        let mut card = item(Kind::Question);
        assert!(card.resolve(Decision::Question { selections: vec!["a".into()] }, 2_000));
        assert!(!card.expire(3_000));
    }

    #[test]
    fn telemetry_cannot_be_resolved_at_all() {
        let mut row = item(Kind::ToolUse);
        assert!(!row.resolve(Decision::Permission(PermissionMode::Once), 2_000));
        assert!(!row.expire(2_000));
        assert_eq!(row.status, Status::Telemetry);
    }

    #[test]
    fn deny_is_the_only_refusing_permission_mode() {
        for mode in [
            PermissionMode::Once,
            PermissionMode::Always,
            PermissionMode::All,
            PermissionMode::Bypass,
        ] {
            assert!(Decision::Permission(mode).approves(), "{}", mode.as_str());
        }
        assert!(!Decision::Permission(PermissionMode::Deny).approves());
    }

    #[test]
    fn exit_plan_feedback_turns_an_approval_into_a_refusal() {
        // "Tell Claude what to change" becomes `{decision: block, reason: ...}` on the wire, so an
        // approving mode plus feedback must not read as "go ahead".
        let with_feedback = Decision::ExitPlan {
            mode: ExitPlanMode::AutoAccept,
            feedback: Some("use async".to_owned()),
        };
        assert!(!with_feedback.approves());

        let without = Decision::ExitPlan { mode: ExitPlanMode::AutoAccept, feedback: None };
        assert!(without.approves());

        // Empty feedback is not feedback.
        let empty = Decision::ExitPlan {
            mode: ExitPlanMode::AutoAccept,
            feedback: Some(String::new()),
        };
        assert!(empty.approves());
    }

    #[test]
    fn updated_at_starts_equal_to_created_at_and_moves_on_resolution() {
        let mut card = item(Kind::PermissionRequest);
        assert_eq!(card.updated_at_ms, card.created_at_ms);
        card.resolve(Decision::Permission(PermissionMode::Once), 5_000);
        assert_eq!(card.updated_at_ms, 5_000);
        assert_eq!(card.created_at_ms, 1_000, "created_at must not move");
    }

    #[test]
    fn a_known_source_wins_over_a_raw_source_id() {
        let built = Item::new(
            "claude-1",
            Some(Source::Claude),
            Some("claude".to_owned()),
            Kind::ToolUse,
            0,
            "{}",
        );
        assert_eq!(built.producer_name(), "Claude");
    }
}
