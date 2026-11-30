//! Presents the mirror's egui floating viewports with explicit per-pixel Windows alpha.

use std::{cell::RefCell, collections::HashMap, ptr::null_mut, sync::Arc};

use eframe::{
    egui, egui_glow,
    glow::{self, HasContext},
};
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, SIZE, SetLastError},
    Graphics::Gdi::*,
    System::Threading::GetCurrentThreadId,
    UI::WindowsAndMessaging::*,
};

fn find_overlay(title: &str) -> HWND {
    unsafe extern "system" fn find(hwnd: HWND, data: LPARAM) -> i32 {
        let (title, result) = unsafe { &mut *(data as *mut (&str, HWND)) };
        let mut text = [0; 64];
        let len = unsafe { GetWindowTextW(hwnd, text.as_mut_ptr(), text.len() as i32) };
        if title
            .encode_utf16()
            .eq(text[..len as usize].iter().copied())
        {
            *result = hwnd;
            return 0;
        }
        1
    }
    let mut data = (title, null_mut());
    // Synchronous callback, limited to the UI thread which owns these viewports.
    unsafe {
        EnumThreadWindows(
            GetCurrentThreadId(),
            Some(find),
            &mut data as *mut _ as LPARAM,
        )
    };
    data.1
}

pub fn hovered(parent: isize, title: &str) -> bool {
    let hwnd = find_overlay(title);
    if hwnd.is_null() {
        return false;
    }
    let parent = parent as HWND;
    unsafe {
        let mut point = POINT::default();
        let mut bounds = RECT::default();
        if GetCursorPos(&mut point) == 0 || GetWindowRect(hwnd, &mut bounds) == 0 {
            return false;
        }
        if !(bounds.left..bounds.right).contains(&point.x)
            || !(bounds.top..bounds.bottom).contains(&point.y)
        {
            return false;
        }
        // Pixels with zero alpha let the mouse through. Still detect entering the
        // panel over our main window or its scrcpy child, not over other apps.
        let below = WindowFromPoint(point);
        below == hwnd || below == parent || IsChild(parent, below) != 0
    }
}

pub fn physical_virtual_keys_down(parent: isize) -> Vec<u16> {
    use crate::keyboard_view::SHIFT_VK;
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;

    let foreground = unsafe { GetForegroundWindow() };
    if foreground.is_null() || unsafe { GetAncestor(foreground, GA_ROOTOWNER) } != parent as HWND {
        return Vec::new();
    }

    // The scrcpy child can own keyboard focus while the main window is foreground.
    [0x08, 0x09, 0x0d, SHIFT_VK, 0x1b, 0x20, 0x2e]
        .into_iter()
        .chain(0x25..=0x28)
        .chain(0x30..=0x39)
        .chain(0x41..=0x5a)
        .chain([0xba, 0xbb, 0xbc, 0xbd, 0xbe, 0xbf, 0xde])
        .chain(0x60..=0x6b)
        .chain([0x6d, 0x6e])
        .filter(|&code| unsafe { GetAsyncKeyState(i32::from(code)) } < 0)
        .collect()
}

pub fn begin(ui: &egui::Ui, parent: isize, title: &'static str) {
    ui.painter()
        .add(callback(ui.max_rect(), move |info, painter| {
            let hwnd = find_overlay(title);
            // Recover the GL state even if a previous viewport was clipped and
            // its final callback did not run.
            if let Some((_, _, stale)) = FRAME.with(|slot| slot.borrow_mut().take()) {
                unsafe { stale.restore(painter.gl()) };
            }
            if !hwnd.is_null() {
                let frame = unsafe { Framebuffer::begin(painter.gl(), info.screen_size_px) };
                FRAME.with(|slot| *slot.borrow_mut() = frame.map(|frame| (hwnd, parent, frame)));
            }
        }));
}

pub fn end(ctx: &egui::Context) {
    ctx.layer_painter(egui::LayerId::debug())
        .add(callback(ctx.content_rect(), |_, painter| {
            if let Some((hwnd, parent, frame)) = FRAME.with(|slot| slot.borrow_mut().take()) {
                unsafe { frame.present(painter.gl(), hwnd, parent as HWND) };
            }
        }));
}

