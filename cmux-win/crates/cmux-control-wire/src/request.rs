//! Request envelopes: parsing a line into one, and writing one back out.
//!
//! Ports `ControlRequest.swift`, `ControlRequestParser.swift`, `ControlRequestParseError.swift` and
//! `ControlRequestLine.swift`.

use crate::{Json, JsonMap};

/// A decoded v2 control-protocol request envelope.
///
/// The wire form is a single JSON object line: `{"id":…,"method":…,"params":…}`.
#[derive(Debug, Clone, PartialEq)]
pub struct ControlRequest {
    /// The caller-supplied request id, echoed verbatim in the response.
    ///
    /// `None` when the request omitted it — fire-and-forget notification semantics, which some
    /// methods (`feed.push`) rely on.
    pub id: Option<Json>,
    /// The non-empty, whitespace-trimmed method name.
    pub method: String,
    /// The command parameters. Missing or non-object `params` decode as empty, **not** as an error.
    pub params: JsonMap,
}

/// Why a line failed to decode or validate as a v2 request envelope.
///
/// Each case maps onto one wire response; see [`crate::ResponseEncoder::response_for_parse_error`]
/// for the exact strings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParseError {
    /// The line was not valid UTF-8.
    ///
    /// Unreachable when the caller already holds a `&str`, but the variant exists because the
    /// response for it carries **no `id` key at all**, and a byte-oriented reader needs to be able
    /// to produce it.
    InvalidUtf8,
    /// The bytes were not valid JSON.
    InvalidJson,
    /// Valid JSON, but the top level was not an object.
    NotAnObject,
    /// No non-empty `method`. Carries the parsed `id` so the error response still echoes it.
    MissingMethod {
        /// The id parsed before the defect was found.
        id: Option<Json>,
    },
    /// A noncanonical spelling of a routing selector.
    ///
    /// See [`unsupported_target_alias`] for why this is rejected rather than normalised.
    UnsupportedTargetAlias {
        /// The id parsed before the defect was found.
        id: Option<Json>,
        /// The key as the caller spelled it.
        supplied: String,
        /// The spelling the caller should have used.
        canonical: String,
    },
}

/// Strictly decode a line, classifying every defect.
///
/// This is the main dispatcher's entry point. It parses the line **untrimmed** — matching the Swift,
/// which deliberately differs from [`parse_lenient`] here.
pub fn parse_strict(line: &str) -> Result<ControlRequest, ParseError> {
    let value: Json = serde_json::from_str(line).map_err(|_| ParseError::InvalidJson)?;
    let object = value.as_object().ok_or(ParseError::NotAnObject)?;

    let request = from_object(object);
    if request.method.is_empty() {
        return Err(ParseError::MissingMethod { id: request.id });
    }
    if let Some((supplied, canonical)) = unsupported_target_alias(&request.params) {
        return Err(ParseError::UnsupportedTargetAlias {
            id: request.id,
            supplied,
            canonical,
        });
    }
    Ok(request)
}

/// Strictly decode a line that has not yet been validated as UTF-8.
///
/// The byte-oriented entry point, for a reader holding raw bytes off the transport. This is the only
/// way to reach [`ParseError::InvalidUtf8`], whose response is distinct — it carries no `id` key at
/// all, because the defect predates id extraction.
pub fn parse_strict_bytes(line: &[u8]) -> Result<ControlRequest, ParseError> {
    let text = std::str::from_utf8(line).map_err(|_| ParseError::InvalidUtf8)?;
    parse_strict(text)
}

/// Leniently decode a line, returning `None` on any defect.
///
/// The socket-worker fast path. Trims the line, requires a `{` prefix, and yields `None` rather than
/// an error so a non-v2 line can fall through to the v1 text protocol. The two entry points having
/// different contracts is deliberate in the Swift and is reproduced here.
pub fn parse_lenient(line: &str) -> Option<ControlRequest> {
    let trimmed = line.trim();
    if !trimmed.starts_with('{') {
        return None;
    }
    let value: Json = serde_json::from_str(trimmed).ok()?;
    let object = value.as_object()?;
    let request = from_object(object);
    if request.method.is_empty() || unsupported_target_alias(&request.params).is_some() {
        return None;
    }
    Some(request)
}

