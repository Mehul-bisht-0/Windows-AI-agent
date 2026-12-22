//! The claimed address a banner carries, and how it resolves to a live surface when clicked.
//!
//! This is the part of sprint 5 that ADR 0008 found to be the actual hard problem, and the part that
//! is the same under every candidate OS notification API. Neither the Windows App SDK's XML `launch`
//! string nor a `ToastNotification`'s data dictionary is live: both are **static strings fixed at
//! send time**. A surface can move to a different workspace or window between the send and the click
//! — `TerminalNotificationStore.swift:2400`'s `rebindSurfaceNotifications` exists precisely because
//! macOS has to rewrite a stored notification's `tabId` when that happens.
//!
//! So the string a banner carries is a *claim*, never a resolution. Clicking re-resolves it against
//! whatever state is live at click time, exactly as `agentNotificationDeliveryTarget` does for the
//! in-app ring.
//!
//! The format is deliberately boring — `k=v` pairs joined by `;`:
//!
//! ```text
//! notification=0f8f…;surface=4c21…
//! ```
//!
//! No JSON, because this string is handed to Windows and comes back through a COM callback as a
//! `PCWSTR`; a format that cannot contain a quote, a brace or a newline cannot be mangled on the way.

use uuid::Uuid;

/// What a banner claims about where it came from.
///
/// `surface` is the primary identity and `tab` is the fallback, matching
/// `TerminalNotificationStore+Mute.swift:32-45`: the claimed tab is consulted *only* when there is no
/// surface. A surface UUID survives a workspace move; a (workspace, tab) pair does not.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Activation {
    /// The notification's own id, for de-duplicating a click that arrives down two paths.
    ///
    /// ADR 0008 records that mixing protocol activation with COM activation produces documented
    /// duplicate delivery — the in-process handler and the out-of-proc activator both fire for one
    /// click. This field is how that is detected.
    pub notification: Uuid,
    /// The surface that produced the notification, if it was surface-scoped.
    pub surface: Option<Uuid>,
    /// The workspace the notification was *created* under. A fallback, and possibly stale.
    pub tab: Option<Uuid>,
}

impl Activation {
    /// A surface-scoped claim.
    pub fn for_surface(notification: Uuid, surface: Uuid) -> Self {
        Self { notification, surface: Some(surface), tab: None }
    }

    /// A workspace-scoped claim, for a notification with no originating surface.
    pub fn for_tab(notification: Uuid, tab: Uuid) -> Self {
        Self { notification, surface: None, tab: Some(tab) }
    }

    /// Render to the launch string.
    ///
    /// Only non-empty fields are emitted, so a surface-scoped claim does not carry a null `tab=`
    /// that a reader could mistake for a real one.
    pub fn encode(&self) -> String {
        let mut out = format!("notification={}", self.notification);
        if let Some(surface) = self.surface {
            out.push_str(&format!(";surface={surface}"));
        }
        if let Some(tab) = self.tab {
            out.push_str(&format!(";tab={tab}"));
        }
        out
    }

    /// Parse a launch string back.
    ///
    /// Returns `None` when the notification id is missing or unparseable — without it there is
    /// nothing to de-duplicate against and nothing to look up, so the click is not actionable.
    /// Unknown keys are ignored rather than rejected: a future field must not break an old binary
    /// reading a banner that is still sitting in Action Center.
    pub fn decode(raw: &str) -> Option<Self> {
        let mut notification = None;
        let mut surface = None;
        let mut tab = None;
        for field in raw.split(';') {
            let (key, value) = field.split_once('=')?;
            match key.trim() {
                "notification" => notification = Uuid::parse_str(value.trim()).ok(),
                "surface" => surface = Uuid::parse_str(value.trim()).ok(),
                "tab" => tab = Uuid::parse_str(value.trim()).ok(),
                _ => {}
            }
        }
        Some(Self { notification: notification?, surface, tab })
    }
}

/// Where a click should actually go, after re-resolution.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Resolution {
    /// Focus this surface, in this workspace. The workspace is the surface's *current* owner.
    Surface { workspace: Uuid, surface: Uuid },
    /// Focus this workspace. The notification had no surface, so there is nothing finer to aim at.
    Workspace { workspace: Uuid },
    /// The notification is gone from the store — cleared, or evicted past `CAPACITY`.
    ///
    /// Clicking a banner for a notification cmux no longer knows about must do nothing at all. It
    /// must **not** fall back to focusing something arbitrary: a banner that survived in Action
    /// Center for an hour would then yank focus to an unrelated pane.
    Unknown,
}

