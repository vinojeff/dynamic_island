#[allow(clippy::wildcard_imports, reason = "child modules share the parent imports")]
use super::*;

impl IslandView {
    pub(super) fn go(&mut self, next: IslandState) {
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

    /// Slide to the other card page. The performance history is not cleared.
    pub(super) fn turn_page(&mut self, next: bool, cx: &mut Context<Self>) {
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

    pub(super) fn advance_page(&mut self, cx: &mut Context<Self>) {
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

}

/// Current shape and un-eased progress. `1.0` means the morph has finished.
pub(super) fn frame_shape(motion: &Motion) -> (Morph, f32) {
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
pub(super) fn blend(from: IslandState, to: IslandState, progress: f32) -> Morph {
    lerp(island::resting(from), island::resting(to), progress)
}

pub(super) fn lerp(start: Morph, end: Morph, progress: f32) -> Morph {
    Morph {
        width: start.width + (end.width - start.width) * progress,
        height: start.height + (end.height - start.height) * progress,
        radius: start.radius + (end.radius - start.radius) * progress,
        shadow: start.shadow + (end.shadow - start.shadow) * progress,
        detail: start.detail + (end.detail - start.detail) * progress,
    }
}
