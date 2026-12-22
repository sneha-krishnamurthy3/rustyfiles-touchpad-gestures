//! "Is a full-screen application in front?", so the islands can get out of the way of a game or a video and come back after it.
//!
//! The decision is pure ([`is_fullscreen`]): the window in front covers the whole monitor, is not the desktop or a shell window, is
//! not one of ours, and is not an ordinary maximised window. A maximised window covers the whole monitor too when the Windows
//! taskbar hides itself; it keeps its title bar, or (a frameless Electron or Qt window) its sizing frame together with the maximised
//! state. A game or a full-screen video has neither. Exceptions that keep `WS_CAPTION` bits in `GWL_STYLE` while presenting full
//! screen: a UWP frame window fitting the monitor exactly, and a borderless `WS_POPUP` window without a sizing frame (`WS_THICKFRAME`,
//! e.g. SDL / Source 2 games in borderless full-screen mode).

use super::layout::Rect;
use std::sync::RwLock;

/// Programs whose windows never count as full-screen applications, whatever they cover (setting `dock_fullscreen_ignored_apps`):
/// a DAW that paints its own title bar over the whole monitor, a screenshot tool's overlay. Lower-case file names, `.exe` added.
static IGNORED: RwLock<Vec<String>> = RwLock::new(Vec::new());

/// Parses the setting's text: file names separated by commas or semicolons, `.exe` optional, case ignored.
pub fn parse_ignored(list: &str) -> Vec<String> {
    list.split([',', ';'])
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .map(|s| if s.ends_with(".exe") { s } else { format!("{s}.exe") })
        .collect()
}

/// Sets the programs the full-screen test leaves alone (see [`IGNORED`]).
pub fn set_ignored_apps(list: &str) {
    let parsed = parse_ignored(list);
    if let Ok(mut g) = IGNORED.write() {
        *g = parsed;
    }
}

/// Whether process `pid` runs one of the ignored programs.
fn is_ignored_process(pid: u32) -> bool {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW};
    let Ok(list) = IGNORED.read() else { return false };
    if list.is_empty() || pid == 0 {
        return false;
    }
    unsafe {
        let Ok(h) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else { return false };
        let mut buf = [0u16; 1024];
        let mut n = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, windows::core::PWSTR(buf.as_mut_ptr()), &mut n).is_ok();
        let _ = CloseHandle(h);
        if !ok {
            return false;
        }
        let path = String::from_utf16_lossy(&buf[..n as usize]).to_ascii_lowercase();
        let file = path.rsplit(['\\', '/']).next().unwrap_or(&path);
        list.iter().any(|x| x == file)
    }
}

/// What the decision needs to know about the window in front.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Foreground {
    pub rect: Rect,
    /// A window of a program the user listed in `dock_fullscreen_ignored_apps`: never full screen.
    pub ignored: bool,
    /// The desktop, the taskbar, the Start menu or another piece of the shell.
    pub shell: bool,
    /// A window of this process (the islands themselves, the app's own windows).
    pub own: bool,
    /// Has both the border and the dialog-frame style bits that make a title bar (`WS_CAPTION`).
    pub caption: bool,
    /// Is maximised (`WS_MAXIMIZE`) and has a sizing frame (`WS_THICKFRAME`): an ordinary maximised window, however it paints its
    /// own title bar.
    pub maximized_frame: bool,
    /// A `WS_POPUP` window without a sizing frame (`WS_THICKFRAME`): games in borderless full-screen mode (such as SDL / Source 2)
    /// may keep `WS_CAPTION` bits in `GWL_STYLE` while covering the monitor as a borderless popup.
    pub borderless_popup: bool,
    /// An `ApplicationFrameWindow`: the frame every UWP app lives in.
    pub uwp_frame: bool,
    /// A screen-capture program's overlay ([`is_capture_overlay`]).
    pub capture: bool,
}

/// The programs whose screenshot overlay covers the monitor for a moment and takes the foreground (Win+Shift+S, Print Screen):
/// Windows 11's Snipping Tool, the older screen clipping host and Snip & Sketch. Windows' taskbar and its open flyouts stay as they
/// are under that overlay, and so a screenshot is expected to show the dock as it is: hiding it for "a full-screen app" took it out
/// of every screenshot. Matched by the program's file name (the overlay's class, `XamlWindow`, is any WinUI 3 app's). Print Screen
/// may belong to another program than Windows' own: Photoshop Express (`PSExpressCore.exe`, whose "ScreenshotWindow" is a
/// borderless topmost window on every monitor, seen on a user's PC where Print Screen closed the open panel), and the capture tools
/// people bind to it in its place (issue 2819: PixPin's shortcut took the foreground while its overlay was up, and the dock went out
/// of the picture with the area the user was picking).
pub const CAPTURE_EXES: [&str; 9] = [
    "SnippingTool.exe",
    "ScreenClippingHost.exe",
    "ScreenSketch.exe",
    "PSExpressCore.exe",
    "ShareX.exe",
    "Greenshot.exe",
    "Lightshot.exe",
    "flameshot.exe",
    "PixPin.exe",
];

