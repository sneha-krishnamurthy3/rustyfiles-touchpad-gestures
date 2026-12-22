//! Precision Touchpad navigation gestures, with HID report decoding adapted from Touch's
//! gesture engine (see `THIRD_PARTY_NOTICES.md`).
//!
//! * Three-finger horizontal swipe: opens the window switcher, steps through windows while
//!   fingers keep sliding left/right, and switches to the highlighted window when lifted.
//! * Three-finger vertical swipe down: toggles Show Desktop; up: the multitasking view (the switcher).
//! * Four-finger horizontal swipe: navigates back/forward inside a foreground `rustyfiles.exe` window.

use std::collections::{HashMap, HashSet};
use std::mem::{size_of, zeroed};
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU64, Ordering};

use windows::Win32::Devices::HumanInterfaceDevice::{
    HIDP_CAPS, HIDP_STATUS_SUCCESS, HIDP_VALUE_CAPS, HidP_GetCaps, HidP_GetSpecificValueCaps, HidP_GetUsages, HidP_GetUsageValue,
    HidP_Input, PHIDP_PREPARSED_DATA,
};
use windows::Win32::Foundation::{CloseHandle, HANDLE, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::{OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW};
use windows::Win32::UI::Input::{
    GetRawInputData, GetRawInputDeviceInfoW, HRAWINPUT, RAWINPUTDEVICE, RAWINPUTHEADER, RIDI_DEVICENAME, RIDI_PREPARSEDDATA, RID_INPUT,
    RIDEV_DEVNOTIFY, RIDEV_INPUTSINK, RIDEV_REMOVE, RIM_TYPEHID, RegisterRawInputDevices,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    INPUT, INPUT_0, INPUT_KEYBOARD, KEYBD_EVENT_FLAGS, KEYBDINPUT, KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, SendInput, VIRTUAL_KEY,
    VK_LEFT, VK_MENU, VK_RIGHT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetForegroundWindow, GetMessageW, GetWindowLongPtrW,
    GetWindowThreadProcessId, GIDC_REMOVAL, GWLP_USERDATA, HWND_MESSAGE, IsWindow, MSG, PostMessageW, PostQuitMessage, RegisterClassW,
    SetWindowLongPtrW, TranslateMessage, WM_CLOSE, WM_DESTROY, WM_INPUT, WM_INPUT_DEVICE_CHANGE, WNDCLASSW,
};
use windows::core::w;

/// Minimum horizontal travel (mm) to open the switcher or trigger back/forward.
const SWIPE_DISTANCE_MM: f64 = 12.0;
/// Additional horizontal travel (mm) per window step while 3 fingers remain on the touchpad.
const SWIPE_STEP_MM: f64 = 12.0;
const HID_USAGE_PAGE_DIGITIZERS: u16 = 0x0d;
const HID_USAGE_TOUCH_PAD: u16 = 5;

static ENABLED: AtomicBool = AtomicBool::new(false);
static GENERATION: AtomicU64 = AtomicU64::new(0);
static SINK_HWND: AtomicIsize = AtomicIsize::new(0);
static THREAD: std::sync::OnceLock<parking_lot::Mutex<Option<std::thread::JoinHandle<()>>>> = std::sync::OnceLock::new();
static HANDLER: std::sync::OnceLock<parking_lot::Mutex<Option<Box<dyn Fn(GestureEvent) + Send + Sync>>>> = std::sync::OnceLock::new();

/// Events emitted by the touchpad gesture recognizer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GestureEvent {
    /// Three-finger horizontal swipe crossed the opening threshold (`backwards`: left swipe).
    SwitcherOpen { backwards: bool },
    /// Three-finger swipe continued past another step threshold (`backwards`: left step).
    SwitcherStep { backwards: bool },
    /// Fingers lifted after opening the switcher: activate the highlighted window.
    SwitcherChoose,
    /// Three-finger swipe down: toggle Show Desktop.
    ShowDesktop,
    /// Three-finger swipe up: the multitasking view (the window switcher).
    TaskView,
    /// Four-finger swipe right in a RustyFiles window.
    Back,
    /// Four-finger swipe left in a RustyFiles window.
    Forward,
}

