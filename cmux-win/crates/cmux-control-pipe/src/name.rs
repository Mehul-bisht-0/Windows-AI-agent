//! Pipe names, and the ordered discovery that replaces `CLISocketPathResolver`'s path candidates.
//!
//! Ports `SocketPathVariant.swift` and the candidate-ordering half of `CLI/CLISocketPathResolver.swift`.
//!
//! The challenger in [ADR 0005](../../../../cmux-port/DECISIONS/0005-control-socket-transport.md) was
//! right that most of that 548-line file is transport-independent: it decides **which name to try**,
//! in what order, and only three leaf seams ever touch the filesystem. This module is the
//! transport-independent part; the probe is injected, so the whole ordering is testable without
//! opening anything.

use std::collections::BTreeSet;

/// A flavour of the app. Each runs side by side with an isolated control socket.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Variant {
    /// The shipping release build.
    Stable,
    /// A nightly build, optionally tag-scoped.
    Nightly(Option<String>),
    /// A release-candidate build, optionally tag-scoped.
    Rc(Option<String>),
    /// A staging build, optionally tag-scoped.
    Staging(Option<String>),
    /// A local debug/dev build, optionally tag-scoped.
    Dev(Option<String>),
}

/// The Win32 pipe-name prefix.
pub const PIPE_PREFIX: &str = r"\\.\pipe\";

/// Characters permitted in a tag slug: letters, digits, `-`, `_`.
///
/// `.` is excluded deliberately, exactly as in the Swift — it could form `..`. A slug is embedded
/// directly into a pipe name and a marker file name, and neither may be escapable.
fn sanitized_slug(slug: Option<&str>) -> Option<String> {
    let slug = slug?;
    let filtered: String = slug
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .collect();
    (!filtered.is_empty()).then_some(filtered)
}

impl Variant {
    /// The pipe name for this variant, without the `\\.\pipe\` prefix.
    pub fn pipe_stem(&self) -> String {
        let (base, slug) = match self {
            Variant::Stable => return "cmux".to_owned(),
            Variant::Nightly(s) => ("cmux-nightly", s),
            Variant::Rc(s) => ("cmux-rc", s),
            Variant::Staging(s) => ("cmux-staging", s),
            Variant::Dev(s) => ("cmux-dev", s),
        };
        match sanitized_slug(slug.as_deref()) {
            Some(slug) => format!("{base}-{slug}"),
            None => base.to_owned(),
        }
    }

    /// The full `\\.\pipe\…` name.
    pub fn pipe_name(&self) -> String {
        format!("{PIPE_PREFIX}{}", self.pipe_stem())
    }

    /// The marker file name recording this variant's last pipe name.
    ///
    /// Unchanged from macOS: the marker is an ordinary file, and the reader never inspects the
    /// *content's* syntax — only the file's size and ownership — so it carries a pipe name as
    /// happily as it carried a socket path.
    pub fn marker_file_name(&self) -> String {
        let (base, slug) = match self {
            Variant::Stable => return "last-socket-path".to_owned(),
            Variant::Nightly(s) => ("nightly", s),
            Variant::Rc(s) => ("rc", s),
            Variant::Staging(s) => ("staging", s),
            Variant::Dev(s) => ("dev", s),
        };
        match sanitized_slug(slug.as_deref()) {
            Some(slug) => format!("{base}-{slug}-last-socket-path"),
            None => format!("{base}-last-socket-path"),
        }
    }

    /// Whether this is a local debug/dev build.
    pub fn is_dev(&self) -> bool {
        matches!(self, Variant::Dev(_))
    }
}

/// Where a requested name came from. Governs whether discovery may reroute.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// `--socket` on the command line.
    ExplicitFlag,
    /// `CMUX_SOCKET_PATH` in the environment.
    Environment,
    /// Nothing was specified; discovery picks.
    ImplicitDefault,
}

/// Normalise whatever `--socket` / `CMUX_SOCKET_PATH` was given into a pipe name.
///
/// Both still take a string, so the documented flag and environment variable keep working. A value
/// that is already a `\\.\pipe\…` name is passed through; anything else — including a Unix-style
/// socket path a script carried over from macOS — is reduced to its final component and used as the
/// pipe stem, so `~/.local/state/cmux/cmux.sock` lands on `\\.\pipe\cmux`.
pub fn normalize_requested(requested: &str) -> Option<String> {
    let trimmed = requested.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(stem) = strip_pipe_prefix(trimmed) {
        return (!stem.is_empty() && !stem.contains('\\')).then(|| format!("{PIPE_PREFIX}{stem}"));
    }
    let leaf = trimmed
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(trimmed)
        .trim_end_matches(".sock");
    (!leaf.is_empty()).then(|| format!("{PIPE_PREFIX}{leaf}"))
}