/// Whether `path` (a program's path or file name) is one of [`CAPTURE_EXES`].
pub fn is_capture_exe(path: &str) -> bool {
    let name = path.rsplit(['\\', '/']).next().unwrap_or(path);
    CAPTURE_EXES.iter().any(|e| e.eq_ignore_ascii_case(name))
}

/// Whether window `hwnd` belongs to a screen-capture program. The answer for the last window asked is kept (the dock asks every
/// half second and the panels more often; the overlay is one window while it is up), so the program is looked up once per window.
pub fn is_capture_window(hwnd: isize) -> bool {
    use std::sync::Mutex;
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId;
    static LAST: Mutex<Option<(isize, u32, bool)>> = Mutex::new(None);
    if hwnd == 0 {
        return false;
    }
    let mut pid = 0u32;
    unsafe { GetWindowThreadProcessId(HWND(hwnd as *mut _), Some(&mut pid)) };
    if pid == 0 {
        return false;
    }
    let mut last = LAST.lock().unwrap_or_else(|p| p.into_inner());
    if let Some((h, p, yes)) = *last
        && h == hwnd
        && p == pid
    {
        return yes;
    }
    // (a program whose file cannot be read, a protected one, is remembered as not a capture: its window is not asked again every poll)
    let yes = crate::tasklist::exe_of(pid).is_some_and(|exe| is_capture_exe(&exe.to_string_lossy()));
    *last = Some((hwnd, pid, yes));
    yes
}

/// Whether `hwnd` is a screen-capture program's OVERLAY: one of its windows that is topmost and covers its whole monitor. The program's
/// own editor window (Snipping Tool's, Photoshop Express's) is an ordinary window, maximised or not, and a dock panel must close when a
/// click goes to it like to any other. (Not "no title bar": Snipping Tool's WinUI overlay keeps the caption bits, `0x00C00000`.)
pub fn is_capture_overlay(hwnd: isize) -> bool {
    use windows::Win32::Foundation::{HWND, RECT};
    use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow};
    use windows::Win32::UI::WindowsAndMessaging::{GWL_EXSTYLE, GetWindowLongPtrW, GetWindowRect, WS_EX_TOPMOST};
    if !is_capture_window(hwnd) {
        return false;
    }
    let h = HWND(hwnd as *mut _);
    let mut r = RECT::default();
    let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
    // SAFETY: plain reads of a window's and its monitor's rectangles; a window that went meanwhile fails and is no overlay.
    unsafe {
        if GetWindowLongPtrW(h, GWL_EXSTYLE) as u32 & WS_EX_TOPMOST.0 == 0 {
            return false;
        }
        if GetWindowRect(h, &mut r).is_err() || !GetMonitorInfoW(MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST), &mut mi).as_bool() {
            return false;
        }
    }
    let m = mi.rcMonitor;
    Rect::new(r.left, r.top, r.right, r.bottom).covers(&Rect::new(m.left, m.top, m.right, m.bottom))
}

/// The frame window of every UWP app.
pub const UWP_FRAME_CLASS: &str = "ApplicationFrameWindow";

/// Window classes of the shell: they may cover the whole screen without being a full-screen application.
///
/// `Shell_LightDismissOverlay` is the invisible, click-catching sheet Windows lays over every monitor behind the clipboard (Win+V)
/// and emoji (Win+.) panels so a click outside closes them: it covers the screen without a title bar, so it looked like a full-screen
/// program and the dock hid on the monitors where the panel was not (issues 1538, 1695).
///
/// `#32769` is the desktop window itself, the root of every other: visible, without a title bar, as large as the primary monitor. No
/// walk over the windows meets it, but a chain of owners can end at it: Zoom makes it the owner of its thumbnail's windows while the
/// meeting is minimised, so the thumbnail in front was taken for a dialog of a full-screen Zoom (issue 2944).
pub const SHELL_CLASSES: [&str; 10] = [
    "#32769",
    "Shell_LightDismissOverlay",
    "Progman",
    "WorkerW",
    "Shell_TrayWnd",
    "Shell_SecondaryTrayWnd",
    "Windows.UI.Core.CoreWindow",
    "XamlExplorerHostIslandWindow",
    "MultitaskingViewFrame",
    "TaskListThumbnailWnd",
];

/// Whether `class` (a window class name) belongs to the shell.
pub fn is_shell_class(class: &str) -> bool {
    SHELL_CLASSES.iter().any(|c| c.eq_ignore_ascii_case(class))
}

/// The decision: `fg` is the window in front (`None`: nothing is, or it could not be read), `monitor` the primary monitor's whole
/// rectangle (not its work area).
pub fn is_fullscreen(fg: Option<&Foreground>, monitor: Rect) -> bool {
    let Some(fg) = fg else { return false };
    if fg.shell || fg.own || fg.ignored || fg.maximized_frame || fg.capture {
        return false;
    }
    if monitor.width() <= 0 || monitor.height() <= 0 || !fg.rect.covers(&monitor) {
        return false;
    }
    // a title bar means an ordinary window that happens to reach the edges - except a UWP app's frame fitting the monitor exactly,
    // or a borderless WS_POPUP without a sizing frame (e.g. SDL / Source 2 games keeping WS_CAPTION in borderless full-screen mode)
    !fg.caption || (fg.uwp_frame && fg.rect == monitor) || fg.borderless_popup
}

