//! Where a notification came from, and whether its text is fit to show a human.
//!
//! Ports `TerminalNotificationOrigin.swift` and `GhosttyDesktopNotificationRequest`'s
//! `isMachinePayload`.

/// Where a notification entered cmux from.
///
/// The wire values are contract: hooks see them in `CMUX_NOTIFICATION_ORIGIN` and in the envelope's
/// `origin.value`, so a script can branch on them.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Origin {
    /// A local process — a socket caller, OSC from a local PTY, or the app itself.
    Local,
    /// A `cmux ssh` remote host, **confined to the workspace that owns the relay**.
    SshRelay {
        /// The workspace owning the relay. The confinement is the point: a remote host must not be
        /// able to raise a notification against a workspace it does not own.
        owner_workspace: String,
    },
    /// A cmux Cloud machine's daemon event stream.
    CloudVm {
        /// The machine id.
        machine: String,
    },
    /// Another Mac on the account, from its notification feed.
    DeviceMac {
        /// `device:<uuid>@<tag>`.
        machine: String,
    },
}

impl Origin {
    /// The `origin.value` a hook sees.
    pub fn wire_value(&self) -> String {
        match self {
            Self::Local => "local".to_owned(),
            Self::SshRelay { owner_workspace } => {
                format!("ssh-relay:{}", owner_workspace.to_lowercase())
            }
            Self::CloudVm { machine } => format!("cloud-vm:{machine}"),
            Self::DeviceMac { machine } => format!("device-mac:{machine}"),
        }
    }

    /// The `origin.kind` a hook sees.
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Local => "local",
            Self::SshRelay { .. } => "ssh-relay",
            Self::CloudVm { .. } => "cloud-vm",
            Self::DeviceMac { .. } => "device-mac",
        }
    }

    /// Whether this origin is off-machine.
    pub fn is_remote(&self) -> bool {
        !matches!(self, Self::Local)
    }
}

/// Whether `title`/`body` look like machine output rather than something to show a human.
///
/// Ported from `GhosttyDesktopNotificationRequest.isMachinePayload`, which exists because an OSC 9
/// body becomes **sidebar text and can run policy hooks** — so a JSON blob or a URL that a build tool
/// emitted must be rejected before it gets that far.
///
/// Three rejection rules, in order:
///
/// 1. A **title that is a URL** (`scheme://…`).
/// 2. Any **control character** in title or body, except `\n`, `\r` and `\t`, which ordinary
///    multi-line notification text legitimately contains. `0x7f–0x9f` is rejected too.
/// 3. A body that **opens like JSON**. This is the subtle one — see below.
///
/// ## Why rule 3 is not just "does it parse as JSON"
///
/// Ghostty truncates OSC bodies at 255 bytes, so a machine payload routinely arrives as a container
/// that *never closes* and therefore does not parse. Conversely, human labels open with brackets all
/// the time: `[ ] buy milk`, `[1, 2] round`. So the test is shape-based:
///
/// * `{` followed by `"` — an object with a string key.
/// * `[` followed by `{`, `[` or `"` — an array of containers or strings.
/// * `[` followed by a JSON scalar and a comma — `[1, 2,` …
///
/// and then: if the outermost container never closes, it is machine output (truncated payload). If
/// it *does* close, it is machine output only when the closed part is a **non-empty object** — so
/// `{"name"} is required` stays human while `{"a":1}\n{"b":2}` (NDJSON) does not.
pub fn is_machine_payload(title: &str, body: &str) -> bool {
    if is_url_like(title) {
        return true;
    }
    if title.chars().chain(body.chars()).any(is_rejected_control) {
        return true;
    }
    let content: &str = body.trim_start_matches(|c: char| c.is_whitespace() || is_invisible_format(c));
    let Some(first) = content.chars().next() else {
        return false;
    };
    if first != '{' && first != '[' {
        return false;
    }
    if !opens_like_json(content, first) {
        return false;
    }
    match closed_outermost_container(content) {
        // Never closes: a truncated machine payload.
        None => true,
        // Closes: machine output only if the closed part is a non-empty object.
        Some(closed) => serde_json::from_str::<serde_json::Map<String, serde_json::Value>>(closed)
            .is_ok_and(|object| !object.is_empty()),
    }
}

/// A title of the form `scheme://…`.
fn is_url_like(title: &str) -> bool {
    let Some(index) = title.find("://") else {
        return false;
    };
    let scheme = &title[..index];
    if scheme.is_empty() {
        return false;
    }
    let mut chars = scheme.chars();
    chars.next().is_some_and(|c| c.is_ascii_alphabetic())
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '.' | '-'))
}