/// Strip a pipe prefix, case-insensitively, returning the stem.
///
/// Deliberately tolerant of **mangled** prefixes. Git Bash and MSYS2 — the shells a large share of
/// Windows developers actually use — rewrite path-shaped arguments, and they collapse `\\` to `\`
/// *even inside single quotes*. So `cmux --socket '\\.\pipe\cmux'` arrives at `main` as
/// `\.\pipe\cmux`. Rejecting that would make the documented invocation fail for exactly the users
/// most likely to type it, with an error that blames the pipe rather than the shell.
///
/// Forward slashes are accepted for the same reason: MSYS also converts `\` to `/`.
fn strip_pipe_prefix(value: &str) -> Option<&str> {
    let lower = value.to_ascii_lowercase().replace('/', "\\");
    for prefix in [
        r"\\.\pipe\",  // canonical
        r"\\?\pipe\",  // the \\?\ device form
        r"\.\pipe\",   // Git Bash collapsed the leading pair
        r"\?\pipe\",
        r".\pipe\",    // both leading backslashes gone
        r"\pipe\",
        r"pipe\",
    ] {
        if lower.starts_with(prefix) {
            return Some(&value[prefix.len()..]);
        }
    }
    None
}

/// The ordered candidates to try, and which one answered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resolution {
    /// Where the request came from.
    pub source: Source,
    /// The name the caller asked for.
    pub requested: String,
    /// Every candidate, in the order they were tried.
    pub candidates: Vec<String>,
    /// The first candidate that answered, if any.
    pub selected: Option<String>,
}

impl Resolution {
    /// Whether resolution may proceed to the client.
    ///
    /// An explicit name is never probed: its identity is pinned, and the client's own error must
    /// report the name the caller actually asked for.
    pub fn has_live_socket(&self) -> bool {
        self.source != Source::ImplicitDefault || self.selected.is_some()
    }

    /// Whether discovery selected a *different pipe* than the one asked for.
    ///
    /// Compares against the **normalised** request, not the raw one: rewriting
    /// `\.\pipe\cmux` into its canonical spelling is not a reroute, and reporting it as one
    /// produced a spurious "default socket is unavailable" notice on every Git Bash invocation.
    pub fn did_reroute(&self) -> bool {
        let Some(selected) = self.selected.as_ref() else {
            return false;
        };
        let normalized =
            normalize_requested(&self.requested).unwrap_or_else(|| self.requested.clone());
        !names_match(selected, &normalized)
    }

    /// The user-facing diagnostic for a failed implicit discovery.
    pub fn failure_message(&self) -> String {
        let mut message = String::from("No live cmux socket found. Tried:");
        for candidate in &self.candidates {
            message.push_str("\n  ");
            message.push_str(candidate);
        }
        message
    }

    /// The notice explaining a deterministic reroute.
    pub fn reroute_notice(&self) -> Option<String> {
        let selected = self.selected.as_ref()?;
        self.did_reroute().then(|| {
            format!(
                "cmux: default socket {} is unavailable; using {selected}.",
                self.requested
            )
        })
    }
}

/// Pipe names are case-insensitive, like the rest of the Win32 object namespace.
///
/// This replaces the Swift's `pathsMatch`, which had to reconcile `/tmp` with `/private/tmp` as well
/// as case. The `/private/tmp` half has no Windows analogue and is dropped.
pub fn names_match(lhs: &str, rhs: &str) -> bool {
    lhs.eq_ignore_ascii_case(rhs)
}

