//! Answering connections the server cannot serve.
//!
//! Ports `ControlOverloadResponder.swift`.
//!
//! The behaviour here exists because of a specific bug. Closing a freshly accepted connection is
//! what every client experienced as `Failed to write to socket (Broken pipe, errno 32)` — upstream
//! issue #13369. A dropped connection is indistinguishable from a crashed server, so a client that
//! hit a busy moment reported cmux as broken.
//!
//! So instead of closing, the server **reads the client's first request line within a short bounded
//! window** — purely so the reply can echo the request's `id` — writes a structured `overloaded`
//! error carrying `retryable`, `retry_after_ms` and the reason, and only then shuts down. The
//! request is never authenticated and never executed; the line is parsed for its envelope `id`
//! alone.

use cmux_control_wire::{parse_lenient, ResponseEncoder};

/// Why the server could not admit an accepted connection.
///
/// These reach the client in `error.data.reason`, so the spellings are wire contract.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OverloadReason {
    /// The connection pool had no live slot and no pending slot left.
    PoolSaturated,
    /// The connection waited in the pending queue longer than a client waits for a reply, so running
    /// its command late would only produce stale side effects.
    PendingExpired,
    /// Too many unauthenticated peers were already being read.
    PreauthorizationSaturated,
    /// The pool is stopping — app termination or a listener restart.
    ServerStopping,
    /// The buffer between the listener and the pool was full because the consumer fell behind.
    AcceptBufferFull,
}

impl OverloadReason {
    /// The wire spelling.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::PoolSaturated => "pool_saturated",
            Self::PendingExpired => "pending_expired",
            Self::PreauthorizationSaturated => "preauthorization_saturated",
            Self::ServerStopping => "server_stopping",
            Self::AcceptBufferFull => "accept_buffer_full",
        }
    }

    /// Every reason, for exhaustiveness tests.
    pub const ALL: [OverloadReason; 5] = [
        Self::PoolSaturated,
        Self::PendingExpired,
        Self::PreauthorizationSaturated,
        Self::ServerStopping,
        Self::AcceptBufferFull,
    ];
}

/// Tunables for the reply path.
#[derive(Debug, Clone, Copy)]
pub struct OverloadConfig {
    /// Rejections answered concurrently before falling back to a bare close.
    ///
    /// Bounds what a rejection flood can hold. Size it **above** everything the pool can reject in
    /// one burst — its live plus pending capacity, plus the preauthorization claims — or a batch
    /// expiry pushes concurrent rejections back to the bare close this whole module exists to avoid.
    pub maximum_concurrent_replies: usize,
    /// How long to wait for the client's first line before closing.
    pub read_deadline_ms: u32,
    /// Bytes accepted from an unserved client while looking for its line.
    pub maximum_request_bytes: usize,
    /// The `retry_after_ms` hint written into the reply.
    pub retry_after_ms: u64,
}

impl Default for OverloadConfig {
    fn default() -> Self {
        Self {
            maximum_concurrent_replies: 256,
            read_deadline_ms: 2_000,
            maximum_request_bytes: 64 * 1024,
            retry_after_ms: 500,
        }
    }
}

/// The `overloaded` wire error code.
pub const OVERLOAD_ERROR_CODE: &str = "overloaded";

/// The `timeout` wire error code — a **different** family from `overloaded`.
///
/// `docs/cli-contract.md` §"Control-socket admission and deadlines" separates them, and the
/// distinction is what a client acts on:
///
/// - `overloaded` — the command **never ran**. The pool had no slot, or the request waited past the
///   15 s pending limit, or the app is stopping.
/// - `timeout` — the command's hop onto the main thread did not complete within
///   [`crate::MAIN_ACTOR_DEADLINE_MS`]. Carries `data.stage: "main_actor"`, `data.deadline_ms` and
///   `data.retryable`.
///
/// The `retryable` flag on a `timeout` is the load-bearing part: `true` means the hop was
/// **withdrawn before the command ran**, so retrying is safe. `false` means it had **started and its
/// result is unknown** — retrying could duplicate a mutation. A client that treats the two alike can
/// double-apply a split or a send.
pub const TIMEOUT_ERROR_CODE: &str = "timeout";

/// How long a request may wait for a pool slot before it is `pending_expired`.
///
/// Note this is **15 s**, not the 10 s main-actor deadline — they are different clocks measuring
/// different waits, and conflating them would report the wrong reason.
pub const PENDING_SLOT_LIMIT_MS: u64 = 15_000;

