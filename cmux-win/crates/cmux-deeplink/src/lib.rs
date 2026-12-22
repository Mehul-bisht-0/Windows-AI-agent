//! `cmux://` deeplink parsing, and Windows URL-scheme registration.
//!
//! Sprint 13. The agent-link shape is a **frozen, schema-pinned contract**:
//! `cmux-src/schemas/deeplinks/agent-link.json` carries 20 conformance vectors and states that both
//! the web fallback page and the macOS parser run them *"so neither can drift from this file"*.
//! This parser runs the same vectors, exported to `cmux-win/contracts/deeplink-agent.json`.
//!
//! Three rules from the schema that are easy to get wrong, and are each pinned by a vector:
//!
//! - **Unknown parameters are ignored by name** — the session still opens.
//! - **An optional value that fails its pattern is ignored**, not an error. `host=evil.com/x` opens
//!   the session without a host rather than refusing it.
//! - **A repeated optional parameter is ignored entirely** — not first-wins, not last-wins.
//!
//! The schema's framing is worth keeping in mind: *"A link is an address, not a credential."* A
//! deeplink never authorises anything; it only names what to show.

pub mod register;

use std::collections::BTreeMap;

/// A parsed `cmux://` link.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeepLink {
    /// `cmux://agent/<harness>/<session>?host=&name=&message=&machine=`
    Agent(AgentLink),
    /// `cmux://workspace/<workspace>/surface/<surface>`
    Surface {
        workspace: String,
        surface: String,
    },
    /// `cmux://workspace/<workspace>`
    Workspace { workspace: String },
    /// `cmux://auth-callback?...`
    AuthCallback { query: BTreeMap<String, String> },
}

/// An agent session link.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AgentLink {
    pub harness: String,
    pub session: String,
    pub host: Option<String>,
    pub name: Option<String>,
    pub message: Option<String>,
    pub machine: Option<String>,
    /// Parameter names the reader disregarded, in the schema's `ignoredOrder`: the optional
    /// parameters it knows, then every unknown name in URL order, each once.
    pub ignored: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinkError {
    NotCmuxScheme,
    UnknownHost(String),
    MissingPathParam(&'static str),
    BadPathParam(&'static str),
}

impl std::fmt::Display for LinkError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotCmuxScheme => write!(f, "not a cmux:// URL"),
            Self::UnknownHost(h) => write!(f, "unknown link kind: {h}"),
            Self::MissingPathParam(p) => write!(f, "missing {p}"),
            Self::BadPathParam(p) => write!(f, "{p} does not match its pattern"),
        }
    }
}

impl std::error::Error for LinkError {}

/// `^[a-z0-9-]{1,64}$`
fn is_harness(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 64
        && s.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// `^(?!\.+$)[A-Za-z0-9._-]{1,N}$` — the schema's shape for session/host/name/message.
///
/// The negative lookahead matters: a value of only dots is rejected, because `.` and `..` would
/// otherwise read as path segments.
fn is_token(s: &str, max: usize) -> bool {
    !s.is_empty()
        && s.len() <= max
        && !s.bytes().all(|b| b == b'.')
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'_' || b == b'-')
}

