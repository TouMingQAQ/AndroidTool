//! Hosts the unmodified scrcpy renderer as a native Windows child surface.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::ptr::null_mut;

use windows_sys::Win32::Foundation::{HWND, LPARAM, POINT, RECT, SetLastError};
use windows_sys::Win32::Graphics::Gdi::MapWindowPoints;
use windows_sys::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetFocus, MAPVK_VK_TO_VSC_EX, MapVirtualKeyW, SetFocus,
};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::keyboard_view::Key;

#[derive(Default)]
struct KeyboardRoute {
    parent: HWND,
    target: HWND,
    enabled: bool,
    held: BTreeMap<usize, isize>,
}

thread_local! {
    static KEYBOARD_ROUTE: RefCell<KeyboardRoute> = RefCell::new(KeyboardRoute::default());
}

fn release_forwarded_keys(route: &mut KeyboardRoute) {
    for (key, flags) in std::mem::take(&mut route.held) {
        if !route.target.is_null() {
            unsafe {
                PostMessageW(route.target, WM_KEYUP, key, flags | key_up_flags());
            }
        }
    }
}

fn key_up_flags() -> isize {
    (((KF_REPEAT | KF_UP) << 16) as i32) as isize
}

pub fn set_keyboard_parent(parent: isize) {
    KEYBOARD_ROUTE.with_borrow_mut(|route| route.parent = parent as HWND);
}

pub fn set_keyboard_linked(enabled: bool) {
    KEYBOARD_ROUTE.with_borrow_mut(|route| {
        let foreground = unsafe { GetForegroundWindow() };
        let active = !foreground.is_null()
            && unsafe { GetAncestor(foreground, GA_ROOTOWNER) } == route.parent;
        if !enabled || !active {
            release_forwarded_keys(route);
        }
        route.enabled = enabled;
    });
}

fn extended_virtual_key(key: usize) -> bool {
    matches!(key, 0x21..=0x28 | 0x2d..=0x2e | 0xa3 | 0xa5)
}

fn forwarded_message(message: u32, _key: usize, flags: isize) -> Option<(u32, isize)> {
    // Preserve the host scan code and extended marker. SDL treats a zero scan
    // code as a virtual key and maps arrow VKs to overlapping numpad codes.
    match message {
        WM_KEYDOWN => Some((WM_KEYDOWN, flags)),
        WM_KEYUP => Some((WM_KEYUP, flags | key_up_flags())),
        _ => None,
    }
}

/// Copy keys addressed to AndroidTool itself. Keys addressed to the embedded
/// scrcpy window already take the native route and must not be duplicated.
/// The pointer is the MSG supplied by winit, valid only for this call.
pub unsafe fn forward_main_window_key(message: *const std::ffi::c_void) -> bool {
    let Some(message) = (unsafe { message.cast::<MSG>().as_ref() }) else {
        return false;
    };
    KEYBOARD_ROUTE.with_borrow_mut(|route| {
        if !route.enabled || route.target.is_null() || message.hwnd == route.target {
            return false;
        }
        let foreground = unsafe { GetForegroundWindow() };
        if foreground.is_null() || unsafe { GetAncestor(foreground, GA_ROOTOWNER) } != route.parent
        {
            release_forwarded_keys(route);
            return false;
        }
        // The floating keyboard is a separate top-level viewport. Its native
        // key messages must use the same route as messages for the main window.
        if message.hwnd != route.parent
            && unsafe { GetAncestor(message.hwnd, GA_ROOTOWNER) } != route.parent
        {
            return false;
        }
        // Forward key edges only. Embedded scrcpy uses raw keycode injection.
        // System keys such as Alt+Tab stay on the PC.
        if let Some((kind, flags)) =
            forwarded_message(message.message, message.wParam, message.lParam)
        {
            if kind == WM_KEYUP && !route.held.contains_key(&message.wParam) {
                return false;
            }
            if unsafe { PostMessageW(route.target, kind, message.wParam, flags) } != 0 {
                if kind == WM_KEYDOWN {
                    route.held.insert(message.wParam, flags);
                } else {
                    route.held.remove(&message.wParam);
                }
                return true;
            }
        }
        false
    })
}

pub struct EmbeddedWindow {
    window: HWND,
    visible: bool,
}

impl Drop for EmbeddedWindow {
    fn drop(&mut self) {
        KEYBOARD_ROUTE.with_borrow_mut(|route| {
            if route.target == self.window && !self.window.is_null() {
                release_forwarded_keys(route);
                route.target = null_mut();
            }
        });
    }
}

impl Default for EmbeddedWindow {
    fn default() -> Self {
        Self {
            window: null_mut(),
            visible: false,
        }
    }
}

