use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::Duration;

use windows_capture::capture::{
    CaptureControl, Context, GraphicsCaptureApiError, GraphicsCaptureApiHandler,
};
use windows_capture::frame::Frame;
use windows_capture::graphics_capture_api::{GraphicsCaptureApi, InternalCaptureControl};
use windows_capture::monitor::Monitor;
use windows_capture::settings::{
    ColorFormat, CursorCaptureSettings, DirtyRegionSettings, DrawBorderSettings,
    MinimumUpdateIntervalSettings, SecondaryWindowSettings, Settings,
};
use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    SetWindowDisplayAffinity, WDA_EXCLUDEFROMCAPTURE, WDA_NONE,
};

use crate::glass::optics::GlassShape;
use crate::glass::wallpaper::{self, GlassBackdrop, RawGlass};

use super::crop::{CropSpec, crop_spec, downsample};
use super::machine::{Action, Event, LumaSmoother, Machine, Phase, StartFault};

const CAPTURE_INTERVAL_MS: u64 = 33;

/// One captured frame: the raw crop (kept for shape-only re-warps) and the
/// backdrop the capture thread already warped. Named `LiveFrame` to stay
/// clear of `windows_capture::frame::Frame`.
pub(crate) struct LiveFrame {
    /// The unrefracted crop.
    pub raw: Arc<RawGlass>,
    /// The warped backdrop, or `None` when the warp failed.
    pub warped: Option<Arc<GlassBackdrop>>,
    /// Monotonic per-session frame counter.
    pub generation: u64,
    /// Raw lightness; `take_frame` replaces it with the smoothed value.
    pub luma: f32,
}

/// The newest captured frame, overwritten by the capture thread.
#[derive(Default)]
struct Sink {
    latest: Mutex<Option<LiveFrame>>,
    next_generation: AtomicU64,
}

impl Sink {
    fn next_generation(&self) -> u64 {
        self.next_generation.fetch_add(1, Ordering::Relaxed)
    }

    fn publish(&self, frame: LiveFrame) {
        let mut slot = match self.latest.lock() {
            Ok(slot) => slot,
            Err(poison) => PoisonError::into_inner(poison),
        };
        *slot = Some(frame);
    }

    fn take(&self) -> Option<LiveFrame> {
        match self.latest.lock() {
            Ok(mut slot) => slot.take(),
            Err(poison) => PoisonError::into_inner(poison).take(),
        }
    }
}

/// Frame-pipeline failure. Ends the session; the machine counts it.
#[derive(Debug)]
pub(crate) struct LiveError;

impl std::fmt::Display for LiveError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("live glass frame failed")
    }
}

impl std::error::Error for LiveError {}

/// Values moved onto the capture thread at start.
pub(crate) struct HandlerFlags {
    spec: Arc<Mutex<CropSpec>>,
    sink: Arc<Sink>,
}

pub(crate) struct LiveHandler {
    spec: Arc<Mutex<CropSpec>>,
    sink: Arc<Sink>,
}

impl GraphicsCaptureApiHandler for LiveHandler {
    type Flags = HandlerFlags;
    type Error = LiveError;

    fn new(context: Context<Self::Flags>) -> Result<Self, Self::Error> {
        let flags = context.flags;
        Ok(Self { spec: flags.spec, sink: flags.sink })
    }

    fn on_frame_arrived(
        &mut self,
        frame: &mut Frame,
        _control: InternalCaptureControl,
    ) -> Result<(), Self::Error> {
        let spec = match self.spec.lock() {
            Ok(guard) => *guard,
            Err(poison) => *PoisonError::into_inner(poison),
        };
        if spec.geometry.right <= spec.geometry.left
            || spec.geometry.bottom <= spec.geometry.top
        {
            return Ok(());
        }
        if spec.geometry.right > frame.width() || spec.geometry.bottom > frame.height() {
            return Ok(());
        }
        let mut buffer = frame
            .buffer_crop(
                spec.geometry.left,
                spec.geometry.top,
                spec.geometry.right,
                spec.geometry.bottom,
            )
            .map_err(|_| LiveError)?;
        let (width, height, pitch) = (buffer.width(), buffer.height(), buffer.row_pitch());
        let (mut rgba, out_width, out_height) =
            downsample(buffer.as_raw_buffer(), width, height, pitch, spec.geometry.factor)
                .ok_or(LiveError)?;
        wallpaper::saturate(&mut rgba, wallpaper::SATURATION);
        let luma = wallpaper::mean_luma(&rgba);
        let generation = self.sink.next_generation();
        let raw = Arc::new(RawGlass {
            rgba,
            width: usize::try_from(out_width).map_err(|_| LiveError)?,
            height: usize::try_from(out_height).map_err(|_| LiveError)?,
            crop: spec.geometry.crop,
            image_scale: spec.geometry.image_scale,
            stage_width: spec.geometry.stage_width,
            page: spec.geometry.page,
            luma,
            generation,
            flat: OnceLock::new(),
        });
        // The capture thread warps with the newest shape, and every bake it
        // publishes is installed, mid-morph included. A shape-only move (the
        // desktop did not change, so WGC sends no frame) is re-warped from the
        // kept raw by `poll_warp`, on every tick, morph or not.
        let warped = if spec.warp {
            raw.warp(spec.shape, None).map(Arc::new)
        } else {
            None
        };
        self.sink.publish(LiveFrame { raw, warped, generation, luma });
        Ok(())
    }
}