/// `^machine_[0-9a-f]{32}$`
fn is_machine(s: &str) -> bool {
    s.strip_prefix("machine_")
        .is_some_and(|rest| rest.len() == 32 && rest.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()))
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'%' if i + 2 < bytes.len() => {
                let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).unwrap_or("");
                match u8::from_str_radix(hex, 16) {
                    Ok(byte) => {
                        out.push(byte);
                        i += 3;
                    }
                    Err(_) => {
                        out.push(bytes[i]);
                        i += 1;
                    }
                }
            }
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            byte => {
                out.push(byte);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Split a query into `(name, value)` pairs, preserving order and duplicates.
fn query_pairs(query: &str) -> Vec<(String, Option<String>)> {
    if query.is_empty() {
        return Vec::new();
    }
    query
        .split('&')
        .filter(|part| !part.is_empty())
        .map(|part| match part.split_once('=') {
            // A parameter with an empty value and one written with no `=` at all both "name
            // nothing" per the schema, so both collapse to `None`.
            Some((k, "")) => (percent_decode(k), None),
            Some((k, v)) => (percent_decode(k), Some(percent_decode(v))),
            None => (percent_decode(part), None),
        })
        .collect()
}

/// Parse a `cmux://` URL.
pub fn parse(url: &str) -> Result<DeepLink, LinkError> {
    let rest = url
        .strip_prefix("cmux://")
        .ok_or(LinkError::NotCmuxScheme)?;
    let (path, query) = rest.split_once('?').unwrap_or((rest, ""));
    let segments: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    let host = *segments.first().ok_or(LinkError::UnknownHost(String::new()))?;

    match host {
        "agent" => parse_agent(&segments, query).map(DeepLink::Agent),
        "workspace" => match segments.as_slice() {
            [_, workspace, "surface", surface] => Ok(DeepLink::Surface {
                workspace: percent_decode(workspace),
                surface: percent_decode(surface),
            }),
            [_, workspace] => Ok(DeepLink::Workspace {
                workspace: percent_decode(workspace),
            }),
            _ => Err(LinkError::MissingPathParam("workspace")),
        },
        "auth-callback" => Ok(DeepLink::AuthCallback {
            query: query_pairs(query)
                .into_iter()
                .filter_map(|(k, v)| v.map(|v| (k, v)))
                .collect(),
        }),
        other => Err(LinkError::UnknownHost(other.to_string())),
    }
}

fn parse_agent(segments: &[&str], query: &str) -> Result<AgentLink, LinkError> {
    // Exactly `agent/<harness>/<session>`. A trailing segment means the link addresses something
    // this reader does not understand, so it is refused rather than silently truncated.
    if segments.len() > 3 {
        return Err(LinkError::BadPathParam("session"));
    }
    let harness = percent_decode(segments.get(1).ok_or(LinkError::MissingPathParam("harness"))?);
    let session = percent_decode(segments.get(2).ok_or(LinkError::MissingPathParam("session"))?);
    if !is_harness(&harness) {
        return Err(LinkError::BadPathParam("harness"));
    }
    if !is_token(&session, 200) {
        return Err(LinkError::BadPathParam("session"));
    }

    let mut link = AgentLink {
        harness,
        session,
        ..Default::default()
    };

    let pairs = query_pairs(query);
    let mut seen: BTreeMap<&str, usize> = BTreeMap::new();
    for (name, _) in &pairs {
        if let Some(known) = known_param(name) {
            *seen.entry(known).or_insert(0) += 1;
        }
    }

    // Optional parameters the reader disregarded, in the order the schema's `params` map declares
    // them.
    //
    // NOTE this is NOT `queryOrder`. The schema carries two orders for two jobs: `queryParams`
    // (host, name, message, machine) fixes how a link is *written*; `ignoredOrder` follows the
    // `params` map (machine, host, name, message) and fixes what a reader *reports*. Using one for
    // the other silently swaps machine and host.
    let mut ignored_known = Vec::new();
    for known in ["machine", "host", "name", "message"] {
        let count = seen.get(known).copied().unwrap_or(0);
        if count == 0 {
            continue;
        }
        // "A repeated optional parameter is ignored" — entirely, not first- or last-wins.
        if count > 1 {
            ignored_known.push(known.to_string());
            continue;
        }
        let value = pairs
            .iter()
            .find(|(n, _)| n == known)
            .and_then(|(_, v)| v.clone());
        let Some(value) = value else {
            // Valueless or empty: "both readers name them ignored and open the chat".
            ignored_known.push(known.to_string());
            continue;
        };
        let accepted = match known {
            "host" => is_token(&value, 64).then(|| link.host = Some(value.clone())).is_some(),
            "name" => is_token(&value, 64).then(|| link.name = Some(value.clone())).is_some(),
            "message" => is_token(&value, 200)
                .then(|| link.message = Some(value.clone()))
                .is_some(),
            "machine" => is_machine(&value)
                .then(|| link.machine = Some(value.clone()))
                .is_some(),
            _ => false,
        };
        if !accepted {
            // An unusable optional value is ignored; the session still opens.
            ignored_known.push(known.to_string());
        }
    }

    // Then every name no agent link reads, in URL order, each once.
    let mut ignored_unknown: Vec<String> = Vec::new();
    for (name, _) in &pairs {
        if known_param(name).is_none() && !ignored_unknown.contains(name) {
            ignored_unknown.push(name.clone());
        }
    }

    link.ignored = ignored_known;
    link.ignored.extend(ignored_unknown);
    Ok(link)
}

fn known_param(name: &str) -> Option<&'static str> {
    match name {
        "host" => Some("host"),
        "name" => Some("name"),
        "message" => Some("message"),
        "machine" => Some("machine"),
        _ => None,
    }
}

