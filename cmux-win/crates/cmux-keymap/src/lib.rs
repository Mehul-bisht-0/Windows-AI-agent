//! Keyboard bindings for cmux-win, and the rules that produced them.
//!
//! [ADR 0003](../../../cmux-port/DECISIONS/0003-split-tree.md) binding condition 8: the split
//! shortcut and `surface.split` must converge on one code path, which cannot be built before
//! deciding what `Ctrl+D` does.
//!
//! ## The problem
//!
//! macOS gives an app a private modifier. ⌘ is the application namespace, ⌃ belongs to the terminal,
//! and ⌃⌘ is a third namespace cmux uses for embedded content (browser, markdown, canvas). Windows
//! has **two** chord modifiers for three jobs. Mapping ⌘→Ctrl and ⌃→Ctrl collapses two distinct
//! namespaces onto one and produces **23 port-induced collisions** (see
//! `cmux-win/contracts/summary.json`).
//!
//! ## The rule
//!
//! > **Plain `Ctrl+<key>` belongs to the shell.**
//!
//! This is the defining difference from macOS, and it is not negotiable: `Ctrl+C` is interrupt,
//! `Ctrl+D` is EOF, `Ctrl+Z` suspends, `Ctrl+R` is reverse-search. A terminal that swallows them is
//! broken no matter how good its splits are. Every Windows terminal emulator reaches the same
//! conclusion — Windows Terminal puts its own commands on `Ctrl+Shift+…` and `Alt+Shift+…` for
//! exactly this reason.
//!
//! So:
//!
//! | macOS | Windows | Rationale |
//! |---|---|---|
//! | `⌘X` (app command) | `Ctrl+Shift+X` | The app namespace moves aside |
//! | `⌃⌘X` (embedded content) | `Ctrl+Alt+X` | A third namespace needs the third modifier combination |
//! | `⌃X` alone (readline/emacs) | **unbound** | Passes through to the shell, which is where it was already going on macOS |
//! | splits | `Alt+Shift+…` | Windows Terminal's family; users have it in muscle memory |
//!
//! Context-scoped actions (a binding that only applies when a diff viewer or simulator pane has
//! focus) are **not** collisions — macOS already resolved those by focus, and so do we.

use std::collections::BTreeMap;

/// A chord modifier.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Modifier {
    Ctrl,
    Alt,
    Shift,
}

/// A resolved Windows binding.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Chord {
    /// Sorted, deduplicated.
    pub mods: Vec<Modifier>,
    /// `"D"`, `"F5"`, `"["`, `"1..9"` — matched case-insensitively.
    pub key: String,
}

impl Chord {
    pub fn new(mods: &[Modifier], key: &str) -> Self {
        let mut mods = mods.to_vec();
        mods.sort_unstable();
        mods.dedup();
        Self {
            mods,
            key: key.to_string(),
        }
    }

    /// True when this is a bare `Ctrl+<key>` with no other modifier.
    ///
    /// The predicate the whole keymap is built around: these belong to the shell.
    pub fn is_bare_ctrl(&self) -> bool {
        self.mods == [Modifier::Ctrl]
    }

    pub fn display(&self) -> String {
        let mut parts: Vec<&str> = self
            .mods
            .iter()
            .map(|m| match m {
                Modifier::Ctrl => "Ctrl",
                Modifier::Alt => "Alt",
                Modifier::Shift => "Shift",
            })
            .collect();
        parts.push(&self.key);
        parts.join("+")
    }
}

/// Why an action is bound where it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rationale {
    /// `⌘X` → `Ctrl+Shift+X`.
    AppNamespace,
    /// `⌃⌘X` → `Ctrl+Alt+X`.
    ContentNamespace,
    /// Adopted from Windows Terminal rather than transliterated.
    WindowsConvention,
    /// Identical on both platforms (function keys, navigation).
    Unchanged,
    /// Deliberately left to the shell.
    ReservedForShell,
}

