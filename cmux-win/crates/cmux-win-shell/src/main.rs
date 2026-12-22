//! cmux-win application shell.
//!
//! Sprint 0 skeleton. Per ADR 0001 the shell is Rust + Win32 with **DirectComposition visual
//! hosting**: one top-level HWND owns a DComp target whose root visual is the pane portal. Terminal
//! swap chains and WebView2 composition controllers attach as peer visuals under that root, which is
//! what makes a live pane move a detach/attach plus one `Commit` instead of a teardown.
//!
//! What exists here: the window, the D3D11 device, the DComp device/target/root visual, a
//! per-monitor-v2 DPI opt-in, and the `IPaneSurfaceHost` seam (ADR 0001 binding condition 7).
//! Panes themselves arrive in sprint 1.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod portal;
mod surface;
mod workspace;

use std::ffi::c_void;

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_HARDWARE, D3D_FEATURE_LEVEL_11_0};
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_SDK_VERSION, ID3D11Device,
};
use windows::Win32::Graphics::DirectComposition::{
    DCompositionCreateDevice2, IDCompositionDesktopDevice, IDCompositionTarget, IDCompositionVisual2,
};
use windows::Win32::Graphics::Dxgi::IDXGIDevice;
use windows::Win32::Graphics::Gdi::ValidateRect;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CREATESTRUCTW, CW_USEDEFAULT, CreateWindowExW, DefWindowProcW, DispatchMessageW, GWLP_USERDATA,
    GetMessageW, GetWindowLongPtrW, IDC_ARROW, KillTimer, LoadCursorW, MSG, PostQuitMessage,
    RegisterClassW, SW_SHOW, SetTimer, SetWindowLongPtrW, ShowWindow, TranslateMessage,
    WINDOW_EX_STYLE, WM_CHAR, WM_DESTROY, WM_KEYDOWN, WM_NCCREATE, WM_PAINT, WM_SIZE,
    WM_APP, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE,
    WM_SYSKEYDOWN, WM_TIMER, WNDCLASSW, WS_OVERLAPPEDWINDOW,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, ReleaseCapture, SetCapture, VK_BACK, VK_CONTROL, VK_DELETE, VK_DOWN, VK_END, VK_ESCAPE, VK_F1, VK_F12,
    VK_HOME, VK_INSERT, VK_LEFT, VK_MENU, VK_NEXT, VK_PRIOR, VK_RETURN, VK_RIGHT, VK_SHIFT,
    VK_TAB, VK_UP,
};

use cmux_layout::{Direction, Orientation, Rect, SplitId};
use cmux_pane::{KeyPress, Mods, key};
use workspace::Workspace;
use cmux_pty::PtyCommand;
use cmux_render::raster::Rasteriser;
use cmux_render::{DEFAULT_FONT_FAMILY, TextRenderer};
// `Interface` is what provides `.cast()` for QueryInterface between COM types.
use windows_core::{Interface, Result, w};

// Declared per ADR 0001 binding condition 1 (accessibility is a day-one dependency) and to keep the
// `windows` 0.62 pin verified in Cargo.lock. Wired up for real in sprint 2, when there are chrome
// widgets for a UIA tree to describe.
use accesskit as _;
use accesskit_windows as _;

/// Owns the compositor objects for one top-level window.
///
/// Dropping this tears the visual tree down; it is kept alive in `GWLP_USERDATA` for the lifetime
/// of the HWND.
struct Window {
    /// Kept alive because the DComp device borrows it; not otherwise read until sprint 1 creates
    /// swap chains against it.
    _d3d: ID3D11Device,
    dcomp: IDCompositionDesktopDevice,
    /// Binds the visual tree to the HWND. Absent in headless mode — see ADR 0001 criterion 6.
    _target: Option<IDCompositionTarget>,
    /// Root of the pane portal. Pane visuals attach beneath this.
    root: IDCompositionVisual2,
    portal: portal::PanePortal,
    /// Shared Direct2D device — one per process, not per pane (ADR 0002).
    raster: Rasteriser,
    text: TextRenderer,
    /// The split tree and its live terminals (sprint 2).
    workspace: Option<Workspace>,
    /// The model the control socket drives. The workspace borrows its split tree from here, so a
    /// scripted split and a typed one are the same mutation.
    control: Option<cmux_control_app::SharedApp>,
    /// The divider being dragged plus the last cursor position, while the mouse is captured.
    drag: Option<(SplitId, i32, i32)>,
}

