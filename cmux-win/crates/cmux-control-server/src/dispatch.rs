//! Routing a request to a handler, with the lane, deadline and admission rules applied.
//!
//! The ordering of the checks below is the contract. Each step can only *refuse*, so a request that
//! reaches the handler has already been proven admissible, parsed, authorized and rate-limited —
//! and a refusal always carries the code that names which step refused it.

use crate::overload::{OverloadReason, OverloadResponder};
use crate::ratelimit::{Decision, RateLimiter};
use cmux_control_auth::{AccessMode, Authorizer, Peer};
use cmux_control_wire::{
    parse_strict, CallResult, ControlRequest, ExecutionPolicy, Json, ParseError, ResponseEncoder,
};
use std::collections::HashMap;

/// The deadline a main-actor command must meet before the server gives up on it.
///
/// Past this the server replies `overloaded` rather than letting the caller block indefinitely. Ten
/// seconds is long for a UI operation; it is sized for the worst legitimate case (a window
/// animation, a workspace restore), not the typical one.
pub const MAIN_ACTOR_DEADLINE_MS: u64 = 10_000;

/// Resource limits applied while a client is **not yet authorized**.
///
/// Ports `ControlClientLineReadLimits.swift`. Both bounds are measured from reader creation, so an
/// unauthenticated peer cannot hold a slot by trickling bytes.
#[derive(Debug, Clone, Copy)]
pub struct PreauthLimits {
    /// Maximum raw bytes read during the limited phase, including invalid UTF-8 and delimiters.
    pub maximum_bytes: usize,
    /// Absolute read budget from reader creation.
    pub timeout_ms: u64,
}

impl Default for PreauthLimits {
    fn default() -> Self {
        Self {
            maximum_bytes: 64 * 1024,
            timeout_ms: 2_000,
        }
    }
}

/// How far into the line the router looks for the top-level `method`.
///
/// A CodeRouter handoff frame must stay capped before any JSON decoding, so routing reads only this
/// prefix. A longer line whose `method` key falls outside it is closed **without a reply, by
/// design** — which is why [`cmux_control_wire::encode_request_line`] writes `method` first.
pub const ROUTING_PREFIX_BYTES: usize = 4 * 1024;

/// What a handler is given and what it must return.
pub type Handler = Box<dyn Fn(&ControlRequest) -> CallResult + Send + Sync>;

/// A v1 text-protocol handler: one line in, one reply line out.
///
/// `None` means "not a command I own", which the dispatcher turns into the v1 unknown-command error
/// rather than a silent success.
pub type V1Handler = Box<dyn Fn(&str) -> Option<String> + Send + Sync>;

/// Routes requests to handlers.
pub struct Dispatcher {
    handlers: HashMap<String, Handler>,
    v1: Option<V1Handler>,
    access_mode: AccessMode,
    authorizer: Authorizer,
    encoder: ResponseEncoder,
}

impl std::fmt::Debug for Dispatcher {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Dispatcher")
            .field("handlers", &self.handlers.len())
            .field("v1", &self.v1.is_some())
            .field("access_mode", &self.access_mode)
            .finish()
    }
}

/// Why a request did not reach a handler.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    /// The line could not be parsed or validated.
    Parse(ParseError),
    /// The access mode or peer identity refused the caller.
    Unauthorized,
    /// The polling bucket is empty.
    RateLimited {
        /// Milliseconds to wait.
        retry_after_ms: u64,
    },
    /// The server could not admit the connection at all.
    Overloaded(OverloadReason),
    /// No handler is registered for the method.
    NotImplemented,
    /// `method` was not within the routing prefix, so the line is dropped without a reply.
    Unroutable,
}

impl Dispatcher {
    /// A dispatcher with no handlers, in the default `cmuxOnly` mode.
    pub fn new() -> Self {
        Self {
            handlers: HashMap::new(),
            v1: None,
            access_mode: AccessMode::default(),
            authorizer: Authorizer,
            encoder: ResponseEncoder,
        }
    }

    /// Set the access mode.
    pub fn with_access_mode(mut self, mode: AccessMode) -> Self {
        self.access_mode = mode;
        self
    }

    /// Register a handler.
    pub fn register(
        &mut self,
        method: impl Into<String>,
        handler: impl Fn(&ControlRequest) -> CallResult + Send + Sync + 'static,
    ) {
        self.handlers.insert(method.into(), Box::new(handler));
    }