#[derive(Default)]
struct SwipeRecognizer {
    fingers: usize,
    anchor: Option<(f64, f64)>,
    switcher_open: bool,
    vertical_fired: bool,
    nav_fired: bool,
}

impl SwipeRecognizer {
    fn reset_all(&mut self) -> Option<GestureEvent> {
        let choose = self.switcher_open;
        *self = Self::default();
        choose.then_some(GestureEvent::SwitcherChoose)
    }

    fn on_frame(&mut self, frame: &Frame) -> Option<GestureEvent> {
        if frame.touching.is_empty() {
            return self.reset_all();
        }
        if frame.button {
            return self.reset_all();
        }

        let fingers = frame.touching.len();
        // While the switcher is open from a 3-finger gesture, ignore transient 2/1-finger frames as
        // fingers lift so we commit cleanly once the hand leaves the pad (or if the user lifts below 3).
        if self.switcher_open && fingers < 3 {
            return None;
        }
        if !matches!(fingers, 3 | 4) {
            *self = Self::default();
            return None;
        }

        let center = (
            frame.touching.iter().map(|p| p.x).sum::<f64>() / fingers as f64,
            frame.touching.iter().map(|p| p.y).sum::<f64>() / fingers as f64,
        );
        if self.fingers != fingers {
            if self.switcher_open && fingers != 3 {
                return self.reset_all();
            }
            self.fingers = fingers;
            self.anchor = Some(center);
            self.vertical_fired = false;
            self.nav_fired = false;
            return None;
        }

        let Some((x, y)) = self.anchor else {
            self.anchor = Some(center);
            return None;
        };
        let dx = center.0 - x;
        let dy = center.1 - y;

        if fingers == 3 {
            if !self.switcher_open {
                if self.vertical_fired {
                    return None;
                }
                if dy >= SWIPE_DISTANCE_MM && dy > 1.5 * dx.abs() {
                    self.vertical_fired = true;
                    return Some(GestureEvent::ShowDesktop);
                }
                if dy <= -SWIPE_DISTANCE_MM && -dy > 1.5 * dx.abs() {
                    self.vertical_fired = true;
                    return Some(GestureEvent::TaskView);
                }
                if dx.abs() < SWIPE_DISTANCE_MM || dx.abs() <= 1.5 * dy.abs() {
                    return None;
                }
                self.switcher_open = true;
                self.anchor = Some(center);
                return Some(GestureEvent::SwitcherOpen { backwards: dx < 0.0 });
            }
            if dx.abs() < SWIPE_STEP_MM || dx.abs() <= dy.abs() {
                return None;
            }
            self.anchor = Some(center);
            return Some(GestureEvent::SwitcherStep { backwards: dx < 0.0 });
        }

        if self.nav_fired || dx.abs() < SWIPE_DISTANCE_MM || dx.abs() <= 1.5 * dy.abs() {
            return None;
        }
        self.nav_fired = true;
        Some(if dx.is_sign_positive() { GestureEvent::Back } else { GestureEvent::Forward })
    }
}

#[derive(Clone)]
struct Contact {
    id: u32,
    x: f64,
    y: f64,
}

struct Frame {
    touching: Vec<Contact>,
    button: bool,
}

struct State {
    devices: HashMap<usize, Device>,
    failed_devices: HashSet<usize>,
    current_device: Option<usize>,
    recognizer: SwipeRecognizer,
    enabled: bool,
    generation: u64,
    raw_buffer: Vec<u64>,
}

impl State {
    fn reset_recognizer(&mut self) {
        if let Some(ev) = self.recognizer.reset_all() {
            emit(ev);
        }
    }