/// `WS_CAPTION` is `WS_BORDER | WS_DLGFRAME`: both bits make a title bar.
pub const WS_CAPTION_BITS: u32 = 0x00C0_0000;

pub fn has_caption(style: u32) -> bool {
    style & WS_CAPTION_BITS == WS_CAPTION_BITS
}

const WS_POPUP: u32 = 0x8000_0000;
const WS_MAXIMIZE: u32 = 0x0100_0000;
const WS_THICKFRAME: u32 = 0x0004_0000;
const WS_MAXIMIZEBOX: u32 = 0x0001_0000;
const WS_EX_DLGMODALFRAME: u32 = 0x0000_0001;
const WS_EX_TOOLWINDOW_BIT: u32 = 0x0000_0080;
const WS_EX_APPWINDOW_BIT: u32 = 0x0004_0000;

/// A maximised window with a sizing frame (see [`Foreground::maximized_frame`]).
pub fn has_maximized_frame(style: u32) -> bool {
    style & (WS_MAXIMIZE | WS_THICKFRAME) == (WS_MAXIMIZE | WS_THICKFRAME)
}

/// A `WS_POPUP` window without a sizing frame (`WS_THICKFRAME`) (see [`Foreground::borderless_popup`]).
pub fn is_borderless_popup(style: u32) -> bool {
    (style & WS_POPUP) != 0 && (style & WS_THICKFRAME) == 0
}

/// Whether a non-fullscreen window looks like an auxiliary dialog/popup/panel (settings, subtitle picker, context menu)
/// rather than an independent top-level app window (such as a second browser window or another UWP app sharing
/// `ApplicationFrameHost.exe`).
pub fn is_auxiliary_window(class: &str, style: u32, ex_style: u32, has_owner: bool) -> bool {
    if !has_owner && class.eq_ignore_ascii_case(UWP_FRAME_CLASS) {
        return false;
    }
    if class == "#32770" {
        return true;
    }
    if ex_style & (WS_EX_DLGMODALFRAME | WS_EX_TOOLWINDOW_BIT) != 0 {
        return true;
    }
    if style & WS_POPUP != 0 {
        return true;
    }
    if ex_style & WS_EX_APPWINDOW_BIT != 0 {
        return false;
    }
    has_owner || (style & WS_MAXIMIZEBOX) == 0
}

/// Classification of one visible top-level window behind a foreground auxiliary popup on the same monitor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BehindWindow {
    /// Same process and full-screen on this monitor.
    SameAppFullscreen,
    /// Same process, not full-screen (e.g. a parent dialog behind a nested font/file picker).
    SameAppOther,
    /// A window of a different process or the desktop covering the monitor: stops the search.
    OtherBlocker,
}

/// Pure rule for walking windows directly behind an auxiliary popup of the same process: keeps full-screen
/// active only when a full-screen window of the same app sits directly behind it with no foreign app in between.
pub fn same_app_fullscreen_behind(behind: &[BehindWindow]) -> bool {
    for &w in behind {
        match w {
            BehindWindow::SameAppFullscreen => return true,
            BehindWindow::SameAppOther => continue,
            BehindWindow::OtherBlocker => return false,
        }
    }
    false
}

/// Whether a parent or owner of `h` is a window of the shell (the desktop's `Progman`/`WorkerW`). Desktop-icon organisers hang a
/// transparent overlay over the whole virtual desktop on the desktop window; clicking the empty desktop makes it the foreground
/// window, and it covers every monitor, so the dock hid as for a full-screen program (issue 4702, 360 Desktop Assistant).
fn has_shell_ancestor(h: windows::Win32::Foundation::HWND) -> bool {
    use windows::Win32::UI::WindowsAndMessaging::{GA_PARENT, GW_OWNER, GetAncestor, GetClassNameW, GetWindow};
    let class_of = |w| {
        let mut class = [0u16; 128];
        let n = unsafe { GetClassNameW(w, &mut class) };
        String::from_utf16_lossy(&class[..n.max(0) as usize])
    };
    let mut cur = h;
    for _ in 0..6 {
        let parent = unsafe { GetAncestor(cur, GA_PARENT) };
        let owner = unsafe { GetWindow(cur, GW_OWNER) }.unwrap_or_default();
        for up in [parent, owner] {
            // (the desktop window itself, "#32769", is every top-level window's parent: not a sign of a shell overlay)
            if !up.0.is_null() && up != cur {
                let c = class_of(up);
                if c != "#32769" && is_shell_class(&c) {
                    return true;
                }
            }
        }
        if parent.0.is_null() || parent == cur || class_of(parent) == "#32769" {
            return false;
        }
        cur = parent;
    }
    false
}

