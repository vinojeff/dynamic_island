#[allow(clippy::wildcard_imports, reason = "child modules share the parent imports")]
use super::*;
use super::motion::frame_shape;

impl IslandView {
    /// Refreshes the static glass when the wallpaper or the stage moved.
    ///
    /// One fingerprint comparison per 2s tick. A changed fingerprint bumps
    /// the epoch, decodes off-thread, and warps through the queue. A failed
    /// build still records the fingerprint so a broken wallpaper does not
    /// re-decode every poll.
    pub(super) fn poll_glass(&mut self, cx: &mut Context<Self>) {
        // Live owns the glass; one static build still seeds the fallback slot.
        if self.live.is_live() && self.static_glass.is_some() {
            return;
        }
        if self.glass_building {
            return;
        }
        let Some((origin_x, origin_y, width, height, scale)) = placed_stage(cx) else {
            return;
        };
        let rect = (origin_x, origin_y, width, height);
        cx.spawn(async move |view, cx| {
            let snapshot =
                cx.background_executor().spawn(async move { wallpaper::fingerprint_now(rect) }).await;
            // Bump the epoch only when the fingerprint truly moved, so an
            // idle poll never invalidates an in-flight warp.
            let epoch = view
                .update(cx, |view, _| {
                    if snapshot == view.glass_fingerprint {
                        return None;
                    }
                    view.glass_building = true;
                    view.glass_epoch = view.glass_epoch.wrapping_add(1);
                    Some(view.glass_epoch)
                })
                .ok()
                .flatten();
            let Some(epoch) = epoch else {
                return;
            };
            let built = cx
                .background_executor()
                .spawn(async move { wallpaper::build_raw(wallpaper::screen_size(), rect, scale) })
                .await;
            view.update(cx, |view, cx| {
                if view.glass_epoch != epoch {
                    return;
                }
                view.glass_building = false;
                view.glass_fingerprint = snapshot;
                if let Some(mut raw) = built {
                    raw.generation = epoch;
                    let raw = Arc::new(raw);
                    view.static_raw = Some(Arc::clone(&raw));
                    view.static_generation = epoch;
                    view.prebake_resting(&raw, WarpDest::Static, cx);
                } else {
                    view.static_raw = None;
                    view.static_glass = None;
                    view.static_generation = 0;
                    // A queued static warp would run against a dead raw.
                    view.warps.clear_dest(WarpDest::Static);
                    if !view.live.is_live() {
                        view.glass = None;
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    /// Queues one background warp for `raw`. Duplicates and known failures
    /// are dropped by the queue; a busy queue keeps the request pending.
    pub(super) fn request_warp(
        &mut self,
        raw: Arc<wallpaper::RawGlass>,
        shape: GlassShape,
        dest: WarpDest,
        cx: &mut Context<Self>,
    ) {
        let Some(request) = self.warps.request(raw, shape, dest) else {
            return;
        };
        if self.warps.busy() {
            return;
        }
        self.warps.mark_started(&request);
        self.spawn_warp(request, cx);
    }

    /// Bakes the three resting shapes of the crop now on screen, without
    /// taking the queue's single in-flight slot.
    ///
    /// A morph blends the warp of the state it leaves into the warp of the
    /// state it reaches. Those have to exist before the shell moves, so each
    /// new crop bakes all three up front. The one matching the shape on screen
    /// also installs; the other two wait in `resting`.
    pub(super) fn prebake_resting(&mut self, raw: &Arc<wallpaper::RawGlass>, dest: WarpDest, cx: &mut Context<Self>) {
        // Drop only the warps of a previous crop. Clearing unconditionally
        // would erase an end that already landed while its sibling is still baking.
        self.resting.retain(|_, backdrop| backdrop.generation == raw.generation);
        let luma = match dest {
            WarpDest::Live => Some(self.glass_luma),
            WarpDest::Static => None,
        };
        for state in [IslandState::Line, IslandState::Capsule, IslandState::Card] {
            let shape = GlassShape::from(island::resting(state));
            let ticket = self.warps.side_ticket();
            let request = WarpRequest {
                raw: Arc::clone(raw),
                shape,
                dest,
                generation: raw.generation,
                ticket,
            };
            let raw = Arc::clone(raw);
            cx.spawn(async move |view, cx| {
                let built = cx.background_executor().spawn(async move { raw.warp(shape, luma) }).await;
                view.update(cx, |view, cx| view.finish_resting(state, &request, built, cx)).ok();
            })
            .detach();
        }
    }

    /// Stores one prebaked resting warp. The shape that is on screen also
    /// installs, so the first crop still has something to paint.
    pub(super) fn finish_resting(
        &mut self,
        state: IslandState,
        request: &WarpRequest,
        built: Option<wallpaper::GlassBackdrop>,
        cx: &mut Context<Self>,
    ) {
        let Some(backdrop) = built else {
            return;
        };
        // Match the request against the crop it was baked from. Gating the
        // live dest on `is_live()` drops the bake when capture has already
        // failed over to the wallpaper, which is the only crop on screen then.
        let current = match request.dest {
            WarpDest::Live => self
                .last_live_raw
                .as_ref()
                .is_some_and(|raw| raw.generation == request.generation),
            WarpDest::Static => request.generation == self.static_generation,
        };
        if !current {
            return;
        }
        let backdrop = Arc::new(backdrop);
        self.resting.insert(state, Arc::clone(&backdrop));
        if glass_optics::same_shape(request.shape, self.live_shape()) {
            self.glass_luma = backdrop.luma;
            if request.dest == WarpDest::Live {
                self.install_live_warp(backdrop, request.generation);
            } else {
                self.install_static_warp(backdrop);
            }
            cx.notify();
        }
    }

    /// The two resting warps a morph blends, when both are already baked for
    /// the crop on screen. `progress` is the morph's eased position.
    pub(super) fn morph_ends(&self, motion: &Motion) -> Option<(Arc<wallpaper::GlassBackdrop>, Arc<wallpaper::GlassBackdrop>, f32)> {
        let from = self.resting.get(&motion.from)?;
        let to = self.resting.get(&motion.to)?;
        let (_, raw) = frame_shape(motion);
        let duration_done = raw.clamp(0.0, 1.0);
        let progress = ease_out_quint()(duration_done);
        Some((Arc::clone(from), Arc::clone(to), progress))
    }

    /// Runs one warp on the background executor. `raw` and `shape` are cloned
    /// out of the request first so the inner block and the completion handler
    /// do not fight over the same move.
    pub(super) fn spawn_warp(&mut self, request: WarpRequest, cx: &mut Context<Self>) {
        let luma = match request.dest {
            WarpDest::Live => Some(self.glass_luma),
            WarpDest::Static => None,
        };
        let raw = Arc::clone(&request.raw);
        let shape = request.shape;
        cx.spawn(async move |view, cx| {
            let built = cx
                .background_executor()
                .spawn(async move { raw.warp(shape, luma) })
                .await;
            view.update(cx, |view, cx| view.finish_warp(&request, built, cx)).ok();
        })
        .detach();
    }

    /// Installs a finished warp when it is still the newest one, then starts
    /// the next pending request. Failures keep the old image and mark the
    /// request so the poller stops re-issuing it.
    pub(super) fn finish_warp(
        &mut self,
        request: &WarpRequest,
        built: Option<wallpaper::GlassBackdrop>,
        cx: &mut Context<Self>,
    ) {
        let fresh = self.warps.finish(request);
        if fresh {
            if let Some(backdrop) = built {
                self.warps.record_success();
                let mut install: Option<wallpaper::GlassBackdrop> = None;
                if request.dest == WarpDest::Static
                    && request.generation == self.static_generation
                {
                    self.static_glass = Some(Arc::new(backdrop.clone()));
                    if !self.live.is_live() {
                        install = Some(backdrop);
                    }
                } else if request.dest == WarpDest::Live
                    && self.live.is_live()
                    && self
                        .last_live_raw
                        .as_ref()
                        .is_some_and(|raw| raw.same_geometry(&request.raw))
                {
                    // The crop still exists; only the pixels (and generation)
                    // may have moved on. Dropping a 32 ms warp because a new
                    // frame arrived first would just start the same bake again.
                    install = Some(backdrop);
                }
                if let Some(backdrop) = install {
                    let backdrop = Arc::new(backdrop);
                    self.glass_luma = backdrop.luma;
                    if request.dest == WarpDest::Live {
                        self.install_live_warp(backdrop, request.generation);
                    } else {
                        self.install_static_warp(backdrop);
                    }
                    cx.notify();
                }
                // Stale or blocked completions install nothing.
            } else {
                self.warps.record_failed(request);
                eprintln!("glass warp failed (generation {})", request.generation);
            }
        }
        self.start_pending_warp(cx);
    }

    /// Installs a live warp unless it is older than the glass on screen.
    ///
    /// A newer warp lands even when the shape moved on after it was baked. The
    /// capture thread bakes on every tick, and a stale field's bands sit where
    /// the shell used to be, so holding that bake back would leave the previous
    /// shape's refraction on screen for the whole animation. When the backdrop
    /// on screen is not the same field as the arriving one — a plain fallback,
    /// or an earlier sample of a moving shell — the two cross-fade instead of
    /// swapping.
    pub(super) fn install_live_warp(&mut self, backdrop: Arc<wallpaper::GlassBackdrop>, generation: u64) -> bool {
        let live = self.live_shape();
        let installed = self.glass.as_ref().map(|old| old.shape);
        match live_install(
            backdrop.shape,
            live,
            generation,
            self.live_glass_generation,
            installed,
        ) {
            LiveInstall::Skip => false,
            LiveInstall::Replace => {
                self.fading_glass = None;
                self.glass = Some(backdrop);
                self.live_glass_generation = generation;
                true
            }
            LiveInstall::Fade => {
                self.fading_glass = self.glass.take().map(|old| (old, millis_now()));
                self.glass = Some(backdrop);
                self.live_glass_generation = generation;
                true
            }
        }
    }

    /// Installs a static (wallpaper) warp. The fallback has no frame cadence,
    /// so it fades over the plain crop whenever it resolves one.
    pub(super) fn install_static_warp(&mut self, backdrop: Arc<wallpaper::GlassBackdrop>) {
        let live = self.live_shape();
        let old = self.glass.take();
        let old_plain = old
            .as_ref()
            .is_some_and(|old| !glass_optics::same_shape(old.shape, live));
        let resolves = glass_optics::same_shape(backdrop.shape, live) && old_plain;
        self.fading_glass = if resolves { old.map(|old| (old, millis_now())) } else { None };
        self.glass = Some(backdrop);
    }

    pub(super) fn start_pending_warp(&mut self, cx: &mut Context<Self>) {
        if self.warps.busy() {
            return;
        }
        let Some(request) = self.warps.take_pending() else {
            return;
        };
        self.warps.mark_started(&request);
        self.spawn_warp(request, cx);
    }

    /// Expires a finished glass fade. Returns `true` while a fade is running
    /// (including the tick that expires it, so the last full-opacity frame
    /// renders), which keeps the loop repainting until it settles.
    pub(super) fn tick_glass_fade(&mut self) -> bool {
        let Some((_, start)) = self.fading_glass else {
            return false;
        };
        if millis_now().saturating_sub(start) >= glass::GLASS_FADE_MS {
            self.fading_glass = None;
        }
        true
    }

    /// The shape the lens is painting right now: the morph frame while one is
    /// in flight, the resting shape otherwise.
    pub(super) fn live_shape(&self) -> GlassShape {
        match self.shown.motion.as_ref() {
            Some(motion) => GlassShape::from(frame_shape(motion).0),
            None => GlassShape::from(self.shown.shape.get()),
        }
    }

    /// Re-warps the newest raw whenever only the shape moved — the desktop
    /// did not change, so WGC will not send a frame.
    ///
    /// This runs mid-morph too. The lens paints a warp on every frame and the
    /// install path takes every newer bake, so waiting for the shape to settle
    /// would leave one frozen sample of refraction on screen for the whole
    /// animation. The queue keeps a single warp in flight and supersedes the
    /// pending slot, so a moving shape cannot pile work up.
    pub(super) fn poll_warp(&mut self, cx: &mut Context<Self>) {
        let shape = self.live_shape();
        if self.live.is_live() {
            let Some(raw) = self.last_live_raw.clone() else {
                return;
            };
            let stale = self.glass.as_ref().is_none_or(|g| {
                g.generation != raw.generation || !glass_optics::same_shape(g.shape, shape)
            });
            if stale {
                self.request_warp(raw, shape, WarpDest::Live, cx);
            }
            return;
        }
        if let Some(raw) = self.static_raw.clone() {
            let stale = self.glass.as_ref().is_none_or(|g| {
                g.generation != raw.generation || !glass_optics::same_shape(g.shape, shape)
            });
            if stale {
                self.request_warp(raw, shape, WarpDest::Static, cx);
            }
        }
    }

    /// Resolves `RUSTEDGE_GLASS` for this launch. The window handle is not
    /// available yet, so the actual arming happens on the first live tick.
    pub(super) fn arm_live(&mut self) {
        self.live_env =
            live_glass::mode_from_env(std::env::var("RUSTEDGE_GLASS").ok().as_deref());
        eprintln!("live glass: mode {:?}", self.live_env);
    }

    /// Sets capture affinity and starts the prewarm once a window handle exists.
    pub(super) fn try_arm_live(&mut self, cx: &mut Context<Self>) {
        let hwnd = cx
            .windows()
            .first()
            .and_then(|handle| handle.update(cx, |_root, window, _cx| window_hwnd(window)).ok());
        let Some(hwnd) = hwnd else {
            return;
        };
        self.live_armed = true;
        self.live.prepare(hwnd);
        self.set_live_glass(matches!(self.live_env, live_glass::Mode::Live), cx);
        if self.live.is_live() {
            eprintln!("live glass: display affinity set, arming capture");
            let action = self.live.prewarm(millis_now());
            self.apply_live(action, cx);
        }
    }

    /// Enables or disables live capture. Disabling is also the future
    /// "recording-visible" switch: no WDA, static wallpaper, no capture.
    pub(super) fn set_live_glass(&mut self, on: bool, cx: &mut Context<Self>) {
        self.live.set_enabled(on);
        if self.live.is_live() {
            // A wallpaper build that was already in flight when Live began
            // must not install over a live frame. Bumping the epoch discards
            // its completion; clearing the flag lets the fallback slot build
            // once (the discard path never touches `glass_building`).
            self.live_on = true;
            self.glass_epoch = self.glass_epoch.saturating_add(1);
            self.glass_building = false;
            self.fading_glass = None;
            self.warps.clear_pending();
            cx.notify();
            return;
        }
        self.stop_live(cx);
        self.live_on = false;
        self.restore_static_glass();
        cx.notify();
    }

    /// Puts the wallpaper crop back on screen and re-arms the static poll.
    ///
    /// Idempotent enough to run on any transition out of live ownership: the
    /// installed crop is rebuilt once because the fingerprint is cleared.
    pub(super) fn restore_static_glass(&mut self) {
        // Fade the live image out rather than snapping to the wallpaper.
        self.fading_glass = self.glass.take().map(|old| (old, millis_now()));
        self.glass = self.static_glass.clone();
        self.glass_luma = self
            .static_glass
            .as_ref()
            .map_or(glass::IDLE_LUMA, |backdrop| backdrop.luma);
        self.glass_fingerprint = None;
        self.glass_epoch = self.glass_epoch.saturating_add(1);
        self.glass_building = false;
        self.last_live_raw = None;
        self.live_glass_generation = 0;
        self.warps.clear_pending();
    }

    /// Stops the session without waiting for it on the UI thread.
    pub(super) fn stop_live(&mut self, cx: &mut Context<Self>) {
        let Some(control) = self.live.take_control() else {
            return;
        };
        // `stop()` joins the capture thread; a join on the UI thread would
        // freeze the island for the length of one frame.
        cx.background_executor()
            .spawn(async move {
                let _ = control.stop();
            })
            .detach();
    }

    /// Runs one machine action. Starts and stops always hop off-thread.
    pub(super) fn apply_live(&mut self, action: live_glass::Action, cx: &mut Context<Self>) {
        match action {
            live_glass::Action::None => {}
            live_glass::Action::Start => {
                let request = self.live.start_request();
                cx.spawn(async move |view, cx| {
                    let result = cx
                        .background_executor()
                        .spawn(async move { live_glass::start_session(&request) })
                        .await;
                    view.update(cx, |view, cx| {
                        let now = millis_now();
                        let action = view.live.start_done(result, now);
                        view.apply_live(action, cx);
                        cx.notify();
                    })
                    .ok();
                })
                .detach();
            }
            live_glass::Action::Stop => {
                let Some(control) = self.live.take_control() else {
                    return;
                };
                cx.spawn(async move |view, cx| {
                    cx.background_executor()
                        .spawn(async move {
                            let _ = control.stop();
                        })
                        .await;
                    view.update(cx, |view, cx| {
                        let action = view.live.stop_done(millis_now());
                        view.apply_live(action, cx);
                        cx.notify();
                    })
                    .ok();
                })
                .detach();
            }
        }
    }

    /// Drains live capture: feed visibility, run actions, install the frame.
    /// Returns true when the glass changed.
    pub(super) fn poll_live(&mut self, cx: &mut Context<Self>) -> bool {
        if !self.live_armed {
            self.try_arm_live(cx);
            return false;
        }
        let live = self.live.is_live();
        if live != self.live_on {
            self.live_on = live;
            if !live {
                self.restore_static_glass();
                // The resting pair was baked for the live crop and is about to
                // be thrown away with it. Ask the static poll to bake the
                // wallpaper's three resting shapes on its next tick.
                self.resting.clear();
                self.glass_fingerprint = None;
                return true;
            }
        }
        if !live {
            return false;
        }
        let now = millis_now();
        let wanted = self.state != IslandState::Line && !self.hidden && !self.exclusive;
        let shape = self.live_shape();
        // Always keep the crop current while live, even when collapsed: the
        // prewarm session and the first expand both need a valid rect before
        // `wanted` ever turns true. Unchanged specs are a cheap comparison.
        // The warp flag is unconditional: the lens refracts mid-morph, so a
        // moving shape must not withhold the capture thread's bake.
        if let Some((x, y, width, height, scale)) = placed_stage(cx) {
            if self.live.update_crop((x, y, width, height), scale, shape, true) {
                // Stale geometry cannot be re-warped: fall back to the wash
                // until a frame with the new crop arrives. Clearing
                // `static_glass` too lets the 2s poll rebuild the fallback
                // for the new rect (poll_glass early-returns while live &&
                // static_glass.is_some()).
                self.last_live_raw = None;
                self.live_glass_generation = 0;
                self.glass = None;
                self.static_glass = None;
                self.warps.clear_dest(WarpDest::Live);
            }
        }
        let action = self.live.tick(wanted, now);
        self.apply_live(action, cx);

        if self.live.control_finished() {
            let Some(control) = self.live.take_control() else {
                return false;
            };
            cx.spawn(async move |view, cx| {
                let result = cx
                    .background_executor()
                    .spawn(async move { control.stop() })
                    .await;
                let error = result.is_err();
                view.update(cx, |view, cx| {
                    let action = view.live.session_ended(error, millis_now());
                    view.apply_live(action, cx);
                    cx.notify();
                })
                .ok();
            })
            .detach();
        }

        let (frame, action) = self.live.take_frame(now);
        self.apply_live(action, cx);
        let mut changed = false;
        if let Some(frame) = frame {
            let raw = frame.raw.clone();
            // Generation bumps on every captured frame. The resting warps only
            // need a new bake when the crop itself moved; rebuilding them per
            // frame clears the pair a morph is about to blend.
            let crop_moved = self.last_live_raw.as_ref().is_none_or(|old| !old.same_geometry(&raw));
            self.last_live_raw = Some(frame.raw);
            if crop_moved || self.resting.len() < 3 {
                self.prebake_resting(&raw, WarpDest::Live, cx);
            }
            if (self.glass_luma - frame.luma).abs() > f32::EPSILON {
                changed = true; // the scrim follows the smoothed luma
            }
            self.glass_luma = frame.luma;
            if let Some(warped) = frame.warped {
                // A matching warp may resolve the plain fallback; an older or
                // mismatched one would only flip the panel back to flat, so
                // `install_live_warp` decides.
                if self.install_live_warp(warped, frame.generation) {
                    changed = true;
                }
            }
        }
        changed
    }

}

/// What a freshly baked live warp does to the glass on screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum LiveInstall {
    /// Older than the glass already installed: the field on screen is fresher.
    Skip,
    /// The installed backdrop is the same field: replace it, never blend two
    /// samples.
    Replace,
    /// The installed backdrop is a different field (a plain fallback, or a
    /// shape the shell has since left): cross-fade rather than swap.
    Fade,
}

/// Decides what a freshly baked warp does to the glass on screen.
///
/// A warp older than the installed one is dropped: the field on screen is
/// fresher. Anything newer is installed, even when the shape it was baked for
/// is not the live shape. The capture thread bakes on every tick, morph or
/// not, and a newer field tracking the shell beats the previous one, whose
/// bands sit where the shell used to be; withholding those bakes was what left
/// one stale refraction on screen for a whole animation. The two fields still
/// cross-fade (`Fade`) when the installed backdrop is not the same field as the
/// incoming one, so the swap never snaps.
pub(super) fn live_install(
    baked: GlassShape,
    live: GlassShape,
    generation: u64,
    installed_generation: u64,
    installed: Option<GlassShape>,
) -> LiveInstall {
    if generation < installed_generation {
        return LiveInstall::Skip;
    }
    if let Some(old) = installed {
        // One field means both: what is on screen was baked for the live shape
        // and is the field now arriving. Anything else cross-fades rather than
        // swapping.
        let same_field =
            glass_optics::same_shape(old, live) && glass_optics::same_shape(old, baked);
        if !same_field {
            return LiveInstall::Fade;
        }
    }
    LiveInstall::Replace
}

/// The stage in physical pixels, plus the DPI scale, captured on the UI thread.
pub(super) fn placed_stage(cx: &mut Context<IslandView>) -> Option<(i32, i32, u32, u32, f32)> {
    cx.windows().first().and_then(|handle| {
        handle
            .update(cx, |_root, window, _cx| {
                let scale = window.scale_factor().max(1.0);
                // The stage is exactly the window rect on screen.
                #[allow(
                    clippy::cast_precision_loss,
                    clippy::cast_possible_truncation,
                    clippy::cast_sign_loss,
                    reason = "the stage is at most a couple thousand logical pixels, and \
                              physical size rounds down a sub-pixel edge harmless to a \
                              blurred crop"
                )]
                (
                    physical_origin_x(window),
                    physical_origin_y(window),
                    (island::STAGE_WIDTH as f32 * scale) as u32,
                    (island::STAGE_HEIGHT as f32 * scale) as u32,
                    scale,
                )
            })
            .ok()
    })
}