    unsafe fn raw(&mut self, handle: HRAWINPUT) {
        let generation = GENERATION.load(Ordering::Acquire);
        if self.generation != generation {
            self.reset_recognizer();
            self.generation = generation;
        }
        if !ENABLED.load(Ordering::Acquire) {
            if self.enabled {
                self.reset_recognizer();
                self.enabled = false;
            }
            return;
        }
        self.enabled = true;

        let header_size = size_of::<RAWINPUTHEADER>() as u32;
        let mut size = 0;
        if unsafe { GetRawInputData(handle, RID_INPUT, None, &mut size, header_size) } == u32::MAX {
            return;
        }
        if size < header_size + 8 || size > 1024 * 1024 {
            return;
        }
        self.raw_buffer.resize((size as usize).div_ceil(8), 0);
        if unsafe {
            GetRawInputData(handle, RID_INPUT, Some(self.raw_buffer.as_mut_ptr().cast()), &mut size, header_size)
        } == u32::MAX
        {
            return;
        }
        let header = unsafe { &*(self.raw_buffer.as_ptr() as *const RAWINPUTHEADER) };
        if header.dwType != RIM_TYPEHID.0 {
            return;
        }
        let key = header.hDevice.0 as usize;
        if !self.devices.contains_key(&key) && !self.failed_devices.contains(&key) {
            match unsafe { Device::load(header.hDevice) } {
                Ok(device) => {
                    self.devices.insert(key, device);
                }
                Err(error) => {
                    log::warn!("touchpad navigation: cannot read device descriptor: {error}");
                    self.failed_devices.insert(key);
                    return;
                }
            }
        }
        if self.devices.get(&key).is_some_and(|device| device.synthetic) {
            return;
        }
        if self.current_device != Some(key) {
            self.reset_recognizer();
            self.current_device = Some(key);
        }

        let bytes = unsafe { std::slice::from_raw_parts_mut(self.raw_buffer.as_mut_ptr().cast::<u8>(), size as usize) };
        let payload_offset = header_size as usize + 8;
        let Some(report_size_bytes) = bytes.get(header_size as usize..header_size as usize + 4) else { return };
        let Some(count_bytes) = bytes.get(header_size as usize + 4..payload_offset) else { return };
        let (Ok(report_size_bytes), Ok(count_bytes)) =
            (<[u8; 4]>::try_from(report_size_bytes), <[u8; 4]>::try_from(count_bytes))
        else {
            return;
        };
        let report_size = u32::from_ne_bytes(report_size_bytes) as usize;
        let count = u32::from_ne_bytes(count_bytes) as usize;
        let payload_len = bytes.len().saturating_sub(payload_offset);
        if report_size == 0 || count > payload_len / report_size {
            return;
        }
        for i in 0..count {
            let offset = payload_offset + i * report_size;
            let Some(report) = bytes.get_mut(offset..offset + report_size) else { continue };
            let Some(device) = self.devices.get_mut(&key) else { return };
            if let Some(frame) = unsafe { device.report(report) } {
                if let Some(event) = self.recognizer.on_frame(&frame) {
                    match event {
                        GestureEvent::Back | GestureEvent::Forward => run_browser_nav(event),
                        _ => emit(event),
                    }
                }
            }
        }
    }
}

fn emit(event: GestureEvent) {
    if let Some(lock) = HANDLER.get() {
        if let Some(cb) = lock.lock().as_ref() {
            cb(event);
        }
    }
}

struct Device {
    preparsed: Vec<u64>,
    synthetic: bool,
    scale_x: f64,
    scale_y: f64,
    min_x: f64,
    min_y: f64,
    fingers: Vec<(u16, u8)>,
    pending: Vec<Contact>,
    expected: usize,
    button: bool,
}

