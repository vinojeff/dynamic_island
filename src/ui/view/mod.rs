//! Root view: state, morphs, and the paint-facing snapshot.
//!
//! The view is one GPUI entity. Its state machine lives in `rustedge::island`;
//! this module only holds what the window needs between frames. The long
//! methods are split by concern:
//!
//! - [`poll`] drains the hook, tray, pointer, volume, and notice channels.
//! - [`warp`] owns the glass: static fingerprints, live capture, and warps.
//! - [`input`] turns pointer and keyboard events into decisions.
//! - [`motion`] runs morphs and page slides.
//! - [`paint`] builds the element tree handed to `crate::ui::chrome::paint`.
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

use crate::glass::live as live_glass;
use crate::glass::optics::{self as glass_optics, GlassShape};
use crate::glass::queue::{WarpDest, WarpQueue, WarpRequest};
use crate::glass::wallpaper;
use crate::platform::pointer::{PointerWatch, ScreenPoint};
use crate::platform::toasts;
use crate::ui::material as glass;
use rustedge::island::{self, Hover, IslandState, Morph, Tab, Wheel, resting};
use rustedge::media::{self, NowPlaying};
use rustedge::notice::{Content, Notice, Queue};
use rustedge::perf::{self, PerfHistory};
use rustedge::volume::{self, Endpoint, VolumeCommand, VolumeState};

mod input;
mod motion;
mod paint;
mod poll;
mod warp;

#[cfg(test)]
mod tests;

pub(super) type Click = Rc<dyn Fn(&MouseDownEvent, &mut Window, &mut App)>;

/// What the face paints. Kept together so the render path stays one argument.
#[derive(Clone)]
#[allow(clippy::struct_excessive_bools)]
pub(super) struct Face {
    pub(super) shape: Morph,
    pub(super) playing: bool,
    pub(super) tab: Tab,
    pub(super) volume: VolumeState,
    pub(super) volume_visible: bool,
    /// A Bluetooth headset just became the default output.
    pub(super) bt_notice: bool,
    pub(super) state: IslandState,
    pub(super) notice: Option<Notice>,
    pub(super) badge: bool,
    pub(super) media_line: String,
    pub(super) media_playing: bool,
    pub(super) cover: Option<std::sync::Arc<gpui_kit::RenderImage>>,
    pub(super) progress: f32,
    pub(super) position_secs: u32,
    pub(super) duration_secs: u32,
    pub(super) track_hot: bool,
    pub(super) album_line: Option<String>,
    pub(super) transport: media::TransportCaps,
    pub(super) modes: media::ModeCaps,
    pub(super) sessions: Vec<media::MediaSession>,
    pub(super) seekable: bool,
    pub(super) sessions_open: bool,
    pub(super) perf: PerfHistory,
    pub(super) page_slide: f32,
    /// Whether the lens paints the refracted crop for this shape. `false`
    /// means the plain fallback is on screen and the shell needs its wash.
    pub(super) lens_refracted: bool,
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
    /// Resting warps kept beside the one on screen, so a morph can blend the
    /// shape it leaves into the shape it reaches without waiting for a bake.
    /// Keyed by the resting state. A new crop clears the map.
    resting: std::collections::HashMap<IslandState, std::sync::Arc<wallpaper::GlassBackdrop>>,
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
            resting: std::collections::HashMap::new(),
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

}

pub(super) fn millis_now() -> u64 {
    u64::try_from(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |duration| duration.as_millis()),
    )
    .unwrap_or(0)
}

fn cursor_x() -> Option<i32> {
    let mut point = windows_sys::Win32::Foundation::POINT::default();
    let found = unsafe { windows_sys::Win32::UI::WindowsAndMessaging::GetCursorPos(&raw mut point) };
    if found == 0 { None } else { Some(point.x) }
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
