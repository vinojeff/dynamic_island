//! Window frame and display-unit helpers.
//!
//! These sit between GPUI's logical window and the physical pixels Win32
//! places. The overlay is borderless, topmost, and absent from the taskbar;
//! each helper makes one of those properties true and ignores a failure.

use gpui_kit::{Bounds, Pixels, Window};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use windows_sys::Win32::Graphics::Dwm::{
    DWMWA_BORDER_COLOR, DWMWA_COLOR_NONE, DwmSetWindowAttribute,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GWL_EXSTYLE, GWL_STYLE, GetWindowLongPtrW, HWND_TOPMOST, SWP_FRAMECHANGED, SWP_NOACTIVATE,
    SWP_NOMOVE, SWP_NOSIZE, SetWindowLongPtrW, SetWindowPos, WS_CAPTION, WS_EX_APPWINDOW,
    WS_EX_TOOLWINDOW, WS_SYSMENU, WS_THICKFRAME,
};

pub(crate) fn window_hwnd(window: &Window) -> windows_sys::Win32::Foundation::HWND {
    let Ok(handle) = HasWindowHandle::window_handle(window) else {
        return std::ptr::null_mut();
    };
    let RawWindowHandle::Win32(handle) = handle.as_raw() else {
        return std::ptr::null_mut();
    };
    #[allow(clippy::cast_possible_truncation)]
    {
        handle.hwnd.get() as windows_sys::Win32::Foundation::HWND
    }
}

/// Drop the system frame GPUI leaves on a borderless Windows window.
///
/// `WindowKind::Normal` is created with `WS_SYSMENU`. DWM still paints that frame:
/// a light 1px border while inactive, and a dark line along the top while active.
/// `DWMWA_BORDER_COLOR = DWMWA_COLOR_NONE` only recolors it, and Windows restores
/// the color on activation (zed-industries/zed#61508). Clearing the frame styles
/// and sending `SWP_FRAMECHANGED` makes `WM_NCCALCSIZE` give the whole window to
/// the client area. GPUI placed the window as if the caption still existed, so
/// the stage rect is applied again afterwards: with no frame, the window rect
/// is the client rect. Failures are ignored.
pub(crate) fn hide_system_border(window: &mut Window, bounds: Bounds<Pixels>) {
    let scale = window.scale_factor();
    let Ok(handle) = window.window_handle() else {
        return;
    };
    let RawWindowHandle::Win32(handle) = handle.as_raw() else {
        return;
    };

    #[allow(clippy::cast_possible_truncation)]
    let hwnd = handle.hwnd.get() as windows_sys::Win32::Foundation::HWND;
    let color = DWMWA_COLOR_NONE;
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let attribute = DWMWA_BORDER_COLOR as u32;
    #[allow(clippy::cast_possible_truncation)]
    let size = std::mem::size_of_val(&color) as u32;
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss, clippy::cast_possible_wrap)]
    let frame = (WS_CAPTION | WS_THICKFRAME | WS_SYSMENU) as isize;
    #[allow(clippy::cast_possible_wrap)]
    let tool = WS_EX_TOOLWINDOW as isize;
    #[allow(clippy::cast_possible_wrap)]
    let app = WS_EX_APPWINDOW as isize;
    // The stage rectangle, in the physical pixels Win32 places windows in.
    // GPUI's own placement uses a border offset that this window does not have
    // (its client starts at the frame's top edge), so the stage lands a frame
    // width above the screen. This is the rect that puts it back.
    #[allow(clippy::cast_possible_truncation)]
    let stage_x = (f32::from(bounds.origin.x) * scale).round() as i32;
    #[allow(clippy::cast_possible_truncation)]
    let stage_y = (f32::from(bounds.origin.y) * scale).round() as i32;
    #[allow(clippy::cast_possible_truncation)]
    let stage_width = (f32::from(bounds.size.width) * scale).round() as i32;
    #[allow(clippy::cast_possible_truncation)]
    let stage_height = (f32::from(bounds.size.height) * scale).round() as i32;
    unsafe {
        let _status = DwmSetWindowAttribute(hwnd, attribute, std::ptr::from_ref(&color).cast(), size);
        let style = GetWindowLongPtrW(hwnd, GWL_STYLE);
        if style != 0 {
            let _previous = SetWindowLongPtrW(hwnd, GWL_STYLE, style & !frame);
        }
        // Read-modify-write. Click-through may already have set layered/transparent.
        // `WS_EX_APPWINDOW` forces a taskbar button. `WS_EX_TOOLWINDOW` keeps it off.
        let extended = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        if extended != 0 {
            let _previous = SetWindowLongPtrW(hwnd, GWL_EXSTYLE, (extended & !app) | tool);
        }
        // SWP_FRAMECHANGED is required or the taskbar keeps the old frame.
        // HWND_TOPMOST once at show. The tray thread reasserts it afterwards;
        // a single call here loses to the next fullscreen window.
        let _frame_changed = SetWindowPos(
            hwnd,
            HWND_TOPMOST,
            0,
            0,
            0,
            0,
            SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        );
        // With the frame gone the window rectangle is the client rectangle, so
        // the stage rect lands the content flush with the display again.
        let _placed = SetWindowPos(
            hwnd,
            HWND_TOPMOST,
            stage_x,
            stage_y,
            stage_width,
            stage_height,
            SWP_NOACTIVATE,
        );
    }
}

/// Drops the taskbar button, then shows the overlay without activating it.
///
/// A `Normal` window that has already been shown keeps its taskbar button even
/// after `WS_EX_TOOLWINDOW` is set. Hiding it and showing it again, with
/// `WS_EX_APPWINDOW` clear, makes the shell forget that button.
pub(crate) fn show_without_taskbar(window: &mut Window) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{SW_HIDE, SW_SHOWNOACTIVATE, ShowWindow};

    let Ok(handle) = window.window_handle() else {
        return;
    };
    let RawWindowHandle::Win32(handle) = handle.as_raw() else {
        return;
    };
    #[allow(clippy::cast_possible_truncation)]
    let hwnd = handle.hwnd.get() as windows_sys::Win32::Foundation::HWND;
    unsafe {
        let _hidden = ShowWindow(hwnd, SW_HIDE);
        let _shown = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
    }
}

pub(crate) fn logical_pixels(pixels: Pixels) -> anyhow::Result<u32> {
    let value = f32::from(pixels);
    if !value.is_finite() || value < 0.0 {
        anyhow::bail!("display size {value} is not a usable logical width");
    }
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    Ok(value as u32)
}

#[allow(clippy::cast_precision_loss)]
pub(crate) fn logical_f32(value: u32) -> f32 {
    value as f32
}

#[allow(clippy::cast_precision_loss)]
pub(crate) fn logical_f32_i32(value: i32) -> f32 {
    value as f32
}