impl AgentLink {
    /// Rebuild the canonical link.
    ///
    /// The schema fixes the query order — host, name, message, then machine — *"so the same chat is
    /// always the same link"*. Emitting them in any other order would produce a different string for
    /// the same session.
    pub fn to_url(&self) -> String {
        let mut url = format!("cmux://agent/{}/{}", self.harness, self.session);
        let mut first = true;
        for (key, value) in [
            ("host", &self.host),
            ("name", &self.name),
            ("message", &self.message),
            ("machine", &self.machine),
        ] {
            if let Some(value) = value {
                url.push(if first { '?' } else { '&' });
                first = false;
                url.push_str(key);
                url.push('=');
                url.push_str(value);
            }
        }
        url
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(serde::Deserialize)]
    struct Vector {
        name: String,
        ///  for vectors that exist only in the web query form — a repeated *required*
        /// parameter, say, which a path cannot express. Those test the web page, not this parser.
        link: Option<String>,
        #[serde(default)]
        fields: Option<BTreeMap<String, String>>,
        /// The web reader's ignored-name report. Pinned for native links by
        /// `ignored_parameters_are_reported_in_params_order` rather than here, because these
        /// vectors describe the web query form.
        #[serde(default)]
        #[allow(dead_code)]
        ignored: Vec<String>,
    }

    #[derive(serde::Deserialize)]
    struct Oracle {
        vectors: Vec<Vector>,
    }

