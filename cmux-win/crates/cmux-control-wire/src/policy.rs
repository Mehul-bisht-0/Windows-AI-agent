//! Execution-lane classification. Ports `ControlCommandExecutionPolicy.swift`.
//!
//! Every method carries an isolation intent: the dispatcher consults it to decide whether a call
//! runs on the UI thread or stays on a socket worker. Getting a method's lane wrong does not fail
//! loudly — it either blocks the UI (a worker method misrouted to the main lane) or races app state
//! (a main-actor method misrouted to a worker). So the classification is pinned against the
//! extracted contract rather than reimplemented from the method names.

use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

/// Where a control command executes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExecutionPolicy {
    /// Must run on the main actor — UI, window and workspace state.
    ///
    /// Subject to a 10 s deadline; past it the server replies `overloaded`.
    MainActor,
    /// Runs on a socket-worker thread: blocking or long-running work that must not occupy the UI.
    SocketWorker {
        /// Marks the pure, non-blocking probes that may *also* be invoked synchronously from the
        /// main thread.
        ///
        /// The promise a member makes is deadlock-freedom, not zero cost: its body contains no
        /// semaphore and no cross-thread wait. Bounded synchronous work still runs inline.
        main_thread_callable: bool,
    },
}

impl ExecutionPolicy {
    /// Whether the command runs on a socket worker.
    pub fn runs_on_socket_worker(self) -> bool {
        matches!(self, Self::SocketWorker { .. })
    }

    /// Whether the command may be invoked synchronously from the main thread.
    pub fn is_main_thread_callable(self) -> bool {
        matches!(
            self,
            Self::SocketWorker {
                main_thread_callable: true
            }
        )
    }

    /// Classify a v2 method.
    ///
    /// Two rules, in the Swift's order: a prefix match on one of [`WORKER_PREFIXES`], **or**
    /// membership in the extracted worker set. Everything else is main-actor.
    ///
    /// The prefix rule is what keeps a verb family in lockstep without enumerating it: `vm.*`,
    /// `remotes.*`, `aiAccounts.*` and `coderouter.*` all make blocking authenticated web calls, so
    /// a method added to any of them lands off the main actor automatically.
    pub fn for_method(method: &str) -> Self {
        let table = contract();
        if let Some(&callable) = table.v2_worker.get(method) {
            return Self::SocketWorker {
                main_thread_callable: callable,
            };
        }
        if WORKER_PREFIXES.iter().any(|p| method.starts_with(p)) {
            // A method in a worker-prefixed namespace that postdates the extraction. It cannot be in
            // the main-thread-callable set, which is an explicit enumeration.
            return Self::SocketWorker {
                main_thread_callable: false,
            };
        }
        Self::MainActor
    }

    /// Classify a v1 (space-delimited) command.
    ///
    /// The v2 prefix rules deliberately do **not** apply: they are v2 namespaces, and a v1 token
    /// that happens to contain a dot must not be routed off the main lane by accident.
    ///
    /// The dispatcher lowercases before dispatching, so this does too.
    pub fn for_v1_command(command: &str) -> Self {
        let table = contract();
        match table.v1_worker.get(&command.to_lowercase()) {
            Some(&callable) => Self::SocketWorker {
                main_thread_callable: callable,
            },
            None => Self::MainActor,
        }
    }
}

/// Methods whose result can be served from the last main-actor-published immutable snapshot.
///
/// Ports `ControlCommandExecutionPolicy+ReadPlane.swift`. A request may still fall back to a live
/// resolution when no entry for its exact params has been published yet — membership here is
/// permission to serve from a snapshot, not a promise that one exists.
pub const READ_SNAPSHOT_METHODS: &[&str] = &[
    "surface.list",
    "surface.current",
    "workspace.list",
    "workspace.current",
    "window.list",
    "window.current",
    "window.displays",
    "pane.list",
    "pane.surfaces",
    "system.identify",
    "system.tree",
    "system.top",
    "system.memory",
    "surface.read_text",
];

/// v1 and v2 polling names subject to a per-connection token bucket.
///
/// Note this is a **mixed** set: the bare names at the end (`list_windows`, `read_screen`, …) are v1
/// commands sharing the bucket with their v2 equivalents, because a client polling `read_screen` and
/// one polling `surface.read_text` cost the same. Mutating commands are never rate-limited — losing
/// a mutation to backpressure is worse than serving a hot reader.
pub const POLLING_METHODS: &[&str] = &[
    "system.top",
    "system.memory",
    "system.tree",
    "system.identify",
    "window.list",
    "window.current",
    "window.displays",
    "workspace.list",
    "workspace.current",
    "surface.list",
    "surface.current",
    "surface.read_text",
    "surface.read_selection",
    "pane.list",
    "pane.surfaces",
    "list_windows",
    "current_window",
    "list_workspaces",
    "current_workspace",
    "list_surfaces",
    "read_screen",
];

