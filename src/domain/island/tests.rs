    use super::{
        CARD_HEIGHT, CARD_RADIUS, CARD_WIDTH, HOVER_DEPTH, LINE_HOVER_DEPTH, Hover,
        IslandState, LINE_HEIGHT, LINE_WIDTH, PILL_HEIGHT, PILL_WIDTH,
        SHADOW_RAISED, SHADOW_REST, STAGE_HEIGHT, STAGE_WIDTH, TRACKS, Tab, Wheel,
        after_body_click, after_hover, capsule_width, dwell_ready, hover_at, marquee_alphas,
        marquee_width, over_card,
        line_morph, morph, next_track, previous_track, resting,
        stage_frame, step_tab, stepped_volume, wheel_of, DWELL_MS,
        CAPSULE_MAX, CAPSULE_MIN, parse_launcher,
        FULLSCREEN_DEBOUNCE_MS, HideLatch, LayerSample, needs_topmost_raise, wants_exclusive_hide,
        seek_fill_px, seek_column_px, seek_fraction, seek_origin_x, over_seek,
        MonitorSpan, slide_distance, slide_top,
    };

    fn near(actual: f32, expected: f32) {
        let delta = (actual - expected).abs();
        assert!(delta < 0.01, "{actual} was not near {expected}");
    }

    #[test]
    fn morph_is_a_pill_at_zero_and_a_card_at_one() {
        let rest = morph(0.0);
        near(rest.width, PILL_WIDTH);
        near(rest.height, PILL_HEIGHT);
        near(rest.radius, PILL_HEIGHT / 2.0);
        near(rest.shadow, SHADOW_REST);
        near(rest.detail, 0.0);

        let open = morph(1.0);
        near(open.width, CARD_WIDTH);
        near(open.height, CARD_HEIGHT);
        near(open.radius, CARD_RADIUS);
        near(open.shadow, SHADOW_RAISED);
        near(open.detail, 1.0);
    }

    #[test]
    fn morph_midpoint_is_the_average_of_the_two_sizes() {
        let mid = morph(0.5);
        near(mid.width, 320.0);
        near(mid.height, (PILL_HEIGHT + CARD_HEIGHT) / 2.0);
        near(mid.shadow, 26.0);
    }

    #[test]
    fn hover_zone_is_the_top_center_band() {
        #[allow(clippy::cast_precision_loss)]
        let center = (STAGE_WIDTH as f32) / 2.0;
        assert_eq!(hover_at(IslandState::Capsule, center, 0.0), Hover::Inside);
        assert_eq!(hover_at(IslandState::Capsule, center, HOVER_DEPTH), Hover::Inside);
        assert_eq!(hover_at(IslandState::Capsule, center - 110.0, 40.0), Hover::Inside);
        assert_eq!(hover_at(IslandState::Capsule, center + 110.0, 40.0), Hover::Inside);
        assert_eq!(hover_at(IslandState::Capsule, center, HOVER_DEPTH + 1.0), Hover::Outside);
        assert_eq!(
            hover_at(IslandState::Capsule, center - 111.0, LINE_HOVER_DEPTH + 1.0),
            Hover::Outside
        );
        assert_eq!(hover_at(IslandState::Capsule, -1.0, 10.0), Hover::Outside);
    }

    #[test]
    fn the_line_band_stays_live_under_an_open_capsule() {
        // Opening the capsule at either end of the line must not tuck it again:
        // the pointer is still on the line, so both states must agree.
        assert_eq!(hover_at(IslandState::Line, 10.0, 10.0), Hover::Inside);
        assert_eq!(hover_at(IslandState::Capsule, 10.0, 10.0), Hover::Inside);
        assert_eq!(
            hover_at(IslandState::Capsule, 10.0, LINE_HOVER_DEPTH + 1.0),
            Hover::Outside
        );
    }

    #[test]
    fn a_line_only_responds_along_itself() {
        #[allow(clippy::cast_precision_loss)]
        let center = (STAGE_WIDTH as f32) / 2.0;
        assert_eq!(hover_at(IslandState::Line, center, LINE_HOVER_DEPTH), Hover::Inside);
        assert_eq!(hover_at(IslandState::Line, 0.0, 2.0), Hover::Inside);
        assert_eq!(hover_at(IslandState::Line, LINE_WIDTH, 2.0), Hover::Inside);
        assert_eq!(hover_at(IslandState::Line, center, LINE_HOVER_DEPTH + 1.0), Hover::Outside);
        assert_eq!(hover_at(IslandState::Line, center, 40.0), Hover::Outside);
        assert_eq!(hover_at(IslandState::Line, -1.0, 2.0), Hover::Outside);
    }

    #[test]
    fn hover_opens_the_line_and_tucks_the_capsule_but_not_the_card() {
        assert_eq!(
            after_hover(IslandState::Line, Hover::Inside),
            IslandState::Capsule
        );
        assert_eq!(
            after_hover(IslandState::Capsule, Hover::Outside),
            IslandState::Line
        );
        assert_eq!(
            after_hover(IslandState::Card, Hover::Outside),
            IslandState::Card
        );
        assert_eq!(
            after_hover(IslandState::Line, Hover::Outside),
            IslandState::Line
        );
    }

    #[test]
    fn body_click_toggles_only_between_capsule_and_card() {
        assert_eq!(after_body_click(IslandState::Capsule), IslandState::Card);
        assert_eq!(after_body_click(IslandState::Card), IslandState::Capsule);
        assert_eq!(after_body_click(IslandState::Line), IslandState::Line);
    }

    #[test]
    fn the_card_hit_area_covers_the_panel_but_not_the_stage_corners() {
        #[allow(clippy::cast_precision_loss)]
        let center = (STAGE_WIDTH as f32) / 2.0;
        assert!(over_card(center, 10.0));
        assert!(over_card(center, CARD_HEIGHT));
        assert!(!over_card(center, CARD_HEIGHT + 1.0));
        assert!(!over_card(center - CARD_WIDTH / 2.0 - 1.0, 10.0));
    }

    #[test]
    fn wheel_steps_tabs_in_a_ring() {
        assert_eq!(step_tab(Tab::Media, true), Tab::Perf);
        assert_eq!(step_tab(Tab::Perf, true), Tab::Media);
        assert_eq!(step_tab(Tab::Media, false), Tab::Perf);
    }

    #[test]
    fn horizontal_wheel_changes_tab_and_alt_vertical_does_too() {
        assert_eq!(wheel_of(2.0, 0.2, false), Some(Wheel::Tab { next: true }));
        assert_eq!(wheel_of(0.0, -1.0, true), Some(Wheel::Tab { next: false }));
        assert_eq!(wheel_of(0.0, 1.0, false), Some(Wheel::Vertical { up: true }));
        assert_eq!(wheel_of(0.1, 0.1, false), None);
    }

    #[test]
    fn capsule_width_tracks_the_title_inside_the_band() {
        near(capsule_width("ab"), CAPSULE_MIN);
        near(capsule_width(&"曲".repeat(30)), CAPSULE_MAX);
    }

    #[test]
    fn marquee_fades_from_each_shaped_position() {
        // 24 glyphs at the old 0.55em stand-in, now in pixels at 13px.
        let advance = 0.55 * 13.0;
        let positions: Vec<f32> = (0..24).map(|index| index as f32 * advance).collect();
        let advances = vec![advance; 24];
        let still = marquee_alphas(&positions, &advances, 0.0, 10.0 * 13.0);
        // Center is half an advance, 3.575px, inside the 20.8px band.
        near(still.first().copied().unwrap_or(1.0), (advance / 2.0) / (1.6 * 13.0));
        near(still.get(4).copied().unwrap_or(0.0), 1.0);
        let tail = still.get(17).copied().unwrap_or(1.0);
        assert!(tail < 1.0, "right edge stayed solid");

        // Scrolled well past the left edge: that glyph stays clear, and a
        // glyph whose center is back inside the box is solid. No branch
        // turns the left band off because the pass is underway.
        let slid = marquee_alphas(&positions, &advances, 2.2 * 13.0, 10.0 * 13.0);
        near(slid.first().copied().unwrap_or(1.0), 0.0);
        near(slid.get(8).copied().unwrap_or(0.0), 1.0);

        // 0.8em before the line has fully left, the last glyph's center is
        // inside the left band. A branch that shut the band off at the end
        // of the pass would paint it solid or clear.
        let line = 24.0 * advance;
        let ending = marquee_alphas(&positions, &advances, line - 0.8 * 13.0 - advance / 2.0, 10.0 * 13.0);
        let tail = ending.last().copied().unwrap_or(0.0);
        near(tail, (0.8 * 13.0) / (1.6 * 13.0));
    }

    #[test]
    fn marquee_that_fits_is_solid() {
        let positions = [0.0, 7.0, 14.0, 21.0];
        let advances = [7.0, 7.0, 7.0, 7.0];
        let short = marquee_alphas(&positions, &advances, 0.0, 10.0 * 13.0);
        assert!(short.iter().all(|alpha| (*alpha - 1.0).abs() < 0.01));
    }

    #[test]
    fn marquee_uses_the_shaped_position_not_a_fixed_em() {
        // A wide glyph whose shaped origin is already past the fade band.
        let alphas = marquee_alphas(&[40.0], &[20.0], 0.0, 30.0);
        near(alphas.first().copied().unwrap_or(1.0), 0.0);
    }

    #[test]
    fn marquee_width_ignores_a_non_finite_advance() {
        near(marquee_width(&[1.0, f32::NAN, 0.5]), 1.5);
    }

    #[test]
    fn dwell_needs_a_full_rest_and_volume_stays_in_range() {
        assert!(!dwell_ready(0, DWELL_MS - 1));
        assert!(dwell_ready(10, 10 + DWELL_MS));
        assert_eq!(stepped_volume(99, true), 100);
        assert_eq!(stepped_volume(1, false), 0);
        assert_eq!(stepped_volume(40, true), 42);
    }

    #[test]
    fn launcher_keeps_six_named_apps_and_skips_blanks() {
        let text = "# comment\n\n记事本|notepad.exe\n |missing\nbad\n计算器|calc.exe\n";
        let apps = parse_launcher(text);
        assert_eq!(apps.len(), 2);
        assert_eq!(apps.first().map(|app| app.name.as_str()), Some("记事本"));
        assert_eq!(apps.get(1).map(|app| app.path.as_str()), Some("calc.exe"));
        assert!(parse_launcher(&"a|b\n".repeat(8)).len() <= 6);
    }

    fn sample(topmost: bool, covered: bool, exclusive: bool) -> LayerSample {
        LayerSample { topmost, covered, exclusive }
    }

    #[test]
    fn topmost_is_reasserted_only_when_the_dock_is_not_already_on_top() {
        assert!(!needs_topmost_raise(sample(true, false, false)));
        assert!(needs_topmost_raise(sample(false, false, false)));
        assert!(needs_topmost_raise(sample(true, true, false)));
    }

    #[test]
    fn only_exclusive_fullscreen_asks_the_dock_to_hide() {
        assert!(!wants_exclusive_hide(sample(true, false, false)));
        assert!(wants_exclusive_hide(sample(true, true, true)));
    }

    #[test]
    fn a_seek_press_is_only_the_column_and_only_when_seeking_is_offered() {
        let on_track = seek_origin_x() + 134.0;
        assert!(over_seek(on_track, 0.0, true));
        assert!(!over_seek(on_track, 0.0, false));
        assert!(!over_seek(seek_origin_x() - 1.0, 80.0, true));
        near(seek_fraction(on_track), 0.5);
        near(seek_fraction(seek_origin_x() - 20.0), 0.0);
        near(seek_fraction(seek_origin_x() + 400.0), 1.0);
    }

    #[test]
    fn seek_fill_stays_inside_the_column_beside_the_cover() {
        // Card 420, padding 20+20, art 96, gap 16. The column is 268px.
        near(seek_fill_px(0.0), 0.0);
        near(seek_column_px(), 268.0);
        near(seek_fill_px(1.0), 268.0);
        near(seek_fill_px(0.5), 134.0);
        near(seek_fill_px(1.4), 268.0);
        near(seek_fill_px(f32::NAN), 0.0);
        assert!(seek_fill_px(1.0) < CARD_WIDTH);
    }

    #[test]
    fn exclusive_hide_waits_out_the_debounce_then_shows_immediately() {
        let start = HideLatch::visible();
        let (pending, changed) = start.advance(true, 1_000);
        assert!(!changed);
        assert!(!pending.hidden);
        let (still, changed) = pending.advance(true, 1_000 + FULLSCREEN_DEBOUNCE_MS - 1);
        assert!(!changed);
        assert!(!still.hidden);
        let (hidden, changed) = still.advance(true, 1_000 + FULLSCREEN_DEBOUNCE_MS);
        assert!(changed);
        assert!(hidden.hidden);
        let (again, changed) = hidden.advance(true, 9_000);
        assert!(!changed);
        assert!(again.hidden);
        let (shown, changed) = again.advance(false, 9_001);
        assert!(changed);
        assert!(!shown.hidden);
        assert!(shown.pending_since.is_none());
    }

    #[test]
    fn line_morph_grows_from_the_line_into_the_capsule() {
        let line = line_morph(0.0);
        near(line.width, LINE_WIDTH);
        near(line.height, LINE_HEIGHT);
        near(line.detail, 0.0);

        let capsule = line_morph(1.0);
        near(capsule.width, PILL_WIDTH);
        near(capsule.height, PILL_HEIGHT);
        near(capsule.detail, 0.0);

        let card = resting(IslandState::Card);
        near(card.width, CARD_WIDTH);
        near(card.height, CARD_HEIGHT);
    }

    #[test]
    fn stage_is_centered_on_a_2560_display() {
        let frame = stage_frame(2560);
        assert_eq!(frame.x, 1070);
        assert_eq!(frame.y, 0);
        assert_eq!(frame.width, STAGE_WIDTH);
        assert_eq!(frame.height, STAGE_HEIGHT);
    }

    #[test]
    fn track_controls_wrap() {
        assert_eq!(next_track(2), 0);
        assert_eq!(previous_track(0), 2);
        assert_eq!(TRACKS.len(), 3);
    }

    #[test]
    fn slide_top_follows_the_screen_the_center_has_entered() {
        // Secondary screen to the right, its top lower than the primary's.
        let monitors = [
            MonitorSpan { left: -2560, right: 0, top: 0 },
            MonitorSpan { left: 1920, right: 3840, top: 2160 },
        ];
        // Center on the primary keeps the primary top.
        assert_eq!(slide_top(-1280, &monitors), Some(0));
        // Half the stage has crossed onto the secondary: its top wins.
        assert_eq!(slide_top(3270, &monitors), Some(2160));
    }

    #[test]
    fn slide_top_snaps_back_when_the_center_recrosses() {
        let monitors = [
            MonitorSpan { left: 0, right: 2560, top: 0 },
            MonitorSpan { left: 2560, right: 4480, top: -700 },
        ];
        // On the higher secondary, top at its edge.
        assert_eq!(slide_top(3500, &monitors), Some(-700));
        // Dragged back onto the primary: the primary top returns.
        assert_eq!(slide_top(1200, &monitors), Some(0));
    }

    #[test]
    fn slide_top_picks_the_nearest_edge_across_a_gap() {
        let monitors = [
            MonitorSpan { left: 0, right: 1000, top: 100 },
            MonitorSpan { left: 1600, right: 2600, top: 50 },
        ];
        // Center in the dead band, 590 from the left screen, 10 from the
        // right screen's left edge.
        assert_eq!(slide_top(1590, &monitors), Some(50));
    }

    #[test]
    fn slide_top_keeps_nothing_without_monitors() {
        assert_eq!(slide_top(0, &[]), None);
    }

    #[test]
    fn slide_distance_is_zero_inside_the_band() {
        let span = MonitorSpan { left: 10, right: 110, top: 0 };
        assert_eq!(slide_distance(span, 10), 0);
        assert_eq!(slide_distance(span, 109), 0);
        // Fifty-nine past the exclusive right edge.
        assert_eq!(slide_distance(span, 168), 58);
    }