impl Device {
    unsafe fn load(handle: HANDLE) -> std::io::Result<Self> {
        let mut name = vec![0u16; 1024];
        let mut name_size = name.len() as u32;
        if unsafe { GetRawInputDeviceInfoW(Some(handle), RIDI_DEVICENAME, Some(name.as_mut_ptr().cast()), &mut name_size) } == u32::MAX {
            return Err(std::io::Error::last_os_error());
        }
        let synthetic = String::from_utf16_lossy(&name[..(name_size as usize).min(name.len())])
            .to_ascii_lowercase()
            .starts_with(r"\\?\microsoft hid rid");
        let mut device = Self {
            preparsed: vec![],
            synthetic,
            scale_x: 1.0,
            scale_y: 1.0,
            min_x: 0.0,
            min_y: 0.0,
            fingers: vec![],
            pending: vec![],
            expected: 0,
            button: false,
        };
        if synthetic {
            return Ok(device);
        }

        let mut size = 0;
        if unsafe { GetRawInputDeviceInfoW(Some(handle), RIDI_PREPARSEDDATA, None, &mut size) } == u32::MAX {
            return Err(std::io::Error::last_os_error());
        }
        if size == 0 {
            return Err(std::io::Error::other("Missing HID descriptor"));
        }
        device.preparsed = vec![0u64; (size as usize).div_ceil(8)];
        if unsafe {
            GetRawInputDeviceInfoW(Some(handle), RIDI_PREPARSEDDATA, Some(device.preparsed.as_mut_ptr().cast()), &mut size)
        } == u32::MAX
        {
            return Err(std::io::Error::last_os_error());
        }

        let x_caps = unsafe { device.value_caps(0x30)? };
        let is_finger = |cap: &&HIDP_VALUE_CAPS| cap.LinkUsagePage == 0x0d && cap.LinkUsage == 0x22;
        let mut fingers: Vec<&HIDP_VALUE_CAPS> = x_caps.iter().filter(is_finger).collect();
        if fingers.is_empty() {
            fingers = x_caps.iter().collect();
        }
        fingers.sort_by_key(|cap| cap.LinkCollection);
        fingers.dedup_by_key(|cap| cap.LinkCollection);
        let first = fingers.first().copied().ok_or_else(|| std::io::Error::other("Missing touchpad X axis"))?;
        device.fingers = fingers.iter().map(|cap| (cap.LinkCollection, cap.ReportID)).collect();
        let y_caps = unsafe { device.value_caps(0x31)? };
        let y = y_caps.iter().find(|cap| cap.LinkCollection == first.LinkCollection).or_else(|| y_caps.first())
            .ok_or_else(|| std::io::Error::other("Missing touchpad Y axis"))?;
        let (_, scale_x, min_x) = Self::axis(first)?;
        let (_, scale_y, min_y) = Self::axis(y)?;
        device.scale_x = scale_x;
        device.min_x = min_x;
        device.scale_y = scale_y;
        device.min_y = min_y;
        Ok(device)
    }

    fn preparsed(&self) -> PHIDP_PREPARSED_DATA {
        PHIDP_PREPARSED_DATA(self.preparsed.as_ptr() as isize)
    }

    unsafe fn value_caps(&self, usage: u16) -> std::io::Result<Vec<HIDP_VALUE_CAPS>> {
        let mut caps: HIDP_CAPS = unsafe { zeroed() };
        if unsafe { HidP_GetCaps(self.preparsed(), &mut caps) } != HIDP_STATUS_SUCCESS {
            return Err(std::io::Error::other("Invalid HID descriptor"));
        }
        let mut count = caps.NumberInputValueCaps.max(1);
        let mut values: Vec<HIDP_VALUE_CAPS> = (0..count).map(|_| unsafe { zeroed() }).collect();
        if unsafe {
            HidP_GetSpecificValueCaps(HidP_Input, Some(1), Some(0), Some(usage), values.as_mut_ptr(), &mut count, self.preparsed())
        } != HIDP_STATUS_SUCCESS
            || count == 0
        {
            return Err(std::io::Error::other("Missing HID axis capabilities"));
        }
        values.truncate(count as usize);
        Ok(values)
    }

    fn axis(cap: &HIDP_VALUE_CAPS) -> std::io::Result<(f64, f64, f64)> {
        let logical = (cap.LogicalMax - cap.LogicalMin) as f64;
        let physical = (cap.PhysicalMax - cap.PhysicalMin) as f64;
        if logical <= 0.0 {
            return Err(std::io::Error::other("Invalid HID logical extent"));
        }
        let mut exponent = (cap.UnitsExp & 15) as i32;
        if exponent > 7 {
            exponent -= 16;
        }
        let mm = if physical > 0.0 {
            physical * 10f64.powi(exponent) * if cap.Units & 15 == 3 { 25.4 } else { 10.0 }
        } else {
            // Fall back to a typical 100 mm pad width when the descriptor omits physical size.
            100.0
        };
        Ok((mm, mm / logical, cap.LogicalMin as f64))
    }

