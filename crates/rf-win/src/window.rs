//! Small top-level window helpers that GPUI does not expose.

use windows::Win32::Foundation::HWND;
use windows::Win32::UI::WindowsAndMessaging::{
    GWL_EXSTYLE, GetWindowLongPtrW, HWND_NOTOPMOST, HWND_TOPMOST, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SetWindowPos,
    WS_EX_TOPMOST,
};

/// Keeps the window above all non-topmost windows ("compact overlay" / always on top).
pub fn set_topmost(hwnd: isize, on: bool) -> windows::core::Result<()> {
    let after = if on { HWND_TOPMOST } else { HWND_NOTOPMOST };
    unsafe { SetWindowPos(HWND(hwnd as *mut _), Some(after), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE) }
}

pub fn is_topmost(hwnd: isize) -> bool {
    let ex = unsafe { GetWindowLongPtrW(HWND(hwnd as *mut _), GWL_EXSTYLE) };
    ex as u32 & WS_EX_TOPMOST.0 != 0
}

/// Whether the foreground window belongs to this process.
pub fn app_in_front() -> bool {
    use windows::Win32::System::Threading::GetCurrentProcessId;
    use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};
    unsafe {
        let fg = GetForegroundWindow();
        if fg.0.is_null() {
            return false;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(fg, Some(&mut pid));
        pid == GetCurrentProcessId()
    }
}

/// Window rectangle in physical pixels `[left, top, right, bottom]`, and whether it is maximized.
pub fn rect(hwnd: isize) -> Option<([i32; 4], bool)> {
    use windows::Win32::Foundation::RECT;
    use windows::Win32::UI::WindowsAndMessaging::{GetWindowRect, IsZoomed};
    let h = HWND(hwnd as *mut _);
    let mut r = RECT::default();
    unsafe { GetWindowRect(h, &mut r).ok()? };
    Some(([r.left, r.top, r.right, r.bottom], unsafe { IsZoomed(h).as_bool() }))
}

/// Restores (un-maximizes) and moves/resizes the window, physical pixels.
pub fn place(hwnd: isize, r: [i32; 4]) {
    use windows::Win32::UI::WindowsAndMessaging::{SW_RESTORE, SWP_NOZORDER, ShowWindow};
    let h = HWND(hwnd as *mut _);
    unsafe {
        let _ = ShowWindow(h, SW_RESTORE);
        let _ = SetWindowPos(h, None, r[0], r[1], r[2] - r[0], r[3] - r[1], SWP_NOZORDER | SWP_NOACTIVATE);
    }
}

/// Moves/resizes the window (physical pixels) without restoring, activating or reordering it: a popup that grows to its content
/// while another program keeps the keyboard.
pub fn place_quietly(hwnd: isize, r: [i32; 4]) {
    use windows::Win32::UI::WindowsAndMessaging::{SWP_NOOWNERZORDER, SWP_NOZORDER};
    let h = HWND(hwnd as *mut _);
    unsafe {
        let _ = SetWindowPos(h, None, r[0], r[1], r[2] - r[0], r[3] - r[1], SWP_NOZORDER | SWP_NOOWNERZORDER | SWP_NOACTIVATE);
    }
}

/// Whether the window under the mouse belongs to another top-level window than `own` (another program, or another window of ours).
/// Both sides are compared by their top-level window, so a window that is a child of Explorer's desktop counts as itself.
pub fn other_window_at_cursor(own: isize) -> bool {
    use windows::Win32::Foundation::POINT;
    use windows::Win32::UI::WindowsAndMessaging::{GA_ROOT, GetAncestor, GetCursorPos, WindowFromPoint};
    let mut pt = POINT::default();
    if unsafe { GetCursorPos(&mut pt) }.is_err() {
        return false;
    }
    let under = unsafe { WindowFromPoint(pt) };
    if under.0.is_null() {
        return false;
    }
    let root = unsafe { GetAncestor(under, GA_ROOT) };
    let own_root = unsafe { GetAncestor(HWND(own as *mut _), GA_ROOT) };
    !root.0.is_null() && root != own_root && root.0 as isize != own
}