fn callback(
    rect: egui::Rect,
    draw: impl Fn(egui::PaintCallbackInfo, &egui_glow::Painter) + Send + Sync + 'static,
) -> egui::PaintCallback {
    egui::PaintCallback {
        rect,
        callback: Arc::new(egui_glow::CallbackFn::new(draw)),
    }
}

// The two paint callbacks bracket the viewport's draw calls on the UI thread.
#[derive(Clone, Copy, Default)]
struct LockState {
    locked: bool,
    unlock: RECT,
}

thread_local! {
    static FRAME: RefCell<Option<(HWND, isize, Framebuffer)>> = const { RefCell::new(None) };
    static LOCKED: RefCell<HashMap<String, LockState>> = RefCell::new(HashMap::new());
}

/// Keep the overlay visible but let all mouse input except the unlock icon pass through.
pub fn set_locked(title: &str, locked: bool, unlock: Option<egui::Rect>, pixels_per_point: f32) {
    let unlock = unlock.map_or(RECT::default(), |r| RECT {
        left: (r.left() * pixels_per_point).round() as i32,
        top: (r.top() * pixels_per_point).round() as i32,
        right: (r.right() * pixels_per_point).round() as i32,
        bottom: (r.bottom() * pixels_per_point).round() as i32,
    });
    LOCKED.with_borrow_mut(|states| {
        states.insert(title.to_owned(), LockState { locked, unlock });
    });
}

struct Framebuffer {
    framebuffer: glow::Framebuffer,
    color: glow::Renderbuffer,
    width: i32,
    height: i32,
    previous_read: Option<glow::Framebuffer>,
    previous_draw: Option<glow::Framebuffer>,
}

impl Framebuffer {
    // The default WGL window surface can lose its alpha at presentation time.
    // Draw to a known RGBA8 target instead and give its pixels directly to Win32.
    unsafe fn begin(gl: &glow::Context, [width, height]: [u32; 2]) -> Option<Self> {
        if width == 0 || height == 0 {
            return None;
        }
        let (width, height) = (i32::try_from(width).ok()?, i32::try_from(height).ok()?);
        unsafe {
            let framebuffer = gl.create_framebuffer().ok()?;
            let Ok(color) = gl.create_renderbuffer() else {
                gl.delete_framebuffer(framebuffer);
                return None;
            };
            let frame = Self {
                framebuffer,
                color,
                width,
                height,
                previous_read: gl.get_parameter_framebuffer(glow::READ_FRAMEBUFFER_BINDING),
                previous_draw: gl.get_parameter_framebuffer(glow::DRAW_FRAMEBUFFER_BINDING),
            };
            let previous_color = gl.get_parameter_renderbuffer(glow::RENDERBUFFER_BINDING);
            gl.bind_renderbuffer(glow::RENDERBUFFER, Some(color));
            gl.renderbuffer_storage(glow::RENDERBUFFER, glow::RGBA8, width, height);
            gl.bind_renderbuffer(glow::RENDERBUFFER, previous_color);
            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(framebuffer));
            gl.framebuffer_renderbuffer(
                glow::FRAMEBUFFER,
                glow::COLOR_ATTACHMENT0,
                glow::RENDERBUFFER,
                Some(color),
            );
            if gl.check_framebuffer_status(glow::FRAMEBUFFER) != glow::FRAMEBUFFER_COMPLETE {
                frame.restore(gl);
                return None;
            }
            gl.disable(glow::SCISSOR_TEST);
            gl.clear_color(0.0, 0.0, 0.0, 0.0);
            gl.clear(glow::COLOR_BUFFER_BIT);
            Some(frame)
        }
    }

    unsafe fn restore(&self, gl: &glow::Context) {
        unsafe {
            gl.bind_framebuffer(glow::READ_FRAMEBUFFER, self.previous_read);
            gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, self.previous_draw);
            gl.delete_framebuffer(self.framebuffer);
            gl.delete_renderbuffer(self.color);
        }
    }

    unsafe fn present(self, gl: &glow::Context, hwnd: HWND, parent: HWND) {
        unsafe {
            let bitmap = dib(self.width, self.height, |pixels| {
                // A positive-height DIB and glReadPixels both store rows bottom-up.
                // egui's framebuffer is already premultiplied; swap R/B for Win32 BGRA.
                gl.read_pixels(
                    0,
                    0,
                    self.width,
                    self.height,
                    glow::RGBA,
                    glow::UNSIGNED_BYTE,
                    glow::PixelPackData::Slice(Some(pixels)),
                );
                for pixel in pixels.chunks_exact_mut(4) {
                    pixel.swap(0, 2);
                }
            });
            self.restore(gl);
            if let Some(bitmap) = bitmap {
                let lock = window_title(hwnd)
                    .and_then(|title| LOCKED.with_borrow(|states| states.get(&title).copied()))
                    .unwrap_or_default();
                present_bitmap(hwnd, parent, bitmap, self.width, self.height, lock);
                DeleteObject(bitmap);
            }
        }
    }
}