/// Reads window information for any given HWND. `None` when there is none or it cannot be measured.
pub(crate) fn window_info(h: windows::Win32::Foundation::HWND) -> Option<Foreground> {
    use windows::Win32::Foundation::RECT;
    use windows::Win32::System::Threading::GetCurrentProcessId;
    use windows::Win32::UI::WindowsAndMessaging::{GWL_STYLE, GetClassNameW, GetWindowLongPtrW, GetWindowRect, GetWindowThreadProcessId};
    if h.0.is_null() {
        return None;
    }
    unsafe {
        let mut r = RECT::default();
        GetWindowRect(h, &mut r).ok()?;
        let mut pid = 0u32;
        GetWindowThreadProcessId(h, Some(&mut pid));
        let mut class = [0u16; 128];
        let n = GetClassNameW(h, &mut class);
        let class = String::from_utf16_lossy(&class[..n.max(0) as usize]);
        let style = GetWindowLongPtrW(h, GWL_STYLE) as u32;
        Some(Foreground {
            rect: Rect::new(r.left, r.top, r.right, r.bottom),
            ignored: pid != GetCurrentProcessId() && is_ignored_process(pid),
            // (our own desktop's cover windows are the desktop: never a full-screen application, whichever process asks - the first
            // test knows this process's covers, the second reads the mark every cover of a build with this change carries, so that the
            // cover of ANOTHER host process of such a build is not taken for a game either. A cover of an older build carries no mark
            // and is not recognised; the cover pin, not this test, is what keeps a cover from ever reaching all four edges)
            shell: is_shell_class(&class) || has_shell_ancestor(h) || crate::desktop::cover::is_cover(h.0 as isize) || crate::desktop::cover::is_marked_cover(h.0 as isize),
            own: pid == GetCurrentProcessId(),
            caption: has_caption(style),
            maximized_frame: has_maximized_frame(style),
            borderless_popup: is_borderless_popup(style),
            uwp_frame: class.eq_ignore_ascii_case(UWP_FRAME_CLASS),
            capture: is_capture_overlay(h.0 as isize),
        })
    }
}

/// Reads the window in front. `None` when there is none or it cannot be measured.
pub fn foreground() -> Option<Foreground> {
    unsafe {
        let h = windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow();
        window_info(h)
    }
}

/// Whether a full-screen application is in front on `monitor` right now.
///
/// Designed for minimal CPU overhead (0ms, no full window enumeration):
/// 1. Fast-path: checks active `GetForegroundWindow()`.
/// 2. Spatial O(1) probe: samples `WindowFromPoint` at monitor center.
/// 3. Bounded Z-order walk: if needed, walks at most 15 top windows using `GetTopWindow`.
pub fn on_monitor(monitor: Rect) -> bool {
    use windows::Win32::Foundation::POINT;
    use windows::Win32::UI::WindowsAndMessaging::{GA_ROOT, GetAncestor, WindowFromPoint};

    if monitor.width() <= 0 || monitor.height() <= 0 {
        return false;
    }

    // 1. Fast path: if the active foreground window covers this monitor and is full screen
    let fg_hwnd = unsafe { windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow() };
    let fg = window_info(fg_hwnd);
    if let Some(ref fg) = fg {
        if fg.rect.covers(&monitor) {
            return is_fullscreen(Some(fg), monitor);
        }
    }

    // If the active foreground window is on this monitor and NOT full screen (and not our dock or desktop),
    // then an ordinary window has active focus on this monitor, so it is not full screen — unless it is a
    // popup/dialog belonging to a full-screen window of the same app on this monitor (e.g. PotPlayer settings
    // opened over a full-screen video). Unrelated apps brought over a game never match and show the dock.
    if let Some(ref fg) = fg {
        if !fg.shell && !fg.own && crate::dock::covered::meets(fg.rect, monitor) {
            let overlap_w = fg.rect.right.min(monitor.right) - fg.rect.left.max(monitor.left);
            let overlap_h = fg.rect.bottom.min(monitor.bottom) - fg.rect.top.max(monitor.top);
            if overlap_w > 16 && overlap_h > 16 {
                return is_popup_of_fullscreen(fg_hwnd, monitor);
            }
        }
    }

    // 2. Spatial O(1) point query: a fullscreen video/game covers the center of the monitor
    let cx = monitor.left + monitor.width() / 2;
    let cy = monitor.top + monitor.height() / 2;
    let child = unsafe { WindowFromPoint(POINT { x: cx, y: cy }) };
    if !child.0.is_null() {
        let root = unsafe { GetAncestor(child, GA_ROOT) };
        if !root.0.is_null() {
            if let Some(w) = window_info(root) {
                if !w.shell && !w.own && w.rect.covers(&monitor) {
                    return is_fullscreen(Some(&w), monitor);
                }
            }
        }
    }

    // 3. Bounded Z-order walk (at most 15 windows, early exit on first match on this monitor)
    topmost_on_monitor(monitor)
}