/// Build the `timeout` reply for a main-actor hop that missed its deadline.
///
/// `retryable` must be `true` only when the hop was withdrawn before the handler ran.
pub fn timeout_response(
    id: Option<&cmux_control_wire::Json>,
    retryable: bool,
    message: &str,
    deadline_ms: u64,
) -> String {
    let data = serde_json::json!({
        "stage": "main_actor",
        "deadline_ms": deadline_ms,
        "retryable": retryable,
    });
    ResponseEncoder.error(id, TIMEOUT_ERROR_CODE, message, Some(&data))
}

/// The v1 text form of a `timeout`.
pub fn timeout_response_v1(retryable: bool, message: &str) -> String {
    format!("ERROR: {TIMEOUT_ERROR_CODE} retryable={retryable} {message}")
}

/// Builds the reply for a rejected connection.
#[derive(Debug, Clone)]
pub struct OverloadResponder {
    config: OverloadConfig,
    /// The human-readable `overloaded` message. Host-localized on macOS.
    message: String,
}

impl OverloadResponder {
    /// Create a responder.
    pub fn new(config: OverloadConfig, message: impl Into<String>) -> Self {
        Self {
            config,
            message: message.into(),
        }
    }

    /// The configuration in force.
    pub fn config(&self) -> &OverloadConfig {
        &self.config
    }

