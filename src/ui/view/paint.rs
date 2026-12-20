#[allow(clippy::wildcard_imports, reason = "child modules share the parent imports")]
use super::*;
use super::input::{dispatch_transport, schedule_slide};
use super::motion::frame_shape;
use crate::ui::chrome::{page_arrow_at, paint};
use crate::ui::media_page::CardClicks;

impl Render for IslandView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let generation = self.generation;
        let face_now = self.face();
        self.paint_motion(generation, &face_now, window, cx)
    }
}

impl IslandView {
    pub(super) fn remember_stage(&mut self, window: &Window) {
        self.stage_origin = Some(ScreenPoint {
            x: physical_origin_x(window),
            y: physical_origin_y(window),
            pressed: false,
            released: false,
        });
    }

    pub(super) fn face(&self) -> Face {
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
            lens_refracted: self.lens_refracted(),
        }
    }

    /// Whether a backdrop is on screen, so the lens paints refraction rather
    /// than the plain crop. The lens no longer falls back to the flat image
    /// while the shape moves, so the installed backdrop's own shape does not
    /// matter here: any backdrop means the shell gets refraction, not a wash.
    pub(super) fn lens_refracted(&self) -> bool {
        self.glass.is_some()
    }

    #[allow(clippy::too_many_lines)]
    pub(super) fn paint_motion(&mut self, generation: u64, face_now: &Face, window: &Window, cx: &mut Context<Self>) -> gpui_kit::Div {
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
                    lens_refracted: self.lens_refracted(),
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
                    lens_refracted: self.lens_refracted(),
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
        let ends = self
            .shown
            .motion
            .as_ref()
            .filter(|motion| motion.generation == generation)
            .and_then(|motion| self.morph_ends(motion));
        let ends = ends.as_ref().map(|(from, to, t)| (from, to, *t));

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
            .child(glass::lens(lens_shape, self.glass.as_ref(), fading, ends))
            .child(island)
    }
}

pub(super) fn press(click: &Click) -> impl Fn(&MouseDownEvent, &mut Window, &mut App) + 'static {
    let click = Rc::clone(click);
    move |event, window, app| click(event, window, app)
}