/// Build an envelope from an already-decoded JSON object.
///
/// Trims `method`, and defaults a missing or non-object `params` to empty.
fn from_object(object: &JsonMap) -> ControlRequest {
    let method = object
        .get("method")
        .and_then(Json::as_str)
        .unwrap_or_default()
        .trim()
        .to_owned();
    let params = object
        .get("params")
        .and_then(Json::as_object)
        .cloned()
        .unwrap_or_default();
    ControlRequest {
        id: object.get("id").cloned(),
        method,
        params,
    }
}

/// The seven routing selectors, by their normalised form.
///
/// Normalising strips `_` and lowercases, so `windowId`, `WindowID` and `windowid` all collapse onto
/// `windowid` and are rejected in favour of `window_id`.
const TARGET_SELECTORS: &[(&str, &str)] = &[
    ("windowid", "window_id"),
    ("groupid", "group_id"),
    ("workspaceid", "workspace_id"),
    ("surfaceid", "surface_id"),
    ("terminalid", "terminal_id"),
    ("tabid", "tab_id"),
    ("paneid", "pane_id"),
];

/// Detect a noncanonical spelling of a selector that controls *which object* receives an RPC.
///
/// This is narrower than "reject camelCase everywhere", and the narrowness is the point. An unknown
/// parameter is ordinarily ignored; for a routing selector, being ignored silently converts an
/// explicitly targeted request into the protocol's no-target **focused-surface fallback** — the
/// request succeeds against the wrong object. So these seven, and only these seven, are rejected.
///
/// Returns `(supplied, canonical)` for the first offending key.
fn unsupported_target_alias(params: &JsonMap) -> Option<(String, String)> {
    let mut hit: Option<(String, String)> = None;
    for key in params.keys() {
        let normalized = key.replace('_', "").to_lowercase();
        let Some((_, canonical)) = TARGET_SELECTORS.iter().find(|(n, _)| *n == normalized) else {
            continue;
        };
        if key == canonical {
            continue;
        }
        // Swift iterates `params.keys` in hash order and returns the first hit, so with two
        // offending keys the reported one is arbitrary. Pick the lexicographically smallest
        // instead: a deterministic choice among equally-correct answers.
        match &hit {
            Some((existing, _)) if existing.as_str() <= key.as_str() => {}
            _ => hit = Some((key.clone(), (*canonical).to_owned())),
        }
    }
    hit
}

/// Serialise a request with its `method` key **first**, then the remaining keys sorted.
///
/// The ordering is load-bearing, not cosmetic. Every connection's line reader routes a request by
/// classifying the top-level method within the **first 4 KiB** of the line, so that a CodeRouter
/// handoff frame stays capped before any JSON decoding; a longer line whose `method` key falls
/// outside that prefix is closed without a reply, by design. Swift's `JSONSerialization` writes
/// dictionary keys in hash order, which differs between processes, so a request with large `params`
/// could put `method` past the 4 KiB mark and fail *at random* (upstream issue #21222). Writing
/// `method` first keeps an ordinary request of any size routable.
///
/// Returns `None` if the map cannot be serialised.
pub fn encode_request_line(request: &JsonMap) -> Option<String> {
    let Some(method) = request.get("method") else {
        // No `method` to hoist: emit everything in sorted order.
        let sorted: JsonMap = sorted_pairs(request).into_iter().collect();
        return serde_json::to_string(&sorted).ok();
    };
    let mut out = JsonMap::new();
    out.insert("method".to_owned(), method.clone());
    for (key, value) in sorted_pairs(request) {
        if key != "method" {
            out.insert(key, value);
        }
    }
    serde_json::to_string(&out).ok()
}

