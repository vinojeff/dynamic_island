    use super::warp::{LiveInstall, live_install};
    use super::*;

    fn card() -> GlassShape {
        GlassShape::from(island::resting(IslandState::Card))
    }

    #[test]
    fn live_install_skips_a_warp_baked_for_another_shape_or_an_older_frame() {
        let card = card();
        let mid = GlassShape { width: card.width - 20.0, ..card };
        assert_eq!(live_install(mid, card, 5, 0, None), LiveInstall::Skip);
        assert_eq!(live_install(card, card, 4, 5, Some(card)), LiveInstall::Skip);
    }

    #[test]
    fn live_install_fades_a_matching_warp_over_a_plain_fallback() {
        let card = card();
        let mid = GlassShape { width: card.width - 20.0, ..card };
        assert_eq!(live_install(card, card, 5, 0, Some(mid)), LiveInstall::Fade);
        assert_eq!(live_install(card, card, 5, 0, None), LiveInstall::Replace);
        assert_eq!(live_install(card, card, 5, 5, Some(card)), LiveInstall::Replace);
    }

    #[test]
    fn a_sub_pixel_baked_shape_still_counts_as_matching() {
        let card = card();
        let nudged = GlassShape { width: card.width + 0.2, ..card };
        assert_ne!(live_install(nudged, card, 5, 0, Some(card)), LiveInstall::Skip);
}
