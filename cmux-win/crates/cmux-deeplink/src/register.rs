//! Registering `cmux://` with Windows.
//!
//! macOS declares URL schemes in `Info.plist` (`CFBundleURLTypes`) and Launch Services indexes the
//! bundle. Windows has no bundle: a scheme is a registry key, and the app registers itself.
//!
//! Per-user under `HKEY_CURRENT_USER\Software\Classes`, never `HKEY_LOCAL_MACHINE`:
//!
//! ```text
//! HKCU\Software\Classes\cmux
//!     (Default)            = "URL:cmux Protocol"
//!     URL Protocol         = ""            <- the marker that makes it a scheme at all
//!     DefaultIcon\(Default)= "<exe>,0"
//!     shell\open\command\(Default) = "\"<exe>\" \"%1\""
//! ```
//!
//! Two details that are load-bearing:
//!
//! - **`URL Protocol` must exist and be empty.** Its *presence*, not its value, is what tells the
//!   shell this key is a protocol handler. Omit it and `cmux://…` silently does nothing.
//! - **`%1` must be quoted.** A deeplink can contain spaces once percent-decoding is applied by the
//!   shell; an unquoted `%1` would split the URL across argv.
//!
//! HKCU keeps this an unelevated, per-user operation — consistent with
//! [ADR 0001](../../../../cmux-port/DECISIONS/0001-host-language-and-ui-shell.md), which chose a
//! stack needing no admin rights.

use std::io;

/// What registration would write, independent of actually touching the registry.
///
/// Returned by [`plan`] so the exact values are testable without mutating the machine — writing to
/// `HKCU` in a unit test would pollute the developer's own shell associations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegistrationPlan {
    /// e.g. `Software\Classes\cmux`
    pub root_key: String,
    pub description: String,
    /// Always present, always empty.
    pub url_protocol_marker: String,
    pub icon: String,
    pub open_command: String,
}

/// Build the registration for `scheme` pointing at `exe`.
pub fn plan(scheme: &str, exe: &str) -> RegistrationPlan {
    RegistrationPlan {
        root_key: format!(r"Software\Classes\{scheme}"),
        description: format!("URL:{scheme} Protocol"),
        url_protocol_marker: String::new(),
        icon: format!("{exe},0"),
        // Quoted so a URL containing spaces stays one argument.
        open_command: format!("\"{exe}\" \"%1\""),
    }
}

/// The schemes cmux handles.
///
/// `ssh` and `http(s)` are deliberately **not** registered automatically: taking over the system
/// browser or SSH handler without being asked is hostile. The macOS app can claim them because
/// Launch Services asks the user first; on Windows the registry write is silent, so these stay
/// opt-in and are listed here only so the opt-in has one source of truth.
pub const PRIMARY_SCHEME: &str = "cmux";
pub const OPT_IN_SCHEMES: &[&str] = &["ssh"];

/// Register the `cmux://` scheme for the current user.
///
/// Idempotent: re-registering just rewrites the same values, which is what an updated install wants
/// when the executable path changes.
#[cfg(windows)]
pub fn register(exe: &str) -> io::Result<()> {
    write_plan(&plan(PRIMARY_SCHEME, exe))
}

#[cfg(windows)]
fn write_plan(plan: &RegistrationPlan) -> io::Result<()> {
    use windows_registry::CURRENT_USER;

    let key = CURRENT_USER
        .create(&plan.root_key)
        .map_err(|e| io::Error::other(format!("creating {}: {e}", plan.root_key)))?;
    key.set_string("", &plan.description)
        .map_err(|e| io::Error::other(format!("default value: {e}")))?;
    // Presence is the signal; the value is intentionally empty.
    key.set_string("URL Protocol", &plan.url_protocol_marker)
        .map_err(|e| io::Error::other(format!("URL Protocol marker: {e}")))?;

    let icon = CURRENT_USER
        .create(format!(r"{}\DefaultIcon", plan.root_key))
        .map_err(|e| io::Error::other(format!("DefaultIcon: {e}")))?;
    icon.set_string("", &plan.icon)
        .map_err(|e| io::Error::other(format!("icon value: {e}")))?;

    let command = CURRENT_USER
        .create(format!(r"{}\shell\open\command", plan.root_key))
        .map_err(|e| io::Error::other(format!("shell\\open\\command: {e}")))?;
    command
        .set_string("", &plan.open_command)
        .map_err(|e| io::Error::other(format!("command value: {e}")))?;
    Ok(())
}

/// Remove the per-user registration.
#[cfg(windows)]
pub fn unregister() -> io::Result<()> {
    use windows_registry::CURRENT_USER;
    let root = format!(r"Software\Classes\{PRIMARY_SCHEME}");
    // Children first; the shell leaves an orphaned subtree otherwise.
    for sub in [r"shell\open\command", r"shell\open", "shell", "DefaultIcon"] {
        let _ = CURRENT_USER.remove_tree(format!(r"{root}\{sub}"));
    }
    CURRENT_USER
        .remove_tree(&root)
        .map_err(|e| io::Error::other(format!("removing {root}: {e}")))
}

/// Whether the scheme is currently registered to this executable.
#[cfg(windows)]
pub fn is_registered(exe: &str) -> bool {
    use windows_registry::CURRENT_USER;
    CURRENT_USER
        .open(format!(r"Software\Classes\{PRIMARY_SCHEME}\shell\open\command"))
        .and_then(|key| key.get_string(""))
        .is_ok_and(|value| value.contains(exe))
}

#[cfg(not(windows))]
pub fn register(_exe: &str) -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "URL scheme registration is Windows-only",
    ))
}

#[cfg(not(windows))]
pub fn unregister() -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "URL scheme registration is Windows-only",
    ))
}

#[cfg(not(windows))]
pub fn is_registered(_exe: &str) -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_url_protocol_marker_is_present_and_empty() {
        // Its presence is what makes the key a protocol handler. A non-empty value, or no value at
        // all, and `cmux://…` silently does nothing.
        let plan = plan("cmux", r"C:\Apps\cmux-win.exe");
        assert_eq!(plan.url_protocol_marker, "");
    }

    #[test]
    fn the_open_command_quotes_both_exe_and_url() {
        let plan = plan("cmux", r"C:\Program Files\cmux\cmux-win.exe");
        assert_eq!(
            plan.open_command,
            r#""C:\Program Files\cmux\cmux-win.exe" "%1""#
        );
        // An unquoted %1 would split a URL containing a space across argv.
        assert!(plan.open_command.contains("\"%1\""));
    }

    #[test]
    fn registration_is_per_user_not_machine_wide() {
        // HKCU keeps this unelevated — ADR 0001 chose a stack that needs no admin rights.
        let plan = plan("cmux", "x.exe");
        assert!(plan.root_key.starts_with(r"Software\Classes\"));
        assert!(!plan.root_key.contains("HKEY_LOCAL_MACHINE"));
    }

    #[test]
    fn browser_and_ssh_schemes_are_opt_in_only() {
        // Silently claiming the system browser handler would be hostile; Windows does not prompt.
        assert_eq!(PRIMARY_SCHEME, "cmux");
        assert!(!OPT_IN_SCHEMES.contains(&"http"));
        assert!(!OPT_IN_SCHEMES.contains(&"https"));
        assert!(OPT_IN_SCHEMES.contains(&"ssh"));
    }

    #[test]
    fn the_description_follows_the_url_convention() {
        assert_eq!(plan("cmux", "x").description, "URL:cmux Protocol");
    }
}