    /// The reply for one request line.
    ///
    /// Dual-protocol, and the discriminator is simply whether the line starts with `{`: a v2 client
    /// gets a JSON error echoing its `id`, a v1 client gets the `ERROR:` text form. Sending JSON to
    /// a v1 client would be as unhelpful as the dropped connection.
    pub fn response_for_request_line(&self, line: &str, reason: OverloadReason) -> String {
        let trimmed = line.trim();
        if !trimmed.starts_with('{') {
            return format!(
                "ERROR: {OVERLOAD_ERROR_CODE} retry_after_ms={} reason={}",
                self.config.retry_after_ms,
                reason.as_str()
            );
        }
        // Lenient parsing: the line is read *only* for its id. A malformed request still gets a
        // useful reply, it just cannot be correlated.
        let id = parse_lenient(trimmed).and_then(|r| r.id);
        let data = serde_json::json!({
            "retryable": true,
            "retry_after_ms": self.config.retry_after_ms,
            "reason": reason.as_str(),
        });
        ResponseEncoder.error(
            id.as_ref(),
            OVERLOAD_ERROR_CODE,
            &self.message,
            Some(&data),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cmux_control_wire::Json;

    fn responder() -> OverloadResponder {
        OverloadResponder::new(OverloadConfig::default(), "cmux is busy")
    }

    #[test]
    fn the_reason_spellings_are_wire_contract() {
        assert_eq!(OverloadReason::PoolSaturated.as_str(), "pool_saturated");
        assert_eq!(OverloadReason::PendingExpired.as_str(), "pending_expired");
        assert_eq!(
            OverloadReason::PreauthorizationSaturated.as_str(),
            "preauthorization_saturated"
        );
        assert_eq!(OverloadReason::ServerStopping.as_str(), "server_stopping");
        assert_eq!(OverloadReason::AcceptBufferFull.as_str(), "accept_buffer_full");
    }

    #[test]
    fn a_v2_client_gets_json_echoing_its_id() {
        let reply = responder().response_for_request_line(
            r#"{"id":"abc","method":"system.ping"}"#,
            OverloadReason::PoolSaturated,
        );
        let parsed: Json = serde_json::from_str(&reply).unwrap();
        assert_eq!(parsed["id"], serde_json::json!("abc"));
        assert_eq!(parsed["ok"], serde_json::json!(false));
        assert_eq!(parsed["error"]["code"], serde_json::json!("overloaded"));
        assert_eq!(parsed["error"]["data"]["retryable"], serde_json::json!(true));
        assert_eq!(parsed["error"]["data"]["retry_after_ms"], serde_json::json!(500));
        assert_eq!(
            parsed["error"]["data"]["reason"],
            serde_json::json!("pool_saturated")
        );
    }

    #[test]
    fn the_reply_tells_the_client_it_is_worth_retrying() {
        // The whole point of #13369: a dropped connection is indistinguishable from a crashed
        // server. `retryable` plus a delay is what lets a client back off instead of giving up.
        for reason in OverloadReason::ALL {
            let reply =
                responder().response_for_request_line(r#"{"id":1,"method":"x"}"#, reason);
            let parsed: Json = serde_json::from_str(&reply).unwrap();
            assert_eq!(parsed["error"]["data"]["retryable"], serde_json::json!(true));
            assert!(
                parsed["error"]["data"]["retry_after_ms"].as_u64().unwrap() > 0,
                "{reason:?} must carry a positive delay"
            );
        }
    }

    #[test]
    fn a_v1_client_gets_the_text_form() {
        // A v1 client parses `ERROR: …`; handing it JSON would be as unhelpful as a dropped socket.
        let reply = responder()
            .response_for_request_line("list_windows", OverloadReason::ServerStopping);
        assert_eq!(
            reply,
            "ERROR: overloaded retry_after_ms=500 reason=server_stopping"
        );
    }

    #[test]
    fn the_protocol_is_chosen_by_the_brace_alone() {
        // Matching the Swift exactly: `trimmed.hasPrefix("{")`. Leading whitespace is trimmed first,
        // so a padded JSON line still gets the v2 reply.
        let r = responder();
        assert!(r
            .response_for_request_line("   {\"id\":1}  ", OverloadReason::PoolSaturated)
            .starts_with('{'));
        assert!(r
            .response_for_request_line("ping", OverloadReason::PoolSaturated)
            .starts_with("ERROR:"));
    }

    #[test]
    fn a_v2_line_with_no_id_still_gets_a_reply() {
        // It just cannot be correlated. Refusing to answer would reintroduce the dropped-connection
        // symptom for exactly the clients that are hardest to debug.
        let reply = responder()
            .response_for_request_line(r#"{"method":"system.ping"}"#, OverloadReason::AcceptBufferFull);
        let parsed: Json = serde_json::from_str(&reply).unwrap();
        assert_eq!(parsed["id"], Json::Null);
        assert_eq!(parsed["error"]["code"], serde_json::json!("overloaded"));
    }

    #[test]
    fn a_malformed_v2_line_still_gets_a_reply() {
        let reply = responder()
            .response_for_request_line("{not valid json", OverloadReason::PoolSaturated);
        let parsed: Json = serde_json::from_str(&reply).unwrap();
        assert_eq!(parsed["id"], Json::Null);
        assert_eq!(parsed["error"]["code"], serde_json::json!("overloaded"));
    }

    #[test]
    fn timeout_is_a_different_family_from_overloaded() {
        // `overloaded` = never ran. `timeout` = the main-actor hop missed its deadline. A client
        // that conflates them cannot tell "safe to retry" from "may have already applied".
        assert_ne!(TIMEOUT_ERROR_CODE, OVERLOAD_ERROR_CODE);
        let reply = timeout_response(Some(&serde_json::json!("a")), true, "main thread stalled", 10_000);
        let parsed: Json = serde_json::from_str(&reply).unwrap();
        assert_eq!(parsed["error"]["code"], serde_json::json!("timeout"));
        assert_eq!(parsed["error"]["data"]["stage"], serde_json::json!("main_actor"));
        assert_eq!(parsed["error"]["data"]["deadline_ms"], serde_json::json!(10_000));
        assert_eq!(parsed["error"]["data"]["retryable"], serde_json::json!(true));
        assert_eq!(parsed["id"], serde_json::json!("a"));
    }

    #[test]
    fn a_started_command_reports_not_retryable() {
        // The dangerous case: the handler began and its result is unknown, so retrying could apply a
        // mutation twice.
        let reply = timeout_response(None, false, "result unknown", 10_000);
        let parsed: Json = serde_json::from_str(&reply).unwrap();
        assert_eq!(parsed["error"]["data"]["retryable"], serde_json::json!(false));
    }

    #[test]
    fn the_v1_timeout_form_carries_the_retryable_flag() {
        assert_eq!(
            timeout_response_v1(true, "main thread stalled"),
            "ERROR: timeout retryable=true main thread stalled"
        );
        assert_eq!(
            timeout_response_v1(false, "result unknown"),
            "ERROR: timeout retryable=false result unknown"
        );
    }

    #[test]
    fn the_pending_slot_limit_is_fifteen_seconds_not_ten() {
        // A different clock from the main-actor deadline. Using one for the other would report
        // `pending_expired` for a stalled main thread, or `timeout` for a saturated pool.
        assert_eq!(PENDING_SLOT_LIMIT_MS, 15_000);
        assert_ne!(PENDING_SLOT_LIMIT_MS, crate::MAIN_ACTOR_DEADLINE_MS);
    }

    #[test]
    fn the_defaults_match_the_macos_responder() {
        let c = OverloadConfig::default();
        assert_eq!(c.maximum_concurrent_replies, 256);
        assert_eq!(c.read_deadline_ms, 2_000);
        assert_eq!(c.maximum_request_bytes, 64 * 1024);
        assert_eq!(c.retry_after_ms, 500);
    }

    #[test]
    fn every_reply_is_a_single_line() {
        // The connection is about to close; a reply split across two lines would be read as a
        // truncated frame plus garbage.
        for reason in OverloadReason::ALL {
            for line in [r#"{"id":"a","method":"x"}"#, "list_windows"] {
                let reply = responder().response_for_request_line(line, reason);
                assert!(!reply.contains('\n'), "{reply}");
            }
        }
    }
}
