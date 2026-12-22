//! The seam between the notification store and whatever Windows actually shows.
//!
//! ADR 0008 chose WinRT `ToastNotification` — but the decision it really made was that the OS call is
//! a *leaf*. Everything that bears correctness (the store, the ring, the unread index, the
//! claimed→live resolver in [`crate::activation`]) sits on this side of the seam and is tested
//! without Windows. What is behind it is one method.
//!
//! That matters for a reason the ADR records bluntly: **rendering a banner cannot be tested in CI.**
//! It needs an interactive desktop session — on a Session-0 service `Show()` returns success and
//! nothing appears. Synthesizing a real user click is not possible headlessly at all. So the seam is
//! not architectural tidiness; it is the only way the rest of sprint 5 gets tested.

use crate::activation::Activation;

/// What to put on screen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Banner {
    /// First line.
    pub title: String,
    /// Body text.
    pub body: String,
    /// Where a click on this banner should go — see [`Activation`].
    pub activation: Activation,
}

/// Anything that can put a banner in front of the user.
///
/// `present` returns `Result<(), String>` rather than swallowing errors because a failed `Show()` is
/// information the store wants: ADR 0008 records that the first send on an unpackaged AUMID can fail
/// with `ERROR_NOT_FOUND` until Windows has created the per-app notification profile, and the
/// mitigation is to send anyway and not gate on `Setting`.
pub trait Presenter: std::fmt::Debug {
    fn present(&self, banner: &Banner) -> Result<(), String>;
}

/// A presenter that shows nothing and remembers everything.
///
/// Not only a test double — it is also what a headless `cmux-controld` uses. The control socket is
/// expected to run with no desktop at all (`README-sprint3.md`), and in that configuration the ring
/// and the unread index are the entire notification system.
#[derive(Debug)]
pub struct Recorder {
    shown: std::sync::Mutex<std::collections::VecDeque<Banner>>,
    capacity: usize,
    total: std::sync::atomic::AtomicU64,
}

/// How many presented banners the recorder keeps.
///
/// Bounded for the same reason `cmux_notify::Store` is: a long-running session that shows a banner
/// per build would otherwise grow this forever. Smaller than the store's `CAPACITY` because the
/// store is the record that matters and this is an audit trail of what reached the screen.
pub const RECORDER_CAPACITY: usize = 256;

impl Default for Recorder {
    fn default() -> Self {
        Self::new()
    }
}

impl Recorder {
    pub fn new() -> Self {
        Self {
            shown: std::sync::Mutex::new(std::collections::VecDeque::new()),
            capacity: RECORDER_CAPACITY,
            total: std::sync::atomic::AtomicU64::new(0),
        }
    }

    /// Every banner presented, oldest first, up to [`RECORDER_CAPACITY`].
    pub fn shown(&self) -> Vec<Banner> {
        self.shown.lock().expect("recorder lock").iter().cloned().collect()
    }

    /// How many banners have been presented in total, including evicted ones.
    ///
    /// The exit check asserts on this rather than on `shown().len()` so it stays meaningful past the
    /// capacity bound.
    pub fn total(&self) -> u64 {
        self.total.load(std::sync::atomic::Ordering::Relaxed)
    }
}

impl Presenter for Recorder {
    fn present(&self, banner: &Banner) -> Result<(), String> {
        self.total.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let mut shown = self.shown.lock().expect("recorder lock");
        if shown.len() == self.capacity {
            shown.pop_front();
        }
        shown.push_back(banner.clone());
        Ok(())
    }
}

/// The real thing: a WinRT toast through `tauri-winrt-notification`.
///
/// # What this covers, and what it does not
///
/// Reading the crate's source settles something the debate left open. There is **no `launch`
/// support** — the string is nowhere in `tauri-winrt-notification` 0.8.1 — and `on_activated` hands
/// back `ToastActivatedEventArgs::Arguments()`, which for a click on the toast *body* with no
/// `launch` attribute is empty. So the crate cannot round-trip an activation payload through
/// Windows.
///
/// It does not need to, for the case it covers. `on_activated` takes a closure per toast, so the
/// [`Activation`] is **captured** rather than serialised — the claim never leaves the process, which
/// is strictly more robust than encoding it into XML and parsing it back out of a `PCWSTR`. This
/// handles every click on a banner that is still on screen while cmux-win is running, which is the
/// common case and the one the sprint's exit check names.
///
/// What it does **not** handle is a click on a banner that has aged into Action Center history, or
/// one that arrives after cmux-win has exited. Those route through a registered COM class
/// (`INotificationActivationCallback`), which needs the `launch` string, an AUMID shortcut and
/// `HKCU` CLSID registration — ADR 0008 assigns the shortcut to sprint 14's installer work.
/// [`Activation::encode`] exists and is tested so that path is a wiring job, not a redesign.
#[cfg(windows)]
pub struct WinToast {
    app_id: String,
    on_click: std::sync::Arc<dyn Fn(Activation) + Send + Sync>,
}

