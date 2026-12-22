//! Parsing the global options and the verb. Ports `CLI/CmuxCommand.swift`'s front half.
//!
//! Two contract details that are easy to get wrong and are pinned by tests:
//!
//! - **Presentation options may appear before *or* after the command.** `cmux --json list-panes` and
//!   `cmux list-panes --json` are both valid.
//! - **`CMUX_SOCKET` is a deprecated alias for `CMUX_SOCKET_PATH`, and if both are set and differ the
//!   CLI fails *before* running a socket command** — rather than silently picking one and sending
//!   the request to the wrong app.

/// How handles are rendered in output.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum IdFormat {
    /// `kind:N` only. The default.
    #[default]
    Refs,
    /// Raw UUIDs only.
    Uuids,
    /// Both.
    Both,
}

impl IdFormat {
    /// Parse `--id-format`.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "refs" => Some(Self::Refs),
            "uuids" => Some(Self::Uuids),
            "both" => Some(Self::Both),
            _ => None,
        }
    }

    /// Whether `<thing>_ref` keys survive into output.
    pub fn keeps_refs(self) -> bool {
        matches!(self, Self::Refs | Self::Both)
    }

    /// Whether `<thing>_id` keys survive into output.
    pub fn keeps_uuids(self) -> bool {
        matches!(self, Self::Uuids | Self::Both)
    }
}

/// A parsed invocation.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Invocation {
    /// The verb, e.g. `list-panes`. `None` for a bare `cmux`.
    pub command: Option<String>,
    /// Positional arguments after the verb.
    pub rest: Vec<String>,
    /// `--socket`.
    pub socket: Option<String>,
    /// `--json`.
    pub json: bool,
    /// `--id-format`.
    pub id_format: IdFormat,
    /// `--window`.
    pub window: Option<String>,
    /// `--help` or `-h`.
    pub help: bool,
    /// `--version` or `-v`.
    pub version: bool,
}


/// Why an invocation could not be parsed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ArgError {
    /// An option that needs a value did not get one.
    MissingValue(&'static str),
    /// `--id-format` got something other than refs/uuids/both.
    BadIdFormat(String),
    /// `CMUX_SOCKET` and `CMUX_SOCKET_PATH` disagree.
    ConflictingSocketEnvironment {
        /// The value of `CMUX_SOCKET_PATH`.
        canonical: String,
        /// The value of the deprecated `CMUX_SOCKET`.
        deprecated: String,
    },
}

impl std::fmt::Display for ArgError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::MissingValue(option) => write!(f, "{option} requires a value"),
            Self::BadIdFormat(value) => write!(
                f,
                "--id-format expects refs|uuids|both, got '{value}'"
            ),
            Self::ConflictingSocketEnvironment {
                canonical,
                deprecated,
            } => write!(
                f,
                "CMUX_SOCKET_PATH ({canonical}) and the deprecated CMUX_SOCKET ({deprecated}) \
                 disagree. Unset CMUX_SOCKET; new scripts should use CMUX_SOCKET_PATH."
            ),
        }
    }
}

/// Parse an argument list.
pub fn parse<I: IntoIterator<Item = String>>(args: I) -> Result<Invocation, ArgError> {
    let mut invocation = Invocation::default();
    let mut iter = args.into_iter().peekable();
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--json" => invocation.json = true,
            "--help" | "-h" => invocation.help = true,
            "--version" | "-v" => invocation.version = true,
            "--socket" => {
                invocation.socket =
                    Some(iter.next().ok_or(ArgError::MissingValue("--socket"))?);
            }
            "--window" => {
                invocation.window =
                    Some(iter.next().ok_or(ArgError::MissingValue("--window"))?);
            }
            "--id-format" => {
                let value = iter.next().ok_or(ArgError::MissingValue("--id-format"))?;
                invocation.id_format =
                    IdFormat::parse(&value).ok_or(ArgError::BadIdFormat(value))?;
            }
            other if other.starts_with("--") => {
                // Unknown long options pass through to the verb, which may define its own.
                invocation.rest.push(arg);
            }
            _ => {
                if invocation.command.is_none() {
                    invocation.command = Some(arg);
                } else {
                    invocation.rest.push(arg);
                }
            }
        }
    }
    Ok(invocation)
}