    /// Install the v1 text-protocol handler.
    ///
    /// v1 and v2 share one connection and one authorization path — the shell integration may send
    /// either — so the discriminator is simply whether the line starts with `{`, exactly as
    /// `ControlOverloadResponder` discriminates when replying to an unserved client.
    pub fn register_v1(
        &mut self,
        handler: impl Fn(&str) -> Option<String> + Send + Sync + 'static,
    ) {
        self.v1 = Some(Box::new(handler));
    }

    /// Whether a v1 handler is installed.
    pub fn handles_v1(&self) -> bool {
        self.v1.is_some()
    }

    /// Whether a method has a handler.
    pub fn handles(&self, method: &str) -> bool {
        self.handlers.contains_key(method)
    }

    /// How many handlers are registered.
    pub fn handler_count(&self) -> usize {
        self.handlers.len()
    }

    /// Whether `method` is findable within the routing prefix of `line`.
    ///
    /// This is the pre-JSON gate, and it applies **only to lines longer than the prefix**. A short
    /// line is always handed to the parser, even a malformed one, so it gets a classified error.
    ///
    /// Gating on "does `\"method\"` appear" alone was wrong and actively harmful: it made every
    /// short malformed request — `{not json`, `[1,2]`, `{}` — *close the connection without a
    /// reply*, which is precisely the `Broken pipe` symptom of upstream #13369 that the
    /// "a refusal is a reply" rule exists to prevent. The cap is about refusing to decode an
    /// **unbounded** frame, not about pre-validating small ones.
    pub fn is_routable(line: &str) -> bool {
        if line.len() <= ROUTING_PREFIX_BYTES {
            return true;
        }
        let prefix_end = line
            .char_indices()
            .take_while(|(i, _)| *i < ROUTING_PREFIX_BYTES)
            .last()
            .map_or(0, |(i, c)| i + c.len_utf8());
        line[..prefix_end].contains("\"method\"")
    }

    /// Run one request line end to end, returning the response to write.
    ///
    /// `None` means **close without replying** — reserved for an unroutable line, matching the
    /// macOS reader. Every other refusal gets a structured reply, because a silent close is
    /// indistinguishable from a crash (upstream #13369).
    pub fn handle_line(
        &self,
        line: &str,
        peer: &Peer,
        limiter: &mut RateLimiter,
        now_ns: u64,
        verifies_capability: impl Fn(&str) -> bool,
        is_descendant: impl Fn(u32) -> bool,
    ) -> Option<String> {
        // v1 is dispatched before `evaluate`, because `evaluate` is a JSON pipeline: it would report
        // `parse_error` for a perfectly valid `report_pwd` line. Authorization still runs first —
        // a v1 caller is no more trusted than a v2 one.
        if let Some(v1) = self.v1.as_ref()
            && !line.trim_start().starts_with('{')
        {
            let Some(command) = self.authorizer.authorized_command(
                line,
                self.access_mode,
                peer,
                verifies_capability,
                is_descendant,
            ) else {
                // The v1 text form of a refusal. A JSON body would be unparseable to a v1 client.
                return Some("ERROR: unauthorized".to_owned());
            };
            let token = command.split_whitespace().next().unwrap_or_default().to_lowercase();
            if let Decision::Limited { retry_after_ms } = limiter.admit(&token, now_ns) {
                return Some(format!(
                    "ERROR: {} retry_after_ms={retry_after_ms} reason=rate_limited",
                    crate::overload::OVERLOAD_ERROR_CODE
                ));
            }
            return Some(
                v1(&command)
                    .unwrap_or_else(|| format!("ERROR: Unknown command '{token}'")),
            );
        }

        match self.evaluate(line, peer, limiter, now_ns, verifies_capability, is_descendant) {
            Ok((request, result)) => Some(self.encoder.response(request.id.as_ref(), &result)),
            Err(Refusal::Unroutable) => None,
            Err(refusal) => Some(self.refusal_response(line, &refusal)),
        }
    }