/// Whether `hwnd` is a dialog/popup belonging to a full-screen window of the same app on `monitor`:
/// 1. Its Win32 `GW_OWNER` chain reaches a visible full-screen window on `monitor`, OR
/// 2. It is an auxiliary popup/dialog (`is_auxiliary_window`) whose own process has a visible full-screen window
///    directly behind it on `monitor` with no foreign application window in between.
fn is_popup_of_fullscreen(hwnd: windows::Win32::Foundation::HWND, monitor: Rect) -> bool {
    use windows::Win32::Foundation::RECT;
    use windows::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute};
    use windows::Win32::System::Threading::GetCurrentProcessId;
    use windows::Win32::UI::WindowsAndMessaging::{
        GW_HWNDNEXT, GW_OWNER, GWL_EXSTYLE, GWL_STYLE, GetClassNameW, GetWindow, GetWindowLongPtrW, GetWindowRect,
        GetWindowThreadProcessId, IsIconic, IsWindowVisible, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
    };

    if hwnd.0.is_null() {
        return false;
    }

    unsafe {
        let is_cloaked = |h| {
            let mut cloaked = 0u32;
            DwmGetWindowAttribute(h, DWMWA_CLOAKED, &mut cloaked as *mut u32 as *mut _, 4).is_ok() && cloaked != 0
        };

        // 1. Direct Win32 owner chain (e.g. Font picker -> Preferences -> Full-screen PotPlayer).
        let mut cur = hwnd;
        let mut has_owner = false;
        for _ in 0..8 {
            let Ok(owner) = GetWindow(cur, GW_OWNER) else { break };
            if owner.0.is_null() || owner == cur {
                break;
            }
            has_owner = true;
            if IsWindowVisible(owner).as_bool() && !IsIconic(owner).as_bool() && !is_cloaked(owner)
                && let Some(info) = window_info(owner)
                && is_fullscreen(Some(&info), monitor)
            {
                return true;
            }
            cur = owner;
        }

        // 2. Unowned (or indirectly owned) auxiliary popup/dialog of the same process directly over its full-screen window.
        let mut fg_pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut fg_pid));
        let own_pid = GetCurrentProcessId();
        if fg_pid == 0 || fg_pid == own_pid {
            return false;
        }
        let style = GetWindowLongPtrW(hwnd, GWL_STYLE) as u32;
        let ex_style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
        let mut class = [0u16; 128];
        let n = GetClassNameW(hwnd, &mut class);
        let class = String::from_utf16_lossy(&class[..n.max(0) as usize]);
        if !is_auxiliary_window(&class, style, ex_style, has_owner) {
            return false;
        }

        let mut behind = Vec::with_capacity(8);
        let mut next = hwnd;
        for _ in 0..20 {
            let Ok(h) = GetWindow(next, GW_HWNDNEXT) else { break };
            if h.0.is_null() {
                break;
            }
            next = h;
            if !IsWindowVisible(h).as_bool() || IsIconic(h).as_bool() || is_cloaked(h) {
                continue;
            }
            let mut r = RECT::default();
            if GetWindowRect(h, &mut r).is_err() {
                continue;
            }
            let w_rect = Rect::new(r.left, r.top, r.right, r.bottom);
            let overlap_w = w_rect.right.min(monitor.right) - w_rect.left.max(monitor.left);
            let overlap_h = w_rect.bottom.min(monitor.bottom) - w_rect.top.max(monitor.top);
            if overlap_w <= 16 || overlap_h <= 16 {
                continue;
            }
            let mut pid = 0u32;
            GetWindowThreadProcessId(h, Some(&mut pid));
            if pid == own_pid {
                continue;
            }
            if pid == fg_pid {
                if let Some(info) = window_info(h) && is_fullscreen(Some(&info), monitor) {
                    behind.push(BehindWindow::SameAppFullscreen);
                    break;
                }
                behind.push(BehindWindow::SameAppOther);
                continue;
            }
            // Skip transient foreign overlays/tool windows; an ordinary foreign app window or desktop ends the search.
            let ex = GetWindowLongPtrW(h, GWL_EXSTYLE) as u32;
            let tool = ex & (WS_EX_TOOLWINDOW.0 | WS_EX_NOACTIVATE.0) != 0;
            let owned = GetWindow(h, GW_OWNER).is_ok_and(|o| !o.is_invalid() && !o.0.is_null());
            if let Some(info) = window_info(h) {
                if info.shell {
                    if info.rect.covers(&monitor) {
                        behind.push(BehindWindow::OtherBlocker);
                        break;
                    }
                } else if !tool && !owned {
                    behind.push(BehindWindow::OtherBlocker);
                    break;
                }
            }
        }
        same_app_fullscreen_behind(&behind)
    }
}