/// The top-level window at the point (`x`, `y`) of `own`'s client area (device px, may lie outside it), and that point on the screen.
pub fn root_window_at(own: isize, x: i32, y: i32) -> Option<(isize, (i32, i32))> {
    use windows::Win32::Foundation::POINT;
    use windows::Win32::Graphics::Gdi::ClientToScreen;
    use windows::Win32::UI::WindowsAndMessaging::{GA_ROOT, GetAncestor, WindowFromPoint};
    let mut pt = POINT { x, y };
    unsafe { ClientToScreen(HWND(own as *mut _), &mut pt) }.ok().ok()?;
    let under = unsafe { WindowFromPoint(pt) };
    let root = (!under.0.is_null()).then(|| unsafe { GetAncestor(under, GA_ROOT) }).filter(|r| !r.0.is_null());
    Some((root.map_or(0, |r| r.0 as isize), (pt.x, pt.y)))
}

pub fn is_minimized(hwnd: isize) -> bool {
    unsafe { windows::Win32::UI::WindowsAndMessaging::IsIconic(HWND(hwnd as *mut _)).as_bool() }
}

pub fn maximize(hwnd: isize) {
    use windows::Win32::UI::WindowsAndMessaging::{SW_MAXIMIZE, ShowWindow};
    unsafe {
        let _ = ShowWindow(HWND(hwnd as *mut _), SW_MAXIMIZE);
    }
}

/// Overrides the minimum window size (logical pixels) at runtime, `None` = back to the
/// size given at creation. Read by our GPUI fork on WM_GETMINMAXINFO.
pub fn set_min_size(hwnd: isize, size: Option<(u16, u16)>) {
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::UI::WindowsAndMessaging::{RemovePropW, SetPropW};
    let h = HWND(hwnd as *mut _);
    let name = windows::core::w!("rustyfiles.MinSize");
    unsafe {
        match size {
            Some((w, hh)) => {
                let v = ((w as usize) << 16) | hh as usize;
                let _ = SetPropW(h, name, Some(HANDLE(v as *mut _)));
            }
            None => {
                let _ = RemovePropW(h, name);
            }
        }
    }
}

/// Dark or light window frame / system backdrop (Mica follows it), independent of the system
/// setting — so the app's own Light / Dark choice also tints Mica.
/// The process's AppUserModelID: windows group under, and pins match, the shortcuts carrying
/// the same id (not the exe path, which changes folder on every update).
pub fn set_app_id(id: &str) {
    let w = crate::wide::wide(id);
    if let Err(e) = unsafe { windows::Win32::UI::Shell::SetCurrentProcessExplicitAppUserModelID(windows::core::PCWSTR(w.as_ptr())) } {
        log::warn!("app id: {e}");
    }
}

/// Windows 11 rounds this window's corners itself, with no border of its own: for an opaque popup, whose corners can't be cleared
/// to transparent (an opaque window is what lets GPUI draw ClearType text).
pub fn set_rounded_no_border(hwnd: isize) {
    use windows::Win32::Graphics::Dwm::{DWMWA_BORDER_COLOR, DWMWA_COLOR_NONE, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND, DwmSetWindowAttribute};
    let h = HWND(hwnd as *mut _);
    let corners = DWMWCP_ROUND;
    let border: u32 = DWMWA_COLOR_NONE;
    unsafe {
        let _ = DwmSetWindowAttribute(h, DWMWA_WINDOW_CORNER_PREFERENCE, &corners as *const _ as _, std::mem::size_of_val(&corners) as u32);
        let _ = DwmSetWindowAttribute(h, DWMWA_BORDER_COLOR, &border as *const _ as _, std::mem::size_of::<u32>() as u32);
    }
}

/// The colour of the thin border Windows 11 draws around this window, as a COLORREF (0x00BBGGRR).
pub fn set_border_color(hwnd: isize, colorref: u32) {
    use windows::Win32::Graphics::Dwm::{DWMWA_BORDER_COLOR, DwmSetWindowAttribute};
    unsafe {
        let _ = DwmSetWindowAttribute(HWND(hwnd as *mut _), DWMWA_BORDER_COLOR, &colorref as *const _ as _, std::mem::size_of::<u32>() as u32);
    }
}