fn bounded_surface(bounds: [i32; 4], client: RECT) -> [i32; 4] {
    let [x, y, width, height] = bounds;
    let x = x.clamp(0, client.right.max(0));
    let y = y.clamp(0, client.bottom.max(0));
    [
        x,
        y,
        width.clamp(0, (client.right - x).max(0)),
        height.clamp(0, (client.bottom - y).max(0)),
    ]
}

unsafe fn surface_bounds(window: HWND, parent: HWND) -> Result<[i32; 4], String> {
    let mut rect: RECT = unsafe { std::mem::zeroed() };
    if unsafe { GetWindowRect(window, &mut rect) } == 0 {
        return Err(format!(
            "无法读取投屏区域：{}",
            std::io::Error::last_os_error()
        ));
    }
    let mut origin = POINT {
        x: rect.left,
        y: rect.top,
    };
    unsafe { MapWindowPoints(null_mut(), parent, &mut origin, 1) };
    Ok([
        origin.x,
        origin.y,
        rect.right - rect.left,
        rect.bottom - rect.top,
    ])
}

struct WindowSearch {
    pid: u32,
    window: HWND,
}

unsafe extern "system" fn find_window(window: HWND, parameter: LPARAM) -> i32 {
    // EnumWindows invokes this callback synchronously with our live stack value.
    let search = unsafe { &mut *(parameter as *mut WindowSearch) };
    let mut pid = 0;
    unsafe { GetWindowThreadProcessId(window, &mut pid) };
    if pid == search.pid {
        let mut title = [0_u16; 128];
        let length = unsafe { GetWindowTextW(window, title.as_mut_ptr(), title.len() as i32) };
        if String::from_utf16_lossy(&title[..length as usize]) == "AndroidTool - scrcpy" {
            search.window = window;
            return 0;
        }
    }
    1
}

pub const GAMEPAD_OVERLAY_TITLE: &str = "AndroidTool - Floating Gamepad";
pub const PERFORMANCE_OVERLAY_TITLE: &str = "AndroidTool - Floating Performance";
pub const KEYBOARD_OVERLAY_TITLE: &str = "AndroidTool - Floating Keyboard";

impl EmbeddedWindow {
    pub fn focus(&self, pid: u32) -> Result<(), String> {
        unsafe {
            let mut actual = 0;
            let target_thread = GetWindowThreadProcessId(self.window, &mut actual);
            if target_thread == 0 || actual != pid || IsWindowVisible(self.window) == 0 {
                return Err("scrcpy 内嵌视频窗口尚未就绪。".to_owned());
            }
            let mut info = GUITHREADINFO {
                cbSize: std::mem::size_of::<GUITHREADINFO>() as u32,
                ..Default::default()
            };
            if GetGUIThreadInfo(0, &mut info) != 0 && info.hwndFocus == self.window {
                return Ok(());
            }
            let current_thread = GetCurrentThreadId();
            let attached = current_thread != target_thread;
            if attached && AttachThreadInput(current_thread, target_thread, 1) == 0 {
                return Err(format!(
                    "无法聚焦 scrcpy 视频窗口：{}",
                    std::io::Error::last_os_error()
                ));
            }
            SetFocus(self.window);
            let focused = GetFocus() == self.window;
            if attached {
                AttachThreadInput(current_thread, target_thread, 0);
            }
            if !focused {
                return Err("无法聚焦 scrcpy 视频窗口，请点击投屏画面后重试。".to_owned());
            }
        }
        Ok(())
    }