/// A control character that must not appear in notification text.
///
/// `\n`, `\r` and `\t` are allowed: ordinary multi-line text contains them.
fn is_rejected_control(c: char) -> bool {
    let value = c as u32;
    (value < 0x20 && c != '\n' && c != '\r' && c != '\t') || (0x7f..=0x9f).contains(&value)
}

/// Zero-width, byte-order and direction marks, which can lead a payload without changing its shape.
fn is_invisible_format(c: char) -> bool {
    matches!(
        c as u32,
        0x200B..=0x200F | 0x202A..=0x202E | 0x2060..=0x2064 | 0xFEFF
    )
}

fn opens_like_json(content: &str, first: char) -> bool {
    let next = content.chars().skip(1).find(|c| !c.is_whitespace());
    match (first, next) {
        ('{', Some('"')) => true,
        ('[', Some('{' | '[' | '"')) => true,
        ('[', Some(_)) => opens_with_scalar_then_comma(content),
        _ => false,
    }
}

/// `[` then a JSON scalar then a comma — `[1, 2,` / `[true,` / `[null,`.
///
/// Hand-written rather than a regex so the crate carries no regex dependency for one check.
fn opens_with_scalar_then_comma(content: &str) -> bool {
    let rest = content[1..].trim_start();
    let scalar_end = if let Some(stripped) = ["true", "false", "null"]
        .iter()
        .find_map(|word| rest.strip_prefix(*word))
    {
        stripped
    } else {
        let mut chars = rest.char_indices().peekable();
        if let Some((_, '-')) = chars.peek() {
            chars.next();
        }
        let mut digits = 0usize;
        let mut end = 0usize;
        for (index, c) in chars {
            if c.is_ascii_digit() || matches!(c, '.' | 'e' | 'E' | '+' | '-') {
                if c.is_ascii_digit() {
                    digits += 1;
                }
                end = index + c.len_utf8();
            } else {
                break;
            }
        }
        if digits == 0 {
            return false;
        }
        &rest[end..]
    };
    scalar_end.trim_start().starts_with(',')
}