pub(crate) type Control = CaptureControl<LiveHandler, LiveError>;

/// Everything a start needs, cloned off the view before the blocking call.
pub(crate) struct StartRequest {
    spec: Arc<Mutex<CropSpec>>,
    sink: Arc<Sink>,
}

pub(super) fn classify_start_error<E>(error: &GraphicsCaptureApiError<E>) -> StartFault {
    use windows_capture::graphics_capture_api::Error as CaptureError;
    let GraphicsCaptureApiError::GraphicsCaptureApiError(error) = error else {
        return StartFault::Other;
    };
    match error {
        CaptureError::CursorConfigUnsupported => StartFault::Cursor,
        CaptureError::BorderConfigUnsupported => StartFault::Border,
        CaptureError::MinimumUpdateIntervalUnsupported => StartFault::Interval,
        CaptureError::Unsupported => StartFault::Unsupported,
        _ => StartFault::Other,
    }
}

fn start_with(
    cursor: CursorCaptureSettings,
    interval: MinimumUpdateIntervalSettings,
    request: &StartRequest,
) -> Result<Control, StartFault> {
    let monitor = Monitor::primary().map_err(|_| StartFault::Other)?;
    let flags = HandlerFlags {
        spec: Arc::clone(&request.spec),
        sink: Arc::clone(&request.sink),
    };
    let settings = Settings::new(
        monitor,
        cursor,
        DrawBorderSettings::WithoutBorder,
        SecondaryWindowSettings::Default,
        interval,
        DirtyRegionSettings::Default,
        ColorFormat::Rgba8,
        flags,
    );
    LiveHandler::start_free_threaded(settings).map_err(|error| classify_start_error(&error))
}

/// Starts a session, degrading optional settings the OS cannot honor.
///
/// `start_free_threaded` blocks until WinRT/D3D are up, so the caller runs this
/// on the background executor.
pub(crate) fn start_session(request: &StartRequest) -> Result<Control, StartFault> {
    if !GraphicsCaptureApi::is_supported().unwrap_or(false) {
        return Err(StartFault::Unsupported);
    }
    let mut cursor = CursorCaptureSettings::WithoutCursor;
    let mut interval =
        MinimumUpdateIntervalSettings::Custom(Duration::from_millis(CAPTURE_INTERVAL_MS));
    for _ in 0..4 {
        match start_with(cursor, interval, request) {
            Ok(control) => return Ok(control),
            Err(StartFault::Cursor) => cursor = CursorCaptureSettings::Default,
            Err(StartFault::Interval) => interval = MinimumUpdateIntervalSettings::Default,
            Err(fault) => return Err(fault),
        }
    }
    Err(StartFault::Other)
}

fn set_affinity(hwnd: HWND, excluded: bool) -> bool {
    let affinity = if excluded { WDA_EXCLUDEFROMCAPTURE } else { WDA_NONE };
    // SAFETY: `hwnd` came from the overlay window and stays alive for the
    // process; the call only changes capture affinity.
    unsafe { SetWindowDisplayAffinity(hwnd, affinity) != 0 }
}

/// View-side handle: owns the machine, the shared crop, and the control.
pub(crate) struct LiveGlass {
    machine: Machine,
    pub(super) spec: Arc<Mutex<CropSpec>>,
    sink: Arc<Sink>,
    control: Option<Control>,
    luma: LumaSmoother,
    last_frame_ms: u64,
    hwnd: Option<HWND>,
    enabled: bool,
}

impl LiveGlass {
    pub(crate) fn new() -> Self {
        Self {
            machine: Machine::new(),
            spec: Arc::new(Mutex::new(CropSpec::EMPTY)),
            sink: Arc::new(Sink::default()),
            control: None,
            luma: LumaSmoother::new(),
            last_frame_ms: 0,
            hwnd: None,
            enabled: false,
        }
    }

    pub(crate) const fn is_live(&self) -> bool {
        self.enabled && self.machine.is_live()
    }