    /// Run the schema's own conformance vectors against the native link form.
    ///
    /// Reading the vectors correctly matters: `link` is the **canonical link** an emitter writes,
    /// while `web`/`fields`/`ignored` describe the web fallback page parsing a query string. A
    /// vector whose `web` form carries `cwd=...` has no `cwd` in its `link` at all — the emitter
    /// already dropped it. So this exercises `link` → `fields`, and a vector with `fields: null`
    /// asserts the link is *rejected*.
    #[test]
    fn schema_conformance_vectors_all_pass() {
        let raw = include_str!("../../../contracts/deeplink-agent.json");
        let oracle: Oracle = serde_json::from_str(raw).expect("oracle parses");
        assert_eq!(oracle.vectors.len(), 20, "all vectors must be exported");

        let mut failures = Vec::new();
        let (mut accepted, mut rejected) = (0usize, 0usize);

        for vector in &oracle.vectors {
            // Web-only vectors carry no native link; they constrain the fallback page, not us.
            let Some(url) = vector.link.as_deref() else {
                continue;
            };
            let parsed = parse(url);

            let Some(fields) = vector.fields.as_ref() else {
                // No fields means the link itself is unusable and must be refused.
                rejected += 1;
                if parsed.is_ok() {
                    failures.push(format!("{}: expected rejection, got {parsed:?}", vector.name));
                }
                continue;
            };

            accepted += 1;
            let Ok(DeepLink::Agent(link)) = parsed else {
                failures.push(format!("{}: did not parse as an agent link ({parsed:?})", vector.name));
                continue;
            };

            let got = BTreeMap::from([
                ("harness", Some(link.harness.clone())),
                ("session", Some(link.session.clone())),
                ("host", link.host.clone()),
                ("name", link.name.clone()),
                ("message", link.message.clone()),
                ("machine", link.machine.clone()),
            ]);
            for (key, expected) in fields {
                let actual = got.get(key.as_str()).cloned().flatten();
                if actual.as_ref() != Some(expected) {
                    failures.push(format!(
                        "{}: {key} expected {expected:?}, got {actual:?}",
                        vector.name
                    ));
                }
            }
            for key in ["host", "name", "message", "machine"] {
                if !fields.contains_key(key)
                    && let Some(value) = got.get(key).cloned().flatten()
                {
                    failures.push(format!("{}: {key} should be absent, got {value:?}", vector.name));
                }
            }
        }

        assert_eq!(accepted + rejected, 16, "every native-link vector must be exercised");
        assert!(accepted > 0 && rejected > 0, "vectors must cover both outcomes");
        assert!(failures.is_empty(), "vector failures:
{}", failures.join("
"));
    }

    /// `ignored` reporting, which the vectors above pin for the *web* reader.
    ///
    /// A hand-written native link can still carry these, so the same rules apply here.
    #[test]
    fn ignored_parameters_are_reported_in_params_order() {
        // Unknown names come after the known ones, each once, in URL order.
        let DeepLink::Agent(link) =
            parse("cmux://agent/claude/s1?cwd=/home/leo&host=big-red&zz=1").unwrap()
        else {
            panic!("expected an agent link")
        };
        assert_eq!(link.host.as_deref(), Some("big-red"));
        assert_eq!(link.ignored, vec!["cwd", "zz"]);

        // A repeated optional parameter is ignored entirely — not first- or last-wins.
        let DeepLink::Agent(link) = parse("cmux://agent/claude/s1?host=a&host=b").unwrap() else {
            panic!("expected an agent link")
        };
        assert_eq!(link.host, None);
        assert_eq!(link.ignored, vec!["host"]);

        // An unusable optional value is ignored; the session still opens.
        let DeepLink::Agent(link) = parse("cmux://agent/claude/s1?host=evil.com/x").unwrap() else {
            panic!("expected an agent link")
        };
        assert_eq!(link.host, None);
        assert_eq!(link.ignored, vec!["host"]);

        // machine precedes host, per the `params` map rather than `queryOrder`.
        let DeepLink::Agent(link) = parse("cmux://agent/claude/s1?host=&machine=").unwrap() else {
            panic!("expected an agent link")
        };
        assert_eq!(link.ignored, vec!["machine", "host"]);
    }

    #[test]
    fn surface_links_address_a_pane() {
        assert_eq!(
            parse("cmux://workspace/ws1/surface/surface%3A3").unwrap(),
            DeepLink::Surface {
                workspace: "ws1".into(),
                surface: "surface:3".into()
            }
        );
        assert_eq!(
            parse("cmux://workspace/ws1").unwrap(),
            DeepLink::Workspace {
                workspace: "ws1".into()
            }
        );
    }

    #[test]
    fn non_cmux_and_unknown_kinds_are_rejected() {
        assert_eq!(parse("https://example.com").unwrap_err(), LinkError::NotCmuxScheme);
        assert!(matches!(
            parse("cmux://nope/x").unwrap_err(),
            LinkError::UnknownHost(_)
        ));
    }

    #[test]
    fn a_dots_only_session_is_rejected() {
        // The schema's negative lookahead: `.` and `..` would read as path segments.
        assert!(parse("cmux://agent/claude/..").is_err());
        assert!(!is_token("..", 200));
        assert!(is_token("a.b", 200));
    }

    #[test]
    fn canonical_links_round_trip_in_schema_order() {
        let link = AgentLink {
            harness: "claude".into(),
            session: "s1".into(),
            host: Some("big-red".into()),
            machine: Some(format!("machine_{}", "a".repeat(32))),
            ..Default::default()
        };
        // host before machine, per `queryOrder`.
        assert_eq!(
            link.to_url(),
            format!("cmux://agent/claude/s1?host=big-red&machine=machine_{}", "a".repeat(32))
        );
        assert_eq!(parse(&link.to_url()).unwrap(), DeepLink::Agent(link));
    }

    #[test]
    fn machine_ids_must_be_lowercase_hex() {
        assert!(is_machine(&format!("machine_{}", "0123456789abcdef".repeat(2))));
        assert!(!is_machine(&format!("machine_{}", "0123456789ABCDEF".repeat(2))));
        assert!(!is_machine("machine_short"));
    }
}