    pub fn sync(
        &mut self,
        pid: u32,
        parent: HWND,
        bounds: [i32; 4],
        visible: bool,
    ) -> Result<bool, String> {
        // Handles belong to the live eframe window and the session's child process.
        unsafe {
            if IsWindow(parent) == 0 {
                return Err("AndroidTool 主窗口句柄无效，请切换独立窗口模式。".to_owned());
            }
            if self.window.is_null() {
                let mut search = WindowSearch {
                    pid,
                    window: null_mut(),
                };
                EnumWindows(Some(find_window), &mut search as *mut _ as LPARAM);
                if search.window.is_null() {
                    return Ok(false);
                }
                let window = search.window;
                ShowWindow(window, SW_HIDE);
                let original = GetWindowLongPtrW(window, GWL_STYLE);
                let style = (original as u32
                    & !(WS_POPUP | WS_CAPTION | WS_THICKFRAME | WS_VISIBLE))
                    | WS_CHILD
                    | WS_CLIPSIBLINGS;
                SetWindowLongPtrW(window, GWL_STYLE, style as isize);
                SetLastError(0);
                if SetParent(window, parent).is_null() {
                    let error = std::io::Error::last_os_error();
                    if error.raw_os_error() != Some(0) {
                        SetWindowLongPtrW(window, GWL_STYLE, original);
                        return Err(format!("内嵌 scrcpy 失败：{error}，可切换独立窗口模式。"));
                    }
                }
                // The main OpenGL surface must not paint over the native video surface.
                let parent_style = GetWindowLongPtrW(parent, GWL_STYLE);
                SetWindowLongPtrW(parent, GWL_STYLE, parent_style | WS_CLIPCHILDREN as isize);
                let extended = GetWindowLongPtrW(window, GWL_EXSTYLE) as u32;
                SetWindowLongPtrW(
                    window,
                    GWL_EXSTYLE,
                    ((extended & !WS_EX_APPWINDOW) | WS_EX_TOOLWINDOW) as isize,
                );
                self.window = window;
                KEYBOARD_ROUTE.with_borrow_mut(|route| route.target = window);
            }
            if IsWindow(self.window) == 0 {
                return Err("scrcpy 视频窗口已关闭，请重新启动投屏。".to_owned());
            }
            let mut client: RECT = std::mem::zeroed();
            if GetClientRect(parent, &mut client) == 0 {
                return Err("无法读取主窗口可视区域。".to_owned());
            }
            let bounds = bounded_surface(bounds, client);
            let visible = visible && bounds[2] > 0 && bounds[3] > 0;
            // scrcpy resizes/repositions itself on first frame and orientation changes.
            // Compare the actual native rectangle every tick, not our last request.
            if surface_bounds(self.window, parent)? != bounds {
                let [x, y, width, height] = bounds;
                if SetWindowPos(
                    self.window,
                    null_mut(),
                    x,
                    y,
                    width.max(1),
                    height.max(1),
                    SWP_NOACTIVATE | SWP_NOZORDER | SWP_FRAMECHANGED,
                ) == 0
                {
                    return Err(format!(
                        "无法调整投屏区域：{}",
                        std::io::Error::last_os_error()
                    ));
                }
            }
            if self.visible != visible || (IsWindowVisible(self.window) != 0) != visible {
                ShowWindow(self.window, if visible { SW_SHOWNA } else { SW_HIDE });
                self.visible = visible;
            }
        }
        Ok(true)
    }

    fn validate(&self, pid: u32) -> Result<(), String> {
        unsafe {
            let mut actual = 0;
            if self.window.is_null()
                || IsWindow(self.window) == 0
                || GetWindowThreadProcessId(self.window, &mut actual) == 0
                || actual != pid
            {
                return Err("scrcpy 键盘窗口已失效".to_owned());
            }
        }
        Ok(())
    }

    pub fn post_key(&self, pid: u32, key: Key, down: bool) -> Result<(), String> {
        self.validate(pid)?;
        let (code, shift) = match key {
            Key::Virtual(code) => (code, false),
            Key::Text(ch) => text_virtual_key(ch)
                .ok_or_else(|| format!("不支持的虚拟键盘字符：{}", char::from(ch)))?,
        };
        let (scan, extended) = virtual_key_scan(code);
        let flags = key_lparam(scan, extended, !down);
        if shift && down {
            unsafe { self.post_message(WM_KEYDOWN, 0x10, key_lparam(0x2a, false, false))? };
        }
        let result = unsafe {
            self.post_message(
                if down { WM_KEYDOWN } else { WM_KEYUP },
                code as usize,
                flags,
            )
        };
        if shift && !down {
            unsafe { self.post_message(WM_KEYUP, 0x10, key_lparam(0x2a, false, true))? };
        }
        result
    }

    unsafe fn post_message(&self, message: u32, value: usize, flags: isize) -> Result<(), String> {
        if unsafe { PostMessageW(self.window, message, value, flags) } == 0 {
            return Err(format!(
                "无法向 scrcpy 发送按键：{}",
                std::io::Error::last_os_error()
            ));
        }
        Ok(())
    }

    pub fn is_attached(&self) -> bool {
        !self.window.is_null()
    }

    #[cfg(test)]
    pub fn verify(&self, parent: HWND, bounds: [i32; 4], visible: bool) {
        unsafe {
            assert_eq!(GetParent(self.window), parent);
            assert_ne!(
                GetWindowLongPtrW(self.window, GWL_STYLE) as u32 & WS_CHILD,
                0
            );
            let mut rect: RECT = std::mem::zeroed();
            assert_ne!(GetClientRect(self.window, &mut rect), 0);
            assert_eq!([rect.right, rect.bottom], [bounds[2], bounds[3]]);
            assert_eq!(surface_bounds(self.window, parent).unwrap(), bounds);
            assert_eq!(IsWindowVisible(self.window) != 0, visible);
        }
    }

