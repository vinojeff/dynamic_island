//! The view. It subscribes to every channel and paints one morphing pill.
//!
//! `IslandView` lives on the GPUI thread. Nothing else mutates it. The hook,
//! the tray, and the volume STA copy a small value into a channel. Blocking
//! `WinRT` and sysinfo calls run on `background_executor` and come back through
//! `view.update`, which runs the closure on this thread (the same arrangement
//! as `SendMessage` back to a window thread).
//!
//! [`IslandView::arm`] starts five detached loops. After the view is dropped,
//! `view.update` fails and the loop ends:
//!
//! - 32ms: [`IslandView::poll_pointer`], [`IslandView::poll_tray`],
//!   [`IslandView::poll_volume`], [`IslandView::poll_live`], and the card-idle
//!   check. Drain only except for the live capture start/stop spawns.
//! - 1s: `media::current`, then `toasts::poll`. A seek drag drops the fresh
//!   snapshot. Transport is started, not joined.
//! - 1s, separate: one `perf::Sampler` moved onto the executor and back.
//!   `cx.notify` only when the performance page is actually showing.
//! - hover tickets: [`IslandView::note_dwell`] (150ms) and
//!   [`IslandView::schedule_tuck`] (100ms). The ticket is a generation. Leave
//!   and re-enter both increment it; a timer holding an old ticket returns.
//! - notice hold: [`IslandView::arm_notice`] sleeps 6s, then removes that id
//!   only if it is still the head and not pinned.
//!
//! Paint is [`IslandView::render`] to [`IslandView::face`] to
//! [`IslandView::paint_motion`] to `chrome::paint`. `face` is a snapshot so
//! the render path does not re-borrow the view. `go` records `from`, `to`,
//! a generation, and `started_ms`. The render path eases with `ease_out_quint`
//! and asks for another frame 16ms later while the generation still matches.
//!
//! `Option<T>` is the explicit null: not armed yet, no drag, no notice.
//! Callers match before use.

use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gpui_kit::{
    App, Context, InteractiveElement, IntoElement, KeyDownEvent, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, ParentElement, Render, ScrollDelta, ScrollWheelEvent, Styled,
    Window, div, ease_out_quint,
};

use crate::glass::optics::{self as glass_optics, GlassShape};
use crate::glass::live as live_glass;
use crate::platform::pointer::{PointerWatch, ScreenPoint};
use crate::platform::toasts;
use crate::glass::wallpaper;
use rustedge::media::{self, NowPlaying};
use rustedge::notice::{Content, Notice, Queue};
use rustedge::perf::{self, PerfHistory};
use rustedge::island::{
    self, Hover, IslandState, Morph, Tab, Wheel, resting,
};
use rustedge::volume::{self, Endpoint, VolumeCommand, VolumeState};

/// The liquid-glass paint side: the warped crop, the boot wash, the shadow.
mod glass;
mod chrome;
mod media_page;

use chrome::{page_arrow_at, paint};
use crate::glass::queue::{WarpDest, WarpQueue, WarpRequest};
use media_page::CardClicks;

type Click = Rc<dyn Fn(&MouseDownEvent, &mut Window, &mut App)>;

/// What the face paints. Kept together so the render path stays one argument.
#[derive(Clone)]
#[allow(clippy::struct_excessive_bools)]
struct Face {
    shape: Morph,
    playing: bool,
    tab: Tab,
    volume: VolumeState,
    volume_visible: bool,
    /// A Bluetooth headset just became the default output.
    bt_notice: bool,
    state: IslandState,
    notice: Option<Notice>,
    badge: bool,
    media_line: String,
    media_playing: bool,
    cover: Option<std::sync::Arc<gpui_kit::RenderImage>>,
    progress: f32,
    position_secs: u32,
    duration_secs: u32,
    track_hot: bool,
    album_line: Option<String>,
    transport: media::TransportCaps,
    modes: media::ModeCaps,
    sessions: Vec<media::MediaSession>,
    seekable: bool,
    sessions_open: bool,
    perf: PerfHistory,
    page_slide: f32,
    /// Whether the lens paints the refracted crop for this shape. `false`
    /// means the plain fallback is on screen and the shell needs its wash.
    lens_refracted: bool,
}

/// One morph already on screen, so the next animation knows where it starts.
struct Shown {
    shape: Rc<Cell<Morph>>,
    /// `None` while the shape is at rest.
    motion: Option<Motion>,
}

/// A morph in flight, measured from when it started.
#[derive(Clone)]
struct Motion {
    from: IslandState,
    to: IslandState,
    generation: u64,
    started_ms: u64,
}