/// Resolve the socket name from `--socket`, then the environment, then the default.
///
/// Returns the name and where it came from, because an explicit name is **never probed or
/// rerouted** — only an implicit default is.
pub fn socket_source(
    invocation: &Invocation,
    env: impl Fn(&str) -> Option<String>,
) -> Result<(Option<String>, cmux_control_pipe::Source), ArgError> {
    if let Some(socket) = &invocation.socket {
        return Ok((Some(socket.clone()), cmux_control_pipe::Source::ExplicitFlag));
    }
    let canonical = env("CMUX_SOCKET_PATH");
    let deprecated = env("CMUX_SOCKET");
    match (canonical, deprecated) {
        (Some(canonical), Some(deprecated)) if canonical != deprecated => {
            // Fail before sending anything. Picking one would route the command at whichever app the
            // other variable named, which is the kind of bug that looks like data loss.
            Err(ArgError::ConflictingSocketEnvironment {
                canonical,
                deprecated,
            })
        }
        (Some(value), _) | (None, Some(value)) => {
            Ok((Some(value), cmux_control_pipe::Source::Environment))
        }
        (None, None) => Ok((None, cmux_control_pipe::Source::ImplicitDefault)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn presentation_options_may_precede_or_follow_the_command() {
        let before = parse(args(&["--json", "list-panes"])).unwrap();
        let after = parse(args(&["list-panes", "--json"])).unwrap();
        assert_eq!(before.command.as_deref(), Some("list-panes"));
        assert_eq!(after.command.as_deref(), Some("list-panes"));
        assert!(before.json && after.json);
        assert_eq!(before, after);
    }

    #[test]
    fn id_format_defaults_to_refs() {
        assert_eq!(parse(args(&["list-panes"])).unwrap().id_format, IdFormat::Refs);
        assert!(IdFormat::default().keeps_refs());
        assert!(!IdFormat::default().keeps_uuids());
    }

    #[test]
    fn id_format_accepts_exactly_three_values() {
        for (value, expected) in [
            ("refs", IdFormat::Refs),
            ("uuids", IdFormat::Uuids),
            ("both", IdFormat::Both),
        ] {
            let parsed = parse(args(&["list-panes", "--id-format", value])).unwrap();
            assert_eq!(parsed.id_format, expected);
        }
        assert_eq!(
            parse(args(&["x", "--id-format", "nonsense"])),
            Err(ArgError::BadIdFormat("nonsense".into()))
        );
    }

    #[test]
    fn both_keeps_both_key_families() {
        assert!(IdFormat::Both.keeps_refs() && IdFormat::Both.keeps_uuids());
        assert!(IdFormat::Uuids.keeps_uuids() && !IdFormat::Uuids.keeps_refs());
    }

    #[test]
    fn an_option_without_its_value_is_an_error() {
        assert_eq!(
            parse(args(&["--socket"])),
            Err(ArgError::MissingValue("--socket"))
        );
        assert_eq!(
            parse(args(&["--id-format"])),
            Err(ArgError::MissingValue("--id-format"))
        );
    }

    #[test]
    fn the_first_positional_is_the_command_and_the_rest_are_arguments() {
        let parsed = parse(args(&["new-split", "right", "--json"])).unwrap();
        assert_eq!(parsed.command.as_deref(), Some("new-split"));
        assert_eq!(parsed.rest, vec!["right".to_owned()]);
    }

    #[test]
    fn an_explicit_socket_is_marked_explicit_so_it_is_never_rerouted() {
        let parsed = parse(args(&["--socket", r"\\.\pipe\cmux-dev", "ping"])).unwrap();
        let (name, source) = socket_source(&parsed, |_| None).unwrap();
        assert_eq!(name.as_deref(), Some(r"\\.\pipe\cmux-dev"));
        assert_eq!(source, cmux_control_pipe::Source::ExplicitFlag);
    }

    #[test]
    fn the_flag_beats_the_environment() {
        let parsed = parse(args(&["--socket", "fromflag", "ping"])).unwrap();
        let (name, _) = socket_source(&parsed, |_| Some("fromenv".into())).unwrap();
        assert_eq!(name.as_deref(), Some("fromflag"));
    }

    #[test]
    fn the_deprecated_alias_still_works_alone() {
        let parsed = parse(args(&["ping"])).unwrap();
        let (name, source) = socket_source(&parsed, |key| {
            (key == "CMUX_SOCKET").then(|| "legacy".to_owned())
        })
        .unwrap();
        assert_eq!(name.as_deref(), Some("legacy"));
        assert_eq!(source, cmux_control_pipe::Source::Environment);
    }

    #[test]
    fn conflicting_socket_variables_fail_before_any_request() {
        // Picking one would send the command to whichever app the other named — a failure that looks
        // like the command silently did nothing.
        let parsed = parse(args(&["ping"])).unwrap();
        let result = socket_source(&parsed, |key| match key {
            "CMUX_SOCKET_PATH" => Some("a".into()),
            "CMUX_SOCKET" => Some("b".into()),
            _ => None,
        });
        assert_eq!(
            result,
            Err(ArgError::ConflictingSocketEnvironment {
                canonical: "a".into(),
                deprecated: "b".into(),
            })
        );
        // And the message tells the user which to unset.
        assert!(result.unwrap_err().to_string().contains("Unset CMUX_SOCKET"));
    }

    #[test]
    fn identical_socket_variables_are_not_a_conflict() {
        let parsed = parse(args(&["ping"])).unwrap();
        let (name, _) = socket_source(&parsed, |_| Some("same".into())).unwrap();
        assert_eq!(name.as_deref(), Some("same"));
    }

    #[test]
    fn no_socket_configuration_means_implicit_discovery() {
        let parsed = parse(args(&["ping"])).unwrap();
        let (name, source) = socket_source(&parsed, |_| None).unwrap();
        assert_eq!(name, None);
        assert_eq!(source, cmux_control_pipe::Source::ImplicitDefault);
    }

    #[test]
    fn help_and_version_parse_without_a_command() {
        for flag in ["--help", "-h"] {
            assert!(parse(args(&[flag])).unwrap().help);
        }
        for flag in ["--version", "-v"] {
            assert!(parse(args(&[flag])).unwrap().version);
        }
        assert_eq!(parse(args(&[])).unwrap().command, None);
    }
}