/// Whether a method belongs to the published read plane.
pub fn serves_from_published_read_snapshot(method: &str) -> bool {
    READ_SNAPSHOT_METHODS.contains(&method)
}

/// Whether a name is subject to the per-connection polling bucket.
pub fn is_polling_method(method: &str) -> bool {
    POLLING_METHODS.contains(&method)
}

/// Namespaces whose every method runs on a worker, by prefix match.
///
/// Note `aiAccounts` — namespaces are lowerCamelCase when multi-word, so this is not a typo and
/// must not be "corrected" to `ai_accounts`. Only *parameters* are snake_case.
pub const WORKER_PREFIXES: &[&str] = &["vm.", "remotes.", "aiAccounts.", "coderouter."];

/// The extracted contract tables.
struct Contract {
    /// method -> main_thread_callable
    v2_worker: HashMap<&'static str, bool>,
    /// command -> main_thread_callable
    v1_worker: HashMap<String, bool>,
    v2_all: HashSet<&'static str>,
    v2_namespaces: HashSet<&'static str>,
    v2_main_actor: usize,
    /// Methods `system.capabilities` advertises. A strict subset: `debug.*` probes are dispatched
    /// without being published.
    v2_advertised: HashSet<&'static str>,
}

/// `contracts/socket-methods.tsv` — 647 methods x {namespace, lane, main-thread-callable, advertised}.
const SOCKET_METHODS_TSV: &str = include_str!("../../../contracts/socket-methods.tsv");
/// `contracts/v1-commands.tsv` — the v1 worker-lane catalogue.
const V1_COMMANDS_TSV: &str = include_str!("../../../contracts/v1-commands.tsv");

fn contract() -> &'static Contract {
    static CONTRACT: OnceLock<Contract> = OnceLock::new();
    CONTRACT.get_or_init(|| {
        let mut v2_worker = HashMap::new();
        let mut v2_all = HashSet::new();
        let mut v2_namespaces = HashSet::new();
        let mut v2_advertised = HashSet::new();
        let mut v2_main_actor = 0usize;
        for line in SOCKET_METHODS_TSV.lines().skip(1) {
            if line.trim().is_empty() {
                continue;
            }
            let mut fields = line.split('\t');
            let (Some(method), Some(namespace), Some(lane), Some(callable), Some(advertised)) = (
                fields.next(),
                fields.next(),
                fields.next(),
                fields.next(),
                fields.next(),
            ) else {
                continue;
            };
            v2_all.insert(method);
            v2_namespaces.insert(namespace);
            if advertised == "yes" {
                v2_advertised.insert(method);
            }
            if lane == "socketWorker" {
                v2_worker.insert(method, callable == "yes");
            } else {
                v2_main_actor += 1;
            }
        }

        let mut v1_worker = HashMap::new();
        for line in V1_COMMANDS_TSV.lines().skip(1) {
            if line.trim().is_empty() {
                continue;
            }
            let mut fields = line.split('\t');
            let (Some(command), Some(_group), Some(_lane), Some(callable)) = (
                fields.next(),
                fields.next(),
                fields.next(),
                fields.next(),
            ) else {
                continue;
            };
            v1_worker.insert(command.to_lowercase(), callable == "yes");
        }

        Contract {
            v2_worker,
            v1_worker,
            v2_all,
            v2_namespaces,
            v2_main_actor,
            v2_advertised,
        }
    })
}

/// The size of the compatibility surface, as extracted.
///
/// Exposed so a caller — the `system.capabilities` handler, or a parity report — can state the
/// numbers rather than hard-coding them in two places.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ContractScale {
    /// Total v2 methods.
    pub methods: usize,
    /// Distinct namespaces.
    pub namespaces: usize,
    /// Methods on the socket-worker lane.
    pub socket_worker: usize,
    /// Methods on the main-actor lane.
    pub main_actor: usize,
    /// Worker-lane methods that are also main-thread-callable.
    pub main_thread_callable: usize,
    /// Distinct v1 worker-lane commands.
    pub v1_commands: usize,
    /// Methods `system.capabilities` advertises.
    pub advertised: usize,
}