/// Root view. The line, capsule, and card are one state.
#[allow(clippy::struct_excessive_bools)]
pub struct IslandView {
    state: IslandState,
    shown: Shown,
    /// Bumped whenever a morph starts, so the animation element is recreated.
    generation: u64,
    /// Bumped when the pointer re-enters, cancelling a pending tuck.
    hover_ticket: u64,
    playing: bool,
    tab: Tab,
    /// Master volume. The wheel overlay is visible while `overlay_until` is set.
    volume: VolumeState,
    /// Endpoint thread. `None` until the window is armed.
    endpoint: Option<Endpoint>,
    /// The default render endpoint generation the view has seen.
    device_epoch: Option<u64>,
    /// Monotonic millisecond when the Bluetooth connection hint should hide.
    bt_notice_until: Option<u64>,
    /// Leftover touchpad delta, in wheel steps.
    wheel_pending: f32,
    /// Monotonic millisecond when the wheel overlay should hide.
    overlay_until: Option<u64>,
    /// Monotonic millisecond when the pointer entered the trigger. `None` outside it.
    dwell_since: Option<u64>,
    /// When the pointer left the card. `None` while it is over the card.
    card_left_ms: Option<u64>,
    /// Pointer is over the progress track, so it draws thicker.
    track_hot: bool,
    /// Scrub in progress. The clock follows this until the button is released.
    seek_drag: Option<media::SeekGesture>,
    /// A painted control handled the current press. The card body must not also fold.
    gesture_handled: bool,
    /// Session list is open on the card.
    sessions_open: bool,
    /// Toast ids seen on the previous poll.
    seen_toasts: std::collections::HashSet<u32>,
    /// Screen position of the pointer when a horizontal drag started.
    drag_origin: Option<i32>,
    /// Window left edge when that drag started.
    window_origin: Option<i32>,
    /// A horizontal slide is scheduled. Its task moves the window after the
    /// current event dispatch ends: a move made inside the dispatch commits
    /// synchronously, and gpui panics when that nested move crosses displays.
    slide_pending: bool,
    /// Global mouse hook. The line is click-through, so the window itself
    /// cannot see the pointer enter the trigger.
    pointer: Option<PointerWatch>,
    /// Window is parked off-screen. Alt+H toggles this.
    hidden: bool,
    /// Exclusive fullscreen hid the dock. Notices stay queued until it ends.
    exclusive: bool,
    /// Physical top-left of the stage, captured from a window callback.
    stage_origin: Option<ScreenPoint>,
    /// The wallpaper crop. `None` until the first background build
    /// lands (the shell shows the fallback wash for one or two seconds after
    /// start — intended, see `glass::layers`).
    glass: Option<std::sync::Arc<wallpaper::GlassBackdrop>>,
    /// A build is running on the background executor. Children polls skip
    /// until it lands; a rect that moved mid-build self-heals on the next
    /// poll, so no epoch ticket is needed here.
    glass_building: bool,
    /// The last fingerprint the view processed, success or failure. Polling
    /// compares against this, not against a success, so a broken wallpaper
    /// never re-decodes on every pass.
    glass_fingerprint: Option<wallpaper::Fingerprint>,
    /// Bumped whenever a poll schedules a build; completions compare against
    /// the epoch they captured so a stale one cannot overwrite a snapshot
    /// taken for a later rect.
    glass_epoch: u64,
    /// The newest static crop, kept around for shape-only re-warps.
    static_raw: Option<std::sync::Arc<wallpaper::RawGlass>>,
    /// The generation `static_raw` was built under.
    static_generation: u64,
    /// Smoothed backdrop lightness; `Face` reads this directly.
    glass_luma: f32,
    /// The newest live crop, kept around for shape-only re-warps.
    last_live_raw: Option<std::sync::Arc<wallpaper::RawGlass>>,
    /// The generation of the newest live backdrop actually installed. A warp
    /// of the same crop from an older frame must not overwrite it.
    live_glass_generation: u64,
    /// The previous backdrop, cross-faded out after a warp lands.
    fading_glass: Option<(std::sync::Arc<wallpaper::GlassBackdrop>, u64)>,
    /// Pending, in-flight, and failed glass warps. Install rules live in
    /// [`Self::finish_warp`].
    warps: WarpQueue,
    /// Live capture state. It publishes through `glass` above.
    live: live_glass::LiveGlass,
    /// The last wallpaper crop, kept as the fallback while live capture runs.
    static_glass: Option<std::sync::Arc<wallpaper::GlassBackdrop>>,
    /// Previous tick's live ownership, so a transition to the static path
    /// restores the fallback exactly once.
    live_on: bool,
    /// `RUSTEDGE_GLASS` for this launch, resolved once in `arm`.
    live_env: live_glass::Mode,
    /// The window handle existed long enough to set capture affinity.
    live_armed: bool,
    /// Toasts waiting to preempt media. Empty means the media source.
    notices: Queue,
    /// Last SMTC snapshot. Idle until the first poll returns.
    now_playing: NowPlaying,
    /// Tray clicks. `None` until the window is armed.
    tray: Option<std::sync::mpsc::Receiver<crate::tray::Command>>,
    /// CPU, memory, and network. Kept across page changes.
    perf: PerfHistory,
    /// `0.0` is media, `1.0` is performance. Slides for [`island::PAGE_SLIDE_MS`].
    page_slide: f32,
    /// Where the slide is going, if one is running.
    page_target: Option<f32>,
    /// Monotonic millisecond the current slide started.
    page_started_ms: u64,
    /// Arrow under the pointer. `None` means neither.
    arrow_hot: Option<bool>,
}

