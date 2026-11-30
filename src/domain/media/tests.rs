    use super::{
        NowPlaying, RepeatMode, SeekGesture, TransportCaps, album_line, clock, decode_cover,
        fraction_secs, next_repeat, nudge_secs, progress_of, secs_fraction, ticks_to_secs,
    };

    fn titled(title: &str) -> NowPlaying {
        NowPlaying { title: title.to_owned(), ..NowPlaying::idle() }
    }

    #[test]
    fn idle_uses_the_empty_label() {
        assert_eq!(NowPlaying::idle().line(), "未在播放");
    }

    #[test]
    fn a_title_without_an_artist_stands_alone() {
        let now = NowPlaying { artist: String::new(), ..titled("夜航") };
        assert_eq!(now.line(), "夜航");
    }

    #[test]
    fn a_title_and_artist_join_with_a_dash() {
        let now = NowPlaying { artist: "南岸".to_owned(), ..titled("夜航") };
        assert_eq!(now.line(), "夜航 - 南岸");
    }

    #[test]
    fn a_png_decodes_and_garbage_does_not() {
        let mut bytes = Vec::new();
        let image = image::RgbaImage::from_pixel(2, 2, image::Rgba([9, 8, 7, 255]));
        image::DynamicImage::ImageRgba8(image)
            .write_to(&mut std::io::Cursor::new(&mut bytes), image::ImageFormat::Png)
            .expect("encode");
        assert!(decode_cover(&bytes).is_some());
        assert!(decode_cover(&[0, 1, 2]).is_none());
    }

    #[test]
    fn progress_is_the_fraction_of_the_track_and_stays_inside_the_bar() {
        let quarter = progress_of(25, 100);
        assert!((quarter - 0.25).abs() < 0.001, "{quarter}");
        assert!((progress_of(0, 100)).abs() < 0.001);
        assert!((progress_of(10, 0)).abs() < 0.001);
        assert!((progress_of(150, 100) - 1.0).abs() < 0.001);
        assert_eq!(ticks_to_secs(840_000_000), 84);
        assert_eq!(clock(84), "1:24");
        assert_eq!(clock(242), "4:02");
    }

    #[test]
    fn a_drag_moves_the_clock_and_sends_one_seek_on_release() {
        let mut gesture = SeekGesture::press(0.25, 200);
        let (shown, secs) = gesture.shown(0.1, 20);
        assert!((shown - 0.25).abs() < 0.001);
        assert_eq!(secs, 50);
        gesture.drag(0.5);
        assert_eq!(gesture.release(), (0.5, 200));
    }

    #[test]
    fn arrow_seek_steps_five_seconds_and_stops_at_the_ends() {
        assert_eq!(nudge_secs(10, 200, true), 15);
        assert_eq!(nudge_secs(3, 200, false), 0);
        assert_eq!(nudge_secs(198, 200, true), 200);
        assert_eq!(nudge_secs(10, 0, true), 0);
        assert!((secs_fraction(50, 200) - 0.25).abs() < 0.001);
        assert_eq!(fraction_secs(1.0, 84), 84);
    }

    #[test]
    fn album_line_joins_the_year_and_hides_when_blank() {
        assert_eq!(album_line("  ", Some(2024)), None);
        assert_eq!(album_line("北岸", None).as_deref(), Some("北岸"));
        assert_eq!(album_line("北岸", Some(2024)).as_deref(), Some("北岸 · 2024"));
        let now = NowPlaying { album: "北岸".to_owned(), album_year: Some(2024), ..NowPlaying::idle() };
        assert_eq!(now.album_line().as_deref(), Some("北岸 · 2024"));
    }

    #[test]
    fn repeat_cycles_none_list_track() {
        assert_eq!(next_repeat(RepeatMode::None), RepeatMode::List);
        assert_eq!(next_repeat(RepeatMode::List), RepeatMode::Track);
        assert_eq!(next_repeat(RepeatMode::Track), RepeatMode::None);
    }

    #[test]
    fn disabled_transport_is_kept_only_when_some_button_still_works() {
        assert!(TransportCaps::all_disabled().none_enabled());
        assert!(!TransportCaps { previous: false, ..TransportCaps::all_enabled() }.none_enabled());
    }