const OVERLAY_PROC_PROP: &str = "AndroidToolOverlayOriginalProc";

fn window_title(hwnd: HWND) -> Option<String> {
    let mut text = [0u16; 128];
    let len = unsafe { GetWindowTextW(hwnd, text.as_mut_ptr(), text.len() as i32) };
    (len > 0).then(|| String::from_utf16_lossy(&text[..len as usize]))
}

unsafe fn ensure_subclass(hwnd: HWND) {
    unsafe {
        if !GetPropW(
            hwnd,
            OVERLAY_PROC_PROP
                .encode_utf16()
                .chain([0])
                .collect::<Vec<_>>()
                .as_ptr(),
        )
        .is_null()
        {
            return;
        }
        SetLastError(0);
        let previous = SetWindowLongPtrW(
            hwnd,
            GWLP_WNDPROC,
            overlay_wndproc as *const () as usize as isize,
        );
        if previous != 0 || std::io::Error::last_os_error().raw_os_error() == Some(0) {
            let property: Vec<u16> = OVERLAY_PROC_PROP.encode_utf16().chain([0]).collect();
            SetPropW(
                hwnd,
                property.as_ptr(),
                if previous == 0 {
                    1usize as *mut _
                } else {
                    previous as *mut _
                },
            );
        }
    }
}

unsafe extern "system" fn overlay_wndproc(
    hwnd: HWND,
    message: u32,
    wparam: usize,
    lparam: LPARAM,
) -> LRESULT {
    if message == WM_NCHITTEST {
        let title = window_title(hwnd);
        if let Some(lock) =
            title.and_then(|title| LOCKED.with_borrow(|states| states.get(&title).copied()))
        {
            if lock.locked {
                let mut point = POINT {
                    x: i32::from(lparam as i16),
                    y: i32::from((lparam >> 16) as i16),
                };
                unsafe {
                    ScreenToClient(hwnd, &mut point);
                }
                return if (lock.unlock.left..lock.unlock.right).contains(&point.x)
                    && (lock.unlock.top..lock.unlock.bottom).contains(&point.y)
                {
                    HTCLIENT as LRESULT
                } else {
                    HTTRANSPARENT as LRESULT
                };
            }
        }
    }
    let property: Vec<u16> = OVERLAY_PROC_PROP.encode_utf16().chain([0]).collect();
    let previous = unsafe {
        if message == WM_NCDESTROY {
            RemovePropW(hwnd, property.as_ptr())
        } else {
            GetPropW(hwnd, property.as_ptr())
        }
    };
    if previous.is_null() || previous as usize == 1 {
        unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }
    } else {
        let previous: WNDPROC = unsafe { std::mem::transmute(previous) };
        unsafe { CallWindowProcW(previous, hwnd, message, wparam, lparam) }
    }
}

unsafe fn dib(width: i32, height: i32, fill: impl FnOnce(&mut [u8])) -> Option<HBITMAP> {
    let len = (width as usize)
        .checked_mul(height as usize)?
        .checked_mul(4)?;
    let info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width,
            biHeight: height,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB,
            ..Default::default()
        },
        ..Default::default()
    };
    unsafe {
        let mut bits = null_mut();
        let bitmap = CreateDIBSection(null_mut(), &info, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
        if bitmap.is_null() {
            return None;
        }
        fill(std::slice::from_raw_parts_mut(bits.cast(), len));
        Some(bitmap)
    }
}