/// One action's Windows binding.
#[derive(Debug, Clone)]
pub struct Binding {
    pub action: &'static str,
    /// `None` means deliberately unbound — see [`Rationale::ReservedForShell`].
    pub chord: Option<Chord>,
    pub rationale: Rationale,
    /// Focus context, when the binding only applies there. Context-scoped bindings may share a chord.
    pub context: Option<&'static str>,
}

fn ctrl_shift(key: &str) -> Option<Chord> {
    Some(Chord::new(&[Modifier::Ctrl, Modifier::Shift], key))
}

fn ctrl_alt(key: &str) -> Option<Chord> {
    Some(Chord::new(&[Modifier::Ctrl, Modifier::Alt], key))
}

fn alt_shift(key: &str) -> Option<Chord> {
    Some(Chord::new(&[Modifier::Alt, Modifier::Shift], key))
}

fn ctrl(key: &str) -> Option<Chord> {
    Some(Chord::new(&[Modifier::Ctrl], key))
}

/// The resolved bindings for every action that collided, plus the split family.
///
/// Not the full 142-binding registry — only the actions this sprint must decide. The rest are
/// transliterated mechanically (⌘→Ctrl) because they never collided.
pub fn resolved_bindings() -> Vec<Binding> {
    use Rationale::*;
    vec![
        // ---- splits: Windows Terminal's family, not a transliteration ----
        Binding {
            action: "splitRight",
            // macOS ⌘D. Windows Terminal uses Alt+Shift+= for a vertical divider (panes side by
            // side). Ctrl+D is NOT available: it is EOF.
            chord: alt_shift("="),
            rationale: WindowsConvention,
            context: None,
        },
        Binding {
            action: "splitDown",
            // macOS ⌘⇧D. Windows Terminal: Alt+Shift+- splits horizontally (panes stacked).
            chord: alt_shift("-"),
            rationale: WindowsConvention,
            context: None,
        },
        Binding {
            action: "splitBrowserRight",
            chord: alt_shift("B"),
            rationale: WindowsConvention,
            context: None,
        },
        Binding {
            action: "newPaneAutoLayout",
            chord: alt_shift("D"),
            rationale: WindowsConvention,
            context: None,
        },
        // ---- readline keys: handed back to the shell ----
        Binding {
            action: "diffViewerScrollHalfPageDown",
            chord: ctrl("D"),
            rationale: ReservedForShell,
            context: Some("diffViewer"),
        },
        Binding {
            action: "diffViewerScrollHalfPageUp",
            chord: ctrl("U"),
            rationale: ReservedForShell,
            context: Some("diffViewer"),
        },
        Binding {
            action: "diffViewerScrollDownEmacs",
            chord: ctrl("N"),
            rationale: ReservedForShell,
            context: Some("diffViewer"),
        },
        Binding {
            action: "diffViewerScrollUpEmacs",
            chord: ctrl("P"),
            rationale: ReservedForShell,
            context: Some("diffViewer"),
        },
        Binding {
            action: "commandPaletteNext",
            chord: ctrl("N"),
            rationale: ReservedForShell,
            context: Some("commandPalette"),
        },
        Binding {
            action: "commandPalettePrevious",
            chord: ctrl("P"),
            rationale: ReservedForShell,
            context: Some("commandPalette"),
        },
        // ---- app namespace: ⌘X -> Ctrl+Shift+X ----
        Binding {
            // macOS ⌘N. Study 02 §1 lists ⌘N as **New workspace**, not a tab — the action id is
            // historical. Ctrl+Shift+N matches Windows Terminal's "new window".
            action: "newTab",
            chord: ctrl_shift("N"),
            rationale: WindowsConvention,
            context: None,
        },
        Binding {
            action: "newSurface",
            chord: ctrl_shift("T"),
            rationale: AppNamespace,
            context: None,
        },
        Binding {
            action: "closeTab",
            chord: ctrl_shift("W"),
            rationale: AppNamespace,
            context: None,
        },
        Binding {
            action: "closeWindow",
            chord: ctrl_shift("Q"),
            rationale: AppNamespace,
            context: None,
        },
        Binding {
            action: "goToWorkspace",
            chord: ctrl_shift("P"),
            rationale: AppNamespace,
            context: None,
        },
        Binding {
            action: "find",
            chord: ctrl_shift("F"),
            rationale: AppNamespace,
            context: None,
        },
        Binding {
            action: "findNext",
            chord: Some(Chord::new(&[], "F3")),
            rationale: WindowsConvention,
            context: None,
        },
        Binding {
            action: "toggleFullScreen",
            chord: Some(Chord::new(&[], "F11")),
            rationale: WindowsConvention,
            context: None,
        },
        Binding {
            action: "renameTab",
            chord: Some(Chord::new(&[], "F2")),
            rationale: WindowsConvention,
            context: None,
        },
        Binding {
            action: "openFolder",
            chord: ctrl_shift("O"),
            rationale: AppNamespace,
            context: None,
        },
        Binding {
            action: "saveLayoutTemplate",
            chord: ctrl_shift("S"),
            rationale: AppNamespace,
            context: None,
        },
        Binding {
            action: "newWorkspaceGroup",
            chord: ctrl_shift("G"),
            rationale: AppNamespace,
            context: None,
        },
        Binding {
            action: "newLocalWorkspace",
            // macOS ⌥⌘N. Ctrl+Shift+N is claimed by Explorer, so it is avoided deliberately.
            chord: ctrl_alt("N"),
            rationale: WindowsConvention,
            context: None,
        },
        Binding {
            action: "newBrowserWorkspace",
            chord: ctrl_alt("B"),
            rationale: ContentNamespace,
            context: None,
        },
        Binding {
            action: "nextSurface",
            chord: ctrl_shift("]"),
            rationale: AppNamespace,
            context: None,
        },
        Binding {
            action: "prevSurface",
            chord: ctrl_shift("["),
            rationale: AppNamespace,
            context: None,
        },
        Binding {
            // macOS ⌃⌘⇧] — content namespace plus shift, so all three modifiers.
            action: "moveSurfaceToNextPane",
            chord: Some(Chord::new(
                &[Modifier::Ctrl, Modifier::Alt, Modifier::Shift],
                "]",
            )),
            rationale: ContentNamespace,
            context: None,
        },
        Binding {
            action: "moveSurfaceToPreviousPane",
            chord: Some(Chord::new(
                &[Modifier::Ctrl, Modifier::Alt, Modifier::Shift],
                "[",
            )),
            rationale: ContentNamespace,
            context: None,
        },
        Binding {
            action: "selectWorkspaceByNumber",
            chord: ctrl_shift("1..9"),
            rationale: AppNamespace,
            context: None,
        },
        Binding {
            action: "selectSurfaceByNumber",
            chord: ctrl_alt("1..9"),
            rationale: ContentNamespace,
            context: None,
        },
        // ---- embedded content: ⌃⌘X -> Ctrl+Alt+X ----
        Binding {
            action: "browserZoomIn",
            chord: ctrl_alt("="),
            rationale: ContentNamespace,
            context: None,
        },
        Binding {
            action: "browserZoomOut",
            chord: ctrl_alt("-"),
            rationale: ContentNamespace,
            context: None,
        },
        Binding {
            action: "browserZoomReset",
            chord: ctrl_alt("0"),
            rationale: ContentNamespace,
            context: None,
        },
        Binding {
            action: "browserReload",
            chord: ctrl_alt("R"),
            rationale: ContentNamespace,
            context: None,
        },
        Binding {
            // macOS ⌘[. Alt+Left is the universal Windows back gesture — more native than a
            // transliteration, and it frees Ctrl+Shift+[ for surface navigation.
            action: "browserBack",
            chord: Some(Chord::new(&[Modifier::Alt], "Left")),
            rationale: WindowsConvention,
            context: Some("browser"),
        },
        Binding {
            action: "browserForward",
            chord: Some(Chord::new(&[Modifier::Alt], "Right")),
            rationale: WindowsConvention,
            context: Some("browser"),
        },
        Binding {
            action: "toggleBrowserDesignMode",
            chord: ctrl_alt("M"),
            rationale: ContentNamespace,
            context: None,
        },
        // Terminal font size: the app namespace, since the content namespace is the browser's.
        Binding {
            action: "increaseWorkspaceTerminalFontSize",
            chord: ctrl_shift("="),
            rationale: AppNamespace,
            context: None,
        },
        Binding {
            action: "decreaseWorkspaceTerminalFontSize",
            chord: ctrl_shift("-"),
            rationale: AppNamespace,
            context: None,
        },
        Binding {
            action: "resetWorkspaceTerminalFontSize",
            chord: ctrl_shift("0"),
            rationale: AppNamespace,
            context: None,
        },
    ]
}