pub fn set_dark_mode(hwnd: isize, dark: bool) {
    use windows::Win32::Graphics::Dwm::{DWMWA_USE_IMMERSIVE_DARK_MODE, DwmSetWindowAttribute};
    let v: i32 = dark as i32;
    unsafe {
        let _ = DwmSetWindowAttribute(HWND(hwnd as *mut _), DWMWA_USE_IMMERSIVE_DARK_MODE, &v as *const _ as _, std::mem::size_of::<i32>() as u32);
    }
}

/// Draws an inactive window as if it were active, its Mica or Acrylic included: Windows draws an inactive window's material
/// flat grey.
pub fn look_active(hwnd: isize) {
    use windows::Win32::Foundation::{LPARAM, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{SendMessageW, WM_NCACTIVATE};
    unsafe {
        SendMessageW(HWND(hwnd as *mut _), WM_NCACTIVATE, Some(WPARAM(1)), Some(LPARAM(0)));
    }
}

/// A cloaked window counts as visible to its app (it is drawn and laid out) but DWM does not put it on screen.
pub fn set_cloaked(hwnd: isize, cloaked: bool) {
    use windows::Win32::Graphics::Dwm::{DWMWA_CLOAK, DwmSetWindowAttribute};
    let v: i32 = cloaked as i32;
    unsafe {
        let _ = DwmSetWindowAttribute(HWND(hwnd as *mut _), DWMWA_CLOAK, &v as *const _ as _, std::mem::size_of::<i32>() as u32);
    }
}

/// Gives a window the system's own corners back (`DWMWCP_DEFAULT`: what Windows rounds every window to). The Acrylic material asks
/// for small corners on the way (right for a popup); a main window with Acrylic got them too and looked squarer than the other
/// windows (issue 385). Ignored before Windows 11.
pub fn set_system_corners(hwnd: isize) {
    use windows::Win32::Graphics::Dwm::{DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_DEFAULT, DwmSetWindowAttribute};
    let v = DWMWCP_DEFAULT;
    unsafe {
        let _ = DwmSetWindowAttribute(HWND(hwnd as *mut _), DWMWA_WINDOW_CORNER_PREFERENCE, &v as *const _ as _, std::mem::size_of_val(&v) as u32);
    }
}

/// Asks the system for small round corners (4 px at 100 %) on a window: what the Acrylic popups get from their material, for a popup
/// whose background is the glass engine's instead. The glass takes its own corners from what the system reports, so this is also what
/// the glass is cut to. Ignored before Windows 11.
pub fn set_small_corners(hwnd: isize) {
    use windows::Win32::Graphics::Dwm::{DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUNDSMALL, DwmSetWindowAttribute};
    let v = DWMWCP_ROUNDSMALL;
    unsafe {
        let _ = DwmSetWindowAttribute(HWND(hwnd as *mut _), DWMWA_WINDOW_CORNER_PREFERENCE, &v as *const _ as _, std::mem::size_of_val(&v) as u32);
    }
}

/// Asks the system for its ordinary round corners (8 px at 100 %): for the large panels, which are not menus.
pub fn set_round_corners(hwnd: isize) {
    use windows::Win32::Graphics::Dwm::{DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND, DwmSetWindowAttribute};
    let v = DWMWCP_ROUND;
    unsafe {
        let _ = DwmSetWindowAttribute(HWND(hwnd as *mut _), DWMWA_WINDOW_CORNER_PREFERENCE, &v as *const _ as _, std::mem::size_of_val(&v) as u32);
    }
}

/// Makes `owner` (a window of another process, possibly) the owner of `hwnd`: it stays above
/// it and minimizes with it, like the owner's own dialog.
pub fn set_owner(hwnd: isize, owner: isize) {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::WindowsAndMessaging::{GWLP_HWNDPARENT, SetWindowLongPtrW};
    unsafe {
        SetWindowLongPtrW(HWND(hwnd as *mut _), GWLP_HWNDPARENT, owner);
    }
}

/// Puts `hwnd` above the window that owns it, without activating anything.
///
/// An owner set after the window exists (`set_owner`) does not move it: our picker could be the
/// window in front and still lie under the app that asked for it (seen with WhatsApp: you click
/// the disabled app, it beeps, and only then does the picker come up). Raised to the top this way
/// (no SWP_NOOWNERZORDER), Windows places the owner right under it. Moving the owner waits for
/// the owner's thread: call it on a thread of its own, so a hung app can't hold ours.
pub fn raise_above_owner(hwnd: isize) {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::WindowsAndMessaging::{HWND_TOP, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SetWindowPos};
    // An owner that is "always on top" (Prism's Download File dialog, any pinned window) lies in the topmost band: HWND_TOP only
    // reaches the top of the normal band, under it. Windows' own dialog, created with that owner, is made topmost with it; ours
    // gets its owner afterwards, so it joins the topmost band here.
    let owner = owner_of(hwnd);
    let after = if owner != 0 && owner_chain_topmost(owner) { HWND_TOPMOST } else { HWND_TOP };
    unsafe {
        let _ = SetWindowPos(HWND(hwnd as *mut _), Some(after), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
    }
}

/// Whether `hwnd` or any window that owns it (up the chain) is "always on top".
pub fn owner_chain_topmost(hwnd: isize) -> bool {
    let mut h = hwnd;
    for _ in 0..16 {
        if h == 0 {
            return false;
        }
        if is_topmost(h) {
            return true;
        }
        h = owner_of(h);
    }
    false
}

/// Makes a window usable again (EnableWindow): a dialog disables its owner while it is open.
pub fn enable(hwnd: isize) {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::Input::KeyboardAndMouse::EnableWindow;
    unsafe {
        let _ = EnableWindow(HWND(hwnd as *mut _), true);
    }
}

/// Gives the foreground back to `owner` (another app's window) while we still hold it: when our
/// window closes, Windows would otherwise activate whatever window comes next.
///
/// The owner is enabled first. The asking app disabled it for the dialog and enables it again only once our answer reaches it,
/// which can be after our window is gone: a disabled owner can't take the foreground, so Windows gave it to another app and the
/// browser fell behind it (Firefox, whose dialogs run in a helper process that can't take the foreground back itself).
///
/// The foreground goes to the owner's top-level window. WHY (a Discord report, 2026-12-04, Zen browser: "Cancel download file
/// minimized the browser"; its log named a different owner window for every dialog, never the one in front): a Firefox-based
/// browser gives a dialog a small hidden CHILD window of its own as the owner, made for that one dialog and destroyed after it.
/// A child window cannot be the foreground window, so the browser did not get the foreground back and the window behind it came
/// to the front when ours closed. Returns the window the foreground was handed to and whether Windows took it, for the log.
pub fn hand_foreground(owner: isize) -> (isize, bool) {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::Input::KeyboardAndMouse::EnableWindow;
    use windows::Win32::UI::WindowsAndMessaging::{AllowSetForegroundWindow, GA_ROOT, GetAncestor, GetWindowThreadProcessId, SetForegroundWindow};
    unsafe {
        let h = HWND(owner as *mut _);
        let mut pid = 0u32;
        GetWindowThreadProcessId(h, Some(&mut pid));
        if pid != 0 {
            let _ = AllowSetForegroundWindow(pid);
        }
        let _ = EnableWindow(h, true);
        let root = GetAncestor(h, GA_ROOT);
        let top = if root.is_invalid() { h } else { root };
        if top != h {
            let _ = EnableWindow(top, true);
        }
        (top.0 as isize, SetForegroundWindow(top).as_bool())
    }
}

/// Whether a WM_CLOSE for `hwnd` is waiting in its thread's queue (the window is about to go). Only the thread that owns the window
/// can look into its queue: call it from the UI thread.
pub fn close_pending(hwnd: isize) -> bool {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::WindowsAndMessaging::{MSG, PM_NOREMOVE, PeekMessageW, WM_CLOSE};
    if hwnd == 0 {
        return false;
    }
    let mut msg = MSG::default();
    // SAFETY: a look into the queue of a window of this thread; nothing is removed.
    unsafe { PeekMessageW(&mut msg, Some(HWND(hwnd as *mut _)), WM_CLOSE, WM_CLOSE, PM_NOREMOVE) }.as_bool()
}

pub fn reveal_workspace(hwnd: isize) {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::WindowsAndMessaging::{IsWindowVisible, SW_SHOW, ShowWindowAsync};
    let window = HWND(hwnd as *mut _);
    if hwnd != 0 && !unsafe { IsWindowVisible(window) }.as_bool() {
        unsafe { let _ = ShowWindowAsync(window, SW_SHOW); }
    }
}

/// Brings `hwnd` to the front and gives it the keyboard (the caller was allowed to by the app
/// in front, see AllowSetForegroundWindow).
///
/// When that permission didn't come (Chrome asks from a background helper process, which
/// can't grant it), the window would open behind the app: then our thread shares the input
/// state of the window in front for a moment, which lets the switch through.
pub fn bring_to_front(hwnd: isize) {
    bring_to_front_inner(hwnd, true);
}

/// [`bring_to_front`] without the last resort of tapping the Alt key: that tap goes to whatever window is in front and can light up
/// its menu bar. For a panel the user opened by clicking in our own window the first two ways are enough, and when Windows still
/// refuses the panel is left on top without the keyboard and closes itself like any panel that never got the foreground.
pub fn bring_to_front_quietly(hwnd: isize) {
    bring_to_front_inner(hwnd, false);
}

fn bring_to_front_inner(hwnd: isize, alt_tap: bool) {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
    use windows::Win32::UI::WindowsAndMessaging::{BringWindowToTop, GetForegroundWindow, GetWindowThreadProcessId, SW_SHOW, SetForegroundWindow, ShowWindow};
    unsafe {
        let h = HWND(hwnd as *mut _);
        let _ = ShowWindow(h, SW_SHOW);
        if SetForegroundWindow(h).as_bool() && GetForegroundWindow() == h {
            return;
        }
        let front = GetForegroundWindow();
        let theirs = GetWindowThreadProcessId(front, None);
        let mine = GetCurrentThreadId();
        let attached = theirs != 0 && theirs != mine && AttachThreadInput(mine, theirs, true).as_bool();
        let _ = BringWindowToTop(h);
        let _ = SetForegroundWindow(h);
        if attached {
            let _ = AttachThreadInput(mine, theirs, false);
        }
        if alt_tap && GetForegroundWindow() != h {
            // Windows lifts the foreground lock while Alt is down (how Alt+Tab works): a tap of
            // it, then the switch (GPUI's activate does the same)
            use windows::Win32::UI::Input::KeyboardAndMouse::{INPUT, INPUT_0, INPUT_KEYBOARD, KEYBD_EVENT_FLAGS, KEYBDINPUT, KEYEVENTF_KEYUP, SendInput, VK_MENU};
            let key = |flags| INPUT { r#type: INPUT_KEYBOARD, Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: VK_MENU, dwFlags: flags, ..Default::default() } } };
            let inputs = [key(KEYBD_EVENT_FLAGS(0)), key(KEYEVENTF_KEYUP)];
            SendInput(&inputs, std::mem::size_of::<INPUT>() as i32);
            let _ = SetForegroundWindow(h);
            let _ = BringWindowToTop(h);
        }
        if GetForegroundWindow() != h {
            // no keyboard focus granted: at least on top of every other window
            use windows::Win32::UI::WindowsAndMessaging::{HWND_NOTOPMOST, HWND_TOPMOST, SWP_NOMOVE, SWP_NOSIZE, SWP_SHOWWINDOW, SetWindowPos};
            let flags = SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW;
            let was_topmost = is_topmost(hwnd);
            let _ = SetWindowPos(h, Some(HWND_TOPMOST), 0, 0, 0, 0, flags);
            // (a window that was topmost already, such as a picker above an always-on-top app, stays so)
            if !was_topmost {
                let _ = SetWindowPos(h, Some(HWND_NOTOPMOST), 0, 0, 0, 0, flags);
            }
        }
    }
}

/// Whether `hwnd` is the window in front (has the keyboard).
pub fn is_foreground(hwnd: isize) -> bool {
    unsafe { windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow().0 as isize == hwnd }
}

/// The colour on screen down a column of `hwnd`'s client area: `x` and `y0..y1` in client
/// pixels. The median of each channel, so icons and markers crossing the column don't count.
/// What the user sees there, Mica's wallpaper tint included, which the app can't know otherwise.
pub fn screen_color(hwnd: isize, x: i32, y0: i32, y1: i32) -> Option<[u8; 3]> {
    use windows::Win32::Foundation::{HWND, POINT};
    use windows::Win32::Graphics::Gdi::{
        BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BitBlt, ClientToScreen, CreateCompatibleBitmap, CreateCompatibleDC, DIB_RGB_COLORS, DeleteDC, DeleteObject, GetDC, GetDIBits, ReleaseDC, SRCCOPY, SelectObject,
    };
    let h = (y1 - y0).max(0);
    if h == 0 {
        return None;
    }
    unsafe {
        let mut p = POINT { x, y: y0 };
        if !ClientToScreen(HWND(hwnd as *mut _), &mut p).as_bool() {
            return None;
        }
        let screen = GetDC(None);
        let mem = CreateCompatibleDC(Some(screen));
        let bmp = CreateCompatibleBitmap(screen, 1, h);
        let old = SelectObject(mem, bmp.into());
        let copied = BitBlt(mem, 0, 0, 1, h, Some(screen), p.x, p.y, SRCCOPY).is_ok();
        let mut info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER { biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32, biWidth: 1, biHeight: -h, biPlanes: 1, biBitCount: 32, biCompression: BI_RGB.0, ..Default::default() },
            ..Default::default()
        };
        let mut px = vec![0u32; h as usize];
        let rows = if copied { GetDIBits(mem, bmp, 0, h as u32, Some(px.as_mut_ptr().cast()), &mut info, DIB_RGB_COLORS) } else { 0 };
        SelectObject(mem, old);
        let _ = DeleteObject(bmp.into());
        let _ = DeleteDC(mem);
        ReleaseDC(None, screen);
        if rows <= 0 {
            return None;
        }
        let median = |shift: u32| {
            let mut v: Vec<u8> = px.iter().map(|c| (c >> shift) as u8).collect();
            v.sort_unstable();
            v[v.len() / 2]
        };
        Some([median(16), median(8), median(0)])
    }
}

/// A window for a log line: handle, process, class and title.
pub fn describe(hwnd: isize) -> String {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::WindowsAndMessaging::{GetClassNameW, GetWindowTextW, GetWindowThreadProcessId};
    if hwnd == 0 {
        return "none".into();
    }
    unsafe {
        let h = HWND(hwnd as *mut _);
        let mut pid = 0u32;
        GetWindowThreadProcessId(h, Some(&mut pid));
        let exe = crate::tasklist::exe_of(pid).and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned())).unwrap_or_else(|| "?".into());
        let mut class = [0u16; 128];
        let n = GetClassNameW(h, &mut class);
        let mut title = [0u16; 128];
        let t = GetWindowTextW(h, &mut title);
        format!(
            "0x{hwnd:x} {exe}[{pid}] {} '{}'",
            String::from_utf16_lossy(&class[..n.max(0) as usize]),
            String::from_utf16_lossy(&title[..t.max(0) as usize])
        )
    }
}