impl Window {
    /// Builds the D3D11 device, the DComp device, and the root visual.
    ///
    /// `hwnd == None` yields a headless tree with no `IDCompositionTarget`: the visual graph and
    /// the pane model exist and are queryable, but nothing is presented. This is the mode the
    /// control socket's test suite drives (sprint 3), and it is why the socket — not UIA — is the
    /// primary automation contract.
    fn new(hwnd: Option<HWND>) -> Result<Self> {
        let mut d3d: Option<ID3D11Device> = None;
        unsafe {
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                Default::default(),
                // BGRA support is required to interoperate with Direct2D, which draws the chrome.
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                Some(&[D3D_FEATURE_LEVEL_11_0]),
                D3D11_SDK_VERSION,
                Some(&mut d3d),
                None,
                None,
            )?;
        }
        let d3d = d3d.expect("D3D11CreateDevice returned S_OK without a device");

        let dxgi: IDXGIDevice = d3d.cast()?;
        let dcomp: IDCompositionDesktopDevice = unsafe { DCompositionCreateDevice2(&dxgi)? };

        let root = unsafe { dcomp.CreateVisual()? };
        let target = match hwnd {
            // `topmost = true`: the visual tree composites above the window's own content, which is
            // the Windows analogue of cmux's AppKit portal layer sitting above SwiftUI.
            Some(hwnd) => {
                let target = unsafe { dcomp.CreateTargetForHwnd(hwnd, true)? };
                unsafe { target.SetRoot(&root)? };
                Some(target)
            }
            None => None,
        };
        unsafe { dcomp.Commit()? };

        let raster = Rasteriser::new(&d3d.cast()?)?;
        let text = TextRenderer::new(DEFAULT_FONT_FAMILY, 14.0)?;