fn topmost_on_monitor(monitor: Rect) -> bool {
    use windows::Win32::Foundation::{HWND, RECT};
    use windows::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute};
    use windows::Win32::System::Threading::GetCurrentProcessId;
    use windows::Win32::UI::WindowsAndMessaging::{
        GW_HWNDNEXT, GW_OWNER, GWL_EXSTYLE, GetTopWindow, GetWindow, GetWindowLongPtrW, GetWindowRect,
        GetWindowThreadProcessId, IsIconic, IsWindowVisible, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
    };

    let own_pid = unsafe { GetCurrentProcessId() };

    unsafe {
        let mut h = match GetTopWindow(None) {
            Ok(h) if !h.0.is_null() => h,
            _ => return false,
        };

        // At most 15 windows in Z-order: the top window on any monitor is always within the first few.
        for _ in 0..15 {
            if IsWindowVisible(h).as_bool() && !IsIconic(h).as_bool() {
                let mut r = RECT::default();
                if GetWindowRect(h, &mut r).is_ok() {
                    let w_rect = Rect::new(r.left, r.top, r.right, r.bottom);
                    // Fast integer check: does window overlap with this monitor?
                    let overlap_w = w_rect.right.min(monitor.right) - w_rect.left.max(monitor.left);
                    let overlap_h = w_rect.bottom.min(monitor.bottom) - w_rect.top.max(monitor.top);

                    if overlap_w > 16 && overlap_h > 16 {
                        // Check if it's a tool/popup window or owned
                        let ex = GetWindowLongPtrW(h, GWL_EXSTYLE) as u32;
                        let tool = ex & (WS_EX_TOOLWINDOW.0 | WS_EX_NOACTIVATE.0) != 0;
                        let owned = GetWindow(h, GW_OWNER).is_ok_and(|o| !o.is_invalid() && !o.0.is_null());

                        let mut pid = 0u32;
                        GetWindowThreadProcessId(h, Some(&mut pid));

                        let mut cloaked = 0u32;
                        let _ = DwmGetWindowAttribute(h, DWMWA_CLOAKED, &mut cloaked as *mut _ as *mut _, 4);

                        if !tool && !owned && pid != own_pid && cloaked == 0 {
                            if let Some(fg) = window_info(h) {
                                if fg.shell {
                                    if fg.rect.covers(&monitor) {
                                        return false; // Desktop wallpaper covers monitor
                                    }
                                } else {
                                    // Topmost application window on this monitor found!
                                    return is_fullscreen(Some(&fg), monitor) || is_popup_of_fullscreen(h, monitor);
                                }
                            }
                        }
                    }
                }
            }

            match GetWindow(HWND(h.0), GW_HWNDNEXT) {
                Ok(next) if !next.0.is_null() => h = next,
                _ => break,
            }
        }
    }

    false
}

/// Whether a program holds the screen in exclusive Direct3D full screen (`QUNS_RUNNING_D3D_FULL_SCREEN`): nothing may be drawn over it
/// without breaking it (HyperIsland stays away then; over a borderless full-screen window it may show).
pub fn exclusive_d3d() -> bool {
    use windows::Win32::UI::Shell::{QUNS_RUNNING_D3D_FULL_SCREEN, SHQueryUserNotificationState};
    unsafe { SHQueryUserNotificationState() }.is_ok_and(|s| s == QUNS_RUNNING_D3D_FULL_SCREEN)
}

/// Whether a full-screen application is in front on the primary monitor right now. Cheap (a few window calls): fine to call every
/// half second or on every foreground change.
pub fn on_primary() -> bool {
    let Some(m) = super::system::primary_monitor() else { return false };
    on_monitor(m.rect)
}

/// Whether the window in front is a full screen application on its own monitor (issue 4248). The HyperSearch
/// hotkey asks this so it stays closed over a game on any monitor and not only the primary one. The decision
/// is the same one the dock uses so a maximised window and a screenshot overlay never count.
pub fn foreground_is_fullscreen() -> bool {
    use windows::Win32::Foundation::POINT;
    use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint};
    let Some(fg) = foreground() else { return false };
    let center = POINT { x: fg.rect.left + fg.rect.width() / 2, y: fg.rect.top + fg.rect.height() / 2 };
    let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
    // SAFETY: a plain read of the monitor rectangle. A monitor that went meanwhile answers false.
    if !unsafe { GetMonitorInfoW(MonitorFromPoint(center, MONITOR_DEFAULTTONEAREST), &mut mi) }.as_bool() {
        return false;
    }
    let m = mi.rcMonitor;
    is_fullscreen(Some(&fg), Rect::new(m.left, m.top, m.right, m.bottom))
}

#[cfg(test)]
mod tests {
    use super::*;

    const MON: Rect = Rect::new(0, 0, 1920, 1080);

    fn fg(rect: Rect) -> Foreground {
        Foreground {
            rect,
            ignored: false,
            shell: false,
            own: false,
            caption: false,
            maximized_frame: false,
            borderless_popup: false,
            uwp_frame: false,
            capture: false,
        }
    }

    #[test]
    fn a_screenshot_overlay_is_never_full_screen() {
        // (Snipping Tool's overlay: a borderless window over the whole monitor, in front while the user picks the area)
        assert!(!is_fullscreen(Some(&Foreground { capture: true, ..fg(MON) }), MON));
    }

    #[test]
    fn capture_programs_are_known_by_their_file_name() {
        assert!(is_capture_exe(r"C:\Program Files\WindowsApps\Microsoft.ScreenSketch_11.2609.15.0_x64__8wekyb3d8bbwe\SnippingTool\SnippingTool.exe"));
        assert!(is_capture_exe("snippingtool.EXE"));
        assert!(is_capture_exe(r"C:\Windows\SystemApps\x\ScreenClippingHost.exe"));
        assert!(!is_capture_exe(r"C:\Windows\notepad.exe"));
        assert!(!is_capture_exe("SnippingToolX.exe"));
        // (Print Screen bound to Photoshop Express)
        assert!(is_capture_exe(r"C:\Program Files\WindowsApps\AdobeSystemsIncorporated.AdobePhotoshopExpress_6.11.0.0_x64__mtcwf2zmmt10c\PSExpressCore.exe"));
        assert!(is_capture_exe("sharex.exe"));
        // (issue 2819: PixPin's screenshot shortcut)
        assert!(is_capture_exe(r"C:\Program Files\PixPin\PixPin.exe"));
        assert!(!is_capture_window(0));
    }

