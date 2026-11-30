/// How the glass gets its pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Mode {
    /// Live Windows Graphics Capture.
    Live,
    /// The static wallpaper crop (fallback; also the recording-visible mode).
    Static,
}

/// `RUSTEDGE_GLASS=static` turns the live path off for this launch.
pub(crate) fn mode_from_env(value: Option<&str>) -> Mode {
    if value.is_some_and(|text| text.trim().eq_ignore_ascii_case("static")) {
        Mode::Static
    } else {
        Mode::Live
    }
}

const LUMA_TAU_MS: f32 = 200.0;
const MAX_FAILURES: u32 = 3;
const RETRY_BACKOFF_MS: [u64; 3] = [1_000, 2_000, 4_000];
const CLEAN_RETRY_MS: u64 = 1_000;
const PREWARM_MS: u64 = 2_000;

/// Backoff after the Nth consecutive fault, capped at the last step.
pub(super) fn backoff_after(failures: u32) -> u64 {
    let index = usize::try_from(failures).unwrap_or(0).saturating_sub(1);
    RETRY_BACKOFF_MS
        .get(index.min(RETRY_BACKOFF_MS.len() - 1))
        .copied()
        .unwrap_or(CLEAN_RETRY_MS)
}

/// Time-based exponential smoothing for the backdrop lightness.
pub(crate) struct LumaSmoother {
    value: Option<f32>,
}

impl LumaSmoother {
    pub(crate) const fn new() -> Self {
        Self { value: None }
    }

    /// Feeds one measured luma and returns the smoothed value.
    pub(crate) fn push(&mut self, target: f32, dt_ms: f32) -> f32 {
        let target = if target.is_finite() { target.clamp(0.0, 1.0) } else { 0.0 };
        let next = match self.value {
            None => target,
            Some(current) => {
                let dt = dt_ms.clamp(0.0, 1_000.0);
                let alpha = 1.0 - (-dt / LUMA_TAU_MS).exp();
                current + (target - current) * alpha
            }
        };
        let next = next.clamp(0.0, 1.0);
        self.value = Some(next);
        next
    }
}

/// Where the capture session is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Phase {
    Off,
    Idle,
    Starting,
    Running,
    Stopping,
}

/// What the view should do on the executor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Action {
    None,
    Start,
    Stop,
}

/// How a failed start should be treated.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum StartFault {
    /// WGC or WDA is not available: fall back for this launch.
    Unsupported,
    /// The border cannot be disabled: a full-screen capture border is worse.
    Border,
    /// Cursor capture could not be disabled: retry with the default.
    Cursor,
    /// Minimum update interval is unsupported: retry with the default.
    Interval,
    /// Transient or unknown: count against the failure budget.
    Other,
}

/// One input to the session machine.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Event {
    SetWanted(bool),
    Prewarm,
    StartOk,
    StartErr(StartFault),
    Frame,
    SessionEnded { error: bool },
    PrewarmDeadline,
    RetryDue,
    StopDone,
}

/// Capture lifecycle without any threading or Windows types.
pub(crate) struct Machine {
    phase: Phase,
    wanted: bool,
    /// Desired visibility to apply when the current transition finishes.
    after: Option<bool>,
    failures: u32,
    retry_at: Option<u64>,
    prewarm: bool,
    prewarm_deadline: Option<u64>,
}

impl Machine {
    pub(crate) const fn new() -> Self {
        Self {
            phase: Phase::Idle,
            wanted: false,
            after: None,
            failures: 0,
            retry_at: None,
            prewarm: false,
            prewarm_deadline: None,
        }
    }

    pub(crate) const fn phase(&self) -> Phase {
        self.phase
    }

    pub(crate) const fn is_live(&self) -> bool {
        !matches!(self.phase, Phase::Off)
    }

    #[cfg(test)]
    pub(crate) const fn failures(&self) -> u32 {
        self.failures
    }

    pub(crate) const fn prewarm_deadline(&self) -> Option<u64> {
        self.prewarm_deadline
    }

    pub(crate) fn rearm(&mut self) {
        self.phase = Phase::Idle;
        self.wanted = false;
        self.after = None;
        self.failures = 0;
        self.retry_at = None;
        self.prewarm = false;
        self.prewarm_deadline = None;
    }

    pub(crate) fn force_off(&mut self) {
        self.phase = Phase::Off;
        self.after = None;
        self.prewarm = false;
        self.prewarm_deadline = None;
    }