        Ok(Self {
            _d3d: d3d,
            dcomp,
            _target: target,
            root: root.clone(),
            portal: portal::PanePortal::new(root),
            raster,
            text,
            workspace: None,
            control: None,
            drag: None,
        })
    }

    /// Start the workspace, restoring the saved split layout when there is one.
    fn start_workspace(&mut self, width: u32, height: u32) -> Result<()> {
        let area = Rect::new(0, 0, width as i32, height as i32);

        let Some(app) = self.control.clone() else {
            // Without the shared model there is no tree to render. The socket binds before the
            // window is created, so this only happens if binding failed outright.
            eprintln!("cmux-win: no control model; cannot start a workspace");
            return Ok(());
        };

        let saved = workspace::layout_path().and_then(|path| Workspace::load_snapshot(&path));
        let workspace = match saved {
            Some(snapshot) => Workspace::restore(
                &self.dcomp,
                &self.root,
                &self.text,
                area,
                &snapshot,
                shell_command,
                app,
            )?,
            None => Workspace::new(
                &self.dcomp,
                &self.root,
                &self.text,
                area,
                shell_command(),
                app,
            )?,
        };

        self.workspace = Some(workspace);
        self.redraw_all()
    }

    /// Persist the split layout. Best-effort: a failure here must not block shutdown.
    fn save_layout(&self) {
        let (Some(workspace), Some(path)) = (self.workspace.as_ref(), workspace::layout_path())
        else {
            return;
        };
        if let Err(err) = workspace.save_layout(&path) {
            eprintln!("cmux-win: could not save layout: {err}");
        }
    }

    /// Split the focused pane and start a shell in the new one.
    fn split(&mut self, orientation: Orientation) -> Result<()> {
        let Some(workspace) = self.workspace.as_mut() else {
            return Ok(());
        };
        workspace.split_focused(
            &self.dcomp,
            &self.root,
            &self.text,
            orientation,
            shell_command(),
        )?;
        self.redraw_all()
    }

    /// Drag a divider by a pixel delta.
    fn drag_divider(&mut self, split: SplitId, delta: i32) -> Result<()> {
        if delta == 0 {
            return Ok(());
        }
        let dcomp = self.dcomp.clone();
        if let Some(workspace) = self.workspace.as_mut() {
            workspace.drag_divider(split, delta, &dcomp, &self.text)?;
        }
        self.redraw_all()
    }

    fn close_focused(&mut self) -> Result<()> {
        let Some(workspace) = self.workspace.as_mut() else {
            return Ok(());
        };
        workspace.close_focused(&self.dcomp, &self.root, &self.text)?;
        self.redraw_all()
    }

    fn focus(&mut self, direction: Direction) {
        if let Some(workspace) = self.workspace.as_mut() {
            workspace.focus_direction(direction);
        }
    }

    fn send_key(&mut self, press: &KeyPress) {
        if let Some(workspace) = self.workspace.as_mut() {
            workspace.send_key(press);
        }
    }

    /// Pump the terminals and redraw whatever changed.
    fn tick(&mut self) -> Result<()> {
        let Some(workspace) = self.workspace.as_mut() else {
            return Ok(());
        };

        // Pick up anything the control socket did to the shared tree since the last frame. The
        // socket can add or remove panes but cannot spawn a ConPTY or create a visual, so this is
        // where a scripted `surface.split` actually becomes a running terminal on screen.
        if let Err(err) =
            workspace.reconcile(&self.dcomp, &self.root, &self.text, shell_command)
        {
            eprintln!("cmux-win: reconcile failed: {err}");
        }

        workspace.tick(&self.raster, &self.text)?;
        unsafe { self.dcomp.Commit() }
    }

    fn redraw_all(&mut self) -> Result<()> {
        let Some(workspace) = self.workspace.as_mut() else {
            return Ok(());
        };
        workspace.redraw_all(&self.raster, &self.text)?;
        unsafe { self.dcomp.Commit() }
    }

    /// Re-lay-out the workspace after the window changes size.
    fn on_resize(&mut self, width: u32, height: u32) -> Result<()> {
        self.portal.set_bounds(width, height)?;
        if width == 0 || height == 0 {
            // Minimised; keep the last good layout rather than collapsing every pane to 1x1.
            return Ok(());
        }
        let area = Rect::new(0, 0, width as i32, height as i32);
        let dcomp = self.dcomp.clone();
        if let Some(workspace) = self.workspace.as_mut() {
            workspace.set_area(area, &dcomp, &self.text)?;
        }
        self.redraw_all()
    }

    fn root(&self) -> &IDCompositionVisual2 {
        &self.root
    }
}

/// Drives the pane pump. ~60 Hz; the pane itself coalesces output, so this only bounds latency.
const PANE_TIMER_ID: usize = 1;

/// Low word of an `LPARAM`, sign-extended — mouse coordinates go negative under capture.
fn loword(lparam: LPARAM) -> i32 {
    (lparam.0 & 0xFFFF) as u16 as i16 as i32
}

/// High word of an `LPARAM`, sign-extended.
fn hiword(lparam: LPARAM) -> i32 {
    ((lparam.0 >> 16) & 0xFFFF) as u16 as i16 as i32
}

/// The shell a new pane runs.
fn shell_command() -> PtyCommand {
    let mut command = PtyCommand::new("powershell.exe");
    command.args(["-NoLogo"]);
    command
}

/// Test hook: perform an [`Action`] by index, so automation can drive the app without synthesising
/// modifier key state (which steals focus and is unreliable).
///
/// Gated on `CMUX_DEBUG_ACTIONS=1`. cmux itself ships 53 `debug.*` socket methods for the same
/// purpose; sprint 3 replaces this with the real control socket.
const WM_CMUX_DEBUG_ACTION: u32 = WM_APP + 1;