    unsafe fn value(&self, page: u16, link: u16, usage: u16, report: &[u8]) -> Option<u32> {
        let mut value = 0;
        if unsafe {
            HidP_GetUsageValue(
                HidP_Input,
                page,
                Some(link),
                usage,
                &mut value,
                self.preparsed(),
                report,
            )
        } != HIDP_STATUS_SUCCESS
        {
            return None;
        }
        Some(value)
    }

    unsafe fn usages(&self, page: u16, link: u16, report: &mut [u8]) -> ([u16; 32], usize) {
        let mut usages = [0u16; 32];
        let mut count = usages.len() as u32;
        if unsafe {
            HidP_GetUsages(
                HidP_Input,
                page,
                Some(link),
                usages.as_mut_ptr(),
                &mut count,
                self.preparsed(),
                report,
            )
        } != HIDP_STATUS_SUCCESS
        {
            return (usages, 0);
        }
        (usages, (count as usize).min(usages.len()))
    }

    fn abort_frame(&mut self) {
        self.pending.clear();
        self.expected = 0;
        self.button = false;
    }

    unsafe fn report(&mut self, report: &mut [u8]) -> Option<Frame> {
        let count = unsafe { self.value(13, 0, 0x54, report) }? as usize;
        if count > 0 {
            if count > 32 {
                self.abort_frame();
                return None;
            }
            self.pending.clear();
            self.expected = count;
            self.button = false;
        } else if self.expected == 0 {
            return Some(Frame { touching: Vec::new(), button: false });
        }
        self.button |= unsafe { self.usages(9, 0, report) }.1 != 0;
        let report_id = report.first().copied().unwrap_or(0);
        for &(link, report_id_for_finger) in &self.fingers {
            if self.pending.len() >= self.expected {
                break;
            }
            if report_id_for_finger != report_id {
                continue;
            }
            let (usages, count) = unsafe { self.usages(13, link, report) };
            let touching = usages[..count].contains(&0x42);
            let (Some(id), Some(x), Some(y)) = (
                if touching { unsafe { self.value(13, link, 0x51, report) } } else { Some(u32::MAX) },
                unsafe { self.value(1, link, 0x30, report) },
                unsafe { self.value(1, link, 0x31, report) },
            ) else {
                // Reset continuation state so a partial packet cannot corrupt subsequent frames.
                self.abort_frame();
                return None;
            };
            self.pending.push(Contact {
                id,
                x: (x as f64 - self.min_x) * self.scale_x,
                y: (y as f64 - self.min_y) * self.scale_y,
            });
        }
        if self.pending.len() < self.expected {
            return None;
        }
        self.expected = 0;
        self.pending.retain(|contact| contact.id != u32::MAX);
        Some(Frame {
            touching: std::mem::take(&mut self.pending),
            button: self.button,
        })
    }
}

fn foreground_is_rustyfiles() -> bool {
    let foreground = unsafe { GetForegroundWindow() };
    if foreground.is_invalid() {
        return false;
    }
    let mut process_id = 0;
    unsafe {
        GetWindowThreadProcessId(foreground, Some(&mut process_id));
    }
    if process_id == 0 {
        return false;
    }
    let Ok(proc_handle) = (unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, process_id) }) else {
        return false;
    };
    let mut buf = [0u16; 1024];
    let mut len = buf.len() as u32;
    let ok = unsafe { QueryFullProcessImageNameW(proc_handle, PROCESS_NAME_WIN32, windows::core::PWSTR(buf.as_mut_ptr()), &mut len) }.is_ok();
    unsafe {
        let _ = CloseHandle(proc_handle);
    }
    if !ok {
        return false;
    }
    let path = String::from_utf16_lossy(&buf[..(len as usize).min(buf.len())]);
    path.rsplit('\\').next().is_some_and(|name| name.eq_ignore_ascii_case("rustyfiles.exe"))
}