    /// The checks, in order. Separated from [`Self::handle_line`] so a test can assert *which* step
    /// refused rather than only what the client saw.
    pub fn evaluate(
        &self,
        line: &str,
        peer: &Peer,
        limiter: &mut RateLimiter,
        now_ns: u64,
        verifies_capability: impl Fn(&str) -> bool,
        is_descendant: impl Fn(u32) -> bool,
    ) -> Result<(ControlRequest, CallResult), Refusal> {
        // 1. Routable at all? Cheapest check, and it runs before any JSON decoding.
        if !Self::is_routable(line) {
            return Err(Refusal::Unroutable);
        }

        // 2. Authorization, BEFORE parsing the full envelope. An unauthorized peer must not be able
        //    to make the server do work, and the capability envelope wraps the whole line.
        let Some(command) = self.authorizer.authorized_command(
            line,
            self.access_mode,
            peer,
            verifies_capability,
            is_descendant,
        ) else {
            return Err(Refusal::Unauthorized);
        };

        // 3. Parse.
        let request = parse_strict(&command).map_err(Refusal::Parse)?;

        // 4. Method-level admission: the access mode decided *who may connect*, not *what they
        //    reach*. `browser.repl.*` is same-user-only in every mode, including `allowAll`.
        if !self
            .authorizer
            .admits_method(&request.method, peer.has_same_user)
        {
            return Err(Refusal::Unauthorized);
        }

        // 5. Backpressure, last among the refusals: a request that would have been rejected anyway
        //    must not consume a token.
        if let Decision::Limited { retry_after_ms } = limiter.admit(&request.method, now_ns) {
            return Err(Refusal::RateLimited { retry_after_ms });
        }

        let Some(handler) = self.handlers.get(&request.method) else {
            return Err(Refusal::NotImplemented);
        };
        let result = handler(&request);
        Ok((request, result))
    }

    /// The lane a method runs on.
    pub fn policy_for(method: &str) -> ExecutionPolicy {
        ExecutionPolicy::for_method(method)
    }

    fn refusal_response(&self, line: &str, refusal: &Refusal) -> String {
        let id = parse_strict(line).ok().and_then(|r| r.id);
        match refusal {
            Refusal::Parse(error) => self.encoder.response_for_parse_error(error),
            Refusal::Unauthorized => self.encoder.error(
                id.as_ref(),
                "unauthorized",
                "Not authorized for this socket's access mode",
                None,
            ),
            Refusal::RateLimited { retry_after_ms } => {
                let data = serde_json::json!({
                    "retryable": true,
                    "retry_after_ms": retry_after_ms,
                });
                self.encoder.error(
                    id.as_ref(),
                    "overloaded",
                    "Too many polling requests",
                    Some(&data),
                )
            }
            Refusal::Overloaded(reason) => {
                OverloadResponder::new(Default::default(), "cmux is busy")
                    .response_for_request_line(line, *reason)
            }
            Refusal::NotImplemented => self.encoder.error(
                id.as_ref(),
                "unsupported",
                "Method is not implemented on this platform",
                None,
            ),
            // Handled by the caller; never reached.
            Refusal::Unroutable => String::new(),
        }
    }
}

impl Default for Dispatcher {
    fn default() -> Self {
        Self::new()
    }
}

/// A `Json` result payload, for brevity in handlers.
pub fn ok(value: Json) -> CallResult {
    CallResult::Ok(value)
}

#[cfg(test)]
mod tests {
    use super::*;
    use cmux_control_wire::ExecutionPolicy;
    use serde_json::json;

    fn descendant() -> Peer {
        Peer {
            process_id: Some(1),
            has_same_user: Some(true),
        }
    }

    fn stranger() -> Peer {
        Peer {
            process_id: Some(9),
            has_same_user: Some(true),
        }
    }

    fn pinger() -> Dispatcher {
        let mut d = Dispatcher::new();
        d.register("system.ping", |_| ok(json!({"pong": true})));
        d.register("window.list", |_| ok(json!([])));
        d
    }

    fn limiter() -> RateLimiter {
        RateLimiter::new(Default::default(), 0)
    }

    #[test]
    fn a_registered_method_reaches_its_handler() {
        let response = pinger()
            .handle_line(
                r#"{"id":"a","method":"system.ping"}"#,
                &descendant(),
                &mut limiter(),
                0,
                |_| false,
                |_| true,
            )
            .unwrap();
        let parsed: Json = serde_json::from_str(&response).unwrap();
        assert_eq!(parsed["ok"], json!(true));
        assert_eq!(parsed["result"]["pong"], json!(true));
        assert_eq!(parsed["id"], json!("a"));
    }

