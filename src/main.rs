//! Process entry and startup.
//!
//! Startup, in order:
//!
//! 0. [`claim_single_instance`] takes `Local\rustedge.overlay`. A second
//!    launch sees `ERROR_ALREADY_EXISTS` and returns before any window exists.
//!    The handle stays alive until the process exits, which is what releases it.
//! 1. [`tray::spawn`] starts the tray thread and blocks until the icon exists,
//!    so a fast quit cannot race it. The command `Receiver` comes back here.
//! 2. [`open_island`] asks [`rustedge::island::stage_frame`] for the 420 by 360
//!    stage, centered on the primary display, top flush with the screen.
//! 3. `gpui_kit::open_window` builds the window. Before it is shown,
//!    [`hide_system_border`] strips the DWM caption and sets
//!    `WS_EX_TOOLWINDOW` so the shell does not grow a taskbar button. One
//!    `SetWindowPos(HWND_TOPMOST)` runs here. Later raises belong to the tray.
//! 4. The deferred init calls [`IslandView::arm`] and [`IslandView::take_tray`].
//!    Arm starts the hook, the volume STA, live glass, and the poll loops.
//! 5. Once the window is on screen, [`show_without_taskbar`] hides and shows
//!    with `SW_SHOWNOACTIVATE`. A `Normal` window that has already been shown
//!    keeps its taskbar button unless it is hidden once after
//!    `WS_EX_APPWINDOW` is cleared. [`tray::watch_layer`] publishes the hwnd.
//!
//! The tray thread lives in [`crate::platform::tray`]. It pumps `GetMessage`, owns the
//! notify icon, and runs [`tray::maintain_layer`] from
//! `EVENT_SYSTEM_FOREGROUND` plus a 2s timer. That pass raises only when
//! [`rustedge::island::needs_topmost_raise`] says the dock is no longer the
//! top of the topmost band, and hides only after [`rustedge::island::HideLatch`]
//! accepts exclusive fullscreen. User toggles and quit are `Command`s; the view
//! applies them. The tray does not call `ShowWindow` for those.
//!
//! Release builds are a GUI subsystem so double-clicking the exe does not
//! open a console. Debug builds keep the console for the process log.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

/// The liquid-glass pipeline: optics, wallpaper, live capture, warp queue.
mod glass;

mod island_view;
mod perf_view;
mod platform;
mod theme;

use anyhow::Context as _;
use gpui_kit::{
    App, AppContext, Bounds, Fill, Styled, WindowBackgroundAppearance, WindowBounds, WindowKind,
    WindowOptions, point, px, size, transparent_black,
};
use gpui_kit::base::Root;

use windows::Win32::Foundation::{ERROR_ALREADY_EXISTS, CloseHandle};
use windows::Win32::System::Threading::CreateMutexExW;
use windows::core::PCWSTR;

use crate::island_view::IslandView;
use crate::platform::tray;
use crate::platform::window::{
    hide_system_border, logical_f32, logical_f32_i32, logical_pixels, show_without_taskbar,
    window_hwnd,
};
use rustedge::island::stage_frame;

/// Local name. `Local\` keeps the lock inside this logon session.
const INSTANCE_MUTEX: &str = "Local\\rustedge.overlay\0";

/// Who won the named mutex. The handle is the lock.
enum InstanceClaim {
    /// This process created the name. Hold the handle until exit.
    First(InstanceLock),
    /// Another process already owns the name, or the lock could not be created.
    AlreadyRunning,
}

/// An owned mutex handle. Drop closes it, which releases the name.
struct InstanceLock(windows::Win32::Foundation::HANDLE);

impl Drop for InstanceLock {
    fn drop(&mut self) {
        // SAFETY: the handle came from `CreateMutexExW` and has not been closed.
        unsafe {
            let _closed = CloseHandle(self.0);
        }
    }
}

/// Create the named mutex, or report that another instance already holds it.
///
/// A null name would be an unnamed mutex and would not exclude anything.
/// If the call fails, this process does not start: it cannot prove it is alone.
fn claim_single_instance() -> InstanceClaim {
    let name: Vec<u16> = INSTANCE_MUTEX.encode_utf16().collect();
    // SAFETY: the name is a null-terminated UTF-16 string that outlives the call.
    // A null security attributes pointer is the default DACL. `MUTEX_ALL_ACCESS`
    // is the same access `CreateMutexW` requests.
    let created = unsafe { CreateMutexExW(None, PCWSTR(name.as_ptr()), 0, 0x001F_0001) };
    let Ok(handle) = created else {
        return InstanceClaim::AlreadyRunning;
    };
    // SAFETY: `GetLastError` reads this thread's last error. `CreateMutexExW`
    // sets `ERROR_ALREADY_EXISTS` before returning the existing handle.
    let already = unsafe { windows::Win32::Foundation::GetLastError() } == ERROR_ALREADY_EXISTS;
    let lock = InstanceLock(handle);
    if already {
        InstanceClaim::AlreadyRunning
    } else {
        InstanceClaim::First(lock)
    }
}

fn main() {
    // The guard must stay alive until `run` returns. Dropping it early releases
    // the name, and a second click can open another window.
    let InstanceClaim::First(_instance) = claim_single_instance() else {
        return;
    };
    let commands = tray::spawn();
    gpui_kit::application().run(move |app| {
        gpui_kit::init(app);
        if open_island(app, commands).is_err() {
            app.quit();
        }
    });
}

fn open_island(app: &mut App, commands: std::sync::mpsc::Receiver<tray::Command>) -> anyhow::Result<()> {
    let display = app
        .primary_display()
        .context("no primary display is available")?;
    let display_width = logical_pixels(display.bounds().size.width)?;
    let frame = stage_frame(display_width);
    if frame.width == 0 || frame.height == 0 {
        anyhow::bail!("primary display has no usable size");
    }

    let origin = display.bounds().origin;
    let bounds = Bounds::new(
        point(origin.x + px(logical_f32_i32(frame.x)), origin.y + px(logical_f32_i32(frame.y))),
        size(px(logical_f32(frame.width)), px(logical_f32(frame.height))),
    );
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        titlebar: None,
        focus: false,
        show: true,
        kind: WindowKind::Normal,
        is_movable: false,
        is_resizable: false,
        is_minimizable: false,
        display_id: Some(display.id()),
        window_background: WindowBackgroundAppearance::Transparent,
        ..Default::default()
    };

    let (window, _view) = gpui_kit::open_window(options, app, |window, cx| {
        // Before the window is shown the DWM frame may not exist yet.
        hide_system_border(window, bounds);
        cx.new(|cx| {
            let view = IslandView::new();
            cx.defer_in(window, |view: &mut IslandView, _window, cx| {
                view.arm(cx);
                view.take_tray(commands);
            });
            view
        })
    })
    .context("gpui-kit refused to open the overlay window")?;
    // gpui-component's WindowState plugin paints the root with the theme background.
    // Root styles refine after that hook, so this clears the stage without removing the plugin.
    window
        .update(app, |root, window, cx| {
            if let Some(root) = window.root::<Root>().flatten() {
                root.update(cx, |root, _cx| {
                    root.style().background = Some(Fill::Color(transparent_black().into()));
                });
            }
            cx.notify(root.entity_id());
            // The window is on screen now, so DWM will honor the border color.
            // Hide then show drops the taskbar button the first show registered.
            hide_system_border(window, bounds);
            show_without_taskbar(window);
            tray::watch_layer(window_hwnd(window));
        })
        .ok();
    Ok(())
}