    #[allow(clippy::too_many_lines)]
    pub(crate) fn handle(&mut self, event: Event, now_ms: u64) -> Action {
        match event {
            Event::SetWanted(on) => {
                self.wanted = on;
                if on {
                    // An expand supersedes the warm cache: the session should
                    // keep running, not stop after its first frame.
                    self.prewarm = false;
                    self.prewarm_deadline = None;
                }
                match self.phase {
                    Phase::Off => Action::None,
                    Phase::Idle => {
                        if on {
                            self.start(now_ms)
                        } else {
                            Action::None
                        }
                    }
                    Phase::Starting | Phase::Stopping => {
                        self.after = Some(on);
                        Action::None
                    }
                    Phase::Running => {
                        if on {
                            Action::None
                        } else if self.prewarm {
                            // The prewarm session is warming the cache while the
                            // island is collapsed; the view feeds `wanted ==
                            // false` on every tick. Only the first frame (or the
                            // deadline) ends this session.
                            Action::None
                        } else {
                            self.phase = Phase::Stopping;
                            self.after = Some(false);
                            Action::Stop
                        }
                    }
                }
            }
            Event::Prewarm => {
                self.prewarm = true;
                if self.phase != Phase::Idle || self.wanted {
                    return Action::None;
                }
                let action = self.start(now_ms);
                if action == Action::Start {
                    self.prewarm_deadline = Some(now_ms.saturating_add(PREWARM_MS));
                }
                action
            }
            Event::StartOk => {
                if self.phase != Phase::Starting {
                    return Action::None;
                }
                self.phase = Phase::Running;
                if !self.prewarm {
                    self.prewarm_deadline = None;
                }
                let want = self.after.take().unwrap_or(self.wanted);
                if !want && !self.prewarm {
                    self.phase = Phase::Stopping;
                    Action::Stop
                } else {
                    Action::None
                }
            }
            Event::StartErr(fault) => {
                if matches!(fault, StartFault::Unsupported | StartFault::Border) {
                    self.force_off();
                    return Action::None;
                }
                self.failures = self.failures.saturating_add(1);
                self.phase = Phase::Idle;
                if self.failures >= MAX_FAILURES {
                    eprintln!("live glass: capture failed {MAX_FAILURES} times, falling back");
                    self.force_off();
                    return Action::None;
                }
                let wait = backoff_after(self.failures);
                self.retry_at = Some(now_ms.saturating_add(wait));
                Action::None
            }
            Event::Frame => {
                self.failures = 0;
                self.retry_at = None;
                let was_warming = self.prewarm;
                self.prewarm = false;
                self.prewarm_deadline = None;
                if was_warming && self.phase == Phase::Running && !self.wanted {
                    self.phase = Phase::Stopping;
                    self.after = Some(false);
                    Action::Stop
                } else {
                    Action::None
                }
            }
            Event::SessionEnded { error } => {
                if !matches!(self.phase, Phase::Running | Phase::Starting) {
                    return Action::None;
                }
                self.phase = Phase::Idle;
                self.prewarm_deadline = None;
                if error {
                    self.failures = self.failures.saturating_add(1);
                    if self.failures >= MAX_FAILURES {
                        eprintln!(
                            "live glass: capture failed {MAX_FAILURES} times, falling back"
                        );
                        self.force_off();
                        return Action::None;
                    }
                    let wait = backoff_after(self.failures);
                    self.retry_at = Some(now_ms.saturating_add(wait));
                } else {
                    self.retry_at = Some(now_ms.saturating_add(CLEAN_RETRY_MS));
                }
                Action::None
            }
            Event::PrewarmDeadline => {
                if self.prewarm_deadline.is_none() {
                    return Action::None;
                }
                self.prewarm = false;
                self.prewarm_deadline = None;
                if self.phase == Phase::Running && !self.wanted {
                    self.phase = Phase::Stopping;
                    self.after = Some(false);
                    Action::Stop
                } else {
                    Action::None
                }
            }
            Event::RetryDue => {
                if self.phase != Phase::Idle || !(self.wanted || self.prewarm) {
                    return Action::None;
                }
                let action = self.start(now_ms);
                if action == Action::Start && self.prewarm && !self.wanted {
                    self.prewarm_deadline = Some(now_ms.saturating_add(PREWARM_MS));
                }
                action
            }
            Event::StopDone => {
                self.phase = Phase::Idle;
                if !self.prewarm {
                    self.prewarm_deadline = None;
                }
                let want = self.after.take().unwrap_or(self.wanted);
                if want {
                    self.start(now_ms)
                } else {
                    Action::None
                }
            }
        }
    }

    fn start(&mut self, now_ms: u64) -> Action {
        if self.phase != Phase::Idle || self.retry_at.is_some_and(|at| now_ms < at) {
            return Action::None;
        }
        self.phase = Phase::Starting;
        self.retry_at = None;
        Action::Start
    }
}
