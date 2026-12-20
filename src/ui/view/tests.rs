    use super::warp::{LiveInstall, live_install};
    use super::*;

    fn card() -> GlassShape {
        GlassShape::from(island::resting(IslandState::Card))
    }

    #[test]
    fn live_install_skips_a_warp_older_than_the_installed_frame() {
        let card = card();
        assert_eq!(live_install(card, card, 4, 5, Some(card)), LiveInstall::Skip);
    }

    /// The capture thread bakes on every tick, so a warp whose shell has
    /// already moved on is a fresher sample, not a stale one: it must land.
    /// Only the generation gate can drop a bake.
    #[test]
    fn live_install_installs_a_newer_warp_baked_for_another_shape() {
        let card = card();
        let mid = GlassShape { width: card.width - 20.0, ..card };
        assert_eq!(live_install(mid, card, 5, 0, None), LiveInstall::Replace);
        assert_eq!(live_install(mid, card, 5, 0, Some(card)), LiveInstall::Fade);
        assert_eq!(live_install(card, mid, 5, 0, Some(card)), LiveInstall::Fade);
    }

    #[test]
    fn live_install_fades_a_matching_warp_over_a_plain_fallback() {
        let card = card();
        let mid = GlassShape { width: card.width - 20.0, ..card };
        assert_eq!(live_install(card, card, 5, 0, Some(mid)), LiveInstall::Fade);
        assert_eq!(live_install(card, card, 5, 0, None), LiveInstall::Replace);
        assert_eq!(live_install(card, card, 5, 5, Some(card)), LiveInstall::Replace);
    }

    fn backdrop_baked_as(shape: GlassShape) -> Arc<wallpaper::GlassBackdrop> {
        let image = Arc::new(gpui_kit::RenderImage::new(smallvec::smallvec![
            image::Frame::new(image::RgbaImage::new(2, 2))
        ]));
        Arc::new(wallpaper::GlassBackdrop {
            image: Arc::clone(&image),
            flat: image,
            luma: 0.5,
            crop: crate::glass::optics::Rect { x: 0.0, y: 0.0, width: 2.0, height: 2.0 },
            shape,
            generation: 0,
        })
    }

    /// The lens paints refraction for any installed backdrop, whatever shape
    /// it was baked for. Comparing shapes here instead would let a regression
    /// put the dark wash back over a live warp while the shell morphs.
    #[test]
    fn lens_refracted_holds_for_a_backdrop_baked_for_another_shape() {
        let card = card();
        let live = GlassShape { width: card.width + 4.0, ..card };
        let baked = GlassShape::from(island::resting(IslandState::Capsule));
        assert!(
            !glass_optics::same_shape(baked, live),
            "the installed shape must fail `same_shape` against the live one"
        );
        let mut view = IslandView::new();
        assert!(!view.lens_refracted(), "no backdrop means the wash paints");
        view.glass = Some(backdrop_baked_as(baked));
        assert!(
            view.lens_refracted(),
            "an installed backdrop paints refraction regardless of its shape"
        );
    }

    #[test]
    fn a_sub_pixel_baked_shape_still_counts_as_matching() {
        let card = card();
        let nudged = GlassShape { width: card.width + 0.2, ..card };
        assert_ne!(live_install(nudged, card, 5, 0, Some(card)), LiveInstall::Skip);
}
