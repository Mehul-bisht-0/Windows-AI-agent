//! Response encoding. Ports `ControlResponseEncoder.swift` and `ControlCallResult.swift`.

use crate::{Json, JsonMap, ParseError};

/// The outcome of dispatching a command.
#[derive(Debug, Clone, PartialEq)]
pub enum CallResult {
    /// Success, with the result payload.
    Ok(Json),
    /// Failure, with a machine-readable code, a human-readable message, and optional detail.
    Err {
        /// The machine-readable error code — one of the family in `contracts/README.md`.
        code: String,
        /// The human-readable message.
        message: String,
        /// Structured detail. Omitted from the wire entirely when `None`.
        data: Option<Json>,
    },
}

impl CallResult {
    /// A failure with no structured detail.
    pub fn err(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self::Err {
            code: code.into(),
            message: message.into(),
            data: None,
        }
    }
}

/// Encodes v2 responses as single-line JSON strings.
#[derive(Debug, Clone, Copy, Default)]
pub struct ResponseEncoder;

impl ResponseEncoder {
    /// The fixed fallback emitted when a payload cannot be encoded.
    ///
    /// Byte-for-byte the Swift string, including the absence of an `id`: by the time encoding has
    /// failed there is nothing trustworthy to echo.
    pub const ENCODE_FAILURE: &'static str =
        r#"{"ok":false,"error":{"code":"encode_error","message":"Failed to encode JSON"}}"#;

    /// A success response: `{"id":…,"ok":true,"result":…}`.
    ///
    /// A `None` id encodes as JSON `null`, not as an absent key — the key is always present on a
    /// dispatched response so a client can always correlate.
    pub fn ok(&self, id: Option<&Json>, result: Json) -> String {
        let mut object = JsonMap::new();
        object.insert("id".to_owned(), id.cloned().unwrap_or(Json::Null));
        object.insert("ok".to_owned(), Json::Bool(true));
        object.insert("result".to_owned(), result);
        self.encode(&Json::Object(object))
    }

    /// A failure response: `{"id":…,"ok":false,"error":{…}}`.
    ///
    /// `error.data` is omitted when `None` rather than emitted as `null`.
    pub fn error(
        &self,
        id: Option<&Json>,
        code: &str,
        message: &str,
        data: Option<&Json>,
    ) -> String {
        let mut error = JsonMap::new();
        error.insert("code".to_owned(), Json::String(code.to_owned()));
        error.insert("message".to_owned(), Json::String(message.to_owned()));
        if let Some(data) = data {
            error.insert("data".to_owned(), data.clone());
        }
        let mut object = JsonMap::new();
        object.insert("id".to_owned(), id.cloned().unwrap_or(Json::Null));
        object.insert("ok".to_owned(), Json::Bool(false));
        object.insert("error".to_owned(), Json::Object(error));
        self.encode(&Json::Object(object))
    }

    /// Encode a dispatch outcome.
    pub fn response(&self, id: Option<&Json>, result: &CallResult) -> String {
        match result {
            CallResult::Ok(payload) => self.ok(id, payload.clone()),
            CallResult::Err {
                code,
                message,
                data,
            } => self.error(id, code, message, data.as_ref()),
        }
    }

    /// Encode a parse or validation failure.
    ///
    /// Note the asymmetry, which is in the Swift and is reproduced deliberately: the UTF-8, JSON and
    /// not-an-object defects are detected *before* the id can be extracted, so their responses carry
    /// **no `id` key at all**. Request-level validation failures, which happen after, echo the id.
    pub fn response_for_parse_error(&self, error: &ParseError) -> String {
        match error {
            ParseError::InvalidUtf8 => self.idless("invalid_utf8", "Invalid UTF-8"),
            ParseError::InvalidJson => self.idless("parse_error", "Invalid JSON"),
            ParseError::NotAnObject => self.idless("invalid_request", "Expected JSON object"),
            ParseError::MissingMethod { id } => {
                self.error(id.as_ref(), "invalid_request", "Missing method", None)
            }
            ParseError::UnsupportedTargetAlias {
                id,
                supplied,
                canonical,
            } => self.error(
                id.as_ref(),
                "invalid_params",
                &format!("Unsupported parameter '{supplied}'; use '{canonical}'"),
                None,
            ),
        }
    }

    fn idless(&self, code: &str, message: &str) -> String {
        let mut error = JsonMap::new();
        error.insert("code".to_owned(), Json::String(code.to_owned()));
        error.insert("message".to_owned(), Json::String(message.to_owned()));
        let mut object = JsonMap::new();
        object.insert("ok".to_owned(), Json::Bool(false));
        object.insert("error".to_owned(), Json::Object(error));
        self.encode(&Json::Object(object))
    }

