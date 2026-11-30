    use super::{
        Reading, VolumeCommand, VolumeIcon, VolumeState, accumulate_wheel, announces_connection,
        is_bluetooth_enumerator, is_headset_form_factor, slider_applies, slider_due, slider_level,
        wheel_applies,
    };

    fn reading(epoch: u64, bluetooth_headset: bool, available: bool) -> Reading {
        Reading {
            level: 0.5,
            muted: false,
            available,
            device_epoch: epoch,
            bluetooth_headset,
        }
    }

    #[test]
    fn a_line_up_raises_the_scalar_by_two_percent() {
        let step = accumulate_wheel(0.50, false, 0.0, 1.0, false);
        assert_eq!(step.command, Some(VolumeCommand::SetLevel(0.52)));
        assert!((step.pending).abs() < f32::EPSILON);
    }

    #[test]
    fn a_line_down_lowers_the_scalar_by_two_percent() {
        let step = accumulate_wheel(0.50, false, 0.0, -1.0, false);
        assert_eq!(step.command, Some(VolumeCommand::SetLevel(0.48)));
    }

    #[test]
    fn pixels_wait_until_forty_accumulate() {
        let first = accumulate_wheel(0.50, false, 0.0, 20.0, true);
        assert_eq!(first.command, None);
        let second = accumulate_wheel(0.50, false, first.pending, 20.0, true);
        assert_eq!(second.command, Some(VolumeCommand::SetLevel(0.52)));
    }

    #[test]
    fn rolling_past_the_ends_sends_nothing() {
        let top = accumulate_wheel(1.0, false, 0.0, 1.0, false);
        let bottom = accumulate_wheel(0.0, false, 0.0, -1.0, false);
        assert_eq!(top.command, None);
        assert_eq!(bottom.command, None);
    }

    #[test]
    fn rolling_up_from_mute_sets_the_level_and_clears_mute() {
        let step = accumulate_wheel(0.0, true, 0.0, 1.0, false);
        assert_eq!(step.command, Some(VolumeCommand::SetLevel(0.02)));
    }

    #[test]
    fn rolling_up_from_a_muted_nonzero_level_raises_it() {
        let step = accumulate_wheel(0.40, true, 0.0, 1.0, false);
        let VolumeCommand::SetLevel(level) = step.command.expect("a muted level still steps") else {
            panic!("mute toggle is not a wheel step");
        };
        assert!((level - 0.42).abs() < 0.001, "{level}");
    }

    #[test]
    fn the_slider_maps_the_top_to_full_and_the_bottom_to_silent() {
        assert!((slider_level(0.0, 160.0) - 1.0).abs() < f32::EPSILON);
        assert!(slider_level(160.0, 160.0).abs() < f32::EPSILON);
        assert!((slider_level(50.0, 100.0) - 0.5).abs() < f32::EPSILON);
    }

    #[test]
    fn a_drag_waits_thirty_milliseconds_between_sets() {
        assert!(slider_due(None, 0, true));
        assert!(!slider_due(Some(1_000), 1_029, true));
        assert!(slider_due(Some(1_000), 1_030, true));
        assert!(slider_due(Some(1_000), 1_000, false));
    }

    #[test]
    fn percent_rounds_and_mute_picks_the_crossed_icon() {
        let loud = VolumeState {
            level: 0.655,
            muted: false,
            available: true,
            overlay: true,
            slider: false,
        };
        assert_eq!(loud.percent(), 66);
        assert_eq!(loud.icon(), VolumeIcon::High);
        let silent = VolumeState { level: 0.2, muted: true, ..loud };
        assert_eq!(silent.icon(), VolumeIcon::Muted);
        let quiet = VolumeState { muted: false, level: 0.49, ..loud };
        assert_eq!(quiet.icon(), VolumeIcon::Low);
    }

    #[test]
    fn the_card_and_a_missing_endpoint_refuse_the_wheel() {
        assert!(!wheel_applies(true, true));
        assert!(!wheel_applies(false, false));
        assert!(wheel_applies(false, true));
    }

    #[test]
    fn the_slider_stays_down_during_a_notice() {
        assert!(!slider_applies(false, true, true));
        assert!(slider_applies(false, true, false));
        assert!(!slider_applies(true, true, false));
    }

    #[test]
    fn bluetooth_enumerators_are_recognized() {
        assert!(is_bluetooth_enumerator("BTHENUM"));
        assert!(is_bluetooth_enumerator("bthle"));
        assert!(is_bluetooth_enumerator("BTHHFENUM"));
        assert!(!is_bluetooth_enumerator("USB"));
        assert!(!is_bluetooth_enumerator("HDAUDIO"));
        assert!(!is_bluetooth_enumerator(""));
    }

    #[test]
    fn only_ear_worn_form_factors_count_as_a_headset() {
        assert!(is_headset_form_factor(3));
        assert!(is_headset_form_factor(5));
        assert!(is_headset_form_factor(6));
        assert!(!is_headset_form_factor(1));
        assert!(!is_headset_form_factor(2));
        assert!(!is_headset_form_factor(9));
        assert!(!is_headset_form_factor(0));
    }

    #[test]
    fn the_first_reading_only_sets_the_baseline() {
        assert!(!announces_connection(None, &reading(1, true, true)));
    }

    #[test]
    fn switching_to_a_bluetooth_headset_announces() {
        assert!(announces_connection(Some(1), &reading(2, true, true)));
        assert!(announces_connection(Some(2), &reading(3, true, true)));
    }

    #[test]
    fn switching_away_or_to_a_speaker_stays_quiet() {
        assert!(!announces_connection(Some(1), &reading(2, false, true)));
    }

    #[test]
    fn an_unchanged_or_unavailable_reading_stays_quiet() {
        assert!(!announces_connection(Some(1), &reading(1, true, true)));
        assert!(!announces_connection(Some(1), &reading(2, true, false)));
        assert!(!announces_connection(Some(3), &reading(2, true, true)));
    }