/// Re-resolve a claimed address against the live store.
///
/// The ordering here is the whole point and mirrors `TerminalNotificationStore+Mute.swift`:
///
/// 1. The notification must still exist. If it does not, stop — `Unknown`.
/// 2. If it has a surface, ask the store for that surface's **current** owner, not the workspace
///    recorded on the notification. This is what makes a click follow a moved surface.
/// 3. Otherwise fall back to the claimed tab, and only then to the notification's own workspace.
pub fn resolve(store: &cmux_notify::Store, claim: &Activation) -> Resolution {
    let Some(entry) = store.get(claim.notification) else {
        return Resolution::Unknown;
    };
    // Prefer the surface recorded on the stored notification over the one in the claim: the claim is
    // a string that may have been sitting in Action Center for an hour, while the entry is live.
    // They normally agree; when they do not, the store is right.
    if let Some(surface) = entry.notification.surface.or(claim.surface) {
        return Resolution::Surface {
            workspace: store.delivery_workspace(&entry.notification),
            surface,
        };
    }
    let workspace = claim.tab.unwrap_or(entry.notification.workspace);
    Resolution::Workspace { workspace }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cmux_notify::{Notification, Store};

    #[test]
    fn a_surface_claim_round_trips() {
        let claim = Activation::for_surface(Uuid::new_v4(), Uuid::new_v4());
        assert_eq!(Activation::decode(&claim.encode()), Some(claim));
    }

    #[test]
    fn a_tab_claim_round_trips() {
        let claim = Activation::for_tab(Uuid::new_v4(), Uuid::new_v4());
        assert_eq!(Activation::decode(&claim.encode()), Some(claim));
    }

    #[test]
    fn a_surface_claim_does_not_emit_an_empty_tab() {
        let encoded = Activation::for_surface(Uuid::new_v4(), Uuid::new_v4()).encode();
        assert!(!encoded.contains("tab="), "got {encoded}");
    }

    #[test]
    fn an_unknown_key_is_ignored_rather_than_rejected() {
        // An older binary reading a banner minted by a newer one must still act on the click.
        let id = Uuid::new_v4();
        let raw = format!("notification={id};future_field=7");
        let decoded = Activation::decode(&raw).expect("should still parse");
        assert_eq!(decoded.notification, id);
    }

    #[test]
    fn a_claim_without_a_notification_id_is_not_actionable() {
        let raw = format!("surface={}", Uuid::new_v4());
        assert_eq!(Activation::decode(&raw), None);
    }

    #[test]
    fn a_malformed_field_is_rejected() {
        assert_eq!(Activation::decode("notification"), None);
    }

    #[test]
    fn a_click_follows_a_surface_that_moved_workspaces() {
        // This is the binding constraint of ADR 0008, as a test.
        let origin = Uuid::new_v4();
        let destination = Uuid::new_v4();
        let surface = Uuid::new_v4();
        let mut store = Store::new();
        store.set_surface_owner(surface, origin);

        let mut notification = Notification::local(origin, "build", "done");
        notification.surface = Some(surface);
        let id = store.submit(notification).expect("accepted");
        let claim = Activation::for_surface(id, surface);

        // The banner is now out in Action Center carrying `origin`. The user drags the surface to
        // another workspace, then clicks the banner.
        store.set_surface_owner(surface, destination);

        assert_eq!(
            resolve(&store, &claim),
            Resolution::Surface { workspace: destination, surface },
            "the click must follow the surface's current owner, not the claim's stale workspace"
        );
    }

    #[test]
    fn a_click_on_a_cleared_notification_does_nothing() {
        let workspace = Uuid::new_v4();
        let mut store = Store::new();
        let id = store
            .submit(Notification::local(workspace, "build", "done"))
            .expect("accepted");
        store.clear_all();
        let claim = Activation::for_tab(id, workspace);
        // Not `Workspace { workspace }` — a stale banner must not steal focus.
        assert_eq!(resolve(&store, &claim), Resolution::Unknown);
    }

    #[test]
    fn a_workspace_scoped_click_resolves_to_its_workspace() {
        let workspace = Uuid::new_v4();
        let mut store = Store::new();
        let id = store
            .submit(Notification::local(workspace, "agent", "waiting"))
            .expect("accepted");
        assert_eq!(
            resolve(&store, &Activation::for_tab(id, workspace)),
            Resolution::Workspace { workspace }
        );
    }

    #[test]
    fn the_store_wins_over_a_claim_that_disagrees_about_the_surface() {
        let workspace = Uuid::new_v4();
        let real = Uuid::new_v4();
        let mut store = Store::new();
        store.set_surface_owner(real, workspace);
        let mut notification = Notification::local(workspace, "build", "done");
        notification.surface = Some(real);
        let id = store.submit(notification).expect("accepted");

        // A claim naming some other surface — a mangled string, or a replayed banner.
        let claim = Activation::for_surface(id, Uuid::new_v4());
        assert_eq!(
            resolve(&store, &claim),
            Resolution::Surface { workspace, surface: real }
        );
    }
}
