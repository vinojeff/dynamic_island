#[allow(clippy::wildcard_imports, reason = "child modules share the parent imports")]
use super::*;

impl IslandView {
    pub(super) fn absorb_toasts(&mut self, toasts: Vec<rustedge::notice::Notice>, cx: &mut Context<Self>) {
        let ids: Vec<u32> = toasts.iter().map(|toast| toast.id).collect();
        // The first poll is the Action Center backlog, not a new arrival.
        if self.seen_toasts.is_empty() && self.notices.head_id().is_none() && !self.exclusive {
            self.seen_toasts.extend(ids);
            return;
        }
        self.notices.retain_ids(&ids);
        for toast in toasts {
            if self.seen_toasts.insert(toast.id) {
                self.push_notice(toast, cx);
            }
        }
        self.seen_toasts.retain(|id| ids.contains(id));
    }

    /// A toast arrived. The line grows into a capsule on its own. An open card
    /// is not interrupted; the toast waits and the badge lights.
    #[allow(dead_code)]
    pub fn push_notice(&mut self, notice: Notice, cx: &mut Context<Self>) {
        // A system notification outranks the Bluetooth hint, and the hint does
        // not come back after the toast leaves.
        self.bt_notice_until = None;
        let panel = self.state == IslandState::Card;
        let id = notice.id;
        self.notices.push(notice, panel);
        if self.exclusive {
            cx.notify();
            return;
        }
        if !panel && self.state == IslandState::Line {
            self.go(IslandState::Capsule);
        }
        if !panel {
            self.arm_notice(id, cx);
        }
        cx.notify();
    }

    #[allow(clippy::unused_self)]
    pub(super) fn arm_notice(&mut self, id: u32, cx: &mut Context<Self>) {
        cx.spawn(async move |view, cx| {
            cx.background_executor().timer(Duration::from_millis(rustedge::notice::NOTICE_HOLD_MS)).await;
            view.update(cx, |view, cx| view.finish_notice(id, cx)).ok();
        })
        .detach();
    }

    pub(super) fn finish_notice(&mut self, id: u32, cx: &mut Context<Self>) {
        if self.notices.pinned() || self.notices.head_id() != Some(id) {
            return;
        }
        if !self.notices.remove_id(id) {
            return;
        }
        let hovering = self.dwell_since.is_some() || self.state == IslandState::Capsule;
        if self.notices.head_id().is_some() {
            if let Some(next) = self.notices.head_id() {
                self.arm_notice(next, cx);
            }
        } else if !hovering {
            self.go(IslandState::Line);
        }
        cx.notify();
    }

