#[allow(clippy::wildcard_imports, reason = "child modules share the parent imports")]
use super::*;

impl IslandView {
    pub(super) fn move_seek(&mut self, x: f32, cx: &mut Context<Self>) {
        let Some(gesture) = self.seek_drag.as_mut() else {
            return;
        };
        gesture.drag(island::seek_fraction(x));
        cx.notify();
    }

    pub(super) fn finish_seek(&mut self, cx: &mut Context<Self>) {
        let Some(gesture) = self.seek_drag.take() else {
            return;
        };
        let (fraction, seconds) = gesture.release();
        cx.background_executor()
            .spawn(async move { media::seek(fraction, seconds) })
            .detach();
        cx.notify();
    }

    /// A painted control already took this press, so the card fold must not.
    pub(super) fn claim(&mut self) {
        self.gesture_handled = true;
    }

    pub(super) fn begin_seek(&mut self, fraction: f32, cx: &mut Context<Self>) {
        self.claim();
        if !self.now_playing.seekable || self.now_playing.duration_secs == 0 || media::seek_refused() {
            return;
        }
        self.seek_drag = Some(media::SeekGesture::press(fraction, self.now_playing.duration_secs));
        cx.notify();
    }

    pub(super) fn toggle_sessions(&mut self, cx: &mut Context<Self>) {
        self.claim();
        self.sessions_open = !self.sessions_open;
        cx.notify();
    }

    pub(super) fn pick_session(&mut self, index: usize, cx: &mut Context<Self>) {
        self.claim();
        let Some(session) = self.now_playing.sessions.get(index) else {
            return;
        };
        let id = session.id.clone();
        self.sessions_open = false;
        cx.background_executor().spawn(async move { media::select_session(&id) }).detach();
        cx.notify();
    }

    pub(super) fn toggle_shuffle(&mut self, cx: &mut Context<Self>) {
        self.claim();
        let active = self.now_playing.modes.shuffle == Some(true);
        cx.background_executor().spawn(async move { media::toggle_shuffle(active) }).detach();
    }

    pub(super) fn cycle_repeat(&mut self, cx: &mut Context<Self>) {
        self.claim();
        let mode = self.now_playing.modes.repeat.unwrap_or(media::RepeatMode::None);
        cx.background_executor().spawn(async move { media::cycle_repeat(mode) }).detach();
    }

    pub(super) fn nudge(&mut self, forward: bool, cx: &mut Context<Self>) {
        if self.seek_drag.is_some() || !self.now_playing.seekable || media::seek_refused() {
            return;
        }
        let duration = self.now_playing.duration_secs;
        if duration == 0 {
            return;
        }
        let next = media::nudge_secs(self.now_playing.position_secs, duration, forward);
        let fraction = media::secs_fraction(next, duration);
        self.now_playing.position_secs = next;
        self.now_playing.progress = fraction;
        cx.background_executor()
            .spawn(async move { media::seek(fraction, duration) })
            .detach();
        cx.notify();
    }

    pub(super) fn watch_card(&mut self, over: bool, cx: &mut Context<Self>) {
        if self.state != IslandState::Card {
            self.card_left_ms = None;
            return;
        }
        if over {
            self.card_left_ms = None;
            return;
        }
        let left = *self.card_left_ms.get_or_insert_with(millis_now);
        if millis_now().saturating_sub(left) >= island::CARD_IDLE_MS {
            self.card_left_ms = None;
            self.notices.dismiss();
            self.go(IslandState::Capsule);
            cx.notify();
        }
    }

    pub(super) fn apply_hover(&mut self, hover: Hover, cx: &mut Context<Self>) {
        let Hover::Inside = hover else {
            self.dwell_since = None;
            self.schedule_tuck(cx);
            return;
        };
        self.hover_ticket = self.hover_ticket.saturating_add(1);
        self.note_dwell(cx);
    }