impl IslandView {
    /// Tucked line, playing the first demo track.
    #[must_use]
    pub fn new() -> Self {
        Self {
            state: IslandState::Line,
            shown: Shown {
                shape: Rc::new(Cell::new(resting(IslandState::Line))),
                motion: None,
            },
            generation: 0,
            hover_ticket: 0,
            playing: true,
            tab: Tab::Media,
            volume: VolumeState::unavailable(),
            endpoint: None,
            device_epoch: None,
            bt_notice_until: None,
            wheel_pending: 0.0,
            overlay_until: None,
            dwell_since: None,
            card_left_ms: None,
            track_hot: false,
            seek_drag: None,
            gesture_handled: false,
            sessions_open: false,
            seen_toasts: std::collections::HashSet::new(),
            drag_origin: None,
            window_origin: None,
            slide_pending: false,
            pointer: None,
            hidden: false,
            exclusive: false,
            stage_origin: None,
            glass: None,
            glass_building: false,
            glass_fingerprint: None,
            glass_epoch: 0,
            static_raw: None,
            static_generation: 0,
            glass_luma: glass::IDLE_LUMA,
            last_live_raw: None,
            live_glass_generation: 0,
            fading_glass: None,
            warps: WarpQueue::default(),
            live: live_glass::LiveGlass::new(),
            static_glass: None,
            live_on: false,
            live_env: live_glass::Mode::Static,
            live_armed: false,
            notices: Queue::new(),
            now_playing: NowPlaying::idle(),
            tray: None,
            perf: PerfHistory::new(),
            page_slide: 0.0,
            page_target: None,
            page_started_ms: 0,
            arrow_hot: None,
        }
    }

    /// Takes the tray channel. Quit asks GPUI to stop; show/hide is a window call.
    pub fn take_tray(&mut self, commands: std::sync::mpsc::Receiver<crate::tray::Command>) {
        self.tray = Some(commands);
    }