    /// Installs the global pointer hook once the window exists.
    ///
    /// Both loops are detached: no `JoinHandle` is kept. After GPUI drops the
    /// view, `view.update` returns an error and the loop exits. The 32ms loop
    /// only drains messages that have already arrived. The 1s loop is the one
    /// that calls SMTC and the notification center. Those calls block, so they
    /// run on `background_executor` and never occupy the UI thread.
    #[allow(clippy::too_many_lines)]
    pub fn arm(&mut self, cx: &mut Context<Self>) {
        if self.pointer.is_none() {
            self.pointer = Some(PointerWatch::spawn());
        }
        if self.endpoint.is_none() {
            self.endpoint = Some(Endpoint::spawn());
        }
        self.arm_live();
        cx.spawn(async move |view, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(32)).await;
                let continued = view
                    .update(cx, |view, cx| {
                        view.poll_pointer(cx);
                        view.poll_tray(cx);
                        view.poll_volume(cx);
                        if view.poll_live(cx) {
                            cx.notify();
                        }
                        view.poll_warp(cx);
                        if view.tick_glass_fade() {
                            cx.notify();
                        }
                        if view.state == IslandState::Capsule {
                            cx.notify();
                        }
                        if view.card_left_ms.is_some() {
                            view.watch_card(false, cx);
                        }
                        true
                    })
                    .is_ok();
                if !continued {
                    break;
                }
            }
        })
        .detach();
        cx.spawn(async move |view, cx| {
            loop {
                let snapshot = cx.background_executor().spawn(async { media::current() }).await;
                let continued = view
                    .update(cx, |view, cx| {
                        if view.seek_drag.is_none() {
                            view.now_playing = snapshot;
                        }
                        if view.now_playing.duration_secs == 0 {
                            media::mark_seek_unavailable();
                        }
                        cx.notify();
                        true
                    })
                    .is_ok();
                if !continued {
                    break;
                }
                cx.background_executor().timer(Duration::from_millis(1000)).await;
                let toasts = cx.background_executor().spawn(async { toasts::poll() }).await;
                view.update(cx, |view, cx| view.absorb_toasts(toasts, cx)).ok();
            }
        })
        .detach();
        cx.spawn(async move |view, cx| {
            let mut sampler = cx
                .background_executor()
                .spawn(async { perf::Sampler::warm(millis_now()) })
                .await;
            cx.background_executor().timer(perf::SAMPLE_EVERY).await;
            loop {
                let taken = cx
                    .background_executor()
                    .spawn(async move {
                        let reading = sampler.sample(millis_now());
                        (sampler, reading)
                    })
                    .await;
                sampler = taken.0;
                let reading = taken.1;
                let continued = view
                    .update(cx, |view, cx| {
                        view.perf.push(reading);
                        if view.tab == Tab::Perf && view.state != IslandState::Line {
                            cx.notify();
                        }
                        true
                    })
                    .is_ok();
                if !continued {
                    break;
                }
                cx.background_executor().timer(perf::SAMPLE_EVERY).await;
            }
        })
        .detach();
        // The glass watch. A two-second cadence is plenty: slideshow
        // wallpapers land within one tick, and the SPI + stat check costs
        // micro on the background executor.
        cx.spawn(async move |view, cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(2)).await;
                let continued = view
                    .update(cx, |view, cx| {
                        view.poll_glass(cx);
                        true
                    })
                    .is_ok();
                if !continued {
                    break;
                }
            }
        })
        .detach();
    }

    pub(super) fn poll_tray(&mut self, cx: &mut Context<Self>) {
        let Some(tray) = self.tray.take() else {
            return;
        };
        let commands: Vec<crate::tray::Command> = tray.try_iter().collect();
        self.tray = Some(tray);
        for command in commands {
            match command {
                crate::tray::Command::Toggle => {
                    if !self.exclusive {
                        toggle_overlay(cx);
                    }
                }
                crate::tray::Command::Quit => cx.quit(),
                crate::tray::Command::ExclusiveHide => self.hold_for_exclusive(cx),
                crate::tray::Command::ExclusiveShow => self.release_exclusive(cx),
            }
        }
    }

    pub(super) fn hold_for_exclusive(&mut self, cx: &mut Context<Self>) {
        self.exclusive = true;
        self.notices.set_suspended(true);
        cx.notify();
    }

    pub(super) fn release_exclusive(&mut self, cx: &mut Context<Self>) {
        if !self.exclusive {
            return;
        }
        self.exclusive = false;
        self.notices.set_suspended(false);
        if self.notices.head_id().is_some() && self.state == IslandState::Line {
            self.go(IslandState::Capsule);
        }
        if let Some(id) = self.notices.head_id() {
            self.arm_notice(id, cx);
        }
        cx.notify();
    }

    pub(super) fn poll_pointer(&mut self, cx: &mut Context<Self>) {
        let Some(pointer) = self.pointer.as_ref() else {
            return;
        };
        let points: Vec<ScreenPoint> = pointer.drain();
        let released = points.iter().any(|point| point.released);
        let Some(point) = points.last().copied() else {
            return;
        };
        if released {
            self.finish_seek(cx);
        }
        if self.hidden || self.exclusive {
            return;
        }
        let placed = cx.windows().first().and_then(|handle| {
            handle.update(cx, |_root, window, _cx| {
                let scale = window.scale_factor().max(1.0);
                (physical_origin_x(window), physical_origin_y(window), scale)
            }).ok()
        });
        let Some((origin_x, origin_y, scale)) = placed else {
            return;
        };
        // Signed on purpose: a pointer left of or above the stage is outside it.
        // Clamping the difference to zero put every point left of the window on
        // the line's left edge, so the whole top-left of the screen opened it.
        #[allow(clippy::cast_precision_loss)]
        let x = (i64::from(point.x) - i64::from(origin_x)) as f32 / scale;
        #[allow(clippy::cast_precision_loss)]
        let y = (i64::from(point.y) - i64::from(origin_y)) as f32 / scale;
        let hover = island::hover_at(self.state, x, y);
        if self.seek_drag.is_some() {
            self.move_seek(x, cx);
        }
        self.watch_card(island::over_card(x, y), cx);
        // Tucked, the window still covers its 420 by 360 stage. Off the line the
        // window sets `WS_EX_TRANSPARENT`, so clicks fall through to whatever is
        // underneath. Entering the hot zone clears it. This is why the pointer
        // comes from a global hook instead of the window's own `WM_MOUSEMOVE`:
        // once the window is click-through it receives no moves.
        let through = hover == Hover::Outside && self.state == IslandState::Line;
        for handle in cx.windows() {
            handle
                .update(cx, |_root, window, _cx| {
                    crate::platform::pointer::set_click_through(window_hwnd(window), through);
                })
                .ok();
        }
        self.apply_hover(hover, cx);
    }

    pub(super) fn apply_volume(&mut self, command: VolumeCommand, cx: &mut Context<Self>) {
        match command {
            VolumeCommand::SetLevel(level) => {
                self.volume.level = level;
                self.volume.muted = false;
            }
            VolumeCommand::ToggleMute => {
                self.volume.muted = !self.volume.muted;
            }
        }
        if let Some(endpoint) = &self.endpoint {
            endpoint.send(command);
        }
        cx.notify();
    }

    pub(super) fn flash_volume(&mut self, cx: &mut Context<Self>) {
        self.overlay_until = Some(millis_now().saturating_add(hold_ms(volume::OVERLAY_HOLD)));
        cx.notify();
    }

    /// Expands the capsule and shows the Bluetooth hint for the notice hold.
    pub(super) fn flash_bluetooth(&mut self, cx: &mut Context<Self>) {
        if self.state == IslandState::Card || self.exclusive {
            return;
        }
        let until = millis_now().saturating_add(rustedge::notice::NOTICE_HOLD_MS);
        self.bt_notice_until = Some(until);
        if self.state == IslandState::Line {
            self.go(IslandState::Capsule);
        }
        cx.spawn(async move |view, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(rustedge::notice::NOTICE_HOLD_MS))
                .await;
            view.update(cx, |view, cx| view.finish_bluetooth(until, cx)).ok();
        })
        .detach();
        cx.notify();
    }

    pub(super) fn finish_bluetooth(&mut self, until: u64, cx: &mut Context<Self>) {
        if self.bt_notice_until != Some(until) {
            return;
        }
        self.bt_notice_until = None;
        cx.notify();
    }

    pub(super) fn poll_volume(&mut self, cx: &mut Context<Self>) {
        let reading = self.endpoint.as_ref().and_then(Endpoint::poll);
        if let Some(reading) = reading {
            if volume::announces_connection(self.device_epoch, &reading) {
                self.flash_bluetooth(cx);
            }
            if self
                .device_epoch
                .is_none_or(|epoch| reading.device_epoch > epoch)
            {
                self.device_epoch = Some(reading.device_epoch);
            }
            let changed = (self.volume.level - reading.level).abs() > 0.001
                || self.volume.muted != reading.muted
                || self.volume.available != reading.available;
            self.volume.level = reading.level;
            self.volume.muted = reading.muted;
            self.volume.available = reading.available;
            if changed {
                cx.notify();
            }
        }
        let expired = self.overlay_until.is_some_and(|until| millis_now() >= until);
        if expired {
            self.overlay_until = None;
            cx.notify();
        }
    }

}

pub(super) fn toggle_overlay(cx: &mut Context<IslandView>) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        IsWindowVisible, SW_HIDE, SW_SHOWNOACTIVATE, ShowWindow,
    };
    for handle in cx.windows() {
        handle
            .update(cx, |_root, window, _cx| {
                let hwnd = window_hwnd(window);
                if hwnd.is_null() {
                    return;
                }
                // SAFETY: `hwnd` is this GPUI window. `IsWindowVisible` reads the
                // show state. `SW_SHOWNOACTIVATE` restores the overlay without
                // taking focus, which would break click-through.
                let visible = unsafe { IsWindowVisible(hwnd) } != 0;
                let command = if visible { SW_HIDE } else { SW_SHOWNOACTIVATE };
                unsafe {
                    let _shown = ShowWindow(hwnd, command);
                }
                crate::tray::note_user_visibility(!visible);
            })
            .ok();
    }
}

pub(super) fn hold_ms(duration: Duration) -> u64 {
    u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
}