    #[test]
    fn the_clipboard_panels_click_catcher_is_not_a_full_screen_program() {
        assert!(is_shell_class("Shell_LightDismissOverlay"));
        // (what was measured: a 4000 px popup without a caption from ShellAppRuntime, over the whole primary monitor)
        let mut f = fg(Rect::new(-618, -618, 3382, 3382));
        f.caption = false;
        f.shell = is_shell_class("Shell_LightDismissOverlay");
        assert!(!is_fullscreen(Some(&f), Rect::new(0, 0, 2560, 1440)));
    }

    #[test]
    fn a_game_covering_the_monitor_is_full_screen() {
        assert!(is_fullscreen(Some(&fg(MON)), MON));
        // a borderless window a few px bigger than the monitor
        assert!(is_fullscreen(Some(&fg(Rect::new(-1, -1, 1921, 1081))), MON));
    }

    #[test]
    fn an_ordinary_or_smaller_window_is_not() {
        assert!(!is_fullscreen(Some(&fg(Rect::new(0, 0, 1920, 1032))), MON), "a maximised window above the taskbar");
        assert!(!is_fullscreen(Some(&fg(Rect::new(100, 100, 900, 700))), MON));
        assert!(!is_fullscreen(Some(&fg(Rect::new(-32000, -32000, -31840, -31972))), MON), "a minimised window");
        assert!(!is_fullscreen(None, MON));
    }

    #[test]
    fn a_maximised_window_with_a_title_bar_is_not_even_without_a_taskbar() {
        // with the Windows taskbar on auto-hide a maximised window reaches the monitor's edges
        let max = Foreground { caption: true, ..fg(Rect::new(-8, -8, 1928, 1088)) };
        assert!(!is_fullscreen(Some(&max), MON));
    }

    #[test]
    fn a_frameless_maximised_window_is_not_full_screen_either() {
        // Electron / Qt windows without a title bar: maximised with a sizing frame, grown by the frame past the monitor
        let max = Foreground { maximized_frame: true, ..fg(Rect::new(-8, -8, 1928, 1088)) };
        assert!(!is_fullscreen(Some(&max), MON));
        // a game's borderless window has no sizing frame, whatever else it has
        assert!(is_fullscreen(Some(&fg(Rect::new(0, 0, 1920, 1080))), MON));
    }

    #[test]
    fn a_full_screen_uwp_app_keeps_its_title_bar_but_fits_the_monitor_exactly() {
        let uwp = |rect| Foreground { caption: true, uwp_frame: true, ..fg(rect) };
        assert!(is_fullscreen(Some(&uwp(MON)), MON));
        // maximised: a few px outside the monitor, not full screen
        assert!(!is_fullscreen(Some(&uwp(Rect::new(-8, -8, 1928, 1088))), MON));
        // an ordinary window with a title bar that fits the monitor exactly is still not
        assert!(!is_fullscreen(Some(&Foreground { caption: true, ..fg(MON) }), MON));
    }

    #[test]
    fn a_borderless_popup_game_keeping_caption_is_full_screen() {
        // e.g. Dota 2 / SDL_app borderless full-screen (style 0x96CA0000: WS_POPUP | WS_CAPTION, no WS_THICKFRAME)
        let style = 0x96CA_0000u32;
        assert!(has_caption(style));
        assert!(!has_maximized_frame(style));
        assert!(is_borderless_popup(style));
        assert!(!is_borderless_popup(style | WS_THICKFRAME), "a resizable popup with a sizing frame is not borderless");

        let game = |rect| Foreground { caption: true, borderless_popup: true, ..fg(rect) };
        assert!(is_fullscreen(Some(&game(MON)), MON));
        assert!(is_fullscreen(Some(&game(Rect::new(-1, -1, 1921, 1081))), MON));
        assert!(!is_fullscreen(Some(&game(Rect::new(100, 100, 900, 700))), MON), "a smaller popup dialog is not full screen");
    }

    #[test]
    fn an_ignored_program_is_never_full_screen() {
        // FL Studio: a borderless WS_POPUP painting its own title bar over the whole monitor
        assert!(!is_fullscreen(Some(&Foreground { ignored: true, borderless_popup: true, ..fg(MON) }), MON));
    }

    #[test]
    fn the_ignored_list_is_parsed_leniently() {
        assert_eq!(parse_ignored(" FL64.exe, lightshot ;; Game.EXE "), ["fl64.exe", "lightshot.exe", "game.exe"]);
        assert!(parse_ignored("  ").is_empty());
    }

    #[test]
    fn the_desktop_the_shell_and_ourselves_are_never_full_screen() {
        assert!(!is_fullscreen(Some(&Foreground { shell: true, ..fg(MON) }), MON));
        assert!(!is_fullscreen(Some(&Foreground { own: true, ..fg(MON) }), MON));
    }