    fn absorb_toasts(&mut self, toasts: Vec<rustedge::notice::Notice>, cx: &mut Context<Self>) {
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
    fn arm_notice(&mut self, id: u32, cx: &mut Context<Self>) {
        cx.spawn(async move |view, cx| {
            cx.background_executor().timer(Duration::from_millis(rustedge::notice::NOTICE_HOLD_MS)).await;
            view.update(cx, |view, cx| view.finish_notice(id, cx)).ok();
        })
        .detach();
    }

    fn finish_notice(&mut self, id: u32, cx: &mut Context<Self>) {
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

    fn remember_stage(&mut self, window: &Window) {
        self.stage_origin = Some(ScreenPoint {
            x: physical_origin_x(window),
            y: physical_origin_y(window),
            pressed: false,
            released: false,
        });
    }

    /// Refreshes the static glass when the wallpaper or the stage moved.
    ///
    /// One fingerprint comparison per 2s tick. A changed fingerprint bumps
    /// the epoch, decodes off-thread, and warps through the queue. A failed
    /// build still records the fingerprint so a broken wallpaper does not
    /// re-decode every poll.
    fn poll_glass(&mut self, cx: &mut Context<Self>) {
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
                    let shape = GlassShape::from(view.shown.shape.get());
                    view.request_warp(raw, shape, WarpDest::Static, cx);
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
    fn request_warp(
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

    /// Runs one warp on the background executor. `raw` and `shape` are cloned
    /// out of the request first so the inner block and the completion handler
    /// do not fight over the same move.
    fn spawn_warp(&mut self, request: WarpRequest, cx: &mut Context<Self>) {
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
    fn finish_warp(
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

    /// Installs a live warp unless it is baked for another shape or older than
    /// the glass on screen. A matching warp replacing a plain fallback starts
    /// the cross-fade; two warps of the same shape replace each other without
    /// blending, because they are successive samples, not two materials.
    fn install_live_warp(&mut self, backdrop: Arc<wallpaper::GlassBackdrop>, generation: u64) -> bool {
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
    fn install_static_warp(&mut self, backdrop: Arc<wallpaper::GlassBackdrop>) {
        let live = self.live_shape();
        let old = self.glass.take();
        let old_plain = old
            .as_ref()
            .is_some_and(|old| !glass_optics::same_shape(old.shape, live));
        let resolves = glass_optics::same_shape(backdrop.shape, live) && old_plain;
        self.fading_glass = if resolves { old.map(|old| (old, millis_now())) } else { None };
        self.glass = Some(backdrop);
    }

    fn start_pending_warp(&mut self, cx: &mut Context<Self>) {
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
    fn tick_glass_fade(&mut self) -> bool {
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
    fn live_shape(&self) -> GlassShape {
        match self.shown.motion.as_ref() {
            Some(motion) => GlassShape::from(frame_shape(motion).0),
            None => GlassShape::from(self.shown.shape.get()),
        }
    }

    /// Whether the current morph is still far enough from its target that a
    /// warp baked now would only ever be painted as the plain crop.
    fn settling(&self) -> bool {
        motion_settling(self.shown.motion.as_ref(), self.live_shape())
    }

    /// Re-warps the newest raw whenever only the shape moved — the desktop
    /// did not change, so WGC will not send a frame.
    fn poll_warp(&mut self, cx: &mut Context<Self>) {
        // A warp baked while the shape is still moving would be painted as the
        // plain crop anyway. Wait until the morph is within the match epsilon,
        // then bake once for the shape that will stay on screen.
        if self.settling() {
            return;
        }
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
    fn arm_live(&mut self) {
        self.live_env =
            live_glass::mode_from_env(std::env::var("RUSTEDGE_GLASS").ok().as_deref());
        eprintln!("live glass: mode {:?}", self.live_env);
    }

    /// Sets capture affinity and starts the prewarm once a window handle exists.
    fn try_arm_live(&mut self, cx: &mut Context<Self>) {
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
    fn set_live_glass(&mut self, on: bool, cx: &mut Context<Self>) {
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
    fn restore_static_glass(&mut self) {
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
    fn stop_live(&mut self, cx: &mut Context<Self>) {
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
    fn apply_live(&mut self, action: live_glass::Action, cx: &mut Context<Self>) {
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
    fn poll_live(&mut self, cx: &mut Context<Self>) -> bool {
        if !self.live_armed {
            self.try_arm_live(cx);
            return false;
        }
        let live = self.live.is_live();
        if live != self.live_on {
            self.live_on = live;
            if !live {
                self.restore_static_glass();
                return true;
            }
        }
        if !live {
            return false;
        }
        let now = millis_now();
        let wanted = self.state != IslandState::Line && !self.hidden && !self.exclusive;
        let shape = self.live_shape();
        let settled = !self.settling();
        // Always keep the crop current while live, even when collapsed: the
        // prewarm session and the first expand both need a valid rect before
        // `wanted` ever turns true. Unchanged specs are a cheap comparison.
        if let Some((x, y, width, height, scale)) = placed_stage(cx) {
            if self.live.update_crop((x, y, width, height), scale, shape, settled) {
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
            self.last_live_raw = Some(frame.raw);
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

    fn poll_tray(&mut self, cx: &mut Context<Self>) {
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

    fn hold_for_exclusive(&mut self, cx: &mut Context<Self>) {
        self.exclusive = true;
        self.notices.set_suspended(true);
        cx.notify();
    }

    fn release_exclusive(&mut self, cx: &mut Context<Self>) {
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

    fn poll_pointer(&mut self, cx: &mut Context<Self>) {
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

    fn move_seek(&mut self, x: f32, cx: &mut Context<Self>) {
        let Some(gesture) = self.seek_drag.as_mut() else {
            return;
        };
        gesture.drag(island::seek_fraction(x));
        cx.notify();
    }

    fn finish_seek(&mut self, cx: &mut Context<Self>) {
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
    fn claim(&mut self) {
        self.gesture_handled = true;
    }

    fn begin_seek(&mut self, fraction: f32, cx: &mut Context<Self>) {
        self.claim();
        if !self.now_playing.seekable || self.now_playing.duration_secs == 0 || media::seek_refused() {
            return;
        }
        self.seek_drag = Some(media::SeekGesture::press(fraction, self.now_playing.duration_secs));
        cx.notify();
    }

    fn toggle_sessions(&mut self, cx: &mut Context<Self>) {
        self.claim();
        self.sessions_open = !self.sessions_open;
        cx.notify();
    }

    fn pick_session(&mut self, index: usize, cx: &mut Context<Self>) {
        self.claim();
        let Some(session) = self.now_playing.sessions.get(index) else {
            return;
        };
        let id = session.id.clone();
        self.sessions_open = false;
        cx.background_executor().spawn(async move { media::select_session(&id) }).detach();
        cx.notify();
    }

    fn toggle_shuffle(&mut self, cx: &mut Context<Self>) {
        self.claim();
        let active = self.now_playing.modes.shuffle == Some(true);
        cx.background_executor().spawn(async move { media::toggle_shuffle(active) }).detach();
    }

    fn cycle_repeat(&mut self, cx: &mut Context<Self>) {
        self.claim();
        let mode = self.now_playing.modes.repeat.unwrap_or(media::RepeatMode::None);
        cx.background_executor().spawn(async move { media::cycle_repeat(mode) }).detach();
    }

    fn nudge(&mut self, forward: bool, cx: &mut Context<Self>) {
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

    fn watch_card(&mut self, over: bool, cx: &mut Context<Self>) {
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

    fn apply_hover(&mut self, hover: Hover, cx: &mut Context<Self>) {
        let Hover::Inside = hover else {
            self.dwell_since = None;
            self.schedule_tuck(cx);
            return;
        };
        self.hover_ticket = self.hover_ticket.saturating_add(1);
        self.note_dwell(cx);
    }

    fn go(&mut self, next: IslandState) {
        if next == self.state {
            return;
        }
        let from = self.state;
        self.generation = self.generation.saturating_add(1);
        self.shown.motion = Some(Motion {
            from,
            to: next,
            generation: self.generation,
            started_ms: millis_now(),
        });
        self.state = next;
    }
}

impl Render for IslandView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let generation = self.generation;
        let face_now = self.face();
        self.paint_motion(generation, &face_now, window, cx)
    }
}

impl IslandView {
    fn face(&self) -> Face {
        Face {
            shape: self.shown.shape.get(),
            playing: self.playing,
            tab: self.tab,
            volume: VolumeState {
                overlay: self.overlay_until.is_some_and(|until| millis_now() < until),
                slider: false,
                ..self.volume
            },
            volume_visible: self.overlay_until.is_some_and(|until| millis_now() < until),
            bt_notice: self.bt_notice_until.is_some_and(|until| millis_now() < until),
            state: self.state,
            notice: if self.exclusive {
                None
            } else {
                match self.notices.content() {
                    Content::Notice(notice) => Some(notice),
                    Content::Media => None,
                }
            },
            badge: self.notices.badge(),
            media_line: self.now_playing.line(),
            media_playing: self.now_playing.playing,
            cover: self.now_playing.cover.clone(),
            progress: self.seek_drag.map_or(self.now_playing.progress, |gesture| gesture.shown(self.now_playing.progress, self.now_playing.position_secs).0),
            position_secs: self.seek_drag.map_or(self.now_playing.position_secs, |gesture| gesture.shown(self.now_playing.progress, self.now_playing.position_secs).1),
            duration_secs: self.now_playing.duration_secs,
            track_hot: self.track_hot || self.seek_drag.is_some(),
            album_line: self.now_playing.album_line(),
            transport: self.now_playing.transport,
            modes: self.now_playing.modes,
            sessions: self.now_playing.sessions.clone(),
            seekable: self.now_playing.seekable && self.now_playing.duration_secs > 0 && !media::seek_refused(),
            sessions_open: self.sessions_open,
            perf: self.perf.clone(),
            page_slide: self.page_slide,
            lens_refracted: self.lens_refracted(self.shown.shape.get()),
        }
    }

    /// Whether the installed backdrop was baked for `shape`, so the lens
    /// paints refraction rather than the plain crop.
    fn lens_refracted(&self, shape: Morph) -> bool {
        self.glass.as_ref().is_some_and(|backdrop| {
            glass_optics::same_shape(backdrop.shape, GlassShape::from(shape))
        })
    }

    #[allow(clippy::too_many_lines)]
    fn paint_motion(&mut self, generation: u64, face_now: &Face, window: &Window, cx: &mut Context<Self>) -> gpui_kit::Div {
        let motion = self.shown.motion.clone();
        let toggle: Click = Rc::new(cx.listener(|view, _event: &MouseDownEvent, window, cx| {
            if view.gesture_handled {
                view.gesture_handled = false;
                return;
            }
            let pointer = window.mouse_position();
            if view.state == IslandState::Card && f32::from(pointer.x) < 116.0 && f32::from(pointer.y) < 116.0 {
                cx.background_executor().spawn(async { media::open_player() }).detach();
                return;
            }
            if matches!(view.notices.content(), Content::Notice(_)) && view.state == IslandState::Capsule {
                view.notices.pin();
            }
            if view.state == IslandState::Card {
                view.notices.dismiss();
            }
            view.go(island::after_body_click(view.state));
            cx.notify();
        }));
        let previous: Click = Rc::new(cx.listener(|view, _event, _window, cx| {
            view.claim();
            cx.stop_propagation();
            if view.now_playing.transport.previous {
                dispatch_transport(media::Transport::Previous, cx);
            }
        }));
        let play: Click = Rc::new(cx.listener(|view, _event, _window, cx| {
            view.claim();
            cx.stop_propagation();
            if view.now_playing.transport.play_pause {
                dispatch_transport(media::Transport::PlayPause, cx);
            }
        }));
        let next: Click = Rc::new(cx.listener(|view, _event, _window, cx| {
            view.claim();
            cx.stop_propagation();
            if view.now_playing.transport.next {
                dispatch_transport(media::Transport::Next, cx);
            }
        }));
        let mute: Click = Rc::new(cx.listener(|view, _event, _window, cx| {
            view.apply_volume(VolumeCommand::ToggleMute, cx);
        }));
        let page_prev: Click = Rc::new(cx.listener(|view, _event: &MouseDownEvent, _window, cx| {
            view.claim();
            cx.stop_propagation();
            if view.state != IslandState::Line {
                view.turn_page(false, cx);
            }
        }));
        let page_next: Click = Rc::new(cx.listener(|view, _event: &MouseDownEvent, _window, cx| {
            view.claim();
            cx.stop_propagation();
            if view.state != IslandState::Line {
                view.turn_page(true, cx);
            }
        }));


        let card_clicks = CardClicks {
            open_player: Rc::new(cx.listener(|view, _event: &MouseDownEvent, _window, cx| {
                view.claim();
                cx.background_executor().spawn(async { media::open_player() }).detach();
            })),
            seek: Rc::new(cx.listener(|view, _event: &MouseDownEvent, window, cx| {
                view.begin_seek(island::seek_fraction(f32::from(window.mouse_position().x)), cx);
            })),
            sessions: Rc::new(cx.listener(|view, _event: &MouseDownEvent, _window, cx| view.toggle_sessions(cx))),
            session: Rc::new(cx.listener(|view, index: &usize, _window, cx| view.pick_session(*index, cx))),
            shuffle: Rc::new(cx.listener(|view, _event: &MouseDownEvent, _window, cx| view.toggle_shuffle(cx))),
            repeat: Rc::new(cx.listener(|view, _event: &MouseDownEvent, _window, cx| view.cycle_repeat(cx))),
        };
        let _ = &card_clicks;

        // The morphing shape is what the lens must track; the resting shape
        // covers the no-motion frame. Tucked, the lens paints nothing.
        let mut lens_shape = resting(self.state);
        let island = if let Some(motion) = motion.filter(|motion| motion.generation == generation) {
            let (shape, raw) = frame_shape(&motion);
            lens_shape = shape;
            if raw < 1.0 {
                // The next shape is a pure function of the clock. Ask the
                // platform for the next vsync instead of racing a 16 ms
                // background timer against the warp executor.
                window.request_animation_frame();
            } else {
                self.shown.motion = None;
                self.shown.shape.set(shape);
            }
            paint(
                &Face {
                    shape,
                    state: motion.to,
                    lens_refracted: self.lens_refracted(shape),
                    ..face_now.clone()
                },
                &card_clicks,
                window,
                press(&toggle),
                press(&previous),
                press(&play),
                press(&next),
                press(&mute),
                Rc::clone(&page_prev),
                Rc::clone(&page_next),
                self.arrow_hot,
            )
            .into_any_element()
        } else {
            paint(
                &Face {
                    shape: island::resting(self.state),
                    lens_refracted: self.lens_refracted(island::resting(self.state)),
                    ..face_now.clone()
                },
                &card_clicks,
                window,
                press(&toggle),
                press(&previous),
                press(&play),
                press(&next),
                press(&mute),
                Rc::clone(&page_prev),
                Rc::clone(&page_next),
                self.arrow_hot,
            )
            .into_any_element()
        };

        let hover = cx.listener(|view, event: &MouseMoveEvent, window, cx| {
            view.remember_stage(window);
            let hover = island::hover_at(
                view.state,
                f32::from(event.position.x),
                f32::from(event.position.y),
            );
            let through = view.state == IslandState::Line && hover == Hover::Outside;
            crate::platform::pointer::set_click_through(window_hwnd(window), through);
            if view.drag_origin.is_some() && view.seek_drag.is_none() {
                schedule_slide(view, cx);
            }
            view.apply_hover(hover, cx);
            let seekable = view.now_playing.seekable && view.now_playing.duration_secs > 0 && !media::seek_refused();
            let hot = view.state == IslandState::Card
                && island::over_seek(f32::from(event.position.x), 0.0, seekable);
            let arrow = page_arrow_at(
                f32::from(event.position.x),
                f32::from(event.position.y),
                view.state,
                view.shown.shape.get().width,
            );
            let changed = hot != view.track_hot || arrow != view.arrow_hot;
            view.track_hot = hot;
            view.arrow_hot = arrow;
            if changed {
                cx.notify();
            }
        });
        let press = cx.listener(|view, event: &MouseDownEvent, window, _cx| {
            if event.button != MouseButton::Left || view.state == IslandState::Line || view.seek_drag.is_some() {
                return;
            }
            view.drag_origin = cursor_x();
            view.window_origin = Some(physical_origin_x(window));
        });
        let release = cx.listener(|view, _: &MouseUpEvent, _window, _cx| {
            view.drag_origin = None;
            view.window_origin = None;
        });
        // The lens paints first so the shell sits on top of it. A landed warp
        // cross-fades over the previous backdrop instead of snapping.
        let fading = self.fading_glass.as_ref().map(|(old, start)| {
            (Arc::clone(old), glass::fade_progress(millis_now().saturating_sub(*start)))
        });
        let fading = fading.as_ref().map(|(old, t)| (old, *t));

        div()
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .on_mouse_down(MouseButton::Left, press)
            .on_mouse_up(MouseButton::Left, release)
            .on_mouse_move(hover)
            .on_scroll_wheel(cx.listener(|view, event: &ScrollWheelEvent, _window, cx| {
                view.on_wheel(event, cx);
            }))
            .on_key_down(cx.listener(|view, event: &KeyDownEvent, _window, cx| {
                view.on_arrow(event, cx);
            }))
            // The lens paints first so the shell sits on top of it.
            .child(glass::lens(lens_shape, self.glass.as_ref(), fading))
            .child(island)
    }
}

impl IslandView {
    fn schedule_tuck(&mut self, cx: &mut Context<Self>) {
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

    fn note_dwell(&mut self, cx: &mut Context<Self>) {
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

    fn on_arrow(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) {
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

    fn on_wheel(&mut self, event: &ScrollWheelEvent, cx: &mut Context<Self>) {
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

    /// Slide to the other card page. The performance history is not cleared.
    fn turn_page(&mut self, next: bool, cx: &mut Context<Self>) {
        if self.notices.head_id().is_some() {
            return;
        }
        self.tab = island::step_tab(self.tab, next);
        let target = match self.tab {
            Tab::Media => 0.0,
            Tab::Perf => 1.0,
        };
        self.page_target = Some(target);
        self.page_started_ms = millis_now();
        cx.notify();
        cx.spawn(async move |view, cx| {
            cx.background_executor().timer(Duration::from_millis(16)).await;
            view.update(cx, IslandView::advance_page).ok();
        })
        .detach();
    }

    fn advance_page(&mut self, cx: &mut Context<Self>) {
        let Some(target) = self.page_target else {
            return;
        };
        let elapsed = millis_now().saturating_sub(self.page_started_ms);
        let span = island::PAGE_SLIDE_MS.max(1);
        #[allow(clippy::cast_precision_loss)]
        let raw = (elapsed as f32 / span as f32).clamp(0.0, 1.0);
        let eased = ease_out_quint()(raw);
        let origin = 1.0 - target;
        self.page_slide = origin + (target - origin) * eased;
        if raw < 1.0 {
            cx.spawn(async move |view, cx| {
                cx.background_executor().timer(Duration::from_millis(16)).await;
                view.update(cx, IslandView::advance_page).ok();
            })
            .detach();
        } else {
            self.page_slide = target;
            self.page_target = None;
        }
        cx.notify();
    }

    fn apply_volume(&mut self, command: VolumeCommand, cx: &mut Context<Self>) {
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

    fn flash_volume(&mut self, cx: &mut Context<Self>) {
        self.overlay_until = Some(millis_now().saturating_add(hold_ms(volume::OVERLAY_HOLD)));
        cx.notify();
    }

    /// Expands the capsule and shows the Bluetooth hint for the notice hold.
    fn flash_bluetooth(&mut self, cx: &mut Context<Self>) {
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

    fn finish_bluetooth(&mut self, until: u64, cx: &mut Context<Self>) {
        if self.bt_notice_until != Some(until) {
            return;
        }
        self.bt_notice_until = None;
        cx.notify();
    }

    fn poll_volume(&mut self, cx: &mut Context<Self>) {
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

fn dispatch_transport(command: media::Transport, cx: &mut gpui_kit::Context<IslandView>) {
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

/// What a freshly baked live warp does to the glass on screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LiveInstall {
    /// Baked for another shape, or older than the glass already installed.
    Skip,
    /// Same shape as what is on screen: replace it, never blend two samples.
    Replace,
    /// Resolves a plain fallback: cross-fade the refraction in.
    Fade,
}

fn live_install(
    baked: GlassShape,
    live: GlassShape,
    generation: u64,
    installed_generation: u64,
    installed: Option<GlassShape>,
) -> LiveInstall {
    if !glass_optics::same_shape(baked, live) || generation < installed_generation {
        return LiveInstall::Skip;
    }
    match installed {
        Some(old) if !glass_optics::same_shape(old, live) => LiveInstall::Fade,
        _ => LiveInstall::Replace,
    }
}

fn motion_settling(motion: Option<&Motion>, current: GlassShape) -> bool {
    motion.is_some_and(|motion| {
        !glass_optics::same_shape(current, GlassShape::from(island::resting(motion.to)))
    })
}

pub(super) fn millis_now() -> u64 {
    u64::try_from(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |duration| duration.as_millis()),
    )
    .unwrap_or(0)
}

/// Current shape and un-eased progress. `1.0` means the morph has finished.
fn frame_shape(motion: &Motion) -> (Morph, f32) {
    let duration = if motion.from == IslandState::Line || motion.to == IslandState::Line {
        island::TUCK_MS
    } else {
        island::MORPH_MS
    };
    let elapsed = millis_now().saturating_sub(motion.started_ms);
    #[allow(clippy::cast_precision_loss)]
    let raw = if duration == 0 { 1.0 } else { elapsed as f32 / duration as f32 };
    let progress = ease_out_quint()(raw.clamp(0.0, 1.0));
    (blend(motion.from, motion.to, progress), raw)
}

/// `progress` is `0.0` at `from` and `1.0` at `to`.
fn blend(from: IslandState, to: IslandState, progress: f32) -> Morph {
    lerp(island::resting(from), island::resting(to), progress)
}

fn lerp(start: Morph, end: Morph, progress: f32) -> Morph {
    Morph {
        width: start.width + (end.width - start.width) * progress,
        height: start.height + (end.height - start.height) * progress,
        radius: start.radius + (end.radius - start.radius) * progress,
        shadow: start.shadow + (end.shadow - start.shadow) * progress,
        detail: start.detail + (end.detail - start.detail) * progress,
    }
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
fn schedule_slide(view: &mut IslandView, cx: &mut Context<IslandView>) {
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
fn monitor_spans() -> Vec<rustedge::island::MonitorSpan> {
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

fn cursor_x() -> Option<i32> {
    let mut point = windows_sys::Win32::Foundation::POINT::default();
    let found = unsafe { windows_sys::Win32::UI::WindowsAndMessaging::GetCursorPos(&raw mut point) };
    if found == 0 { None } else { Some(point.x) }
}

/// The stage in physical pixels, plus the DPI scale, captured on the UI thread.
fn placed_stage(cx: &mut Context<IslandView>) -> Option<(i32, i32, u32, u32, f32)> {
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

fn physical_origin_x(window: &Window) -> i32 {
    logical_to_device(f32::from(window.bounds().origin.x), window.scale_factor())
}

fn physical_origin_y(window: &Window) -> i32 {
    logical_to_device(f32::from(window.bounds().origin.y), window.scale_factor())
}

fn logical_to_device(logical: f32, scale: f32) -> i32 {
    #[allow(clippy::cast_possible_truncation)]
    { (logical * scale).round() as i32 }
}

fn toggle_overlay(cx: &mut Context<IslandView>) {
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

fn window_hwnd(window: &Window) -> windows_sys::Win32::Foundation::HWND {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    let Ok(handle) = HasWindowHandle::window_handle(window) else {
        return std::ptr::null_mut();
    };
    let RawWindowHandle::Win32(handle) = handle.as_raw() else {
        return std::ptr::null_mut();
    };
    #[allow(clippy::cast_possible_truncation)]
    { handle.hwnd.get() as windows_sys::Win32::Foundation::HWND }
}

fn hold_ms(duration: Duration) -> u64 {
    u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
}

fn press(click: &Click) -> impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static {
    let click = Rc::clone(click);
    move |event, window, app| click(event, window, app)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn card() -> GlassShape {
        GlassShape::from(island::resting(IslandState::Card))
    }

    fn morph_to(to: IslandState) -> Motion {
        Motion { from: IslandState::Capsule, to, generation: 1, started_ms: 0 }
    }

    #[test]
    fn a_morph_is_settling_until_the_shape_is_within_the_epsilon() {
        let card = card();
        let motion = morph_to(IslandState::Card);
        let mid = GlassShape { width: card.width - 20.0, ..card };
        let near = GlassShape { width: card.width + 0.4, ..card };
        assert!(motion_settling(Some(&motion), mid), "20px out is still moving");
        assert!(!motion_settling(Some(&motion), near), "sub-pixel counts as settled");
        assert!(!motion_settling(None, mid), "at rest nothing is settling");
    }

    #[test]
    fn live_install_skips_a_warp_baked_for_another_shape_or_an_older_frame() {
        let card = card();
        let mid = GlassShape { width: card.width - 20.0, ..card };
        assert_eq!(live_install(mid, card, 5, 0, None), LiveInstall::Skip);
        assert_eq!(live_install(card, card, 4, 5, Some(card)), LiveInstall::Skip);
    }

    #[test]
    fn live_install_fades_a_matching_warp_over_a_plain_fallback() {
        let card = card();
        let mid = GlassShape { width: card.width - 20.0, ..card };
        assert_eq!(live_install(card, card, 5, 0, Some(mid)), LiveInstall::Fade);
        assert_eq!(live_install(card, card, 5, 0, None), LiveInstall::Replace);
        assert_eq!(live_install(card, card, 5, 5, Some(card)), LiveInstall::Replace);
    }

    #[test]
    fn a_sub_pixel_baked_shape_still_counts_as_matching() {
        let card = card();
        let nudged = GlassShape { width: card.width + 0.2, ..card };
        assert_ne!(live_install(nudged, card, 5, 0, Some(card)), LiveInstall::Skip);
    }
}