/// Chords bound by Windows itself or by the shell; an app binding here is unreliable.
pub fn windows_reserved() -> Vec<Chord> {
    vec![
        Chord::new(&[Modifier::Ctrl, Modifier::Shift], "Esc"),
        Chord::new(&[Modifier::Ctrl, Modifier::Alt], "Delete"),
        Chord::new(&[Modifier::Alt], "Tab"),
        Chord::new(&[Modifier::Alt], "F4"),
        // NOTE: Ctrl+Shift+N is deliberately NOT listed. Explorer binds it to "new folder", but
        // only while Explorer itself has focus — the OS does not intercept it, so an application
        // binding is reliable. Windows Terminal uses it for "new window" for the same reason.
    ]
}

/// Chords that must reach the shell untouched.
///
/// Not exhaustive — the rule is structural (any bare `Ctrl+<key>`); this is the list whose breakage
/// would be most immediately obvious.
pub fn shell_owned_examples() -> Vec<Chord> {
    ["C", "D", "Z", "R", "A", "E", "K", "L", "U", "W"]
        .iter()
        .map(|k| Chord::new(&[Modifier::Ctrl], k))
        .collect()
}

/// Group bindings by chord to find genuine conflicts.
///
/// Two actions may share a chord only when both are context-scoped to *different* contexts.
pub fn conflicts() -> Vec<(String, Vec<&'static str>)> {
    let mut by_chord: BTreeMap<String, Vec<&Binding>> = BTreeMap::new();
    let bindings = resolved_bindings();
    for binding in &bindings {
        if let Some(chord) = &binding.chord {
            by_chord.entry(chord.display()).or_default().push(binding);
        }
    }

    by_chord
        .into_iter()
        .filter_map(|(chord, group)| {
            if group.len() < 2 {
                return None;
            }
            // Distinct contexts are fine — focus disambiguates, exactly as on macOS.
            let contexts: Vec<Option<&str>> = group.iter().map(|b| b.context).collect();
            let all_scoped_and_distinct = contexts.iter().all(Option::is_some) && {
                let mut seen = contexts.clone();
                seen.sort_unstable();
                seen.dedup();
                seen.len() == contexts.len()
            };
            if all_scoped_and_distinct {
                None
            } else {
                Some((chord, group.iter().map(|b| b.action).collect()))
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The rule the entire keymap exists to enforce.
    #[test]
    fn no_global_action_steals_a_bare_ctrl_chord() {
        for binding in resolved_bindings() {
            let Some(chord) = &binding.chord else { continue };
            if !chord.is_bare_ctrl() {
                continue;
            }
            assert!(
                binding.context.is_some(),
                "{} binds the bare chord {} globally; plain Ctrl+<key> belongs to the shell \
                 (Ctrl+C interrupt, Ctrl+D EOF, Ctrl+R reverse-search)",
                binding.action,
                chord.display()
            );
            assert_eq!(
                binding.rationale,
                Rationale::ReservedForShell,
                "{} keeps a bare Ctrl chord but is not marked ReservedForShell",
                binding.action
            );
        }
    }

    #[test]
    fn ctrl_d_is_not_split() {
        // The specific question ADR 0003 binding condition 8 named. Ctrl+D is EOF.
        let bindings = resolved_bindings();
        let split = bindings
            .iter()
            .find(|b| b.action == "splitRight")
            .expect("splitRight must be bound");
        let chord = split.chord.as_ref().expect("splitRight needs a chord");
        assert!(
            !chord.is_bare_ctrl(),
            "splitRight must not take a bare Ctrl chord, got {}",
            chord.display()
        );
        assert_eq!(chord.display(), "Alt+Shift+=");
    }

    #[test]
    fn every_collision_is_resolved() {
        let conflicts = conflicts();
        assert!(
            conflicts.is_empty(),
            "unresolved chord conflicts: {conflicts:?}"
        );
    }

    #[test]
    fn no_binding_lands_on_a_windows_reserved_chord() {
        let reserved = windows_reserved();
        for binding in resolved_bindings() {
            let Some(chord) = &binding.chord else { continue };
            assert!(
                !reserved.contains(chord),
                "{} is bound to {}, which Windows or Explorer claims first",
                binding.action,
                chord.display()
            );
        }
    }

    #[test]
    fn shell_chords_are_never_globally_bound() {
        let shell = shell_owned_examples();
        for binding in resolved_bindings() {
            let Some(chord) = &binding.chord else { continue };
            if binding.context.is_some() {
                continue; // focus-scoped, so the shell still gets it when a terminal is focused
            }
            assert!(
                !shell.contains(chord),
                "{} globally binds {}, which the shell needs",
                binding.action,
                chord.display()
            );
        }
    }

    #[test]
    fn split_family_follows_windows_terminal() {
        let bindings = resolved_bindings();
        let chord_of = |action: &str| {
            bindings
                .iter()
                .find(|b| b.action == action)
                .and_then(|b| b.chord.as_ref())
                .map(Chord::display)
                .unwrap_or_default()
        };
        // Windows Terminal: Alt+Shift+= vertical divider, Alt+Shift+- horizontal, Alt+Shift+D duplicate.
        assert_eq!(chord_of("splitRight"), "Alt+Shift+=");
        assert_eq!(chord_of("splitDown"), "Alt+Shift+-");
        assert_eq!(chord_of("newPaneAutoLayout"), "Alt+Shift+D");
    }

    #[test]
    fn workspace_and_surface_numbers_are_separated() {
        // macOS used ⌘1..9 and ⌃1..9; both would become Ctrl+1..9.
        let bindings = resolved_bindings();
        let chord_of = |action: &str| {
            bindings
                .iter()
                .find(|b| b.action == action)
                .and_then(|b| b.chord.as_ref())
                .map(Chord::display)
                .unwrap_or_default()
        };
        let workspace = chord_of("selectWorkspaceByNumber");
        let surface = chord_of("selectSurfaceByNumber");
        assert_ne!(workspace, surface, "the two number families must differ");
        assert_eq!(workspace, "Ctrl+Shift+1..9");
        assert_eq!(surface, "Ctrl+Alt+1..9");
    }

    #[test]
    fn chord_display_orders_modifiers_consistently() {
        let a = Chord::new(&[Modifier::Shift, Modifier::Ctrl], "D");
        let b = Chord::new(&[Modifier::Ctrl, Modifier::Shift], "D");
        assert_eq!(a, b, "modifier order must not affect identity");
        assert_eq!(a.display(), "Ctrl+Shift+D");
    }
}