    #[test]
    fn only_the_primary_monitor_counts() {
        // a game on a second monitor to the right does not cover the primary one
        assert!(!is_fullscreen(Some(&fg(Rect::new(1920, 0, 3840, 1080))), MON));
        // a degenerate monitor never makes everything full screen
        assert!(!is_fullscreen(Some(&fg(MON)), Rect::new(0, 0, 0, 0)));
    }

    #[test]
    fn shell_classes_and_styles() {
        assert!(is_shell_class("Progman"));
        assert!(is_shell_class("workerw"));
        assert!(is_shell_class("Shell_TrayWnd"));
        assert!(!is_shell_class("Chrome_WidgetWin_1"));
        assert!(has_caption(0x00C0_0000 | 0x1000_0000));
        assert!(!has_caption(0x8000_0000)); // WS_POPUP alone
        assert!(!has_caption(0x0080_0000)); // WS_BORDER alone
        assert!(has_maximized_frame(0x0100_0000 | 0x0004_0000 | 0x1000_0000));
        assert!(!has_maximized_frame(0x0100_0000), "maximised without a sizing frame (a game)");
        assert!(!has_maximized_frame(0x0004_0000), "a sizing frame without being maximised");
    }

    /// Read-only: the desktop window covers the primary monitor, visible and without a title bar, and a program can make it the owner
    /// of its windows: Zoom does for its thumbnail while the meeting is minimised, and a click on it hid the dock (issue 2944).
    #[test]
    fn the_desktop_window_at_the_end_of_an_owner_chain_is_not_a_full_screen_program() {
        use windows::Win32::UI::WindowsAndMessaging::GetDesktopWindow;
        let desktop = window_info(unsafe { GetDesktopWindow() }).expect("the desktop window can be measured");
        assert!(!is_fullscreen(Some(&desktop), desktop.rect), "{desktop:?}");
    }

    /// Read-only: a window that is nobody's cover carries no mark (the real marked case needs a window, which no test here shows).
    #[test]
    fn an_ordinary_window_is_not_a_marked_cover() {
        use windows::Win32::UI::WindowsAndMessaging::GetDesktopWindow;
        assert!(!crate::desktop::cover::is_marked_cover(0));
        assert!(!crate::desktop::cover::is_marked_cover(unsafe { GetDesktopWindow() }.0 as isize));
    }

    #[test]
    fn auxiliary_window_distinguishes_popups_from_independent_app_windows() {
        let normal_app = WS_CAPTION_BITS | WS_THICKFRAME | WS_MAXIMIZEBOX;
        assert!(is_auxiliary_window("#32770", normal_app, 0, false), "standard Win32 dialog (e.g. Preferences / Open File)");
        assert!(is_auxiliary_window("PotPlayer64", normal_app, WS_EX_DLGMODALFRAME, false), "modal dialog frame");
        assert!(is_auxiliary_window("PotPlayer64", normal_app, WS_EX_TOOLWINDOW_BIT, false), "floating tool panel");
        assert!(is_auxiliary_window("PotPlayer64", WS_POPUP, 0, false), "custom skin popup");
        assert!(is_auxiliary_window("PotPlayer64", normal_app, 0, true), "owned resizable panel without WS_EX_APPWINDOW");
        assert!(is_auxiliary_window("PotPlayer64", WS_CAPTION_BITS, 0, false), "non-maximizable unowned settings dialog");

        assert!(!is_auxiliary_window("Chrome_WidgetWin_1", normal_app, 0, false), "independent second browser window");
        assert!(!is_auxiliary_window("PotPlayer64", WS_CAPTION_BITS, WS_EX_APPWINDOW_BIT, false), "explicit taskbar app window");
        assert!(!is_auxiliary_window("PotPlayer64", normal_app, WS_EX_APPWINDOW_BIT, true), "hidden-owner taskbar app window");
        assert!(!is_auxiliary_window(UWP_FRAME_CLASS, WS_CAPTION_BITS, 0, false), "independent UWP app sharing ApplicationFrameHost PID");
    }

    #[test]
    fn same_app_popup_keeps_fullscreen_only_when_same_app_fullscreen_is_directly_behind() {
        assert!(same_app_fullscreen_behind(&[BehindWindow::SameAppFullscreen]));
        assert!(
            same_app_fullscreen_behind(&[BehindWindow::SameAppOther, BehindWindow::SameAppFullscreen]),
            "nested dialog (e.g. Font picker -> Preferences -> fullscreen video)"
        );
        assert!(
            !same_app_fullscreen_behind(&[BehindWindow::OtherBlocker, BehindWindow::SameAppFullscreen]),
            "an unrelated app sits between this popup and the fullscreen window"
        );
        assert!(!same_app_fullscreen_behind(&[BehindWindow::SameAppOther, BehindWindow::OtherBlocker]));
        assert!(!same_app_fullscreen_behind(&[]));
    }

    /// Read-only: the live read of the window in front is self-consistent (a rectangle that is not inverted, or no window at all).
    #[test]
    fn the_live_read_is_sane() {
        if let Some(f) = foreground() {
            assert!(f.rect.right >= f.rect.left && f.rect.bottom >= f.rect.top, "{f:?}");
        }
        on_primary(); // must not panic or hang
        on_monitor(MON);
        on_monitor(Rect::new(1920, 0, 3840, 1080));
    }
}