    pub(crate) const fn running(&self) -> bool {
        matches!(self.machine.phase(), Phase::Running)
    }

    pub(crate) fn prepare(&mut self, hwnd: HWND) {
        self.hwnd = Some(hwnd);
    }

    /// Enables or disables the live path; returns false when it cannot run.
    pub(crate) fn set_enabled(&mut self, on: bool) -> bool {
        if on {
            let Some(hwnd) = self.hwnd else {
                self.enabled = false;
                self.machine.force_off();
                return false;
            };
            if !set_affinity(hwnd, true) {
                self.enabled = false;
                self.machine.force_off();
                eprintln!("live glass: display affinity failed, falling back to the wallpaper");
                return false;
            }
            self.enabled = true;
            self.machine.rearm();
            true
        } else {
            if let Some(hwnd) = self.hwnd {
                let _ = set_affinity(hwnd, false);
            }
            self.enabled = false;
            self.machine.force_off();
            false
        }
    }

    pub(crate) fn prewarm(&mut self, now_ms: u64) -> Action {
        self.machine.handle(Event::Prewarm, now_ms)
    }

    pub(crate) fn update_crop(
        &mut self,
        stage: (i32, i32, u32, u32),
        scale: f32,
        shape: GlassShape,
        warp: bool,
    ) -> bool {
        let Some(mut spec) = crop_spec(stage, scale, wallpaper::screen_size(), shape) else {
            return false;
        };
        spec.warp = warp;
        let mut slot = match self.spec.lock() {
            Ok(slot) => slot,
            Err(poison) => PoisonError::into_inner(poison),
        };
        let geometry_changed = slot.geometry != spec.geometry;
        if *slot != spec {
            *slot = spec;
        }
        geometry_changed
    }

    /// Feeds visibility and time, and returns the action to run.
    pub(crate) fn tick(&mut self, wanted: bool, now_ms: u64) -> Action {
        let mut action = self.machine.handle(Event::SetWanted(wanted), now_ms);
        if action == Action::None {
            action = self.machine.handle(Event::RetryDue, now_ms);
        }
        if let Some(deadline) = self.machine.prewarm_deadline() {
            if now_ms >= deadline {
                let next = self.machine.handle(Event::PrewarmDeadline, now_ms);
                if next != Action::None {
                    action = next;
                }
            }
        }
        action
    }

    pub(crate) fn start_request(&self) -> StartRequest {
        StartRequest { spec: Arc::clone(&self.spec), sink: Arc::clone(&self.sink) }
    }

    pub(crate) fn start_done(&mut self, result: Result<Control, StartFault>, now_ms: u64) -> Action {
        match result {
            Ok(control) => {
                self.control = Some(control);
                self.machine.handle(Event::StartOk, now_ms)
            }
            Err(fault) => {
                eprintln!("live glass: capture start failed ({fault:?})");
                self.machine.handle(Event::StartErr(fault), now_ms)
            }
        }
    }

    pub(crate) fn control_finished(&self) -> bool {
        match &self.control {
            Some(control) => control.is_finished(),
            None => false,
        }
    }

    pub(crate) fn take_control(&mut self) -> Option<Control> {
        self.control.take()
    }

    pub(crate) fn session_ended(&mut self, error: bool, now_ms: u64) -> Action {
        self.machine.handle(Event::SessionEnded { error }, now_ms)
    }

    pub(crate) fn stop_done(&mut self, now_ms: u64) -> Action {
        self.machine.handle(Event::StopDone, now_ms)
    }

    /// Takes the newest frame, smooths its luma, and reports the machine action.
    ///
    /// Frames are only installed while the session is `Running`; a frame that
    /// lands during `Stopping` stays in the slot as the next cache but is not
    /// painted.
    pub(crate) fn take_frame(&mut self, now_ms: u64) -> (Option<LiveFrame>, Action) {
        if !self.running() {
            return (None, Action::None);
        }
        let Some(mut frame) = self.sink.take() else {
            return (None, Action::None);
        };
        #[allow(clippy::cast_precision_loss, reason = "milliseconds fit in f32 for this use")]
        let dt = now_ms.saturating_sub(self.last_frame_ms) as f32;
        self.last_frame_ms = now_ms;
        frame.luma = self.luma.push(frame.luma, dt);
        if let Some(warped) = frame.warped.take() {
            frame.warped = Some(Arc::new(GlassBackdrop {
                image: Arc::clone(&warped.image),
                flat: Arc::clone(&warped.flat),
                luma: frame.luma,
                crop: warped.crop,
                shape: warped.shape,
                generation: warped.generation,
            }));
        }
        let action = self.machine.handle(Event::Frame, now_ms);
        (Some(frame), action)
    }
}
