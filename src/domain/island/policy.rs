use super::{
    CARD_HEIGHT, CARD_WIDTH, HOVER_DEPTH, HOVER_HALF_WIDTH, LINE_HOVER_DEPTH, LINE_WIDTH, STAGE_WIDTH,
};

/// The three presentations of the island. The card is sticky; the capsule is not.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum IslandState {
    /// A thin glass line parked on the top edge.
    Line,
    /// The hover capsule.
    Capsule,
    /// The expanded card. Leaving the hover zone does not leave this state.
    Card,
}

/// Where the pointer is relative to the invisible hover rectangle.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Hover {
    /// Inside the rectangle.
    Inside,
    /// Outside it.
    Outside,
}

/// Classifies a window-local pointer against the shape that is actually showing.
///
/// A line is the full stage width and only [`LINE_HOVER_DEPTH`] tall, so the
/// capsule does not open until the pointer is on the line. A capsule adds its
/// own wider, deeper band, but the line's band stays live: opening the capsule
/// from either end of the line must not tuck it again, or the two bands would
/// hand the pointer back and forth. Coordinates outside the stage are outside.
#[must_use]
pub fn hover_at(state: IslandState, x: f32, y: f32) -> Hover {
    #[allow(clippy::cast_precision_loss)]
    let center = (STAGE_WIDTH as f32) / 2.0;
    let on_line = (0.0..=LINE_HOVER_DEPTH).contains(&y)
        && x >= center - LINE_WIDTH / 2.0
        && x <= center + LINE_WIDTH / 2.0;
    let in_capsule = state != IslandState::Line
        && (0.0..=HOVER_DEPTH).contains(&y)
        && x >= center - HOVER_HALF_WIDTH
        && x <= center + HOVER_HALF_WIDTH;
    if on_line || in_capsule {
        Hover::Inside
    } else {
        Hover::Outside
    }
}

/// Whether a window-local pointer is inside the card, which is larger than the hover band.
#[must_use]
pub fn over_card(x: f32, y: f32) -> bool {
    #[allow(clippy::cast_precision_loss)]
    let center = (STAGE_WIDTH as f32) / 2.0;
    (0.0..=CARD_HEIGHT).contains(&y)
        && x >= center - CARD_WIDTH / 2.0
        && x <= center + CARD_WIDTH / 2.0
}

/// The next state after the pointer enters or leaves the hover zone.
///
/// A card ignores the pointer. A line opens into a capsule, and a capsule tucks
/// back into a line.
#[must_use]
pub const fn after_hover(state: IslandState, hover: Hover) -> IslandState {
    match (state, hover) {
        (IslandState::Card, _) => IslandState::Card,
        (IslandState::Line, Hover::Inside) => IslandState::Capsule,
        (IslandState::Capsule, Hover::Outside) => IslandState::Line,
        (state, _) => state,
    }
}

/// The next state after a click on the island body.
#[must_use]
pub const fn after_body_click(state: IslandState) -> IslandState {
    match state {
        IslandState::Capsule => IslandState::Card,
        IslandState::Card => IslandState::Capsule,
        IslandState::Line => IslandState::Line,
    }
}

/// Pages the dock cycles through. Order is the wheel order.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Tab {
    /// Now playing.
    Media,
    /// CPU, memory, and network. Sampled in the background.
    Perf,
}

/// How far the wheel moved, and whether it should change the tab.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Wheel {
    /// Vertical wheel. On Media this is volume, not a tab change.
    Vertical {
        /// Positive is away from the user (next / volume up).
        up: bool,
    },
    /// Horizontal wheel, or vertical wheel with Alt held.
    Tab {
        /// Positive is the next tab.
        next: bool,
    },
}

/// One step around the tab ring. Media and performance swap places.
#[must_use]
pub const fn step_tab(tab: Tab, next: bool) -> Tab {
    let _ = next;
    match tab {
        Tab::Media => Tab::Perf,
        Tab::Perf => Tab::Media,
    }
}

/// How long a page slide takes, in milliseconds.
pub const PAGE_SLIDE_MS: u64 = 180;

/// Classifies a wheel delta. Horizontal movement wins over vertical.
/// `alt` turns a vertical wheel into a tab change.
#[must_use]
pub fn wheel_of(delta_x: f32, delta_y: f32, alt: bool) -> Option<Wheel> {
    let horizontal = delta_x.abs() > delta_y.abs() && delta_x.abs() >= 0.5;
    let vertical = delta_y.abs() >= 0.5;
    if horizontal {
        Some(Wheel::Tab { next: delta_x > 0.0 })
    } else if vertical && alt {
        Some(Wheel::Tab { next: delta_y > 0.0 })
    } else if vertical {
        Some(Wheel::Vertical { up: delta_y > 0.0 })
    } else {
        None
    }
}