/// The window that owns `hwnd` (0 when none).
pub fn owner_of(hwnd: isize) -> isize {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::WindowsAndMessaging::{GW_OWNER, GetWindow};
    unsafe { GetWindow(HWND(hwnd as *mut _), GW_OWNER).map_or(0, |h| h.0 as isize) }
}

/// Whether `a` lies above `b` in the z-order (`None` when either isn't a top-level window).
pub fn is_above(a: isize, b: isize) -> Option<bool> {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::WindowsAndMessaging::{GW_HWNDNEXT, GetTopWindow, GetWindow};
    unsafe {
        let mut h = GetTopWindow(None).ok()?;
        for _ in 0..10_000 {
            let v = h.0 as isize;
            if v == a {
                return Some(true);
            }
            if v == b {
                return Some(false);
            }
            h = GetWindow(HWND(h.0), GW_HWNDNEXT).ok()?;
        }
        None
    }
}

/// Whether `hwnd` is still a window.
pub fn exists(hwnd: isize) -> bool {
    unsafe { windows::Win32::UI::WindowsAndMessaging::IsWindow(Some(windows::Win32::Foundation::HWND(hwnd as *mut _))).as_bool() }
}

/// The window in front (0 when none).
pub fn foreground() -> isize {
    unsafe { windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow().0 as isize }
}