/// Resolve a pipe name using one ordered, liveness-aware discovery pass.
///
/// `markers` supplies the contents of the marker files, in the order they should be consulted.
/// `can_connect` is the injected probe.
///
/// Explicit flag and environment names are returned verbatim and are **never** probed or rerouted.
/// Implicit discovery only selects after the probe succeeds, so a stale name is never handed on.
pub fn resolve(
    requested: &str,
    source: Source,
    variant: &Variant,
    markers: &[String],
    can_connect: impl Fn(&str) -> bool,
) -> Resolution {
    if source != Source::ImplicitDefault {
        // Explicit names are never **probed or rerouted** — but they are still *normalised*.
        // Normalising the form is not rerouting: `--socket ~/.local/state/cmux/cmux.sock` and a
        // Git-Bash-mangled `\.\pipe\cmux` both have to reach the pipe the user meant, and neither is
        // a different target. Only discovery is suppressed.
        let normalized = normalize_requested(requested).unwrap_or_else(|| requested.to_owned());
        return Resolution {
            source,
            requested: requested.to_owned(),
            candidates: vec![normalized.clone()],
            selected: Some(normalized),
        };
    }

    let mut candidates = Vec::new();
    let mut push = |value: String| {
        // Dedupe case-insensitively while preserving first-seen order.
        if !value.is_empty() && !candidates.iter().any(|c: &String| names_match(c, &value)) {
            candidates.push(value);
        }
    };

    // 1. This variant's own pipe first. For a tagged dev build that is the tag-specific pipe.
    push(variant.pipe_name());
    // 2. The stable pipe, so a dead dev socket does not strand an ambient command.
    push(Variant::Stable.pipe_name());
    // 3. Markers are an ordered list, not a single pointer: two can disagree after a reload.
    for marker in markers {
        if let Some(name) = normalize_requested(marker) {
            push(name);
        }
    }
    // 4. The caller's own implicit name, tried but never displacing this variant's pipe.
    if let Some(name) = normalize_requested(requested) {
        push(name);
    }

    let selected = candidates.iter().find(|c| can_connect(c)).cloned();
    Resolution {
        source,
        requested: requested.to_owned(),
        candidates,
        selected,
    }
}

/// Whether a stem is a legal pipe name component.
///
/// Win32 allows up to 256 characters after `\\.\pipe\` and forbids a backslash.
pub fn is_valid_stem(stem: &str) -> bool {
    !stem.is_empty() && stem.len() <= 256 && !stem.contains('\\')
}

