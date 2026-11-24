//! Presents the mirror's egui floating viewports with explicit per-pixel Windows alpha.

use std::{cell::RefCell, ptr::null_mut, sync::Arc};

use eframe::{
    egui, egui_glow,
    glow::{self, HasContext},
};
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, POINT, RECT, SIZE, SetLastError},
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
thread_local! {
    static FRAME: RefCell<Option<(HWND, isize, Framebuffer)>> = const { RefCell::new(None) };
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
                present_bitmap(hwnd, parent, bitmap, self.width, self.height);
                DeleteObject(bitmap);
            }
        }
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
        let wanted = style | WS_EX_LAYERED | WS_EX_NOACTIVATE;
        if wanted != style {
            SetLastError(0);
            if SetWindowLongPtrW(hwnd, GWL_EXSTYLE, wanted as isize) == 0
                && std::io::Error::last_os_error().raw_os_error() != Some(0)
            {
                return false;
            }
        }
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
            assert!(present_bitmap(overlay, parent, bitmap, 2, 2));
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