    #[cfg(test)]
    pub fn simulate_scrcpy_resize(&self, bounds: [i32; 4]) {
        let [x, y, width, height] = bounds;
        unsafe {
            assert_ne!(
                SetWindowPos(
                    self.window,
                    null_mut(),
                    x,
                    y,
                    width,
                    height,
                    SWP_NOACTIVATE | SWP_NOZORDER
                ),
                0
            );
        }
    }
}

fn virtual_key_scan(code: u16) -> (u8, bool) {
    let mapped = unsafe { MapVirtualKeyW(u32::from(code), MAPVK_VK_TO_VSC_EX) };
    let prefix = (mapped >> 8) as u8;
    (
        mapped as u8,
        prefix == 0xe0 || extended_virtual_key(usize::from(code)),
    )
}

fn key_lparam(scan: u8, extended: bool, up: bool) -> isize {
    let mut flags = u32::from(scan) << 16;
    if extended {
        flags |= 1 << 24;
    }
    if up {
        flags |= (1 << 30) | (1 << 31);
    }
    flags as isize
}

fn text_virtual_key(ch: u8) -> Option<(u16, bool)> {
    Some(match ch {
        b'0'..=b'9' | b'a'..=b'z' => (u16::from(ch.to_ascii_uppercase()), false),
        b',' => (0xbc, false),
        b'.' => (0xbe, false),
        b'@' => (b'2' as u16, true),
        b'#' => (b'3' as u16, true),
        b'$' => (b'4' as u16, true),
        b'%' => (b'5' as u16, true),
        b'&' => (b'7' as u16, true),
        b'*' => (b'8' as u16, true),
        b'(' => (b'9' as u16, true),
        b')' => (b'0' as u16, true),
        b'!' => (b'1' as u16, true),
        b'+' => (0xbb, true),
        b'-' => (0xbd, false),
        b'?' => (0xbf, true),
        b';' => (0xba, false),
        b':' => (0xba, true),
        b'\'' => (0xde, false),
        b'"' => (0xde, true),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keyboard_route_preserves_repeat_and_extended_flags_without_forwarding_system_keys() {
        let flags = 0x414d_0003;
        assert_eq!(
            forwarded_message(WM_KEYDOWN, 0x51, flags),
            Some((WM_KEYDOWN, 0x414d_0003))
        );
        assert_eq!(
            forwarded_message(WM_KEYUP, 0x51, flags),
            Some((WM_KEYUP, 0x414d_0003 | key_up_flags()))
        );
        assert_eq!(forwarded_message(WM_SYSKEYDOWN, 0x51, flags), None);
        assert_eq!(forwarded_message(WM_CHAR, 0x51, flags), None);
    }

    #[test]
    fn virtual_arrows_include_nonzero_scan_codes_and_extended_marker() {
        for key in [0x25, 0x26, 0x27, 0x28] {
            let (scan, extended) = virtual_key_scan(key);
            assert_ne!(scan, 0);
            assert!(extended);
            let down = key_lparam(scan, extended, false) as u32;
            let up = key_lparam(scan, extended, true) as u32;
            assert_eq!((down >> 16) & 0xff, u32::from(scan));
            assert_ne!(down & (1 << 24), 0);
            assert_eq!(up & (3 << 30), 3 << 30);
        }
    }

    #[test]
    fn virtual_text_keys_map_digits_and_shifted_symbols_to_key_events() {
        assert_eq!(text_virtual_key(b'0'), Some((b'0' as u16, false)));
        assert_eq!(text_virtual_key(b'7'), Some((b'7' as u16, false)));
        assert_eq!(text_virtual_key(b'!'), Some((b'1' as u16, true)));
        assert_eq!(text_virtual_key(b'@'), Some((b'2' as u16, true)));
        assert_eq!(text_virtual_key(b'.'), Some((0xbe, false)));
        assert_eq!(text_virtual_key(0xff), None);
    }

    #[test]
    fn video_surface_stays_in_parent_client_area() {
        let client = RECT {
            left: 0,
            top: 0,
            right: 1280,
            bottom: 720,
        };
        assert_eq!(
            bounded_surface([250, 360, 1400, 800], client),
            [250, 360, 1030, 360]
        );
        assert_eq!(
            bounded_surface([250, 800, 500, 600], client),
            [250, 720, 500, 0]
        );
        assert_eq!(
            bounded_surface([250, 100, 500, 600], client),
            [250, 100, 500, 600]
        );
    }
}