/// An application action, as distinct from a keystroke bound for the shell.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Action {
    SplitRight,
    SplitDown,
    ClosePane,
    ToggleZoom,
    FocusLeft,
    FocusRight,
    FocusUp,
    FocusDown,
}

impl Action {
    /// Stable indices for the debug hook above.
    fn from_index(index: usize) -> Option<Self> {
        Some(match index {
            0 => Self::SplitRight,
            1 => Self::SplitDown,
            2 => Self::ClosePane,
            3 => Self::FocusLeft,
            4 => Self::FocusRight,
            5 => Self::FocusUp,
            6 => Self::FocusDown,
            7 => Self::ToggleZoom,
            _ => return None,
        })
    }
}

impl Window {
    fn perform(&mut self, action: Action) -> Result<()> {
        match action {
            Action::SplitRight => self.split(Orientation::Horizontal),
            Action::SplitDown => self.split(Orientation::Vertical),
            Action::ClosePane => self.close_focused(),
            Action::ToggleZoom => {
                let dcomp = self.dcomp.clone();
                if let Some(workspace) = self.workspace.as_mut() {
                    workspace.toggle_zoom(&dcomp, &self.text)?;
                }
                self.redraw_all()
            }
            Action::FocusLeft => {
                self.focus(Direction::Left);
                Ok(())
            }
            Action::FocusRight => {
                self.focus(Direction::Right);
                Ok(())
            }
            Action::FocusUp => {
                self.focus(Direction::Up);
                Ok(())
            }
            Action::FocusDown => {
                self.focus(Direction::Down);
                Ok(())
            }
        }
    }
}

/// Map a key event to an application action, or `None` to let it reach the shell.
///
/// The bindings come from `cmux-keymap`, whose governing rule is that a **bare `Ctrl+<key>` is never
/// an app action** — it belongs to the shell. Splits therefore live on `Alt+Shift+…`, matching
/// Windows Terminal, and `Ctrl+D` stays EOF.
fn app_action(vk: u16, mods: Mods) -> Option<Action> {
    let alt_shift = mods.contains(Mods::ALT) && mods.contains(Mods::SHIFT);
    let ctrl_shift = mods.contains(Mods::CTRL) && mods.contains(Mods::SHIFT);
    let ctrl_alt = mods.contains(Mods::CTRL) && mods.contains(Mods::ALT);

    // VK codes for OEM keys: '=' is VK_OEM_PLUS (0xBB), '-' is VK_OEM_MINUS (0xBD).
    const VK_OEM_PLUS: u16 = 0xBB;
    const VK_OEM_MINUS: u16 = 0xBD;
    const VK_W: u16 = 0x57;

    match vk {
        VK_OEM_PLUS if alt_shift => Some(Action::SplitRight),
        VK_OEM_MINUS if alt_shift => Some(Action::SplitDown),
        VK_W if ctrl_shift => Some(Action::ClosePane),
        // macOS used ⌘⇧↩ for zoom; Ctrl+Shift+Enter is the app-namespace equivalent.
        0x0D if ctrl_shift => Some(Action::ToggleZoom),
        // Directional focus on Ctrl+Alt+arrows — the content namespace, keeping plain arrows and
        // Ctrl+arrows free for the shell's line editing.
        _ if ctrl_alt => match windows::Win32::UI::Input::KeyboardAndMouse::VIRTUAL_KEY(vk) {
            VK_LEFT => Some(Action::FocusLeft),
            VK_RIGHT => Some(Action::FocusRight),
            VK_UP => Some(Action::FocusUp),
            VK_DOWN => Some(Action::FocusDown),
            _ => None,
        },
        _ => None,
    }
}