/// Hand-written because the click callback is a closure, which is not `Debug`.
///
/// `Presenter` requires `Debug` so that `App`, which holds one, can keep deriving it — a model that
/// cannot be printed is painful to debug over a socket.
#[cfg(windows)]
impl std::fmt::Debug for WinToast {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WinToast").field("app_id", &self.app_id).finish_non_exhaustive()
    }
}

#[cfg(windows)]
impl WinToast {
    /// Build a presenter that calls `on_click` when the user clicks a live banner.
    ///
    /// `app_id` is the AUMID. Until sprint 14 installs a Start-menu shortcut carrying one, pass
    /// [`tauri_winrt_notification::Toast::POWERSHELL_APP_ID`]: an unregistered AUMID shows no banner
    /// at all, so borrowing a known-registered one is what makes notifications work before the
    /// installer exists. The only consequence is the attribution text and icon on the banner.
    pub fn new(
        app_id: impl Into<String>,
        on_click: impl Fn(Activation) + Send + Sync + 'static,
    ) -> Self {
        Self { app_id: app_id.into(), on_click: std::sync::Arc::new(on_click) }
    }

    /// The fallback AUMID to use before an installed shortcut exists.
    pub fn default_app_id() -> &'static str {
        tauri_winrt_notification::Toast::POWERSHELL_APP_ID
    }
}

#[cfg(windows)]
impl Presenter for WinToast {
    fn present(&self, banner: &Banner) -> Result<(), String> {
        let claim = banner.activation.clone();
        let on_click = self.on_click.clone();
        tauri_winrt_notification::Toast::new(&self.app_id)
            .title(&banner.title)
            .text1(&banner.body)
            .on_activated(move |_arguments| {
                // `_arguments` is `None` for a body click, as documented above. The claim comes from
                // the capture instead, so this is correct precisely because it ignores the argument.
                on_click(claim.clone());
                Ok(())
            })
            .show()
            // Deliberately not retried and not fatal. A banner is best-effort; the notification is
            // already in the store and already counted as unread, which is the correctness-bearing
            // record per ADR 0008.
            .map_err(|error| format!("{error}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    fn banner() -> Banner {
        Banner {
            title: "build".into(),
            body: "done".into(),
            activation: Activation::for_surface(Uuid::new_v4(), Uuid::new_v4()),
        }
    }

    #[test]
    fn the_recorder_keeps_what_it_was_given() {
        let recorder = Recorder::new();
        let one = banner();
        recorder.present(&one).expect("recorded");
        assert_eq!(recorder.shown(), vec![one]);
    }

    #[test]
    fn the_recorder_preserves_order() {
        let recorder = Recorder::new();
        let first = banner();
        let second = banner();
        recorder.present(&first).unwrap();
        recorder.present(&second).unwrap();
        let shown = recorder.shown();
        assert_eq!(shown.len(), 2);
        assert_eq!(shown[0].activation, first.activation);
        assert_eq!(shown[1].activation, second.activation);
    }

    #[test]
    fn the_recorder_evicts_past_capacity_but_keeps_counting() {
        let recorder = Recorder::new();
        for _ in 0..RECORDER_CAPACITY + 10 {
            recorder.present(&banner()).unwrap();
        }
        assert_eq!(recorder.shown().len(), RECORDER_CAPACITY);
        assert_eq!(recorder.total(), RECORDER_CAPACITY as u64 + 10);
    }

    #[test]
    fn a_presenter_is_usable_as_a_trait_object() {
        // The store holds `Box<dyn Presenter>`; this would fail to compile if `present` took `&mut
        // self` or the trait were not object-safe.
        let presenter: Box<dyn Presenter> = Box::new(Recorder::new());
        presenter.present(&banner()).expect("presented");
    }
}