/// The extracted contract's scale.
pub fn scale() -> ContractScale {
    let c = contract();
    ContractScale {
        methods: c.v2_all.len(),
        namespaces: c.v2_namespaces.len(),
        socket_worker: c.v2_worker.len(),
        main_actor: c.v2_main_actor,
        main_thread_callable: c.v2_worker.values().filter(|v| **v).count(),
        v1_commands: c.v1_worker.len(),
        advertised: c.v2_advertised.len(),
    }
}

/// Every v2 method in the extracted contract.
pub fn known_methods() -> impl Iterator<Item = &'static str> {
    contract().v2_all.iter().copied()
}

/// Whether a method appears in the extracted contract at all.
pub fn is_known_method(method: &str) -> bool {
    contract().v2_all.contains(method)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_extracted_contract_has_the_recorded_scale() {
        // These counts are the oracle `contracts/README.md` publishes. If `cmux-src` is updated and
        // the extractor re-run, this test is the first thing that tells us the surface moved.
        let s = scale();
        assert_eq!(s.methods, 647, "v2 method count");
        assert_eq!(s.namespaces, 40, "v2 namespace count");
        assert_eq!(s.socket_worker, 309, "socket-worker lane");
        assert_eq!(s.main_actor, 338, "main-actor lane");
        assert_eq!(s.advertised, 499, "methods system.capabilities publishes");
        assert_eq!(s.main_thread_callable, 27, "main-thread-callable probes");
        assert_eq!(
            s.socket_worker + s.main_actor,
            s.methods,
            "every method is on exactly one lane"
        );
    }

    #[test]
    fn the_v1_catalogue_is_distinct_and_complete() {
        // 52, not the 97 the README used to claim: the old extractor emitted one row per
        // (command, set) pair and `mainThreadCallableSocketWorkerV1Commands` is a SUBSET of the
        // worker set, so 46 commands were counted twice.
        assert_eq!(scale().v1_commands, 52, "distinct v1 worker-lane commands");
        assert_eq!(
            contract().v1_worker.values().filter(|v| **v).count(),
            47,
            "main-thread-callable v1 commands"
        );
    }

    #[test]
    fn screenshot_is_in_the_v1_worker_set() {
        // It reaches the worker set through the Swift's literal `.union(["ping", "screenshot"])`
        // rather than through a named group, so the extractor missed it entirely until that union
        // was added by hand. It waits on an async compositor; routing it to the main lane would
        // freeze the UI for the duration of a capture.
        assert!(ExecutionPolicy::for_v1_command("screenshot").runs_on_socket_worker());
        assert!(!ExecutionPolicy::for_v1_command("screenshot").is_main_thread_callable());
    }

    #[test]
    fn worker_prefixes_classify_a_whole_namespace() {
        for method in [
            "vm.list",
            "vm.something_added_next_year",
            "remotes.list",
            "aiAccounts.list",
            "coderouter.usage",
        ] {
            assert!(
                ExecutionPolicy::for_method(method).runs_on_socket_worker(),
                "{method} must stay off the main actor"
            );
        }
    }

    #[test]
    fn the_namespace_prefix_keeps_its_camel_case() {
        // `aiAccounts` is a real namespace. Snake-casing it here would silently route every
        // AI-account verb — each one a blocking authenticated HTTP call — onto the UI thread.
        assert!(WORKER_PREFIXES.contains(&"aiAccounts."));
        assert!(ExecutionPolicy::for_method("aiAccounts.list").runs_on_socket_worker());
        assert_eq!(
            ExecutionPolicy::for_method("ai_accounts.list"),
            ExecutionPolicy::MainActor,
            "the snake_case spelling is not a namespace and must not match"
        );
    }

    #[test]
    fn v1_does_not_inherit_the_v2_prefix_rules() {
        // A v1 token containing a dot must not be routed off the main lane by accident.
        assert_eq!(
            ExecutionPolicy::for_v1_command("vm.list"),
            ExecutionPolicy::MainActor
        );
    }

    #[test]
    fn v1_classification_is_case_insensitive() {
        // `processCommand` lowercases before dispatching.
        assert!(ExecutionPolicy::for_v1_command("REPORT_PWD").is_main_thread_callable());
        assert!(ExecutionPolicy::for_v1_command("Report_Pwd").is_main_thread_callable());
    }

    #[test]
    fn the_pure_probes_are_main_thread_callable() {
        for method in ["system.ping", "system.capabilities"] {
            assert!(
                ExecutionPolicy::for_method(method).is_main_thread_callable(),
                "{method}"
            );
        }
    }

    #[test]
    fn high_frequency_telemetry_stays_off_the_ui_thread() {
        // A performance contract, not an implementation detail: these fire on every shell prompt.
        for method in [
            "surface.report_pwd",
            "surface.report_git_branch",
            "surface.report_shell_state",
            "surface.report_tty",
            "surface.ports_kick",
        ] {
            let policy = ExecutionPolicy::for_method(method);
            assert!(policy.runs_on_socket_worker(), "{method}");
            assert!(policy.is_main_thread_callable(), "{method}");
        }
    }

    #[test]
    fn screen_reads_are_worker_lane_but_not_main_thread_callable() {
        // Deliberate, and documented in the Swift: `read_screen`/`surface.read_text` can format
        // multi-MB payloads. Running one inline on a main-thread caller defeats the off-main split,
        // which is the entire reason the lane exists.
        let v1 = ExecutionPolicy::for_v1_command("read_screen");
        assert!(v1.runs_on_socket_worker());
        assert!(
            !v1.is_main_thread_callable(),
            "read_screen must not be main-thread-callable"
        );
    }

    #[test]
    fn main_thread_callable_is_a_strict_subset_of_the_worker_lane() {
        // The Swift documents this invariant for both v1 and v2. A main-actor method can never be
        // "main-thread-callable" — the refinement only exists for worker-lane methods, which is why
        // it is an associated value rather than a separate table.
        for method in known_methods() {
            let policy = ExecutionPolicy::for_method(method);
            if policy.is_main_thread_callable() {
                assert!(policy.runs_on_socket_worker(), "{method}");
            }
        }
    }

    #[test]
    fn every_read_snapshot_method_is_also_a_polling_method() {
        // Not an accident: a method cheap enough to serve from a snapshot is exactly the kind a
        // client will poll in a loop. The reverse does not hold — `surface.read_selection` and
        // `read_screen` are polled but cannot be snapshotted.
        for method in READ_SNAPSHOT_METHODS {
            assert!(is_polling_method(method), "{method}");
        }
        assert!(is_polling_method("surface.read_selection"));
        assert!(!serves_from_published_read_snapshot("surface.read_selection"));
    }

    #[test]
    fn the_polling_set_mixes_v1_and_v2_names() {
        // One bucket covers both spellings of the same read, so a client cannot double its polling
        // budget by alternating between `read_screen` and `surface.read_text`.
        assert!(is_polling_method("read_screen"));
        assert!(is_polling_method("surface.read_text"));
        assert!(is_polling_method("list_windows"));
        assert!(is_polling_method("window.list"));
    }

    #[test]
    fn mutations_are_never_rate_limited() {
        // Dropping a mutation to backpressure is worse than serving a hot reader: the caller cannot
        // tell a refused split from a failed one.
        for method in [
            "surface.split",
            "surface.send_text",
            "window.create",
            "workspace.create",
            "pane.close",
        ] {
            assert!(!is_polling_method(method), "{method} must not be limited");
        }
    }

    #[test]
    fn every_polling_v2_method_is_a_real_method() {
        // Guards against a typo in the set silently exempting a method from the bucket forever.
        for method in POLLING_METHODS.iter().filter(|m| m.contains('.')) {
            assert!(is_known_method(method), "{method} is not in the contract");
        }
    }

    #[test]
    fn an_unknown_method_defaults_to_the_main_actor() {
        assert_eq!(
            ExecutionPolicy::for_method("nonsense.method"),
            ExecutionPolicy::MainActor
        );
        assert_eq!(ExecutionPolicy::for_method(""), ExecutionPolicy::MainActor);
        assert!(!is_known_method("nonsense.method"));
        assert!(is_known_method("system.ping"));
    }

    #[test]
    fn the_biggest_namespaces_match_the_published_breakdown() {
        // From `contracts/README.md`. `mobile` is the one the study docs got wrong (~38 vs 87), so
        // it is worth pinning that the extraction, not the prose, is the oracle.
        let counts = |ns: &str| {
            SOCKET_METHODS_TSV
                .lines()
                .skip(1)
                .filter(|l| l.split('\t').nth(1) == Some(ns))
                .count()
        };
        assert_eq!(counts("browser"), 104);
        assert_eq!(counts("mobile"), 85);
        assert_eq!(counts("vm"), 73);
        assert_eq!(counts("workspace"), 66);
        assert_eq!(counts("simulator"), 29);
    }
}