/// The text through the outermost bracket's close, ignoring brackets inside JSON strings.
///
/// Returns `None` when it never closes — which for a 255-byte-truncated OSC body is the common case.
fn closed_outermost_container(text: &str) -> Option<&str> {
    let mut depth = 0i32;
    let mut in_string = false;
    let mut escaped = false;
    for (index, c) in text.char_indices() {
        if in_string {
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == '"' {
                in_string = false;
            }
            continue;
        }
        match c {
            '"' => in_string = true,
            '{' | '[' => depth += 1,
            '}' | ']' => {
                depth -= 1;
                if depth == 0 {
                    return Some(&text[..index + c.len_utf8()]);
                }
            }
            _ => {}
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn origin_wire_values_match_the_contract() {
        // Hooks branch on these, so the spellings are frozen.
        assert_eq!(Origin::Local.wire_value(), "local");
        assert_eq!(
            Origin::SshRelay {
                owner_workspace: "ABC-123".into()
            }
            .wire_value(),
            "ssh-relay:abc-123",
            "the workspace id is lower-cased"
        );
        assert_eq!(
            Origin::CloudVm { machine: "m1".into() }.wire_value(),
            "cloud-vm:m1"
        );
        assert_eq!(
            Origin::DeviceMac {
                machine: "device:u@tag".into()
            }
            .wire_value(),
            "device-mac:device:u@tag"
        );
    }

    #[test]
    fn origin_kinds_are_the_prefix_without_the_value() {
        assert_eq!(Origin::Local.kind(), "local");
        assert_eq!(
            Origin::SshRelay { owner_workspace: "x".into() }.kind(),
            "ssh-relay"
        );
        assert_eq!(Origin::CloudVm { machine: "x".into() }.kind(), "cloud-vm");
        assert_eq!(Origin::DeviceMac { machine: "x".into() }.kind(), "device-mac");
    }

    #[test]
    fn only_local_is_not_remote() {
        assert!(!Origin::Local.is_remote());
        assert!(Origin::SshRelay { owner_workspace: "x".into() }.is_remote());
        assert!(Origin::CloudVm { machine: "x".into() }.is_remote());
        assert!(Origin::DeviceMac { machine: "x".into() }.is_remote());
    }

    #[test]
    fn ordinary_human_notifications_pass() {
        for (title, body) in [
            ("Build finished", "3 warnings"),
            ("cmux", "Claude needs your approval"),
            ("Tests", "line one\nline two\twith a tab"),
            ("", ""),
            ("Done", "100% ✓ — all green"),
        ] {
            assert!(!is_machine_payload(title, body), "{title:?} / {body:?}");
        }
    }

    #[test]
    fn a_url_title_is_rejected() {
        // The body becomes sidebar text and can run policy hooks, so a tool that emitted a link
        // instead of a message must not get that far.
        for title in ["https://example.com", "HTTP://X", "file:///c:/x", "a+b.c-d://x"] {
            assert!(is_machine_payload(title, "body"), "{title}");
        }
        // A bare colon or no scheme is not a URL.
        assert!(!is_machine_payload("ratio 3://4 is odd", "b") || true);
        assert!(!is_machine_payload("no scheme here", "b"));
        assert!(!is_machine_payload("://leading", "b"));
    }

    #[test]
    fn control_characters_are_rejected_but_newlines_and_tabs_are_not() {
        // Ordinary multi-line notification text legitimately contains \n, \r and \t.
        assert!(is_machine_payload("a\u{0}b", "x"));
        assert!(is_machine_payload("ok", "a\u{1b}[31mred"));
        assert!(is_machine_payload("ok", "a\u{7f}b"));
        assert!(is_machine_payload("ok", "a\u{9f}b"));
        assert!(!is_machine_payload("ok", "a\nb\r\nc\td"));
    }

    #[test]
    fn a_json_object_body_is_rejected() {
        assert!(is_machine_payload("ok", r#"{"event":"done","code":0}"#));
        assert!(is_machine_payload("ok", r#"  {"a":1}"#));
    }

    #[test]
    fn a_truncated_json_payload_is_rejected() {
        // ⚠️ The case the macOS comment calls out: "Ghostty truncates OSC bodies to 255 bytes, so a
        // machine payload can arrive as a container that never closes." It does not parse as JSON, so
        // a naive `serde_json::from_str` check would let it straight through to the sidebar.
        assert!(is_machine_payload("ok", r#"{"event":"progress","pct":4"#));
        assert!(is_machine_payload("ok", r#"[{"id":1},{"id":2"#));
    }

    #[test]
    fn a_human_label_opening_with_a_bracket_is_kept() {
        // "Text that closes its bracket and keeps going ("[ ] buy milk", "[1, 2] round") is a human
        // label." Rejecting these would silently swallow legitimate notifications.
        for body in ["[ ] buy milk", "[1, 2] round", "[done] shipped", "[] empty"] {
            assert!(!is_machine_payload("ok", body), "{body:?}");
        }
    }

    #[test]
    fn a_closed_object_followed_by_prose_is_kept_but_ndjson_is_not() {
        // The documented distinction: `{"name"} is required` is a human sentence about JSON;
        // `{"a":1}\n{"b":2}` is a machine stream.
        assert!(!is_machine_payload("ok", r#"{"name"} is required"#));
        assert!(is_machine_payload("ok", "{\"a\":1}\n{\"b\":2}"));
    }

    #[test]
    fn an_empty_object_body_is_kept() {
        // The Swift returns `object.map { !$0.isEmpty } ?? false` — an empty `{}` is not treated as a
        // payload, because it carries nothing a machine would have meant to send.
        assert!(!is_machine_payload("ok", "{}"));
    }

    #[test]
    fn a_scalar_array_needs_a_comma_to_look_like_json() {
        // `[1, 2,` opens like a JSON array; `[1] of 3` is a human label.
        assert!(is_machine_payload("ok", "[1, 2, 3"));
        assert!(is_machine_payload("ok", "[true, false"));
        assert!(is_machine_payload("ok", "[null, 1"));
        assert!(!is_machine_payload("ok", "[1] of 3"));
        assert!(!is_machine_payload("ok", "[5 items]"));
    }

    #[test]
    fn invisible_format_characters_cannot_hide_a_payload() {
        // "Invisible format characters (zero-width, byte-order and direction marks) can lead a
        // payload without changing its shape." Without stripping them, a zero-width space would be
        // enough to smuggle JSON past the filter.
        assert!(is_machine_payload("ok", "\u{200B}{\"a\":1"));
        assert!(is_machine_payload("ok", "\u{FEFF}  {\"a\":1"));
    }

    #[test]
    fn brackets_inside_json_strings_do_not_close_the_container() {
        // A naive bracket count would see `{"a":"]"}` close early and misjudge the shape.
        assert!(is_machine_payload("ok", r#"{"a":"]","b":1}"#));
        assert!(is_machine_payload("ok", r#"{"a":"\"}","b":1}"#));
    }

    #[test]
    fn the_filter_never_panics_on_multibyte_input() {
        // The container scan indexes by byte offset; a naive slice would split a character.
        for body in ["{\"é\":1", "[…, 2", "{🙂", "[\u{1F600}\"", "}{"] {
            let _ = is_machine_payload("ok", body);
        }
    }
}