/// Read the current modifier state.
///
/// `GetKeyState`'s high bit means "held". Taken at message time rather than tracked incrementally so
/// a modifier pressed while the window was unfocused cannot desynchronise.
fn current_mods() -> Mods {
    let down = |vk: windows::Win32::UI::Input::KeyboardAndMouse::VIRTUAL_KEY| {
        // SAFETY: GetKeyState is a pure query.
        (unsafe { GetKeyState(vk.0 as i32) } as u16 & 0x8000) != 0
    };
    let mut mods = Mods::NONE;
    if down(VK_SHIFT) {
        mods = mods.with(Mods::SHIFT);
    }
    if down(VK_CONTROL) {
        mods = mods.with(Mods::CTRL);
    }
    if down(VK_MENU) {
        mods = mods.with(Mods::ALT);
    }
    mods
}

/// Map a virtual-key code to a libghostty key, for keys that produce no `WM_CHAR`.
///
/// Printable characters deliberately return `None`: they arrive via `WM_CHAR`, which has already
/// applied the keyboard layout and any dead-key or IME composition. Translating them here instead
/// would break every non-US layout.
fn virtual_key_to_ghostty(vk: u16) -> Option<u32> {
    let vk = windows::Win32::UI::Input::KeyboardAndMouse::VIRTUAL_KEY(vk);
    Some(match vk {
        VK_RETURN => key::ENTER,
        VK_BACK => key::BACKSPACE,
        VK_TAB => key::TAB,
        VK_ESCAPE => key::ESCAPE,
        VK_DELETE => key::DELETE,
        VK_INSERT => key::INSERT,
        VK_HOME => key::HOME,
        VK_END => key::END,
        VK_PRIOR => key::PAGE_UP,
        VK_NEXT => key::PAGE_DOWN,
        VK_UP => key::ARROW_UP,
        VK_DOWN => key::ARROW_DOWN,
        VK_LEFT => key::ARROW_LEFT,
        VK_RIGHT => key::ARROW_RIGHT,
        _ if vk.0 >= VK_F1.0 && vk.0 <= VK_F12.0 => key::F1 + (vk.0 - VK_F1.0) as u32,
        _ => return None,
    })
}