    /// Serialise a value as one line of JSON.
    ///
    /// The top level must be an object or array; anything else collapses to [`Self::ENCODE_FAILURE`],
    /// matching `JSONSerialization.isValidJSONObject`. Any raw newline is escaped so the
    /// line-oriented protocol never sees an embedded line break.
    pub fn encode(&self, value: &Json) -> String {
        if !value.is_object() && !value.is_array() {
            return Self::ENCODE_FAILURE.to_owned();
        }
        match serde_json::to_string(value) {
            Ok(text) => text.replace('\n', "\\n"),
            Err(_) => Self::ENCODE_FAILURE.to_owned(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const ENC: ResponseEncoder = ResponseEncoder;

    #[test]
    fn a_success_response_has_id_ok_and_result() {
        assert_eq!(
            ENC.ok(Some(&json!("abc")), json!({ "panes": 2 })),
            r#"{"id":"abc","ok":true,"result":{"panes":2}}"#
        );
    }

    #[test]
    fn a_missing_id_encodes_as_null_not_as_an_absent_key() {
        // A dispatched response always carries the key. Dropping it would make a multiplexing
        // client unable to tell "no id was sent" from "the field is missing from this protocol".
        assert_eq!(
            ENC.ok(None, json!(true)),
            r#"{"id":null,"ok":true,"result":true}"#
        );
    }

    #[test]
    fn error_data_is_omitted_when_absent_and_present_when_given() {
        assert_eq!(
            ENC.error(Some(&json!(1)), "not_found", "No such pane", None),
            r#"{"id":1,"ok":false,"error":{"code":"not_found","message":"No such pane"}}"#
        );
        assert_eq!(
            ENC.error(
                Some(&json!(1)),
                "overloaded",
                "Busy",
                Some(&json!({ "retry_after_ms": 200 }))
            ),
            r#"{"id":1,"ok":false,"error":{"code":"overloaded","message":"Busy","data":{"retry_after_ms":200}}}"#
        );
    }

    #[test]
    fn pre_id_defects_omit_the_id_key_entirely() {
        // Not `"id":null` — the key is absent. The defect was found before an id could be read, and
        // claiming `null` would assert something the server does not know.
        for (error, expected) in [
            (
                ParseError::InvalidUtf8,
                r#"{"ok":false,"error":{"code":"invalid_utf8","message":"Invalid UTF-8"}}"#,
            ),
            (
                ParseError::InvalidJson,
                r#"{"ok":false,"error":{"code":"parse_error","message":"Invalid JSON"}}"#,
            ),
            (
                ParseError::NotAnObject,
                r#"{"ok":false,"error":{"code":"invalid_request","message":"Expected JSON object"}}"#,
            ),
        ] {
            let encoded = ENC.response_for_parse_error(&error);
            assert_eq!(encoded, expected);
            assert!(!encoded.contains("\"id\""), "{error:?} leaked an id key");
        }
    }

    #[test]
    fn post_id_defects_echo_the_id() {
        assert_eq!(
            ENC.response_for_parse_error(&ParseError::MissingMethod { id: Some(json!("c1")) }),
            r#"{"id":"c1","ok":false,"error":{"code":"invalid_request","message":"Missing method"}}"#
        );
        assert_eq!(
            ENC.response_for_parse_error(&ParseError::UnsupportedTargetAlias {
                id: Some(json!(9)),
                supplied: "windowId".to_owned(),
                canonical: "window_id".to_owned(),
            }),
            r#"{"id":9,"ok":false,"error":{"code":"invalid_params","message":"Unsupported parameter 'windowId'; use 'window_id'"}}"#
        );
    }

    #[test]
    fn the_alias_message_names_both_spellings() {
        // The message is the only thing telling a script author what to change, so both the wrong
        // and the right spelling must appear.
        let encoded = ENC.response_for_parse_error(&ParseError::UnsupportedTargetAlias {
            id: None,
            supplied: "surfaceId".to_owned(),
            canonical: "surface_id".to_owned(),
        });
        assert!(encoded.contains("surfaceId"));
        assert!(encoded.contains("surface_id"));
    }

    #[test]
    fn a_non_object_top_level_collapses_to_the_fixed_failure_string() {
        assert_eq!(ENC.encode(&json!(42)), ResponseEncoder::ENCODE_FAILURE);
        assert_eq!(ENC.encode(&json!("x")), ResponseEncoder::ENCODE_FAILURE);
        assert_eq!(ENC.encode(&Json::Null), ResponseEncoder::ENCODE_FAILURE);
        // Arrays are valid JSON roots for this encoder, matching JSONSerialization.
        assert_eq!(ENC.encode(&json!([1, 2])), "[1,2]");
    }

    #[test]
    fn the_failure_string_is_itself_valid_json() {
        let parsed: Json = serde_json::from_str(ResponseEncoder::ENCODE_FAILURE).unwrap();
        assert_eq!(parsed["error"]["code"], json!("encode_error"));
    }

    #[test]
    fn no_response_ever_contains_a_raw_newline() {
        // The protocol is one response per line. A payload carrying a literal newline would be read
        // by the client as two truncated responses.
        let response = ENC.ok(None, json!({ "screen": "line one\nline two" }));
        assert!(!response.contains('\n'), "line protocol broken: {response}");
        // serde_json already escapes newlines inside strings; the explicit replace is the belt to
        // that braces, mirroring the Swift.
        assert!(response.contains(r"line one\nline two"));
    }

    #[test]
    fn a_call_result_dispatches_to_the_matching_encoder() {
        assert_eq!(
            ENC.response(Some(&json!("i")), &CallResult::Ok(json!(1))),
            r#"{"id":"i","ok":true,"result":1}"#
        );
        assert_eq!(
            ENC.response(
                Some(&json!("i")),
                &CallResult::err("unsupported", "Not on this platform")
            ),
            r#"{"id":"i","ok":false,"error":{"code":"unsupported","message":"Not on this platform"}}"#
        );
    }
}