    pub(super) fn schedule_tuck(&mut self, cx: &mut Context<Self>) {
        if self.state != IslandState::Capsule
            || !matches!(self.notices.content(), Content::Media)
            || self.bt_notice_until.is_some()
        {
            return;
        }
        self.hover_ticket = self.hover_ticket.saturating_add(1);
        // A ticket, not a cancel token. Leaving increments it; coming back
        // increments it again. The timer compares the number it captured. A
        // mismatch means the pointer re-entered, so this tuck is stale. Same
        // pattern as remembering a generation and returning when it changed.
        let ticket = self.hover_ticket;
        cx.spawn(async move |view, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(island::HOVER_LEAVE_MS))
                .await;
            view.update(cx, |view, cx| {
                if view.hover_ticket == ticket && view.state == IslandState::Capsule {
                    view.go(IslandState::Line);
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    pub(super) fn note_dwell(&mut self, cx: &mut Context<Self>) {
        if self.state != IslandState::Line {
            self.dwell_since = None;
            return;
        }
        let now = millis_now();
        let started = self.dwell_since.get_or_insert(now);
        if !island::dwell_ready(*started, now) {
            let ticket = self.hover_ticket;
            cx.spawn(async move |view, cx| {
                cx.background_executor()
                    .timer(Duration::from_millis(island::DWELL_MS))
                    .await;
                view.update(cx, |view, cx| {
                    let ready = view.hover_ticket == ticket
                        && view.state == IslandState::Line
                        && view.dwell_since.is_some_and(|since| island::dwell_ready(since, millis_now()));
                    if ready {
                        view.dwell_since = None;
                        view.go(IslandState::Capsule);
                        cx.notify();
                    }
                })
                .ok();
            })
            .detach();
            return;
        }
        self.dwell_since = None;
        self.go(IslandState::Capsule);
        cx.notify();
    }

    pub(super) fn on_arrow(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) {
        if self.state != IslandState::Card || !self.now_playing.seekable || media::seek_refused() {
            return;
        }
        let forward = match event.keystroke.key.as_str() {
            "right" => true,
            "left" => false,
            _ => return,
        };
        self.nudge(forward, cx);
    }

    pub(super) fn on_wheel(&mut self, event: &ScrollWheelEvent, cx: &mut Context<Self>) {
        if self.state == IslandState::Line {
            return;
        }
        let (x, y, pixels) = match event.delta {
            ScrollDelta::Pixels(point) => (f32::from(point.x), f32::from(point.y), true),
            ScrollDelta::Lines(point) => (point.x, point.y, false),
        };
        let Some(wheel) = island::wheel_of(x, y, event.modifiers.alt) else {
            return;
        };
        match wheel {
            Wheel::Tab { next } => self.turn_page(next, cx),
            Wheel::Vertical { .. } if volume::wheel_applies(self.state == IslandState::Card, self.volume.available) => {
                let step = volume::accumulate_wheel(
                    self.volume.level,
                    self.volume.muted,
                    self.wheel_pending,
                    y,
                    pixels,
                );
                self.wheel_pending = step.pending;
                if let Some(command) = step.command {
                    self.apply_volume(command, cx);
                    self.flash_volume(cx);
                }
            }
            Wheel::Vertical { .. } => {}
        }
    }

}

pub(super) fn dispatch_transport(command: media::Transport, cx: &mut gpui_kit::Context<IslandView>) {
    cx.spawn(async move |view, cx| {
        cx.background_executor()
            .spawn(async move { media::send(command) })
            .await;
        let snapshot = cx.background_executor().spawn(async { media::current() }).await;
        view.update(cx, |view, cx| {
            view.now_playing = snapshot;
            cx.notify();
        })
        .ok();
    })
    .detach();
}

/// Slides the window sideways. The top edge stays where the window was opened.
///
/// The new left is the press-time cursor and window origin, not the sum of
/// event deltas. Deltas drift when a move message is dropped. An absolute
/// position is recomputed every move and stops when the button comes up.
/// `SWP_NOZORDER` keeps this move out of the z-order. The tray thread owns
/// topmost.
///
/// The move itself runs after this event dispatch ends, never inside it.
/// `SetWindowPos` commits before it returns, so Windows delivers `WM_MOVE`
/// re-entrantly while gpui still holds the `App` borrow for this mouse-move
/// event. On one monitor the nested `on_moved` reporter survives that with a
/// `try_borrow` and logs the failure, so same-screen drags work. When the
/// slide carries the window's center onto another display, the nested
/// `on_display_changed` reporter calls `AsyncApp::update` instead, whose plain
/// `borrow_mut` panics with `RefCell already borrowed`: the crash seen when a
/// drag crosses two screens. Scheduling the move on the foreground executor
/// mirrors how gpui itself defers `on_appearance_changed` for the same reason.
pub(super) fn schedule_slide(view: &mut IslandView, cx: &mut Context<IslandView>) {
    if view.slide_pending {
        return;
    }
    view.slide_pending = true;
    cx.spawn(async move |view, cx| {
        let plan = view
            .update(cx, |view, cx| {
                view.slide_pending = false;
                let start = view.drag_origin?;
                let origin = view.window_origin?;
                // The nested `handle.update` re-enters the borrow this update
                // already holds, exactly as `poll_pointer` does.
                let placed = cx.windows().first().and_then(|handle| {
                    handle
                        .update(cx, |_root, window, _cx| {
                            (window_hwnd(window), physical_origin_y(window))
                        })
                        .ok()
                })?;
                Some((start, origin, placed))
            })
            .ok()
            .flatten();
        let Some((start, origin, (hwnd, top))) = plan else {
            return;
        };
        if hwnd.is_null() {
            return;
        }
        let Some(cursor) = cursor_x() else {
            return;
        };
        let x = origin.saturating_add(cursor.saturating_sub(start));
        let mut rect = windows_sys::Win32::Foundation::RECT::default();
        // SAFETY: `rect` is a valid target for `GetWindowRect`, which reads
        // the window's physical frame.
        let measured = unsafe {
            windows_sys::Win32::UI::WindowsAndMessaging::GetWindowRect(
                hwnd,
                std::ptr::from_mut(&mut rect),
            )
        };
        if measured == 0 {
            return;
        }
        let width = rect.right.saturating_sub(rect.left);
        // The snap tracks the horizontal center of where the window is being
        // placed, not the pointer: half the window or more must be on the
        // next screen before the top line follows it.
        let center_x = x.saturating_add(width / 2);
        let top = rustedge::island::slide_top(center_x, &monitor_spans()).unwrap_or(top);
        // SAFETY: `hwnd` is this GPUI window, and the move has only the
        // screen-top snap above it. Windows may answer with `WM_MOVE`, and
        // onto another scale, `WM_DPICHANGED`; nothing is borrowed here, so
        // gpui handles those nested reports cleanly.
        let before_dpi = unsafe { windows_sys::Win32::UI::HiDpi::GetDpiForWindow(hwnd) };
        unsafe {
            let _moved = windows_sys::Win32::UI::WindowsAndMessaging::SetWindowPos(
                hwnd,
                std::ptr::null_mut(),
                x,
                top,
                0,
                0,
                windows_sys::Win32::UI::WindowsAndMessaging::SWP_NOSIZE
                    | windows_sys::Win32::UI::WindowsAndMessaging::SWP_NOZORDER
                    | windows_sys::Win32::UI::WindowsAndMessaging::SWP_NOACTIVATE,
            );
        }
        // Crossing screens of different scale lets Windows reposition the
        // window from its suggested `WM_DPICHANGED` rect, which can pull the
        // top off the screen edge. Pin the top back once, after that reflow.
        let after_dpi = unsafe { windows_sys::Win32::UI::HiDpi::GetDpiForWindow(hwnd) };
        if after_dpi != before_dpi {
            // SAFETY: same window as above; the nested reflow has finished.
            unsafe {
                let _pinned = windows_sys::Win32::UI::WindowsAndMessaging::SetWindowPos(
                    hwnd,
                    std::ptr::null_mut(),
                    x,
                    top,
                    0,
                    0,
                    windows_sys::Win32::UI::WindowsAndMessaging::SWP_NOSIZE
                        | windows_sys::Win32::UI::WindowsAndMessaging::SWP_NOZORDER
                        | windows_sys::Win32::UI::WindowsAndMessaging::SWP_NOACTIVATE,
                );
            }
        }
    })
    .detach();
}

/// Every display's span and top, in physical pixels, for the slide snap.
///
/// `EnumDisplayMonitors` walks the virtual screen on the main thread. A
/// monitor that fails its info read contributes nothing; an empty list
/// leaves the top where it is.
pub(super) fn monitor_spans() -> Vec<rustedge::island::MonitorSpan> {
    use windows_sys::Win32::Foundation::{LPARAM, RECT};
    use windows_sys::Win32::Graphics::Gdi::{
        EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFO,
    };
    use windows_sys::core::BOOL;

    // Appends one monitor's physical `rcMonitor` when its info read succeeds.
    unsafe extern "system" fn on_monitor(
        monitor: HMONITOR,
        _dc: HDC,
        _rect: *mut RECT,
        state: LPARAM,
    ) -> BOOL {
        if state == 0 {
            return 0;
        }
        // SAFETY: `state` was handed to `EnumDisplayMonitors` pointing at the
        // caller's local `Vec`, which outlives this enumeration.
        let spans = unsafe { &mut *(state as *mut Vec<rustedge::island::MonitorSpan>) };
        let mut info = MONITORINFO {
            cbSize: u32::try_from(std::mem::size_of::<MONITORINFO>()).unwrap_or_default(),
            // SAFETY: a zeroed `MONITORINFO` with `cbSize` set is exactly the
            // contract `GetMonitorInfoW` documents.
            ..unsafe { std::mem::zeroed() }
        };
        // SAFETY: `monitor` is valid for the enumeration, and `info` has
        // `cbSize` set as `GetMonitorInfoW` requires.
        let read = unsafe { GetMonitorInfoW(monitor, std::ptr::from_mut(&mut info)) };
        if read == 0 {
            return 1;
        }
        spans.push(rustedge::island::MonitorSpan {
            left: info.rcMonitor.left,
            right: info.rcMonitor.right,
            top: info.rcMonitor.top,
        });
        1
    }
    let mut spans = Vec::new();
    // SAFETY: no device context, the whole virtual screen is walked, and the
    // callback's state points at local storage that outlives the call.
    unsafe {
        EnumDisplayMonitors(
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            Some(on_monitor),
            std::ptr::from_mut(&mut spans) as isize,
        );
    }
    spans
}