unsafe extern "system" fn wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    unsafe {
        // Attach the Window to the HWND on WM_NCCREATE, the first message a window receives.
        if msg == WM_NCCREATE {
            let cs = lparam.0 as *const CREATESTRUCTW;
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, (*cs).lpCreateParams as isize);
            return DefWindowProcW(hwnd, msg, wparam, lparam);
        }

        let state = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut Window;

        match msg {
            WM_SIZE => {
                if let Some(state) = state.as_mut() {
                    let width = (lparam.0 & 0xFFFF) as u32;
                    let height = ((lparam.0 >> 16) & 0xFFFF) as u32;
                    // A failed relayout must not take the window down; log and keep the last good
                    // layout. Sprint 1 replaces eprintln with the real diagnostic sink.
                    if let Err(err) = state.on_resize(width, height) {
                        eprintln!("cmux-win: resize failed: {err}");
                    }
                }
                LRESULT(0)
            }
            WM_KEYDOWN | WM_SYSKEYDOWN => {
                if let Some(state) = state.as_mut() {
                    // App chords first. Per cmux-keymap, splits live on Alt+Shift+… because plain
                    // Ctrl+<key> belongs to the shell (Ctrl+D is EOF, not "split right").
                    if let Some(action) = app_action(wparam.0 as u16, current_mods()) {
                        if let Err(err) = state.perform(action) {
                            eprintln!("cmux-win: {action:?} failed: {err}");
                        }
                        return LRESULT(0);
                    }
                    if let Some(ghostty_key) = virtual_key_to_ghostty(wparam.0 as u16) {
                        let press = KeyPress::key(ghostty_key).with_mods(current_mods());
                        state.send_key(&press);
                        return LRESULT(0);
                    }
                }
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
            WM_CHAR => {
                // WM_CHAR carries layout- and IME-resolved text, so this is also the path composed
                // CJK input arrives on. Control characters are filtered: Ctrl+key already produced a
                // WM_KEYDOWN, and the encoder applies the modifier itself.
                if let Some(state) = state.as_mut()
                    && let Some(ch) = char::from_u32(wparam.0 as u32)
                    && !ch.is_control()
                {
                    let press = KeyPress::text(ch.to_string()).with_mods(current_mods());
                    state.send_key(&press);
                }
                LRESULT(0)
            }
            msg if msg == WM_CMUX_DEBUG_ACTION
                && std::env::var_os("CMUX_DEBUG_ACTIONS").is_some() =>
            {
                if let Some(state) = state.as_mut()
                    && let Some(action) = Action::from_index(wparam.0)
                    && let Err(err) = state.perform(action)
                {
                    eprintln!("cmux-win: debug {action:?} failed: {err}");
                }
                LRESULT(0)
            }
            WM_LBUTTONDOWN => {
                if let Some(state) = state.as_mut() {
                    let (x, y) = (loword(lparam), hiword(lparam));
                    let mut captured = None;
                    if let Some(workspace) = state.workspace.as_mut() {
                        // Grabbing a divider wins over focusing the pane underneath it.
                        if let Some(split) = workspace.begin_divider_drag(x, y) {
                            captured = Some(split);
                        } else if let Some(pane) = workspace.pane_at(x, y) {
                            workspace.focus_pane(pane);
                        }
                    }
                    if let Some(split) = captured {
                        state.drag = Some((split, x, y));
                        let _ = SetCapture(hwnd);
                    }
                    let _ = state.redraw_all();
                }
                LRESULT(0)
            }
            WM_MOUSEMOVE => {
                if let Some(state) = state.as_mut()
                    && let Some((split, last_x, last_y)) = state.drag
                {
                    let (x, y) = (loword(lparam), hiword(lparam));
                    // Only the component along the divider's own axis matters; the other is noise.
                    let vertical = state
                        .workspace
                        .as_ref()
                        .is_some_and(|w| w.divider_is_vertical(split));
                    let delta = if vertical { x - last_x } else { y - last_y };
                    if let Err(err) = state.drag_divider(split, delta) {
                        eprintln!("cmux-win: divider drag failed: {err}");
                    }
                    state.drag = Some((split, x, y));
                }
                LRESULT(0)
            }
            WM_LBUTTONUP => {
                if let Some(state) = state.as_mut()
                    && state.drag.take().is_some()
                {
                    let _ = ReleaseCapture();
                }
                LRESULT(0)
            }
            WM_TIMER => {
                if let Some(state) = state.as_mut()
                    && let Err(err) = state.tick()
                {
                    eprintln!("cmux-win: tick failed: {err}");
                }
                LRESULT(0)
            }
            WM_PAINT => {
                // All pixels come from the composition tree, so there is nothing to paint here.
                // The region still has to be validated or Windows resends WM_PAINT forever.
                let _ = ValidateRect(Some(hwnd), None);
                LRESULT(0)
            }
            WM_DESTROY => {
                if let Some(state) = state.as_ref() {
                    state.save_layout();
                }
                let _ = KillTimer(Some(hwnd), PANE_TIMER_ID);
                PostQuitMessage(0);
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }
}

/// Host the control socket on a background thread.
///
/// Sprint 3 built the server and proved it against a headless harness (`cmux-controld`), but the
/// GUI binary never hosted one — so `cmux` from a shell reported "No live cmux socket found" even
/// with the app running. The harness's own docs said "the real app hosts the same Server on its own
/// thread"; this is that.
///
/// Failing to bind is **not** fatal. Another instance may legitimately own the pipe, and a terminal
/// that refuses to start because its automation port is taken would be worse than one without
/// scripting.
fn spawn_control_server(variant: &cmux_control_pipe::Variant) -> Option<cmux_control_app::SharedApp> {
    use std::sync::{Arc, Mutex};

    let app: cmux_control_app::SharedApp = Arc::new(Mutex::new(cmux_control_app::App::new()));

    // `CmuxOnly` is the shipped default and matches macOS: `cmux` is meant to run from inside a cmux
    // pane, so the caller is a descendant of this process. CMUX_ACCESS_MODE=allow-all relaxes it for
    // scripting from an arbitrary shell, which is what the PowerShell module needs.
    let mode = match std::env::var("CMUX_ACCESS_MODE").as_deref() {
        Ok("allow-all") => cmux_control_auth::AccessMode::AllowAll,
        Ok("automation") => cmux_control_auth::AccessMode::Automation,
        Ok("off") => cmux_control_auth::AccessMode::Off,
        _ => cmux_control_auth::AccessMode::CmuxOnly,
    };

    match cmux_control_app::Server::bind_with_mode(variant, Arc::clone(&app), mode) {
        Ok(server) => {
            eprintln!("cmux-win: control socket on {} ({mode:?})", server.name());
            std::thread::Builder::new()
                .name("cmux-control".into())
                .spawn(move || {
                    if let Err(error) = server.serve_forever() {
                        eprintln!("cmux-win: control socket stopped: {error}");
                    }
                })
                .ok()?;
            Some(app)
        }
        Err(error) => {
            eprintln!("cmux-win: control socket unavailable: {error}");
            None
        }
    }
}

fn run() -> Result<()> {
    // Bind before the window exists so a CLI racing startup still finds the pipe.
    // A debug build serves the dev pipe so it cannot collide with an installed cmux. The optional
    // tag mirrors `reload.sh --tag` on macOS: several dev builds can run side by side.
    let variant = if cfg!(debug_assertions) {
        cmux_control_pipe::Variant::Dev(std::env::var("CMUX_TAG").ok())
    } else {
        cmux_control_pipe::Variant::Stable
    };
    let control_app = spawn_control_server(&variant);

    // Per-monitor-v2 before any HWND exists, or the window is created with the wrong DPI and
    // DirectComposition visuals are scaled by the OS instead of by us.
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }

    let instance = unsafe { GetModuleHandleW(None)? };
    let class_name = w!("CmuxWinMainWindow");

    let wc = WNDCLASSW {
        hCursor: unsafe { LoadCursorW(None, IDC_ARROW)? },
        hInstance: instance.into(),
        lpszClassName: class_name,
        lpfnWndProc: Some(wndproc),
        ..Default::default()
    };
    if unsafe { RegisterClassW(&wc) } == 0 {
        // `from_thread` reads GetLastError; windows-core 0.62 has no `from_win32`.
        return Err(windows_core::Error::from_thread());
    }

    // Built before the window so WM_NCCREATE can hand it straight to the wndproc. Leaked into the
    // HWND's user data; reclaimed when the process exits.
    let state = Box::into_raw(Box::new(Window::new(None)?));
    // SAFETY: `state` was just allocated and is not yet shared with the window procedure.
    unsafe { (*state).control = control_app };

    let hwnd = unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            class_name,
            w!("cmux"),
            WS_OVERLAPPEDWINDOW,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            1280,
            800,
            None,
            None,
            Some(instance.into()),
            Some(state as *const c_void),
        )?
    };

    // The headless Window built above has no target; rebind it to this HWND now that one exists.
    unsafe {
        let state = &mut *state;
        let target = state.dcomp.CreateTargetForHwnd(hwnd, true)?;
        target.SetRoot(state.root())?;
        state._target = Some(target);
        state.dcomp.Commit()?;
    }

    // Start the shell now that the window has a size, then drive it from a timer.
    unsafe {
        let state = &mut *state;
        if let Err(err) = state.start_workspace(1280, 800) {
            eprintln!("cmux-win: could not start workspace: {err}");
        }
    }

    unsafe {
        let _ = ShowWindow(hwnd, SW_SHOW);
        SetTimer(Some(hwnd), PANE_TIMER_ID, 16, None);
    }

    let mut msg = MSG::default();
    while unsafe { GetMessageW(&mut msg, None, 0, 0) }.as_bool() {
        unsafe {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    Ok(())
}

fn main() -> Result<()> {
    if std::env::args().any(|a| a == "--version") {
        println!("cmux-win {}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }
    run()
}
