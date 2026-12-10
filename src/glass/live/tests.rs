#![allow(clippy::unwrap_used)]

use windows_capture::capture::GraphicsCaptureApiError;
use windows_capture::graphics_capture_api::Error as CaptureError;

use super::*;
use crate::glass::optics::GlassShape;
use super::capture::classify_start_error;
use super::crop::downsample;
use super::machine::backoff_after;

    #[test]
    fn env_static_is_case_and_space_insensitive() {
        assert_eq!(mode_from_env(Some("static")), Mode::Static);
        assert_eq!(mode_from_env(Some("  STATIC ")), Mode::Static);
        assert_eq!(mode_from_env(Some("live")), Mode::Live);
        assert_eq!(mode_from_env(None), Mode::Live);
    }

    fn card_shape() -> GlassShape {
        GlassShape { width: 420.0, height: 288.0, radius: 24.0 }
    }

    #[test]
    fn crop_spec_carries_shape_geometry_and_image_scale() {
        let spec = crop_spec((100, 0, 420, 360), 2.0, (1920, 1080), card_shape()).unwrap();
        assert_eq!(spec.geometry.factor, 2);
        assert!((spec.geometry.image_scale - 1.0).abs() < 1e-6);
        assert!((spec.geometry.stage_width - 210.0).abs() < 1e-4);
        assert!((spec.geometry.page.0 - 960.0).abs() < 1e-4);
        assert!((spec.geometry.page.1 - 540.0).abs() < 1e-4);
        assert_eq!(spec.shape, card_shape());
    }

    #[test]
    fn update_crop_only_reports_geometry_changes() {
        let mut live = LiveGlass::new();
        assert!(live.update_crop((100, 0, 420, 360), 1.0, card_shape(), true));
        assert!(!live.update_crop((100, 0, 420, 360), 1.0, card_shape(), true));
        // Shape-only: the raw stays valid, so this is not a geometry change.
        let morphed = GlassShape { width: 320.0, height: 56.0, radius: 28.0 };
        assert!(!live.update_crop((100, 0, 420, 360), 1.0, morphed, true));
        assert!(live.update_crop((140, 0, 420, 360), 1.0, morphed, true));
    }

    #[test]
    fn update_crop_carries_the_warp_flag_without_reporting_geometry() {
        let mut live = LiveGlass::new();
        assert!(live.update_crop((100, 0, 420, 360), 1.0, card_shape(), false));
        assert!(!live.spec.lock().unwrap().warp, "a shape-less crop withholds the bake");
        assert!(!live.update_crop((100, 0, 420, 360), 1.0, card_shape(), true));
        assert!(live.spec.lock().unwrap().warp, "a known shape warps, moving or not");
    }

    #[test]
    fn crop_keeps_the_lens_margin() {
        let spec = crop_spec((100, 0, 420, 360), 1.0, (1920, 1080), card_shape()).unwrap();
        assert_eq!(
            (
                spec.geometry.left,
                spec.geometry.top,
                spec.geometry.right,
                spec.geometry.bottom
            ),
            (0, 0, 648, 488)
        );
        assert_eq!(spec.geometry.factor, 1);
        assert!((spec.geometry.crop.x - -100.0).abs() < 1e-4);
        assert!((spec.geometry.crop.y - 0.0).abs() < 1e-4);
        assert!((spec.geometry.crop.width - 648.0).abs() < 1e-4);
        assert!((spec.geometry.crop.height - 488.0).abs() < 1e-4);
    }

    #[test]
    fn crop_clamps_at_screen_edges() {
        let left = crop_spec((0, 0, 420, 360), 1.0, (1920, 1080), card_shape()).unwrap();
        assert_eq!(left.geometry.left, 0);
        assert!(left.geometry.crop.x.abs() < 1e-6);
        assert!(left.geometry.crop.y.abs() < 1e-6);

        assert!(crop_spec((2000, 0, 420, 360), 1.0, (1920, 1080), card_shape()).is_none());
    }

    #[test]
    fn crop_is_a_whole_number_of_blocks() {
        let spec = crop_spec((90, 0, 1260, 1080), 3.0, (1920, 1080), card_shape()).unwrap();
        assert_eq!(spec.geometry.factor, 3);
        assert_eq!((spec.geometry.right - spec.geometry.left) % 3, 0);
        assert_eq!((spec.geometry.bottom - spec.geometry.top) % 3, 0);
        // The crop is clamped at the screen edge, 30 logical px left of the
        // window; the margin would reach 128 px past the stage if it fit.
        assert!((spec.geometry.crop.x - -30.0).abs() < 1e-4);
        assert!((spec.geometry.crop.width - 578.0).abs() < 1e-4);
    }

    #[test]
    fn downsample_averages_two_by_two() {
        let src = [
            255, 0, 0, 255, 0, 255, 0, 255,
            0, 0, 255, 255, 255, 255, 255, 255,
        ];
        let (out, width, height) = downsample(&src, 2, 2, 8, 2).unwrap();
        assert_eq!((width, height), (1, 1));
        assert_eq!(out, vec![127, 127, 127, 255]);
    }

    #[test]
    fn downsample_strips_row_padding_at_one_to_one() {
        let src = [
            1, 2, 3, 4, 5, 6, 7, 8,
            99, 99, 99, 99,
        ];
        let (out, width, height) = downsample(&src, 2, 1, 12, 1).unwrap();
        assert_eq!((width, height), (2, 1));
        assert_eq!(out, vec![1, 2, 3, 4, 5, 6, 7, 8]);
    }

    #[test]
    fn downsample_three_by_three() {
        let src = vec![30_u8; 3 * 3 * 4];
        let (out, width, height) = downsample(&src, 3, 3, 12, 3).unwrap();
        assert_eq!((width, height), (1, 1));
        assert_eq!(out, vec![30, 30, 30, 30]);
    }

    #[test]
    fn downsample_rejects_a_block_larger_than_the_image() {
        assert!(downsample(&[0; 16], 2, 2, 8, 3).is_none());
    }

    #[test]
    fn luma_snaps_then_eases() {
        let mut smoother = LumaSmoother::new();
        assert!((smoother.push(0.8, 33.0) - 0.8).abs() < f32::EPSILON);
        let next = smoother.push(0.0, 33.0);
        assert!(next > 0.0 && next < 0.8);
        assert!(smoother.push(2.0, 1_000.0) <= 1.0);
    }

    fn running(machine: &mut Machine) {
        assert_eq!(machine.handle(Event::SetWanted(true), 0), Action::Start);
        assert_eq!(machine.handle(Event::StartOk, 0), Action::None);
    }

    fn fail_once(machine: &mut Machine, now: u64) {
        assert_eq!(machine.handle(Event::SetWanted(true), now), Action::Start);
        assert_eq!(machine.handle(Event::StartErr(StartFault::Other), now), Action::None);
        assert_eq!(machine.handle(Event::RetryDue, now + 10_000), Action::Start);
    }

    #[test]
    fn expand_starts_and_collapse_stops() {
        let mut machine = Machine::new();
        running(&mut machine);
        assert_eq!(machine.handle(Event::SetWanted(false), 0), Action::Stop);
        assert_eq!(machine.handle(Event::StopDone, 0), Action::None);
        assert_eq!(machine.phase(), Phase::Idle);
    }

    #[test]
    fn collapse_during_start_stops_after_ok() {
        let mut machine = Machine::new();
        assert_eq!(machine.handle(Event::SetWanted(true), 0), Action::Start);
        assert_eq!(machine.handle(Event::SetWanted(false), 0), Action::None);
        assert_eq!(machine.handle(Event::StartOk, 0), Action::Stop);
    }

    #[test]
    fn expand_during_stop_restarts_after_done() {
        let mut machine = Machine::new();
        running(&mut machine);
        assert_eq!(machine.handle(Event::SetWanted(false), 0), Action::Stop);
        assert_eq!(machine.handle(Event::SetWanted(true), 0), Action::None);
        assert_eq!(machine.handle(Event::StopDone, 0), Action::Start);
    }

    #[test]
    fn three_faults_turn_the_live_path_off() {
        let mut machine = Machine::new();
        fail_once(&mut machine, 0);
        assert_eq!(machine.handle(Event::StartErr(StartFault::Other), 1), Action::None);
        assert_eq!(machine.handle(Event::RetryDue, 20_000), Action::Start);
        assert_eq!(machine.handle(Event::StartErr(StartFault::Other), 20_000), Action::None);
        assert_eq!(machine.phase(), Phase::Off);
    }

    #[test]
    fn a_frame_clears_the_failure_budget() {
        let mut machine = Machine::new();
        fail_once(&mut machine, 0);
        assert_eq!(machine.handle(Event::StartOk, 1), Action::None);
        assert_eq!(machine.handle(Event::Frame, 1), Action::None);
        assert_eq!(machine.failures(), 0);
    }

    #[test]
    fn unsupported_and_border_faults_fall_back_immediately() {
        for fault in [StartFault::Unsupported, StartFault::Border] {
            let mut machine = Machine::new();
            assert_eq!(machine.handle(Event::SetWanted(true), 0), Action::Start);
            assert_eq!(machine.handle(Event::StartErr(fault), 0), Action::None);
            assert_eq!(machine.phase(), Phase::Off);
        }
    }

    #[test]
    fn clean_session_end_retries_without_charging() {
        let mut machine = Machine::new();
        running(&mut machine);
        assert_eq!(machine.handle(Event::SessionEnded { error: false }, 0), Action::None);
        assert_eq!(machine.failures(), 0);
        assert_eq!(machine.handle(Event::RetryDue, 999), Action::None);
        assert_eq!(machine.handle(Event::RetryDue, 1_000), Action::Start);
    }

    #[test]
    fn error_session_end_charges_once() {
        let mut machine = Machine::new();
        running(&mut machine);
        assert_eq!(machine.handle(Event::SessionEnded { error: true }, 0), Action::None);
        assert_eq!(machine.failures(), 1);
        assert_eq!(machine.handle(Event::RetryDue, 999), Action::None);
    }

    #[test]
    fn prewarm_caches_one_frame_then_stops() {
        let mut machine = Machine::new();
        assert_eq!(machine.handle(Event::Prewarm, 0), Action::Start);
        assert_eq!(machine.handle(Event::StartOk, 0), Action::None);
        assert_eq!(machine.handle(Event::Frame, 100), Action::Stop);
        assert_eq!(machine.handle(Event::StopDone, 100), Action::None);
    }

    #[test]
    fn prewarm_deadline_only_drops_the_marker() {
        let mut machine = Machine::new();
        assert_eq!(machine.handle(Event::Prewarm, 0), Action::Start);
        assert_eq!(machine.handle(Event::StartOk, 0), Action::None);
        assert_eq!(machine.handle(Event::PrewarmDeadline, 2_000), Action::Stop);
        assert_eq!(machine.failures(), 0);
    }

    #[test]
    fn hidden_means_collapsed() {
        let mut machine = Machine::new();
        running(&mut machine);
        assert_eq!(machine.handle(Event::SetWanted(false), 0), Action::Stop);
    }

    #[test]
    fn collapse_feed_does_not_stop_the_warm_session() {
        let mut machine = Machine::new();
        assert_eq!(machine.handle(Event::Prewarm, 0), Action::Start);
        assert_eq!(machine.handle(Event::StartOk, 0), Action::None);
        // Collapsed, the view feeds `wanted == false` on every 32ms tick. That
        // must not tear down the session before it has cached its first frame,
        // or the machine would start and stop forever.
        for tick in 0..5 {
            assert_eq!(machine.handle(Event::SetWanted(false), 10 + tick), Action::None);
        }
        assert_eq!(machine.handle(Event::Frame, 40), Action::Stop);
        assert_eq!(machine.handle(Event::StopDone, 50), Action::None);
        assert_eq!(machine.phase(), Phase::Idle);
    }

    #[test]
    fn expand_during_prewarm_does_not_restart_after_collapse() {
        let mut machine = Machine::new();
        assert_eq!(machine.handle(Event::Prewarm, 0), Action::Start);
        assert_eq!(machine.handle(Event::StartOk, 0), Action::None);
        // The user expands before the warm frame arrives: the session simply
        // continues, and no stop-on-first-frame is pending any more.
        assert_eq!(machine.handle(Event::SetWanted(true), 10), Action::None);
        assert_eq!(machine.handle(Event::Frame, 20), Action::None);
        assert_eq!(machine.handle(Event::SetWanted(false), 30), Action::Stop);
        assert_eq!(machine.handle(Event::StopDone, 40), Action::None);
        // A stale prewarm marker must not start a session while collapsed.
        assert_eq!(machine.handle(Event::RetryDue, 10_000), Action::None);
        assert_eq!(machine.phase(), Phase::Idle);
    }

    #[test]
    fn start_errors_degrade_by_kind() {
        let wrap = |error| GraphicsCaptureApiError::<()>::GraphicsCaptureApiError(error);
        assert_eq!(
            classify_start_error(&wrap(CaptureError::CursorConfigUnsupported)),
            StartFault::Cursor
        );
        assert_eq!(
            classify_start_error(&wrap(CaptureError::BorderConfigUnsupported)),
            StartFault::Border
        );
        assert_eq!(
            classify_start_error(&wrap(CaptureError::MinimumUpdateIntervalUnsupported)),
            StartFault::Interval
        );
        assert_eq!(
            classify_start_error(&wrap(CaptureError::Unsupported)),
            StartFault::Unsupported
        );
        assert_eq!(
            classify_start_error(&GraphicsCaptureApiError::<()>::ItemConvertFailed),
            StartFault::Other
        );
    }

    #[test]
    fn backoff_grows_then_caps() {
        assert_eq!(backoff_after(1), 1_000);
        assert_eq!(backoff_after(2), 2_000);
        assert_eq!(backoff_after(3), 4_000);
        assert_eq!(backoff_after(9), 4_000);
    }