fn sorted_pairs(map: &JsonMap) -> Vec<(String, Json)> {
    let mut pairs: Vec<(String, Json)> = map.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
    pairs.sort_by(|a, b| a.0.cmp(&b.0));
    pairs
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn params_of(line: &str) -> JsonMap {
        parse_strict(line).unwrap().params
    }

    #[test]
    fn a_well_formed_request_decodes() {
        let request =
            parse_strict(r#"{"id":"abc","method":"surface.send_text","params":{"text":"ls\n"}}"#)
                .unwrap();
        assert_eq!(request.id, Some(json!("abc")));
        assert_eq!(request.method, "surface.send_text");
        assert_eq!(request.params.get("text"), Some(&json!("ls\n")));
    }

    #[test]
    fn a_missing_id_is_none_not_null() {
        // Fire-and-forget methods such as `feed.push` omit the id. The distinction survives into
        // the response, where a `None` id encodes as JSON `null`.
        let request = parse_strict(r#"{"method":"feed.push","params":{}}"#).unwrap();
        assert_eq!(request.id, None);
    }

    #[test]
    fn an_explicit_null_id_is_preserved_as_null() {
        let request = parse_strict(r#"{"id":null,"method":"system.ping"}"#).unwrap();
        assert_eq!(request.id, Some(Json::Null));
    }

    #[test]
    fn the_method_is_trimmed() {
        let request = parse_strict(r#"{"method":"  system.ping  "}"#).unwrap();
        assert_eq!(request.method, "system.ping");
    }

    #[test]
    fn non_object_params_decode_as_empty_rather_than_failing() {
        // Swift: `if let rawParams = dictionary["params"] as? [String: Any]` — a non-object simply
        // does not match, leaving params empty. It is not an error.
        assert!(params_of(r#"{"method":"system.ping","params":42}"#).is_empty());
        assert!(params_of(r#"{"method":"system.ping","params":null}"#).is_empty());
        assert!(params_of(r#"{"method":"system.ping","params":["a"]}"#).is_empty());
        assert!(params_of(r#"{"method":"system.ping"}"#).is_empty());
    }

    #[test]
    fn defects_are_classified_distinctly() {
        assert_eq!(parse_strict("not json"), Err(ParseError::InvalidJson));
        assert_eq!(parse_strict("[1,2]"), Err(ParseError::NotAnObject));
        assert_eq!(parse_strict("\"a string\""), Err(ParseError::NotAnObject));
        assert_eq!(
            parse_strict(r#"{"id":7}"#),
            Err(ParseError::MissingMethod { id: Some(json!(7)) })
        );
        assert_eq!(
            parse_strict(r#"{"id":7,"method":"   "}"#),
            Err(ParseError::MissingMethod { id: Some(json!(7)) })
        );
    }

    #[test]
    fn a_missing_method_still_echoes_the_id() {
        // The id is extracted before the defect is detected, so the caller can correlate the
        // failure. Losing it would strand a client that multiplexes requests.
        let Err(ParseError::MissingMethod { id }) = parse_strict(r#"{"id":"corr-1"}"#) else {
            panic!("expected MissingMethod");
        };
        assert_eq!(id, Some(json!("corr-1")));
    }

    #[test]
    fn every_routing_selector_alias_is_rejected() {
        for (normalized, canonical) in TARGET_SELECTORS {
            // camelCase form: window_id -> windowId
            let mut camel = String::new();
            let mut upper_next = false;
            for ch in canonical.chars() {
                if ch == '_' {
                    upper_next = true;
                } else if upper_next {
                    camel.push(ch.to_ascii_uppercase());
                    upper_next = false;
                } else {
                    camel.push(ch);
                }
            }
            let line = format!(r#"{{"method":"m","params":{{"{camel}":"x"}}}}"#);
            assert_eq!(
                parse_strict(&line),
                Err(ParseError::UnsupportedTargetAlias {
                    id: None,
                    supplied: camel.clone(),
                    canonical: (*canonical).to_owned(),
                }),
                "{normalized} should reject {camel}"
            );
            // And the canonical spelling must pass.
            let ok = format!(r#"{{"method":"m","params":{{"{canonical}":"x"}}}}"#);
            assert!(parse_strict(&ok).is_ok(), "{canonical} should be accepted");
        }
    }

    #[test]
    fn alias_rejection_is_case_and_underscore_insensitive() {
        for spelling in ["windowId", "WINDOW_ID", "windowid", "Window_Id", "windowID"] {
            let line = format!(r#"{{"method":"m","params":{{"{spelling}":"x"}}}}"#);
            assert!(
                matches!(
                    parse_strict(&line),
                    Err(ParseError::UnsupportedTargetAlias { .. })
                ),
                "{spelling} should be rejected"
            );
        }
    }

    #[test]
    fn alias_rejection_covers_only_the_routing_selectors() {
        // An unrelated camelCase parameter is NOT rejected — the Swift ignores unknown params. The
        // seven selectors are special because being ignored silently retargets the request at the
        // focused surface instead of the one the caller named.
        assert!(parse_strict(r#"{"method":"m","params":{"someOtherKey":1}}"#).is_ok());
        assert!(parse_strict(r#"{"method":"m","params":{"retryAfterMs":1}}"#).is_ok());
    }

    #[test]
    fn invalid_utf8_is_reachable_only_from_the_byte_entry_point() {
        // 0xFF is never valid UTF-8. The distinct variant matters because its response omits the
        // `id` key entirely rather than sending `"id":null`.
        assert_eq!(
            parse_strict_bytes(&[b'{', 0xFF, b'}']),
            Err(ParseError::InvalidUtf8)
        );
        assert!(parse_strict_bytes(br#"{"method":"system.ping"}"#).is_ok());
    }

    #[test]
    fn the_lenient_parser_trims_and_requires_a_brace() {
        assert!(parse_lenient("  {\"method\":\"system.ping\"}  ").is_some());
        // Not a v2 line: falls through to v1 rather than erroring.
        assert!(parse_lenient("report_pwd /home/me").is_none());
        assert!(parse_lenient("[1,2]").is_none());
        assert!(parse_lenient("").is_none());
    }

    #[test]
    fn the_strict_parser_does_not_trim_but_json_tolerates_whitespace() {
        // Swift parses the raw line untrimmed; JSON itself permits leading/trailing whitespace, so
        // the observable difference between the two entry points is the `{` prefix check and the
        // error-vs-None contract, not whitespace.
        assert!(parse_strict("  {\"method\":\"system.ping\"}  ").is_ok());
    }

    #[test]
    fn the_lenient_parser_also_refuses_aliases() {
        assert!(parse_lenient(r#"{"method":"m","params":{"windowId":"x"}}"#).is_none());
    }

    #[test]
    fn the_method_key_is_written_first() {
        // The 4 KiB routing-prefix rule. With `params` large enough to push a hash-ordered `method`
        // past the cap, the line would be dropped without a reply.
        let mut request = JsonMap::new();
        request.insert("params".to_owned(), json!({ "blob": "x".repeat(8192) }));
        request.insert("id".to_owned(), json!("abc"));
        request.insert("method".to_owned(), json!("surface.send_text"));

        let line = encode_request_line(&request).unwrap();
        assert!(
            line.starts_with(r#"{"method":"surface.send_text""#),
            "method must lead the line; got {}",
            &line[..60.min(line.len())]
        );
        assert!(line.len() > 8192, "the test payload must exceed the 4 KiB cap");
        // And the method is findable inside the first 4 KiB, which is the actual requirement.
        assert!(line[..4096].contains(r#""method""#));
    }

    #[test]
    fn remaining_keys_are_sorted_after_the_method() {
        let mut request = JsonMap::new();
        request.insert("zeta".to_owned(), json!(1));
        request.insert("method".to_owned(), json!("m"));
        request.insert("alpha".to_owned(), json!(2));
        assert_eq!(
            encode_request_line(&request).unwrap(),
            r#"{"method":"m","alpha":2,"zeta":1}"#
        );
    }

    #[test]
    fn a_request_without_a_method_still_encodes_sorted() {
        let mut request = JsonMap::new();
        request.insert("zeta".to_owned(), json!(1));
        request.insert("alpha".to_owned(), json!(2));
        assert_eq!(
            encode_request_line(&request).unwrap(),
            r#"{"alpha":2,"zeta":1}"#
        );
    }

    #[test]
    fn encoded_requests_round_trip_through_the_parser() {
        let mut request = JsonMap::new();
        request.insert("method".to_owned(), json!("surface.send_text"));
        request.insert("id".to_owned(), json!("abc"));
        request.insert(
            "params".to_owned(),
            json!({ "surface_id": "surface:2", "text": "ls\n" }),
        );
        let line = encode_request_line(&request).unwrap();
        let parsed = parse_strict(&line).unwrap();
        assert_eq!(parsed.method, "surface.send_text");
        assert_eq!(parsed.id, Some(json!("abc")));
        assert_eq!(parsed.params.get("surface_id"), Some(&json!("surface:2")));
    }

    #[test]
    fn an_encoded_line_never_contains_a_raw_newline() {
        let mut request = JsonMap::new();
        request.insert("method".to_owned(), json!("surface.send_text"));
        request.insert("params".to_owned(), json!({ "text": "a\nb\r\nc" }));
        let line = encode_request_line(&request).unwrap();
        assert!(!line.contains('\n'), "line protocol broken by: {line}");
        assert!(!line.contains('\r'));
    }
}
