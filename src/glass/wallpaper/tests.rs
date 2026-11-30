#![allow(clippy::unwrap_used)]

use std::sync::{Arc, OnceLock};
use std::time::{Duration, UNIX_EPOCH};

use super::fingerprint::fingerprint_file;
use super::placement::compose;
use super::pixels::frame_from_rgba;
use super::*;
use crate::glass::optics::{GlassShape, Rect};

    fn gray(value: u8, w: usize, h: usize) -> Vec<u8> {
        let mut buffer = Vec::with_capacity(w * h * 4);
        for _ in 0..w * h {
            buffer.extend_from_slice(&[value, value, value, 255]);
        }
        buffer
    }

    fn tiny_png(colors: [[u8; 4]; 4]) -> Vec<u8> {
        let img = image::RgbaImage::from_fn(2, 2, |x, y| image::Rgba(colors[(y * 2 + x) as usize]));
        let mut bytes = std::io::Cursor::new(Vec::new());
        img.write_to(&mut bytes, image::ImageFormat::Png).unwrap();
        bytes.into_inner()
    }

    fn solid(width: u32, height: u32, rgba: [u8; 4]) -> image::RgbaImage {
        image::RgbaImage::from_pixel(width, height, image::Rgba(rgba))
    }

    #[test]
    fn registry_values_map_to_the_windows_placement() {
        use WallpaperPosition::{Center, Fill, Fit, Span, Stretch, Tile};
        assert_eq!(WallpaperPosition::from_registry("0", "0"), Center);
        assert_eq!(WallpaperPosition::from_registry("2", "0"), Stretch);
        assert_eq!(WallpaperPosition::from_registry("6", "0"), Fit);
        assert_eq!(WallpaperPosition::from_registry("10", "0"), Fill);
        assert_eq!(WallpaperPosition::from_registry("22", "0"), Span);
        assert_eq!(
            WallpaperPosition::from_registry("10", "1"),
            Tile,
            "tile wins over any style"
        );
        assert_eq!(
            WallpaperPosition::from_registry("", ""),
            Fill,
            "missing values use the modern default"
        );
        assert_eq!(WallpaperPosition::from_registry("99", "0"), Fill);
    }

    #[test]
    fn fill_covers_the_display_and_keeps_the_center() {
        // 4x2, left half red and right half blue, covered onto 2x2: scale 1,
        // placed at x = -1, so the canvas shows source columns 1 and 2.
        let wall = image::RgbaImage::from_fn(4, 2, |x, _| {
            if x < 2 {
                image::Rgba([255, 0, 0, 255])
            } else {
                image::Rgba([0, 0, 255, 255])
            }
        });
        let canvas = compose(&wall, (2, 2), WallpaperPosition::Fill);
        assert_eq!(canvas.get_pixel(0, 0).0, [255, 0, 0, 255]);
        assert_eq!(canvas.get_pixel(1, 0).0, [0, 0, 255, 255]);
    }

    #[test]
    fn fit_letterboxes_instead_of_cropping() {
        let wall = solid(4, 2, [10, 20, 30, 255]);
        let canvas = compose(&wall, (4, 4), WallpaperPosition::Fit);
        assert_eq!(
            canvas.get_pixel(0, 0).0[3],
            0,
            "top letterbox is transparent"
        );
        assert_eq!(canvas.get_pixel(0, 1).0, [10, 20, 30, 255]);
        assert_eq!(canvas.get_pixel(3, 2).0, [10, 20, 30, 255]);
        assert_eq!(
            canvas.get_pixel(0, 3).0[3],
            0,
            "bottom letterbox is transparent"
        );
    }

    #[test]
    fn stretch_fills_every_pixel_without_preserving_aspect() {
        let wall = solid(4, 2, [1, 2, 3, 255]);
        let canvas = compose(&wall, (4, 4), WallpaperPosition::Stretch);
        assert_eq!(canvas.get_pixel(0, 0).0, [1, 2, 3, 255]);
        assert_eq!(canvas.get_pixel(3, 3).0, [1, 2, 3, 255]);
    }

    #[test]
    fn center_keeps_native_size_and_leaves_margins() {
        let wall = solid(2, 2, [200, 10, 10, 255]);
        let canvas = compose(&wall, (4, 4), WallpaperPosition::Center);
        assert_eq!(canvas.get_pixel(0, 0).0[3], 0);
        assert_eq!(canvas.get_pixel(1, 1).0, [200, 10, 10, 255]);
        assert_eq!(canvas.get_pixel(2, 2).0, [200, 10, 10, 255]);
        assert_eq!(canvas.get_pixel(3, 3).0[3], 0);
    }

    #[test]
    fn tile_repeats_the_native_wallpaper() {
        let wall = image::RgbaImage::from_fn(2, 2, |x, _| {
            if x == 0 {
                image::Rgba([255, 0, 0, 255])
            } else {
                image::Rgba([0, 0, 255, 255])
            }
        });
        let canvas = compose(&wall, (4, 4), WallpaperPosition::Tile);
        assert_eq!(canvas.get_pixel(0, 0).0, [255, 0, 0, 255]);
        assert_eq!(canvas.get_pixel(1, 0).0, [0, 0, 255, 255]);
        assert_eq!(canvas.get_pixel(2, 0).0, [255, 0, 0, 255]);
        assert_eq!(canvas.get_pixel(3, 0).0, [0, 0, 255, 255]);
        assert_eq!(canvas.get_pixel(0, 2).0, [255, 0, 0, 255]);
    }

    #[test]
    fn stage_crop_clamps_a_rect_hanging_off_the_display() {
        assert_eq!(
            stage_crop((1000, 1000), (900, 0, 400, 100)),
            Some((900, 0, 100, 100))
        );
        assert_eq!(stage_crop((0, 10), (0, 0, 1, 1)), None);
    }

    #[test]
    fn mean_luma_matches_a_hand_computation() {
        // Two pixels: pure white and pure black → mean luma 0.5.
        let mut buffer = Vec::new();
        buffer.extend_from_slice(&[255, 255, 255, 255]);
        buffer.extend_from_slice(&[0, 0, 0, 255]);
        let luma = mean_luma(&buffer);
        assert!((luma - 0.5).abs() < 0.001, "luma {luma}");
    }

    #[test]
    fn zero_len_buffer_means_dark() {
        assert_eq!(mean_luma(&[]), 0.0);
    }

    #[test]
    fn saturation_boost_pushes_chroma_extremes_and_keeps_gray() {
        let mut buffer = Vec::new();
        buffer.extend_from_slice(&[128, 128, 128, 255]); // gray unchanged
        buffer.extend_from_slice(&[128, 64, 64, 255]); // reddish dark
        saturate(&mut buffer, 1.2);
        assert_eq!(&buffer[0..3], &[128, 128, 128], "gray stays gray");
        assert!(buffer[4] >= 128, "red grows to {}", buffer[4]);
    }

    #[test]
    fn the_fingerprint_moves_when_the_file_or_rect_moves() {
        let dir = std::env::temp_dir().join(format!("rustedge-fingerprint-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("wall.png");
        std::fs::write(&file, tiny_png([[1, 2, 3, 255]; 4])).unwrap();
        let path = file.to_string_lossy().into_owned();
        let rect = (1070, 0, 420, 360);
        let first = fingerprint_file(&path, rect, WallpaperPosition::Fill);
        assert!(first.is_some(), "the file exists so a fingerprint exists");
        let same = fingerprint_file(&path, rect, WallpaperPosition::Fill);
        assert_eq!(first, same, "nothing changed");

        // Force the mtime so a rewrite is observable at second resolution.
        let old = UNIX_EPOCH + Duration::from_secs(1_000_000);
        let handle = std::fs::OpenOptions::new()
            .append(true)
            .open(&file)
            .unwrap();
        handle
            .set_times(std::fs::FileTimes::new().set_modified(old))
            .unwrap();
        drop(handle);
        let retime = fingerprint_file(&path, rect, WallpaperPosition::Fill);
        assert_ne!(first, retime, "a new mtime is a new fingerprint");

        let moved = fingerprint_file(&path, (900, 0, 420, 360), WallpaperPosition::Fill);
        assert_ne!(first, moved, "a moved stage rect is a new fingerprint");

        let restyled = fingerprint_file(&path, rect, WallpaperPosition::Fit);
        assert_ne!(first, restyled, "a new placement is a new fingerprint");

        let vanished = fingerprint_file(
            &dir.join("missing.png").to_string_lossy(),
            rect,
            WallpaperPosition::Fill,
        );
        assert!(vanished.is_none(), "a vanished file has no fingerprint");

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_failed_build_still_records_the_fingerprint_it_tried() {
        // The poller compares fingerprints, not build results: a wallpaper
        // file that fails to decode must yield the same fingerprint on every
        // pass whether or not the build succeeded, or the poll would re-decode
        // the broken file every second forever.
        let dir = std::env::temp_dir().join(format!("rustedge-failbuild-{}", std::process::id()));
        std::fs::create_dir_all(&dir).ok();
        let file = dir.join("garbage.png");
        std::fs::write(&file, b"not an image at all").unwrap();
        let path = file.to_string_lossy().into_owned();
        let rect = (1070, 0, 420, 360);
        let first = fingerprint_file(&path, rect, WallpaperPosition::Fill);
        assert!(first.is_some());
        let again = fingerprint_file(&path, rect, WallpaperPosition::Fill);
        assert_eq!(first, again, "fingerprint stability across failures");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn build_pipeline_holds_shape_on_a_constant_crop() {
        // `build` reaches the wallpaper only through the real SPI path, which
        // a unit test cannot point at a temp file. The pure pipeline pieces
        // behind it get the same inputs here: constant gray must survive
        // saturation untouched, and the frame must carry the swap.
        let mut raw = gray(10, 42, 42);
        saturate(&mut raw, 1.15);
        assert_eq!(raw[0], 10, "constant gray survives the saturation pass");
        let frame = frame_from_rgba(42, 42, &raw).unwrap();
        assert_eq!(frame.buffer().width(), 42);
        assert_eq!(frame.buffer().height(), 42);
    }

    #[test]
    fn frame_from_rgba_swaps_to_bgra() {
        let frame = frame_from_rgba(1, 1, &[9, 8, 7, 255]).unwrap();
        // The typed slot reads [b, g, r] after the swap: blue=7 first.
        let pixel = frame.buffer().get_pixel(0, 0).0;
        assert_eq!(pixel[0], 7, "first slot is B after the swap");
        assert_eq!(pixel[2], 9, "third slot is R after the swap");
    }

    #[test]
    fn render_image_rejects_an_empty_frame() {
        assert!(render_image_rgba(0, 1, &[]).is_none());
        assert!(render_image_rgba(1, 0, &[]).is_none());
        assert!(render_image_rgba(1, 1, &[1, 2, 3, 4]).is_some());
    }

    #[test]
    fn the_crop_rect_is_signed_relative_to_the_window() {
        let r = crop_rect(52, 0, 568, 408, (100, 0), 1.0);
        assert!((r.x - -48.0).abs() < 1e-4);
        assert!((r.y - 0.0).abs() < 1e-4);
        assert!((r.width - 516.0).abs() < 1e-4);
        assert!((r.height - 408.0).abs() < 1e-4);
        // A window hanging 10 px off the left edge: the crop starts right of it.
        let r = crop_rect(0, 0, 458, 408, (-10, 0), 1.0);
        assert!((r.x - 10.0).abs() < 1e-4);
    }

    fn solid_rgba(width: usize, height: usize, rgba: [u8; 4]) -> Vec<u8> {
        let mut out = Vec::with_capacity(width * height * 4);
        for _ in 0..width * height {
            out.extend_from_slice(&rgba);
        }
        out
    }

    fn small_raw(crop: Rect, generation: u64) -> RawGlass {
        RawGlass {
            rgba: solid_rgba(4, 4, [40, 50, 60, 255]),
            width: 4,
            height: 4,
            crop,
            image_scale: 1.0,
            stage_width: 420.0,
            page: (1600.0, 900.0),
            luma: 0.4,
            generation,
            flat: OnceLock::new(),
        }
    }

    #[test]
    fn raw_glass_warp_carries_geometry_luma_and_generation() {
        let raw = small_raw(Rect { x: -2.0, y: -2.0, width: 8.0, height: 8.0 }, 7);
        let shape = GlassShape { width: 2.0, height: 2.0, radius: 1.0 };
        let backdrop = raw.warp(shape, None).unwrap();
        assert_eq!(backdrop.crop, raw.crop);
        assert_eq!(backdrop.shape, shape);
        assert_eq!(backdrop.generation, 7);
        assert!((backdrop.luma - 0.4).abs() < 1e-6);
        // The fallback twin is the untouched crop, not another warp: a stale
        // shape must paint the desktop, never a scaled ghost.
        let mut expected = raw.rgba.clone();
        for pixel in expected.chunks_exact_mut(4) {
            pixel.swap(0, 2); // the frame is BGRA
        }
        assert_eq!(
            backdrop.flat.as_bytes(0),
            Some(expected.as_slice()),
            "the fallback image must be the plain crop"
        );
        assert!(!Arc::ptr_eq(&backdrop.flat, &backdrop.image), "two images, one warp");
        let overridden = raw.warp(shape, Some(0.9)).unwrap();
        assert!((overridden.luma - 0.9).abs() < 1e-6);
    }

    #[test]
    fn same_geometry_ignores_pixels_luma_and_generation() {
        let crop = Rect { x: -2.0, y: -2.0, width: 8.0, height: 8.0 };
        let first = small_raw(crop, 1);
        let mut second = small_raw(crop, 9);
        second.luma = 0.9;
        if let Some(first_pixel) = second.rgba.first_mut() {
            *first_pixel = 255;
        }
        assert!(first.same_geometry(&second), "content and luma are not geometry");
        second.image_scale = 0.5;
        assert!(!first.same_geometry(&second), "a rescaled crop cannot stand in");
        second.image_scale = 1.0;
        second.crop = Rect { x: 0.0, ..crop };
        assert!(!first.same_geometry(&second), "a moved crop cannot stand in");
    }

    #[test]
    fn one_raw_builds_its_plain_texture_once() {
        let raw = small_raw(Rect { x: -2.0, y: -2.0, width: 8.0, height: 8.0 }, 1);
        let shape = GlassShape { width: 2.0, height: 2.0, radius: 1.0 };
        let first = raw.warp(shape, None).unwrap();
        let second = raw.warp(shape, None).unwrap();
        assert!(Arc::ptr_eq(&first.flat, &second.flat), "flat is per raw, not per warp");
        assert!(!Arc::ptr_eq(&first.image, &second.image), "each warp bakes its own image");
    }