/// Puts `hwnd` right behind `behind` in the z-order (nothing else changes: not its place, size or activation). `behind` 0 or gone:
/// nothing is done.
pub fn place_behind(hwnd: isize, behind: isize) {
    use windows::Win32::UI::WindowsAndMessaging::{SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOOWNERZORDER, SWP_NOSIZE, SetWindowPos};
    if behind == 0 || !exists(behind) {
        return;
    }
    unsafe {
        let _ = SetWindowPos(HWND(hwnd as *mut _), Some(HWND(behind as *mut _)), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOOWNERZORDER);
    }
}

/// Makes a popup window click-through (`WS_EX_TRANSPARENT`) so mouse events pass through to the window underneath.
pub fn set_click_through(hwnd: isize) {
    use windows::Win32::UI::WindowsAndMessaging::{SetWindowLongPtrW, WS_EX_TRANSPARENT};
    let h = HWND(hwnd as *mut _);
    unsafe {
        let ex = GetWindowLongPtrW(h, GWL_EXSTYLE) as u32;
        let _ = SetWindowLongPtrW(h, GWL_EXSTYLE, (ex | WS_EX_TRANSPARENT.0) as isize);
    }
}

/// Screen rectangle `[left, top, right, bottom]` of `hwnd` in device px (`None` when invalid).
pub fn rect_of(hwnd: isize) -> Option<[i32; 4]> {
    use windows::Win32::Foundation::RECT;
    use windows::Win32::UI::WindowsAndMessaging::GetWindowRect;
    let mut r = RECT::default();
    unsafe { GetWindowRect(HWND(hwnd as *mut _), &mut r).ok()? };
    Some([r.left, r.top, r.right, r.bottom])
}