fn run_browser_nav(event: GestureEvent) {
    if !foreground_is_rustyfiles() {
        return;
    }
    let key = match event {
        GestureEvent::Back => VK_LEFT,
        GestureEvent::Forward => VK_RIGHT,
        _ => return,
    };
    let input = |key: VIRTUAL_KEY, up: bool| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: key,
                wScan: 0,
                dwFlags: (if key == VK_LEFT || key == VK_RIGHT { KEYEVENTF_EXTENDEDKEY } else { KEYBD_EVENT_FLAGS(0) })
                    | if up { KEYEVENTF_KEYUP } else { KEYBD_EVENT_FLAGS(0) },
                time: 0,
                dwExtraInfo: 0,
            },
        },
    };
    let inputs = [input(VK_MENU, false), input(key, false), input(key, true), input(VK_MENU, true)];
    let sent = unsafe { SendInput(&inputs, size_of::<INPUT>() as i32) };
    if sent != inputs.len() as u32 {
        let releases = [input(key, true), input(VK_MENU, true)];
        unsafe {
            SendInput(&releases, size_of::<INPUT>() as i32);
        }
        log::debug!("touchpad navigation: Windows accepted only part of the shortcut input");
    }
}

unsafe extern "system" fn window_proc(hwnd: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let state = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut State };
    match message {
        WM_INPUT if !state.is_null() => {
            unsafe { (*state).raw(HRAWINPUT(lparam.0 as *mut _)) };
            unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }
        }
        WM_INPUT_DEVICE_CHANGE if !state.is_null() && wparam.0 as u32 == GIDC_REMOVAL => {
            let device = lparam.0 as usize;
            unsafe {
                (*state).devices.remove(&device);
                (*state).failed_devices.remove(&device);
                if (*state).current_device == Some(device) {
                    (*state).reset_recognizer();
                    (*state).current_device = None;
                }
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            unsafe {
                let _ = DestroyWindow(hwnd);
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            unsafe { PostQuitMessage(0) };
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, message, wparam, lparam) },
    }
}

fn input_thread() {
    let instance = unsafe { GetModuleHandleW(None) }.unwrap_or_default();
    let class = w!("RustyFiles.TouchpadNavigation");
    let window_class = WNDCLASSW {
        lpfnWndProc: Some(window_proc),
        hInstance: instance.into(),
        lpszClassName: class,
        ..Default::default()
    };
    unsafe {
        RegisterClassW(&window_class);
    }
    let hwnd = match unsafe {
        CreateWindowExW(Default::default(), class, w!(""), Default::default(), 0, 0, 0, 0, Some(HWND_MESSAGE), None, Some(instance.into()), None)
    } {
        Ok(hwnd) => hwnd,
        Err(error) => {
            log::error!("touchpad navigation: could not create the input window: {error}");
            return;
        }
    };
    SINK_HWND.store(hwnd.0 as isize, Ordering::Release);

    let mut state = Box::new(State {
        devices: HashMap::new(),
        failed_devices: HashSet::new(),
        current_device: None,
        recognizer: SwipeRecognizer::default(),
        enabled: false,
        generation: GENERATION.load(Ordering::Acquire),
        raw_buffer: Vec::new(),
    });
    unsafe {
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, (&mut *state as *mut State) as isize);
    }
    let device = RAWINPUTDEVICE {
        usUsagePage: HID_USAGE_PAGE_DIGITIZERS,
        usUsage: HID_USAGE_TOUCH_PAD,
        dwFlags: RIDEV_INPUTSINK | RIDEV_DEVNOTIFY,
        hwndTarget: hwnd,
    };
    if let Err(error) = unsafe { RegisterRawInputDevices(&[device], size_of::<RAWINPUTDEVICE>() as u32) } {
        log::error!("touchpad navigation: could not register for touchpad input: {error}");
        SINK_HWND.store(0, Ordering::Release);
        unsafe {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            let _ = DestroyWindow(hwnd);
        }
        return;
    }

    let mut message = MSG::default();
    while unsafe { GetMessageW(&mut message, None, 0, 0) }.as_bool() {
        unsafe {
            let _ = TranslateMessage(&message);
            DispatchMessageW(&message);
        }
    }
    let remove = RAWINPUTDEVICE {
        usUsagePage: HID_USAGE_PAGE_DIGITIZERS,
        usUsage: HID_USAGE_TOUCH_PAD,
        dwFlags: RIDEV_REMOVE,
        hwndTarget: HWND::default(),
    };
    unsafe {
        let _ = RegisterRawInputDevices(&[remove], size_of::<RAWINPUTDEVICE>() as u32);
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
        SINK_HWND.store(0, Ordering::Release);
        if IsWindow(Some(hwnd)).as_bool() {
            let _ = DestroyWindow(hwnd);
        }
    }
}