    #[test]
    fn an_unroutable_line_is_dropped_without_a_reply() {
        // The one case that gets no reply, by design: finding out what it is would mean decoding an
        // unbounded frame. This is why requests are encoded with `method` first.
        let padding = "x".repeat(ROUTING_PREFIX_BYTES);
        let line = format!(r#"{{"params":{{"blob":"{padding}"}},"method":"system.ping"}}"#);
        assert!(!Dispatcher::is_routable(&line));
        assert_eq!(
            pinger().handle_line(&line, &descendant(), &mut limiter(), 0, |_| false, |_| true),
            None
        );
    }

    #[test]
    fn a_short_malformed_line_gets_a_classified_error_not_a_dropped_connection() {
        // The regression that mattered: gating routability on "does `\"method\"` appear" made every
        // short malformed request close the connection silently — the exact `Broken pipe` symptom of
        // upstream #13369. A caller typing `{not json` must learn it sent bad JSON.
        let d = pinger();
        for line in ["{not json", "[1,2]", "{}", r#"{"id":1}"#, "\"a string\""] {
            assert!(Dispatcher::is_routable(line), "{line} must reach the parser");
            let response = d
                .handle_line(line, &descendant(), &mut limiter(), 0, |_| false, |_| true)
                .unwrap_or_else(|| panic!("{line} was dropped without a reply"));
            let parsed: Json = serde_json::from_str(&response).unwrap();
            assert_eq!(parsed["ok"], json!(false), "{line}");
            assert!(
                parsed["error"]["code"].is_string(),
                "{line} must carry an error code"
            );
        }
    }

    #[test]
    fn a_method_first_line_of_any_size_stays_routable() {
        let padding = "x".repeat(ROUTING_PREFIX_BYTES * 4);
        let line = format!(r#"{{"method":"system.ping","params":{{"blob":"{padding}"}}}}"#);
        assert!(Dispatcher::is_routable(&line));
        assert!(pinger()
            .handle_line(&line, &descendant(), &mut limiter(), 0, |_| false, |_| true)
            .is_some());
    }

    #[test]
    fn routability_does_not_split_a_multibyte_character() {
        // The prefix is a byte budget but the line is UTF-8. Slicing mid-character would panic.
        let line = format!(
            r#"{{"params":{{"t":"{}"}},"method":"system.ping"}}"#,
            "é".repeat(ROUTING_PREFIX_BYTES)
        );
        assert!(!Dispatcher::is_routable(&line));
    }

    #[test]
    fn an_unauthorized_peer_is_refused_before_the_handler_runs() {
        let refusal = pinger()
            .evaluate(
                r#"{"id":1,"method":"system.ping"}"#,
                &stranger(),
                &mut limiter(),
                0,
                |_| false,
                |_| false, // not a descendant
            )
            .unwrap_err();
        assert_eq!(refusal, Refusal::Unauthorized);
    }

    #[test]
    fn authorization_runs_before_parsing() {
        // An unauthorized peer must not be able to make the server do work. A line that is both
        // unauthorized and malformed reports `unauthorized`, not `parse_error` — otherwise the error
        // code would leak that the server got as far as parsing.
        let refusal = pinger()
            .evaluate(
                r#"{"method": not valid json"#,
                &stranger(),
                &mut limiter(),
                0,
                |_| false,
                |_| false,
            )
            .unwrap_err();
        assert_eq!(refusal, Refusal::Unauthorized);
    }

    #[test]
    fn the_browser_repl_is_refused_to_another_user_in_every_mode() {
        let mut d = Dispatcher::new().with_access_mode(AccessMode::AllowAll);
        d.register("browser.repl.eval", |_| ok(json!(null)));
        let other_user = Peer {
            process_id: Some(9),
            has_same_user: Some(false),
        };
        assert_eq!(
            d.evaluate(
                r#"{"id":1,"method":"browser.repl.eval"}"#,
                &other_user,
                &mut limiter(),
                0,
                |_| false,
                |_| false,
            )
            .unwrap_err(),
            Refusal::Unauthorized,
            "allowAll admits other users to the socket but not to the REPL"
        );
    }

    #[test]
    fn a_refused_request_does_not_consume_a_rate_limit_token() {
        // Backpressure is checked last for this reason: a request that would be rejected anyway must
        // not spend a hot client's budget.
        let mut l = limiter();
        let d = pinger();
        for _ in 0..5 {
            let _ = d.evaluate(
                r#"{"id":1,"method":"window.list"}"#,
                &stranger(),
                &mut l,
                0,
                |_| false,
                |_| false, // unauthorized
            );
        }
        assert_eq!(l.tokens(), 9, "no tokens spent on unauthorized requests");
    }

    #[test]
    fn a_polling_flood_is_rate_limited_with_a_retry_hint() {
        let d = pinger();
        let mut l = limiter();
        for _ in 0..9 {
            assert!(d
                .evaluate(
                    r#"{"id":1,"method":"window.list"}"#,
                    &descendant(),
                    &mut l,
                    0,
                    |_| false,
                    |_| true,
                )
                .is_ok());
        }
        let refusal = d
            .evaluate(
                r#"{"id":1,"method":"window.list"}"#,
                &descendant(),
                &mut l,
                0,
                |_| false,
                |_| true,
            )
            .unwrap_err();
        assert_eq!(refusal, Refusal::RateLimited { retry_after_ms: 100 });

        let response = d
            .handle_line(
                r#"{"id":1,"method":"window.list"}"#,
                &descendant(),
                &mut l,
                0,
                |_| false,
                |_| true,
            )
            .unwrap();
        let parsed: Json = serde_json::from_str(&response).unwrap();
        assert_eq!(parsed["error"]["code"], json!("overloaded"));
        assert_eq!(parsed["error"]["data"]["retryable"], json!(true));
        assert_eq!(parsed["id"], json!(1), "the refusal still correlates");
    }

    #[test]
    fn an_unregistered_method_reports_unsupported_and_echoes_the_id() {
        // Not `not_found`: the object exists, the verb does not exist *here*. A probing agent needs
        // to tell "wrong pane" from "not on Windows".
        let response = pinger()
            .handle_line(
                r#"{"id":"probe","method":"simulator.boot"}"#,
                &descendant(),
                &mut limiter(),
                0,
                |_| false,
                |_| true,
            )
            .unwrap();
        let parsed: Json = serde_json::from_str(&response).unwrap();
        assert_eq!(parsed["error"]["code"], json!("unsupported"));
        assert_eq!(parsed["id"], json!("probe"));
    }

    #[test]
    fn a_parse_failure_reports_the_specific_defect() {
        let d = pinger();
        let response = d
            .handle_line(
                r#"{"method":"m","params":{"windowId":"x"}}"#,
                &descendant(),
                &mut limiter(),
                0,
                |_| false,
                |_| true,
            )
            .unwrap();
        let parsed: Json = serde_json::from_str(&response).unwrap();
        assert_eq!(parsed["error"]["code"], json!("invalid_params"));
        assert!(parsed["error"]["message"]
            .as_str()
            .unwrap()
            .contains("window_id"));
    }

    #[test]
    fn a_capability_bearing_line_is_unwrapped_before_parsing() {
        // The envelope wraps the whole line, so authorization has to strip it before the JSON parser
        // ever sees it — parsing first would fail on the `_cmux_capability_v1 ` prefix.
        let wrapped = cmux_control_auth::CapabilityCommand::wrap(
            "tok",
            r#"{"id":"c","method":"system.ping"}"#,
        )
        .unwrap();
        let response = pinger()
            .handle_line(
                &wrapped,
                &stranger(),
                &mut limiter(),
                0,
                |c| c == "tok",
                |_| false, // not a descendant: the token is the only route
            )
            .unwrap();
        let parsed: Json = serde_json::from_str(&response).unwrap();
        assert_eq!(parsed["ok"], json!(true));
        assert_eq!(parsed["id"], json!("c"));
    }

    #[test]
    fn off_mode_refuses_even_a_descendant() {
        let d = pinger().with_access_mode(AccessMode::Off);
        assert_eq!(
            d.evaluate(
                r#"{"id":1,"method":"system.ping"}"#,
                &descendant(),
                &mut limiter(),
                0,
                |_| false,
                |_| true,
            )
            .unwrap_err(),
            Refusal::Unauthorized
        );
    }

    #[test]
    fn the_lane_comes_from_the_extracted_contract() {
        assert!(Dispatcher::policy_for("system.ping").is_main_thread_callable());
        assert!(Dispatcher::policy_for("vm.list").runs_on_socket_worker());
        assert_eq!(
            Dispatcher::policy_for("window.create"),
            ExecutionPolicy::MainActor
        );
    }

    #[test]
    fn the_main_actor_deadline_is_ten_seconds() {
        assert_eq!(MAIN_ACTOR_DEADLINE_MS, 10_000);
    }

    #[test]
    fn preauth_limits_bound_an_unauthenticated_peer_in_both_dimensions() {
        // Bytes alone would let a peer trickle; time alone would let it flood.
        let l = PreauthLimits::default();
        assert_eq!(l.maximum_bytes, 64 * 1024);
        assert_eq!(l.timeout_ms, 2_000);
    }
}