/// Scale factor (e.g. `1.0`, `1.25`, `1.5`, `2.0`) of the monitor nearest screen point `(x, y)` (device px).
pub fn scale_at_screen(x: i32, y: i32) -> f32 {
    use windows::Win32::Foundation::POINT;
    use windows::Win32::Graphics::Gdi::{MONITOR_DEFAULTTONEAREST, MonitorFromPoint};
    use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
    unsafe {
        let mon = MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONEAREST);
        let (mut dx, mut dy) = (96u32, 96u32);
        if GetDpiForMonitor(mon, MDT_EFFECTIVE_DPI, &mut dx, &mut dy).is_ok() && dx > 0 {
            dx as f32 / 96.0
        } else {
            1.0
        }
    }
}

/// Raises `hwnd` to the top of the Z-order without activating it or stealing keyboard/mouse capture.
pub fn raise_no_activate(hwnd: isize) {
    use windows::Win32::UI::WindowsAndMessaging::{HWND_TOP, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SetWindowPos};
    unsafe {
        let _ = SetWindowPos(HWND(hwnd as *mut _), Some(HWND_TOP), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
    }
}

/// Topmost visible, non-cloaked root window containing screen point `(x, y)` (device px), skipping `skip` (`0` when none).
/// Walks Z-order without sending `WM_NCHITTEST` so it is safe while another window is dragging.
pub fn root_window_at_screen_excluding(x: i32, y: i32, skip: isize) -> isize {
    use windows::Win32::Foundation::RECT;
    use windows::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute};
    use windows::Win32::UI::WindowsAndMessaging::{
        GW_HWNDNEXT, GetTopWindow, GetWindow, GetWindowRect, IsIconic, IsWindowVisible, WS_EX_TRANSPARENT,
    };
    unsafe {
        let mut h = GetTopWindow(None).unwrap_or_default();
        while !h.0.is_null() {
            let raw = h.0 as isize;
            if raw != skip && IsWindowVisible(h).as_bool() && !IsIconic(h).as_bool() {
                let ex = GetWindowLongPtrW(h, GWL_EXSTYLE) as u32;
                if ex & WS_EX_TRANSPARENT.0 == 0 {
                    let mut cloaked: u32 = 0;
                    let _ = DwmGetWindowAttribute(h, DWMWA_CLOAKED, (&mut cloaked as *mut u32).cast(), std::mem::size_of::<u32>() as u32);
                    if cloaked == 0 {
                        let mut r = RECT::default();
                        if GetWindowRect(h, &mut r).is_ok() && x >= r.left && x < r.right && y >= r.top && y < r.bottom {
                            return raw;
                        }
                    }
                }
            }
            h = GetWindow(h, GW_HWNDNEXT).unwrap_or_default();
        }
    }
    0
}