/// Registers the callback that receives three-finger window-switcher events (called by the dock/shell host).
pub fn set_handler(handler: Option<Box<dyn Fn(GestureEvent) + Send + Sync>>) {
    let slot = HANDLER.get_or_init(|| parking_lot::Mutex::new(None));
    *slot.lock() = handler;
}

pub fn set_enabled(enabled: bool) {
    if ENABLED.swap(enabled, Ordering::AcqRel) != enabled {
        GENERATION.fetch_add(1, Ordering::AcqRel);
    }
    let thread = THREAD.get_or_init(|| parking_lot::Mutex::new(None));
    let mut thread = thread.lock();
    if !enabled {
        let hwnd = SINK_HWND.load(Ordering::Acquire);
        if hwnd != 0 {
            unsafe {
                let _ = PostMessageW(Some(HWND(hwnd as *mut _)), WM_CLOSE, WPARAM(0), LPARAM(0));
            }
        }
        if let Some(handle) = thread.take() {
            let _ = handle.join();
        }
        return;
    }

    if thread.as_ref().is_some_and(|thread| !thread.is_finished()) {
        return;
    }
    if let Some(finished) = thread.take() {
        let _ = finished.join();
    }
    match std::thread::Builder::new().name("rf-touchpad-nav".into()).spawn(input_thread) {
        Ok(handle) => *thread = Some(handle),
        Err(error) => log::error!("touchpad navigation: could not start the input thread: {error}"),
    }
}

#[cfg(test)]
mod tests {
    use super::{Contact, Frame, GestureEvent, SwipeRecognizer};

    fn frame(count: usize, x: f64, y: f64) -> Frame {
        Frame {
            touching: (0..count).map(|id| Contact { id: id as u32, x, y }).collect(),
            button: false,
        }
    }

    #[test]
    fn three_finger_swipe_opens_steps_and_commits_on_lift() {
        let mut r = SwipeRecognizer::default();
        assert_eq!(r.on_frame(&frame(3, 0.0, 10.0)), None);
        // Short move does not open
        assert_eq!(r.on_frame(&frame(3, 8.0, 10.0)), None);
        // Swipe right opens forward
        assert_eq!(r.on_frame(&frame(3, 15.0, 10.0)), Some(GestureEvent::SwitcherOpen { backwards: false }));
        // Continuing right steps forward
        assert_eq!(r.on_frame(&frame(3, 29.0, 10.0)), Some(GestureEvent::SwitcherStep { backwards: false }));
        // Sliding back left steps backwards
        assert_eq!(r.on_frame(&frame(3, 15.0, 10.0)), Some(GestureEvent::SwitcherStep { backwards: true }));
        // Transient drop to 2 fingers while lifting does not prematurely commit
        assert_eq!(r.on_frame(&frame(2, 15.0, 10.0)), None);
        // Full lift commits the highlighted window
        assert_eq!(r.on_frame(&frame(0, 0.0, 0.0)), Some(GestureEvent::SwitcherChoose));
        // Next gesture starts clean
        assert_eq!(r.on_frame(&frame(0, 0.0, 0.0)), None);
    }