/// Every variant's pipe name, for diagnostics.
pub fn all_default_names() -> Vec<String> {
    let variants = [
        Variant::Stable,
        Variant::Nightly(None),
        Variant::Rc(None),
        Variant::Staging(None),
        Variant::Dev(None),
    ];
    variants
        .iter()
        .map(Variant::pipe_name)
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const DEAD: fn(&str) -> bool = |_| false;
    const ALIVE: fn(&str) -> bool = |_| true;

    #[test]
    fn each_variant_gets_its_own_pipe() {
        assert_eq!(Variant::Stable.pipe_name(), r"\\.\pipe\cmux");
        assert_eq!(Variant::Nightly(None).pipe_name(), r"\\.\pipe\cmux-nightly");
        assert_eq!(Variant::Rc(None).pipe_name(), r"\\.\pipe\cmux-rc");
        assert_eq!(Variant::Staging(None).pipe_name(), r"\\.\pipe\cmux-staging");
        assert_eq!(Variant::Dev(None).pipe_name(), r"\\.\pipe\cmux-dev");
        assert_eq!(all_default_names().len(), 5, "no two variants may collide");
    }

    #[test]
    fn a_tag_slug_scopes_the_pipe() {
        assert_eq!(
            Variant::Dev(Some("my-tag".into())).pipe_name(),
            r"\\.\pipe\cmux-dev-my-tag"
        );
    }

    #[test]
    fn a_slug_cannot_escape_the_namespace() {
        // The security-relevant one, ported verbatim from the Swift. `.` is dropped so `..` cannot
        // form, and a separator cannot be smuggled into the pipe name.
        for hostile in ["../other", "..", "a/b", r"a\b", "...", "/", "a.b"] {
            let name = Variant::Dev(Some(hostile.into())).pipe_name();
            assert!(!name.contains(".."), "{hostile} -> {name}");
            assert!(!name.contains('/'), "{hostile} -> {name}");
            let stem = name.strip_prefix(PIPE_PREFIX).unwrap();
            assert!(is_valid_stem(stem), "{hostile} -> {name}");
        }
        // `a/b` keeps only the safe characters.
        assert_eq!(
            Variant::Dev(Some("a/b".into())).pipe_name(),
            r"\\.\pipe\cmux-dev-ab"
        );
        // Nothing safe left: fall back to the unscoped name rather than a trailing dash.
        assert_eq!(
            Variant::Dev(Some("...".into())).pipe_name(),
            r"\\.\pipe\cmux-dev"
        );
        assert_eq!(Variant::Dev(Some(String::new())).pipe_name(), r"\\.\pipe\cmux-dev");
    }

    #[test]
    fn marker_file_names_are_unchanged_from_macos() {
        // Deliberately still "…-last-socket-path": the marker is an ordinary file whose contents the
        // reader never parses, so renaming it would break nothing except cross-checking against the
        // macOS source.
        assert_eq!(Variant::Stable.marker_file_name(), "last-socket-path");
        assert_eq!(Variant::Nightly(None).marker_file_name(), "nightly-last-socket-path");
        assert_eq!(
            Variant::Dev(Some("t1".into())).marker_file_name(),
            "dev-t1-last-socket-path"
        );
        assert_eq!(
            Variant::Dev(Some("../x".into())).marker_file_name(),
            "dev-x-last-socket-path",
            "a marker file name must not be escapable either"
        );
    }

    #[test]
    fn a_macos_socket_path_normalizes_onto_the_matching_pipe() {
        // A script carried over from macOS keeps working: `--socket ~/.local/state/cmux/cmux.sock`
        // reaches `\\.\pipe\cmux` rather than failing with a confusing path error.
        assert_eq!(
            normalize_requested("/home/me/.local/state/cmux/cmux.sock").as_deref(),
            Some(r"\\.\pipe\cmux")
        );
        assert_eq!(
            normalize_requested("/tmp/cmux-nightly.sock").as_deref(),
            Some(r"\\.\pipe\cmux-nightly")
        );
    }

    #[test]
    fn an_explicit_pipe_name_passes_through() {
        assert_eq!(
            normalize_requested(r"\\.\pipe\cmux-dev").as_deref(),
            Some(r"\\.\pipe\cmux-dev")
        );
        // The prefix is matched case-insensitively, like the Win32 namespace itself.
        assert_eq!(
            normalize_requested(r"\\.\PIPE\cmux").as_deref(),
            Some(r"\\.\pipe\cmux")
        );
        assert_eq!(
            normalize_requested(r"\\?\pipe\cmux").as_deref(),
            Some(r"\\.\pipe\cmux")
        );
    }

    #[test]
    fn a_git_bash_mangled_prefix_still_resolves() {
        // Git Bash and MSYS2 collapse `\\` to `\` even inside single quotes, so the documented
        // `cmux --socket '\\.\pipe\cmux'` arrives as `\.\pipe\cmux`. Rejecting it would fail for the
        // shell most Windows developers use, with an error blaming the pipe rather than the shell.
        for mangled in [
            r"\.\pipe\cmux",
            r".\pipe\cmux",
            r"\pipe\cmux",
            r"pipe\cmux",
            "//./pipe/cmux",
            "/./pipe/cmux",
        ] {
            assert_eq!(
                normalize_requested(mangled).as_deref(),
                Some(r"\\.\pipe\cmux"),
                "{mangled}"
            );
        }
    }

    #[test]
    fn an_explicit_name_is_normalized_but_still_never_rerouted() {
        // Normalising the form is not rerouting: the target is the same pipe either way. Only
        // discovery — trying a *different* name — is suppressed for an explicit source.
        let resolution = resolve(
            r"\.\pipe\cmux-dev",
            Source::ExplicitFlag,
            &Variant::Stable,
            &[],
            DEAD,
        );
        assert_eq!(resolution.selected.as_deref(), Some(r"\\.\pipe\cmux-dev"));
        assert_eq!(resolution.candidates.len(), 1, "no discovery for an explicit name");
        assert!(resolution.has_live_socket());
    }

    #[test]
    fn a_pipe_name_with_a_nested_backslash_is_refused() {
        // `\\.\pipe\a\b` is not a valid single pipe; accepting it would produce a name that silently
        // never matches a server.
        assert_eq!(normalize_requested(r"\\.\pipe\a\b"), None);
        assert_eq!(normalize_requested(r"\\.\pipe\"), None);
        assert_eq!(normalize_requested("   "), None);
        assert_eq!(normalize_requested(""), None);
    }

    #[test]
    fn an_explicit_name_is_never_probed_or_rerouted() {
        // Its identity is pinned. Probing it would let discovery silently send a script's traffic to
        // a different app than the one it named.
        for source in [Source::ExplicitFlag, Source::Environment] {
            let resolution = resolve(
                r"\\.\pipe\cmux-dev",
                source,
                &Variant::Stable,
                &[],
                DEAD, // even though nothing is listening
            );
            assert_eq!(resolution.selected.as_deref(), Some(r"\\.\pipe\cmux-dev"));
            assert_eq!(resolution.candidates.len(), 1);
            assert!(resolution.has_live_socket());
            assert!(!resolution.did_reroute());
        }
    }

    #[test]
    fn implicit_discovery_tries_this_variant_first_then_stable() {
        let resolution = resolve(
            r"\\.\pipe\cmux-dev",
            Source::ImplicitDefault,
            &Variant::Dev(None),
            &[],
            DEAD,
        );
        assert_eq!(
            resolution.candidates,
            vec![r"\\.\pipe\cmux-dev".to_owned(), r"\\.\pipe\cmux".to_owned()]
        );
        assert_eq!(resolution.selected, None);
        assert!(!resolution.has_live_socket());
    }

    #[test]
    fn normalizing_a_name_is_not_a_reroute() {
        // Otherwise every Git Bash invocation printed "default socket is unavailable; using …" while
        // succeeding against the pipe the user actually named.
        let resolution = resolve(
            r"\.\pipe\cmux",
            Source::ExplicitFlag,
            &Variant::Stable,
            &[],
            ALIVE,
        );
        assert_eq!(resolution.selected.as_deref(), Some(r"\\.\pipe\cmux"));
        assert!(!resolution.did_reroute(), "mere normalisation is not a reroute");
        assert_eq!(resolution.reroute_notice(), None);
    }

    #[test]
    fn a_dead_dev_pipe_falls_back_to_stable() {
        // The scenario the fallback exists for: an ambient `cmux notify` from a dev-tagged shell
        // must not be stranded because that dev build has exited.
        let resolution = resolve(
            r"\\.\pipe\cmux-dev",
            Source::ImplicitDefault,
            &Variant::Dev(None),
            &[],
            |name| name == r"\\.\pipe\cmux",
        );
        assert_eq!(resolution.selected.as_deref(), Some(r"\\.\pipe\cmux"));
        assert!(resolution.did_reroute());
        assert!(resolution
            .reroute_notice()
            .unwrap()
            .contains(r"\\.\pipe\cmux"));
    }

    #[test]
    fn markers_are_consulted_in_order_after_the_defaults() {
        let resolution = resolve(
            r"\\.\pipe\cmux",
            Source::ImplicitDefault,
            &Variant::Stable,
            &["/tmp/cmux-rc.sock".into(), r"\\.\pipe\cmux-staging".into()],
            DEAD,
        );
        assert_eq!(
            resolution.candidates,
            vec![
                r"\\.\pipe\cmux".to_owned(),
                r"\\.\pipe\cmux-rc".to_owned(),
                r"\\.\pipe\cmux-staging".to_owned(),
            ]
        );
    }

    #[test]
    fn candidates_are_deduped_case_insensitively() {
        let resolution = resolve(
            r"\\.\pipe\CMUX",
            Source::ImplicitDefault,
            &Variant::Stable,
            &[r"\\.\pipe\cmux".into()],
            DEAD,
        );
        assert_eq!(resolution.candidates, vec![r"\\.\pipe\cmux".to_owned()]);
    }

    #[test]
    fn the_first_live_candidate_wins() {
        let resolution = resolve(
            r"\\.\pipe\cmux",
            Source::ImplicitDefault,
            &Variant::Stable,
            &[],
            ALIVE,
        );
        assert_eq!(resolution.selected.as_deref(), Some(r"\\.\pipe\cmux"));
        assert!(!resolution.did_reroute());
        assert_eq!(resolution.reroute_notice(), None);
    }

    #[test]
    fn the_failure_message_lists_every_candidate_tried() {
        // The user has to be able to see what was attempted; "no socket found" alone is unactionable.
        let resolution = resolve(
            r"\\.\pipe\cmux-dev",
            Source::ImplicitDefault,
            &Variant::Dev(None),
            &[],
            DEAD,
        );
        let message = resolution.failure_message();
        assert!(message.starts_with("No live cmux socket found. Tried:"));
        for candidate in &resolution.candidates {
            assert!(message.contains(candidate.as_str()), "{message}");
        }
    }

    #[test]
    fn stem_validity_tracks_the_win32_limit() {
        assert!(is_valid_stem("cmux"));
        assert!(is_valid_stem(&"a".repeat(256)));
        assert!(!is_valid_stem(&"a".repeat(257)));
        assert!(!is_valid_stem(""));
        assert!(!is_valid_stem(r"a\b"));
    }
}