/// Takes a window off the screen at once; it stays alive. For a window that is closing: what is still done before it is destroyed
/// must not leave it standing there as if the click had not been taken (issue 3699, see `Workspace`'s should-close callback).
///
/// Uses `SetWindowPos` with `SWP_HIDEWINDOW | SWP_NOMOVE | SWP_NOSIZE` rather than `ShowWindow(SW_HIDE)`: hiding a maximized
/// window with `ShowWindow(SW_HIDE)` synchronously dispatches `WM_SIZE` and `WM_MOVE` back into GPUI's window procedure while
/// `on_window_should_close` still holds the mutable `App` borrow, logging `RefCell already borrowed` errors on every close
/// (issues 4446 and 4470).
pub fn hide(hwnd: isize) {
    use windows::Win32::UI::WindowsAndMessaging::{SWP_HIDEWINDOW, SWP_NOOWNERZORDER, SWP_NOZORDER};
    unsafe {
        let _ = SetWindowPos(
            HWND(hwnd as *mut _),
            None,
            0,
            0,
            0,
            0,
            SWP_HIDEWINDOW | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOOWNERZORDER | SWP_NOACTIVATE,
        );
    }
}

#[cfg(test)]
mod hide_tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, IsWindowVisible, RegisterClassW, SW_MAXIMIZE, SW_SHOWNA,
        ShowWindow, WINDOW_EX_STYLE, WM_MOVE, WM_SIZE, WNDCLASSW, WS_OVERLAPPEDWINDOW,
    };
    use windows::core::w;

    static MOVES: AtomicUsize = AtomicUsize::new(0);
    static SIZES: AtomicUsize = AtomicUsize::new(0);

    unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        if msg == WM_MOVE {
            MOVES.fetch_add(1, Ordering::SeqCst);
        } else if msg == WM_SIZE {
            SIZES.fetch_add(1, Ordering::SeqCst);
        }
        unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
    }

    #[test]
    fn hide_takes_a_window_off_screen_without_sending_move_or_size() {
        let inst = unsafe { GetModuleHandleW(None) }.unwrap();
        let class = w!("rustyfiles-hide-test-win");
        let wc = WNDCLASSW { lpfnWndProc: Some(wndproc), hInstance: inst.into(), lpszClassName: class, ..Default::default() };
        unsafe { RegisterClassW(&wc) };

        for show_cmd in [SW_SHOWNA, SW_MAXIMIZE] {
            let hwnd = unsafe {
                CreateWindowExW(
                    WINDOW_EX_STYLE(0),
                    class,
                    w!(""),
                    WS_OVERLAPPEDWINDOW,
                    80,
                    80,
                    320,
                    240,
                    None,
                    None,
                    Some(inst.into()),
                    None,
                )
            }
            .unwrap();
            unsafe {
                let _ = ShowWindow(hwnd, show_cmd);
            }
            assert!(unsafe { IsWindowVisible(hwnd) }.as_bool());

            MOVES.store(0, Ordering::SeqCst);
            SIZES.store(0, Ordering::SeqCst);
            super::hide(hwnd.0 as isize);
            let moves = MOVES.load(Ordering::SeqCst);
            let sizes = SIZES.load(Ordering::SeqCst);
            let visible = unsafe { IsWindowVisible(hwnd) }.as_bool();
            unsafe {
                let _ = DestroyWindow(hwnd);
            }
            assert!(!visible, "window must be hidden immediately");
            assert_eq!((moves, sizes), (0, 0), "hide must not synchronously dispatch WM_MOVE or WM_SIZE");
        }
    }
}