    #[test]
    fn three_finger_swipe_left_opens_backwards_and_diagonal_is_ignored() {
        let mut r = SwipeRecognizer::default();
        assert_eq!(r.on_frame(&frame(3, 20.0, 10.0)), None);
        assert_eq!(r.on_frame(&frame(3, 5.0, 22.0)), None);
        assert_eq!(r.on_frame(&frame(0, 0.0, 0.0)), None);
        assert_eq!(r.on_frame(&frame(3, 20.0, 10.0)), None);
        assert_eq!(r.on_frame(&frame(3, 5.0, 10.0)), Some(GestureEvent::SwitcherOpen { backwards: true }));
        assert_eq!(r.on_frame(&frame(0, 0.0, 0.0)), Some(GestureEvent::SwitcherChoose));
    }

    #[test]
    fn four_finger_horizontal_swipes_navigate_once_per_gesture() {
        let mut r = SwipeRecognizer::default();
        assert_eq!(r.on_frame(&frame(4, 10.0, 10.0)), None);
        assert_eq!(r.on_frame(&frame(4, 20.0, 10.0)), None);
        assert_eq!(r.on_frame(&frame(0, 0.0, 0.0)), None);
        assert_eq!(r.on_frame(&frame(4, 0.0, 10.0)), None);
        assert_eq!(r.on_frame(&frame(4, 15.0, 22.0)), None);
        assert_eq!(r.on_frame(&frame(0, 0.0, 0.0)), None);
        assert_eq!(r.on_frame(&frame(4, 0.0, 10.0)), None);
        assert_eq!(r.on_frame(&frame(4, 25.0, 10.0)), Some(GestureEvent::Back));
        assert_eq!(r.on_frame(&frame(4, 45.0, 10.0)), None);
        assert_eq!(r.on_frame(&frame(0, 0.0, 0.0)), None);
        assert_eq!(r.on_frame(&frame(4, 30.0, 10.0)), None);
        assert_eq!(r.on_frame(&frame(4, 10.0, 10.0)), Some(GestureEvent::Forward));
    }

    #[test]
    fn three_finger_swipe_down_triggers_show_desktop_once_per_gesture() {
        let mut r = SwipeRecognizer::default();
        assert_eq!(r.on_frame(&frame(3, 10.0, 10.0)), None);
        // Short downward movement does not fire
        assert_eq!(r.on_frame(&frame(3, 10.0, 18.0)), None);
        // Full downward swipe fires Show Desktop once
        assert_eq!(r.on_frame(&frame(3, 10.0, 26.0)), Some(GestureEvent::ShowDesktop));
        // Continuing down or drifting sideways before lifting does not open switcher or re-fire
        assert_eq!(r.on_frame(&frame(3, 10.0, 40.0)), None);
        assert_eq!(r.on_frame(&frame(3, 35.0, 40.0)), None);
        // Lifting does not emit SwitcherChoose
        assert_eq!(r.on_frame(&frame(0, 0.0, 0.0)), None);
        // An upward swipe afterwards is the multitasking view, not Show Desktop again
        assert_eq!(r.on_frame(&frame(3, 10.0, 30.0)), None);
        assert_eq!(r.on_frame(&frame(3, 10.0, 10.0)), Some(GestureEvent::TaskView));
    }

    #[test]
    fn three_finger_swipe_up_opens_the_multitasking_view_once_per_gesture() {
        let mut r = SwipeRecognizer::default();
        assert_eq!(r.on_frame(&frame(3, 10.0, 30.0)), None);
        // Short upward movement does not fire
        assert_eq!(r.on_frame(&frame(3, 10.0, 22.0)), None);
        // Full upward swipe opens the task view once
        assert_eq!(r.on_frame(&frame(3, 10.0, 14.0)), Some(GestureEvent::TaskView));
        // Continuing up or drifting sideways does not open the switcher or re-fire
        assert_eq!(r.on_frame(&frame(3, 10.0, 0.0)), None);
        assert_eq!(r.on_frame(&frame(3, 35.0, 0.0)), None);
        // Lifting emits nothing
        assert_eq!(r.on_frame(&frame(0, 0.0, 0.0)), None);
    }
}