/// Capsule width for a title, clamped to 200..=260 logical pixels.
#[must_use]
pub fn capsule_width(title: &str) -> f32 {
    let chars = title.chars().count().min(32);
    #[allow(clippy::cast_precision_loss)]
    let width = 96.0 + (chars as f32) * 8.0;
    width.clamp(CAPSULE_MIN, CAPSULE_MAX)
}

/// Whether a dwell timer that started at `entered_ms` has matured by `now_ms`.
#[must_use]
pub const fn dwell_ready(entered_ms: u64, now_ms: u64) -> bool {
    now_ms.saturating_sub(entered_ms) >= 150
}

/// Master volume after one wheel step, in percent, clamped to 0..=100.
#[must_use]
pub const fn stepped_volume(percent: u8, up: bool) -> u8 {
    if up {
        let raised = percent.saturating_add(VOLUME_STEP);
        if raised > 100 { 100 } else { raised }
    } else {
        percent.saturating_sub(VOLUME_STEP)
    }
}

/// Percent added or removed by one volume wheel step.
pub const VOLUME_STEP: u8 = 2;

/// How long the volume bar stays up, in milliseconds.
pub const VOLUME_HOLD_MS: u64 = 800;

/// How long the pointer must rest in the trigger before the capsule opens.
pub const DWELL_MS: u64 = 150;

/// Narrowest capsule.
pub const CAPSULE_MIN: f32 = 200.0;

/// Widest capsule.
pub const CAPSULE_MAX: f32 = 260.0;

/// One pinned app. Paths come from `launcher.json`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LaunchApp {
    /// Label shown on the capsule and the grid.
    pub name: String,
    /// Executable path passed to `ShellExecuteW`.
    pub path: String,
}

/// At most six apps. Empty names and paths are dropped.
#[must_use]
pub fn parse_launcher(text: &str) -> Vec<LaunchApp> {
    let mut apps = Vec::new();
    for line in text.lines() {
        if apps.len() == 6 {
            break;
        }
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((name, path)) = line.split_once('|') else {
            continue;
        };
        let name = name.trim();
        let path = path.trim();
        if name.is_empty() || path.is_empty() {
            continue;
        }
        apps.push(LaunchApp { name: name.to_owned(), path: path.to_owned() });
    }
    apps
}

/// Built-in pins written when `launcher.json` is missing.
pub const DEFAULT_LAUNCHER: &str = "\
记事本|notepad.exe
计算器|calc.exe
终端|wt.exe
";

/// How long an exclusive-fullscreen reading must hold before the dock hides.
///
/// A foreground switch flashes through intermediate windows. Hiding on the
/// first sample would flicker the dock.
pub const FULLSCREEN_DEBOUNCE_MS: u64 = 300;

/// What one z-order sample says about the dock window.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct LayerSample {
    /// `WS_EX_TOPMOST` is set on the dock.
    pub topmost: bool,
    /// `GetWindow(GW_HWNDPREV)` found a visible window above the dock.
    pub covered: bool,
    /// The foreground window is exclusive fullscreen (`QUNS_RUNNING_D3D_FULL_SCREEN`).
    /// Borderless fullscreen (browser F11, video players) is `false`.
    pub exclusive: bool,
}

/// Whether this sample should call `SetWindowPos(HWND_TOPMOST)`.
///
/// Already-topmost and uncovered windows are left alone. Repeating the call
/// reorders the topmost band and flickers.
#[must_use]
pub const fn needs_topmost_raise(sample: LayerSample) -> bool {
    !sample.topmost || sample.covered
}

/// Hide only for exclusive fullscreen. Borderless stays visible: a corner dock
/// does not cover a video, and hiding it looks like a bug.
#[must_use]
pub const fn wants_exclusive_hide(sample: LayerSample) -> bool {
    sample.exclusive
}

/// Debounced hide flag.
///
/// `pending_since` is the first millisecond the raw reading asked to hide.
/// `None` means the raw reading is "show". `hidden` is what the window does.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct HideLatch {
    /// First sample that asked to hide, if the latch is not yet committed.
    pub pending_since: Option<u64>,
    /// The dock is hidden for exclusive fullscreen.
    pub hidden: bool,
}

impl HideLatch {
    /// Visible, with no pending hide.
    #[must_use]
    pub const fn visible() -> Self {
        Self { pending_since: None, hidden: false }
    }

    /// Advance the latch. Returns whether the dock's show state must change.
    #[must_use]
    pub const fn advance(self, hide: bool, now_ms: u64) -> (Self, bool) {
        if !hide {
            let changed = self.hidden;
            return (Self { pending_since: None, hidden: false }, changed);
        }
        if self.hidden {
            return (self, false);
        }
        let since = match self.pending_since {
            Some(since) => since,
            None => now_ms,
        };
        if now_ms.saturating_sub(since) >= FULLSCREEN_DEBOUNCE_MS {
            return (Self { pending_since: None, hidden: true }, true);
        }
        (Self { pending_since: Some(since), hidden: false }, false)
    }
}