unsafe fn present_bitmap(
    hwnd: HWND,
    parent: HWND,
    bitmap: HBITMAP,
    width: i32,
    height: i32,
    lock: LockState,
) -> bool {
    unsafe {
        if GetWindow(hwnd, GW_OWNER) != parent {
            SetWindowLongPtrW(hwnd, GWLP_HWNDPARENT, parent as isize);
            SetWindowPos(
                hwnd,
                HWND_TOP,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );
        }
        let style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
        let unlock_hovered = if lock.locked {
            let mut cursor = POINT::default();
            GetCursorPos(&mut cursor) != 0
                && ScreenToClient(hwnd, &mut cursor) != 0
                && (lock.unlock.left..lock.unlock.right).contains(&cursor.x)
                && (lock.unlock.top..lock.unlock.bottom).contains(&cursor.y)
        } else {
            false
        };
        // Per-pixel layered hit testing ignores transparent pixels. Toggle the
        // extended transparent style to preserve the unlock glyph while passing
        // pointer input through every other part of this separate native window.
        let wanted = if lock.locked && !unlock_hovered {
            style | WS_EX_LAYERED | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT
        } else {
            (style | WS_EX_LAYERED | WS_EX_NOACTIVATE) & !WS_EX_TRANSPARENT
        };
        if wanted != style {
            SetLastError(0);
            if SetWindowLongPtrW(hwnd, GWL_EXSTYLE, wanted as isize) == 0
                && std::io::Error::last_os_error().raw_os_error() != Some(0)
            {
                return false;
            }
        }
        ensure_subclass(hwnd);
        let dc = CreateCompatibleDC(null_mut());
        if dc.is_null() {
            return false;
        }
        let previous = SelectObject(dc, bitmap);
        let success = if previous.is_null() {
            false
        } else {
            let size = SIZE {
                cx: width,
                cy: height,
            };
            let blend = BLENDFUNCTION {
                BlendOp: AC_SRC_OVER as u8,
                BlendFlags: 0,
                SourceConstantAlpha: 255,
                AlphaFormat: AC_SRC_ALPHA as u8,
            };
            let success = UpdateLayeredWindow(
                hwnd,
                null_mut(),
                std::ptr::null(),
                &size,
                dc,
                &POINT::default(),
                0,
                &blend,
                ULW_ALPHA,
            ) != 0;
            SelectObject(dc, previous);
            success
        };
        DeleteDC(dc);
        if success && IsWindowVisible(hwnd) == 0 {
            ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        }
        success
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layered_overlay_accepts_per_pixel_alpha_without_becoming_topmost() {
        unsafe {
            let class: Vec<_> = "STATIC\0".encode_utf16().collect();
            let create = |style, title: &str| {
                let title: Vec<_> = title.encode_utf16().chain([0]).collect();
                let hwnd = CreateWindowExW(
                    0,
                    class.as_ptr(),
                    title.as_ptr(),
                    style,
                    -1000,
                    -1000,
                    2,
                    2,
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    null_mut(),
                );
                assert!(!hwnd.is_null());
                hwnd
            };
            let parent = create(WS_OVERLAPPEDWINDOW, "Overlay test host");
            let overlay = create(WS_POPUP, "Layered overlay test");
            assert_eq!(find_overlay("Layered overlay test"), overlay);
            let bitmap = dib(2, 2, |pixels| {
                pixels.copy_from_slice(&[0, 0, 0, 0, 0, 0, 51, 51, 0, 51, 0, 51, 51, 0, 0, 51]);
            })
            .unwrap();
            assert!(present_bitmap(
                overlay,
                parent,
                bitmap,
                2,
                2,
                LockState::default()
            ));
            assert_eq!(GetWindow(overlay, GW_OWNER), parent);
            assert_ne!(IsWindowVisible(overlay), 0);
            let style = GetWindowLongPtrW(overlay, GWL_EXSTYLE) as u32;
            assert_eq!(
                style & (WS_EX_TOPMOST | WS_EX_LAYERED | WS_EX_NOACTIVATE),
                WS_EX_LAYERED | WS_EX_NOACTIVATE
            );
            DeleteObject(bitmap);
            DestroyWindow(overlay);
            DestroyWindow(parent);
        }
    }
}
