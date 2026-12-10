#![allow(clippy::unwrap_used, reason = "tests assert the precondition themselves")]

    use super::*;

    /// The crate root, so the GPU entry reads the way the brief writes it.
    #[allow(unused_imports, reason = "only the GPU tests reach for it")]
    use crate::glass;
    use crate::glass::gpu::WarpBackend;

    const HALF: (f32, f32) = (210.0, 144.0); // the 420x288 card
    const RADIUS: f32 = 24.0;

    fn near(a: f32, b: f32) {
        assert!((a - b).abs() < 1e-3, "{a} != {b}");
    }

    #[test]
    fn the_shape_takes_only_morph_geometry() {
        let morph = rustedge::island::Morph {
            width: 320.0,
            height: 56.0,
            radius: 28.0,
            shadow: 12.0,
            detail: 0.5,
        };
        let shape = GlassShape::from(morph);
        near(shape.width, 320.0);
        near(shape.height, 56.0);
        near(shape.radius, 28.0);
    }

    #[test]
    fn sdf_is_zero_on_the_edge_negative_inside_positive_outside() {
        near(sd_round_rect((0.0, -144.0), HALF, RADIUS), 0.0);
        near(sd_round_rect((210.0, 0.0), HALF, RADIUS), 0.0);
        assert!(sd_round_rect((0.0, -100.0), HALF, RADIUS) < 0.0);
        assert!(sd_round_rect((0.0, -200.0), HALF, RADIUS) > 0.0);
    }

    #[test]
    fn sdf_corner_distance_is_radial_from_the_corner_center() {
        let s = std::f32::consts::FRAC_1_SQRT_2;
        let cx = HALF.0 - RADIUS;
        let cy = HALF.1 - RADIUS;
        let on_arc = (cx + RADIUS * s, -(cy + RADIUS * s));
        assert!(sd_round_rect(on_arc, HALF, RADIUS).abs() < 1e-3);
        let out = (on_arc.0 + 8.0 * s, on_arc.1 - 8.0 * s);
        near(sd_round_rect(out, HALF, RADIUS), 8.0);
    }

    #[test]
    fn normals_point_straight_out_on_edges_and_diagonally_at_corners() {
        let s = std::f32::consts::FRAC_1_SQRT_2;
        let top = sdf_normal((0.0, -144.0), HALF, RADIUS).unwrap();
        near(top.0, 0.0);
        near(top.1, -1.0);
        let right = sdf_normal((210.0, 0.0), HALF, RADIUS).unwrap();
        near(right.0, 1.0);
        near(right.1, 0.0);
        let cx = HALF.0 - RADIUS;
        let cy = HALF.1 - RADIUS;
        let corner = sdf_normal((cx + RADIUS * s, -(cy + RADIUS * s)), HALF, RADIUS).unwrap();
        near(corner.0, s);
        near(corner.1, -s);
    }

    #[test]
    fn the_top_tangent_keeps_a_vertical_normal() {
        // Regression: the old radial lens tilted this point ~52°.
        let tangent = sdf_normal((HALF.0 - RADIUS, -HALF.1), HALF, RADIUS).unwrap();
        let tilt = tangent.0.abs().atan2(tangent.1.abs()).to_degrees();
        assert!(tilt < 5.0, "tangent normal tilted {tilt}° from vertical");
    }

    #[test]
    fn a_thin_capsule_medial_axis_has_no_normal() {
        let half = (160.0, 6.0);
        assert!(sdf_normal((0.0, 0.0), half, 6.0).is_none());
    }

    fn card_shell_offset(p: (f32, f32), page: (f32, f32)) -> Option<(f32, f32)> {
        refraction_offset(p, HALF, RADIUS, page)
    }

    #[test]
    fn the_top_edge_pulls_up_by_the_page_height() {
        let (dx, dy) = card_shell_offset((0.0, -HALF.1), (1600.0, 900.0)).unwrap();
        near(dx, 0.0);
        near(dy, -(EDGE_INTENSITY * 900.0));
    }

    #[test]
    fn the_side_edges_pull_by_the_page_width() {
        let (dx, dy) = card_shell_offset((-HALF.0, 0.0), (1600.0, 900.0)).unwrap();
        near(dx, -(EDGE_INTENSITY * 1600.0));
        near(dy, 0.0);
        let (dx, dy) = card_shell_offset((HALF.0, 0.0), (1600.0, 900.0)).unwrap();
        near(dx, EDGE_INTENSITY * 1600.0);
        near(dy, 0.0);
    }

    #[test]
    fn a_zero_rim_gain_turns_the_ripple_off() {
        // The reference weights the ripple by the rim layer, so at the target
        // settings (Rim 0.000) the tangential term must vanish and the side
        // edge pulls straight out.
        assert!(RIM_INTENSITY.abs() < f32::EPSILON);
        let page = (1600.0, 900.0);
        let (dx, dy) = card_shell_offset((-HALF.0, 0.0), page).unwrap();
        assert!(dx.abs() > 1.0, "the edge still pulls");
        near(dy, 0.0);
    }

    #[test]
    fn the_edge_layer_falls_off_by_one_e_fold_every_edge_distance() {
        let page = (1000.0, 1000.0);
        let edge = card_shell_offset((0.0, -HALF.1), page).unwrap().1;
        let one = card_shell_offset((0.0, -HALF.1 + 1.0 / EDGE_DISTANCE), page).unwrap().1;
        assert!(one.abs() < edge.abs());
        near(one / edge, (-1.0f32).exp());
    }

    #[test]
    fn the_45_degree_corner_pushes_along_the_normal_and_is_boosted() {
        let page = (1600.0, 900.0);
        let s = std::f32::consts::FRAC_1_SQRT_2;
        let cx = HALF.0 - RADIUS;
        let cy = HALF.1 - RADIUS;
        let p = (-(cx + RADIUS * s), -(cy + RADIUS * s));
        let (dx, dy) = card_shell_offset(p, page).unwrap();
        // The reference adds the same intensity to page UV, so undo the
        // per-axis page scale before checking the direction.
        near(dx / page.0, dy / page.1);
        assert!(dx / page.0 < 0.0);
        // The corner term adds to the plain edge push.
        let magnitude = (dx / page.0).hypot(dy / page.1);
        assert!(magnitude > EDGE_INTENSITY, "corner boost is missing");
    }

    #[test]
    fn the_center_and_the_far_field_are_copies() {
        let page = (1600.0, 900.0);
        assert!(card_shell_offset((0.0, 0.0), page).is_none());
        let beyond = -HALF.1 + REFRACTION_SPAN + 0.5;
        assert!(card_shell_offset((0.0, beyond), page).is_none());
        assert!(card_shell_offset((0.0, -HALF.1 - 10.0), page).is_none());
    }

    #[test]
    fn a_wider_page_pulls_farther() {
        let narrow = card_shell_offset((-HALF.0, 0.0), (800.0, 900.0)).unwrap();
        let wide = card_shell_offset((-HALF.0, 0.0), (1600.0, 900.0)).unwrap();
        near(wide.0, narrow.0 * 2.0);
    }

    #[test]
    fn crop_rects_centers_the_shell_and_returns_the_natural_crop() {
        let shape = GlassShape { width: 420.0, height: 288.0, radius: 24.0 };
        let crop = Rect { x: -48.0, y: 0.0, width: 516.0, height: 456.0 };
        let (shell, natural) = crop_rects(420.0, shape, crop);
        near(shell.x, 0.0);
        near(shell.y, 0.0);
        near(natural.width, 516.0);
        let capsule = GlassShape { width: 320.0, height: 56.0, radius: 28.0 };
        let (shell, _) = crop_rects(420.0, capsule, crop);
        near(shell.x, 50.0);
    }

    #[test]
    fn shell_rect_centers_the_card_and_offsets_the_capsule() {
        let crop = Rect { x: -48.0, y: 0.0, width: 516.0, height: 456.0 };
        let card = GlassShape { width: 420.0, height: 288.0, radius: 24.0 };
        let shell = shell_rect(420.0, card, crop, 1.0);
        near(shell.x, 48.0);
        near(shell.y, 0.0);
        near(shell.width, 420.0);
        near(shell.radius, 24.0);
        let capsule = GlassShape { width: 320.0, height: 56.0, radius: 28.0 };
        let shell = shell_rect(420.0, capsule, crop, 1.25);
        near(shell.x, (50.0 + 48.0) * 1.25);
        near(shell.width, 400.0);
    }

    #[test]
    fn an_offscreen_window_shifts_the_shell_negative() {
        let crop = Rect { x: 10.0, y: 0.0, width: 458.0, height: 408.0 };
        let card = GlassShape { width: 420.0, height: 288.0, radius: 24.0 };
        let shell = shell_rect(420.0, card, crop, 1.0);
        near(shell.x, -10.0);
        near(shell.y, 0.0);
    }

    #[test]
    fn a_sub_pixel_shape_difference_still_matches_the_warp() {
        let card = GlassShape { width: 420.0, height: 288.0, radius: 24.0 };
        assert!(same_shape(card, card));
        let nudged = GlassShape { width: 420.4, height: 288.0, radius: 24.0 };
        assert!(same_shape(card, nudged), "a fraction of a pixel is invisible");
        let moved = GlassShape { width: 424.0, height: 288.0, radius: 24.0 };
        assert!(!same_shape(card, moved), "4px moves the baked bands");
        assert!(!same_shape(GlassShape::ZERO, card), "no warp never matches");
    }

    fn solid(width: usize, height: usize, rgba: [u8; 4]) -> Vec<u8> {
        let mut out = Vec::with_capacity(width * height * 4);
        for _ in 0..width * height {
            out.extend_from_slice(&rgba);
        }
        out
    }

    fn pixel(buf: &[u8], width: usize, x: usize, y: usize) -> [u8; 4] {
        let base = (y * width + x) * 4;
        [
            buf.get(base).copied().unwrap_or(0),
            buf.get(base + 1).copied().unwrap_or(0),
            buf.get(base + 2).copied().unwrap_or(0),
            buf.get(base + 3).copied().unwrap_or(0),
        ]
    }

    fn test_shell() -> Shell {
        Shell { x: 20.0, y: 20.0, width: 80.0, height: 80.0, radius: 18.0 }
    }

    const TEST_PAGE: (f32, f32) = (400.0, 400.0);

    #[test]
    fn warp_keeps_the_center_and_the_margin_untouched() {
        let src = solid(120, 120, [10, 20, 30, 255]);
        let out = warp(&src, 120, 120, test_shell(), 1.0, TEST_PAGE, 0.0).unwrap();
        assert_eq!(pixel(&out, 120, 60, 60), [10, 20, 30, 255]);
        assert_eq!(pixel(&out, 120, 2, 2), [10, 20, 30, 255]);
    }

    #[test]
    fn warp_pulls_the_top_edge_from_above() {
        let mut src = solid(120, 120, [0, 0, 255, 255]);
        for row in src.chunks_exact_mut(120 * 4).take(20) {
            for chunk in row.chunks_exact_mut(4) {
                if let [r, _g, b, _a] = chunk {
                    *r = 255;
                    *b = 0;
                }
            }
        }
        let out = warp(&src, 120, 120, test_shell(), 1.0, TEST_PAGE, 0.0).unwrap();
        let edge = pixel(&out, 120, 60, 20);
        assert!(edge[0] > 200, "the top edge must sample the red margin: {edge:?}");
        assert!(edge[2] < 100, "the top edge must not stay blue: {edge:?}");
    }

    #[test]
    fn warp_pulls_the_left_edge_from_the_left() {
        let mut src = solid(120, 120, [0, 0, 255, 255]);
        for (index, chunk) in src.chunks_exact_mut(4).enumerate() {
            if index % 120 < 20 {
                if let [r, _g, b, _a] = chunk {
                    *r = 255;
                    *b = 0;
                }
            }
        }
        let out = warp(&src, 120, 120, test_shell(), 1.0, TEST_PAGE, 0.0).unwrap();
        let edge = pixel(&out, 120, 20, 60);
        assert!(edge[0] > 200, "the left edge must sample the red margin: {edge:?}");
        assert!(edge[2] < 100, "the left edge must not stay blue: {edge:?}");
    }

    #[test]
    fn warp_clamps_at_the_crop_edge_instead_of_reading_out_of_bounds() {
        // The shell sits flush against the crop's top, the screen-top case.
        let shell = Shell { x: 0.0, y: 0.0, width: 80.0, height: 80.0, radius: 18.0 };
        let mut src = solid(100, 100, [0, 0, 255, 255]);
        for chunk in src.chunks_exact_mut(4).take(100 * 10) {
            if let [r, _g, b, _a] = chunk {
                *r = 255;
                *b = 0;
            }
        }
        let out = warp(&src, 100, 100, shell, 1.0, TEST_PAGE, 0.0).unwrap();
        assert_eq!(pixel(&out, 100, 40, 0), [255, 0, 0, 255]);
    }

    #[test]
    fn warp_preserves_alpha() {
        let src = solid(120, 120, [10, 20, 30, 0]);
        let out = warp(&src, 120, 120, test_shell(), 1.0, TEST_PAGE, 0.0).unwrap();
        assert_eq!(pixel(&out, 120, 60, 60)[3], 0);
        assert_eq!(pixel(&out, 120, 60, 20)[3], 0);
    }

    #[test]
    fn warp_scales_the_pull_with_the_image_scale() {
        // Same logical geometry at 2x: the crop is twice the pixels, so the
        // displacement in image pixels must double as well.
        let shell = Shell { x: 40.0, y: 40.0, width: 160.0, height: 160.0, radius: 36.0 };
        let mut src = solid(240, 240, [0, 0, 255, 255]);
        for row in src.chunks_exact_mut(240 * 4).take(40) {
            for chunk in row.chunks_exact_mut(4) {
                if let [r, _g, b, _a] = chunk {
                    *r = 255;
                    *b = 0;
                }
            }
        }
        let out = warp(&src, 240, 240, shell, 2.0, TEST_PAGE, 0.0).unwrap();
        assert_eq!(pixel(&out, 240, 120, 40), [255, 0, 0, 255]);
    }

    #[test]
    fn warp_rejects_a_size_mismatch_or_a_bad_scale() {
        assert!(warp(&[0, 0, 0, 0], 2, 2, test_shell(), 1.0, TEST_PAGE, 0.0).is_none());
        let src = solid(120, 120, [1, 2, 3, 255]);
        assert!(warp(&src, 120, 120, test_shell(), 0.0, TEST_PAGE, 0.0).is_none());
    }

    #[test]
    fn blur_keeps_a_uniform_face_and_dimensions() {
        let mut buf = solid(10, 8, [40, 60, 80, 255]);
        blur(&mut buf, 10, 8, 0.5);
        assert_eq!(buf, solid(10, 8, [40, 60, 80, 255]));
    }

    #[test]
    fn blur_softens_a_hard_step_without_touching_the_far_field() {
        let mut buf = Vec::with_capacity(20 * 20 * 4);
        for _y in 0..20 {
            for x in 0..20 {
                let value = if x < 10 { 0 } else { 255 };
                buf.extend_from_slice(&[value, value, value, 255]);
            }
        }
        blur(&mut buf, 20, 20, 2.0);
        let left = pixel(&buf, 20, 1, 10)[0];
        let right = pixel(&buf, 20, 18, 10)[0];
        assert!(left < 10, "the far field keeps black: {left}");
        assert!(right > 245, "the far field keeps white: {right}");
        let at_edge = pixel(&buf, 20, 10, 10)[0];
        assert!(
            (140..=170).contains(&at_edge),
            "the step must soften toward the middle: {at_edge}"
        );
        let mut previous = pixel(&buf, 20, 4, 10)[0];
        for x in 5..16 {
            let value = pixel(&buf, 20, x, 10)[0];
            assert!(value >= previous, "the ramp must be monotone at x={x}");
            previous = value;
        }
    }

    #[test]
    fn blur_ignores_a_zero_sigma_and_a_size_mismatch() {
        let mut buf = solid(4, 4, [9, 9, 9, 255]);
        let copy = buf.clone();
        blur(&mut buf, 4, 4, 0.0);
        assert_eq!(buf, copy);
        let mut short = vec![0u8; 3];
        blur(&mut short, 4, 4, 1.0);
        assert_eq!(short, vec![0u8; 3]);
    }

    /// The pre-change per-pixel division, kept as an oracle for the reciprocal
    /// path. Written as a different code shape on purpose: if the two agree,
    /// the shift is exact and the row chunking changed nothing.
    #[allow(
        clippy::indexing_slicing,
        clippy::cast_possible_truncation,
        clippy::cast_possible_wrap,
        clippy::cast_sign_loss,
        reason = "a fixed-size test frame; the offsets are a few pixels"
    )]
    fn reference_pass(
        src: &[u8],
        dst: &mut [u8],
        width: usize,
        height: usize,
        kernel: &[u32],
        total: u32,
        horizontal: bool,
    ) {
        let radius = kernel.len() / 2;
        let (lines, line_len) = if horizontal { (height, width) } else { (width, height) };
        let last = line_len.saturating_sub(1) as i64;
        for line in 0..lines {
            for index in 0..line_len {
                let mut sums = [0u32; 4];
                for (tap, weight) in kernel.iter().enumerate() {
                    let offset = tap as i64 - radius as i64;
                    let pos = (index as i64 + offset).clamp(0, last) as usize;
                    let (x, y) = if horizontal { (pos, line) } else { (line, pos) };
                    let base = (y * width + x) * 4;
                    for (sum, value) in sums.iter_mut().zip(&src[base..base + 4]) {
                        *sum += weight * u32::from(*value);
                    }
                }
                let out_base = if horizontal {
                    (line * width + index) * 4
                } else {
                    (index * width + line) * 4
                };
                for (channel, sum) in dst[out_base..out_base + 4].iter_mut().zip(sums) {
                    *channel = ((sum + total / 2) / total) as u8;
                }
            }
        }
    }

    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_precision_loss,
        clippy::cast_sign_loss,
        reason = "the kernel weights are small and non-negative"
    )]
    fn reference_blur(rgba: &[u8], width: usize, height: usize, sigma: f32) -> Vec<u8> {
        let sigma = sigma.min(8.0);
        let radius = (sigma * 3.0).ceil() as i64;
        let denom = 2.0 * sigma * sigma;
        let mut kernel = Vec::new();
        for step in -radius..=radius {
            let distance = step as f32;
            let weight = (-(distance * distance) / denom).exp();
            kernel.push((weight * 16_384.0).round() as u32);
        }
        let total: u32 = kernel.iter().sum();
        let mut out = rgba.to_vec();
        let mut temp = vec![0u8; rgba.len()];
        reference_pass(rgba, &mut temp, width, height, &kernel, total, true);
        reference_pass(&temp, &mut out, width, height, &kernel, total, false);
        out
    }

    #[allow(clippy::cast_possible_truncation, reason = "the modulo keeps the value in u8")]
    fn noisy(width: usize, height: usize) -> Vec<u8> {
        let mut out = Vec::with_capacity(width * height * 4);
        for y in 0..height {
            for x in 0..width {
                out.extend_from_slice(&[
                    (x * 7 % 256) as u8,
                    (y * 11 % 256) as u8,
                    ((x + y) * 3 % 256) as u8,
                    255,
                ]);
            }
        }
        out
    }

    #[test]
    fn blur_through_a_reciprocal_and_row_chunks_matches_the_division_oracle() {
        let (width, height) = (160, 120);
        let src = noisy(width, height);
        let mut actual = src.clone();
        blur(&mut actual, width, height, 1.5);
        let expected = reference_blur(&src, width, height, 1.5);
        assert_eq!(actual, expected, "the reciprocal shift must equal the division");
    }

    #[test]
    #[allow(clippy::cast_precision_loss, reason = "a 160x120 test frame fits f32")]
    fn warp_through_row_chunks_matches_the_serial_loop() {
        let (width, height) = (160, 120);
        let src = noisy(width, height);
        let shell = Shell { x: 10.0, y: 6.0, width: 140.0, height: 108.0, radius: 20.0 };
        let actual = warp(&src, width, height, shell, 1.0, TEST_PAGE, 1.0).unwrap();

        // The serial reference: the same optics, one pixel at a time.
        let blurred = reference_blur(&src, width, height, 1.0);
        let mut expected = blurred.clone();
        let half = shell.half();
        let radius = shell.radius;
        let center = (shell.x + half.0, shell.y + half.1);
        for (y, row) in expected.chunks_exact_mut(width * 4).enumerate() {
            for (x, chunk) in row.chunks_exact_mut(4).enumerate() {
                let px = x as f32 + 0.5;
                let py = y as f32 + 0.5;
                let local = (px - center.0, py - center.1);
                let Some((dx, dy)) = refraction_offset(local, half, radius, TEST_PAGE) else {
                    continue;
                };
                let sample = sample_bilinear(&blurred, width, height, px + dx, py + dy);
                chunk.copy_from_slice(&sample);
            }
        }
        assert_eq!(actual, expected, "row chunks must not shift a sample");
    }

    /// An RGBA8 crop whose channels change across the whole frame, so a blur
    /// or a resample that is off by a texel shows up instead of hiding in a
    /// flat colour.
    #[allow(
        clippy::cast_possible_truncation,
        reason = "the channel value is divided into 0..=255 by construction"
    )]
    fn gradient(width: usize, height: usize) -> Vec<u8> {
        let x_span = u32::try_from(width).unwrap_or(1).max(1);
        let y_span = u32::try_from(height).unwrap_or(1).max(1);
        let mut out = Vec::with_capacity(width * height * 4);
        for y in 0..height {
            for x in 0..width {
                let x = u32::try_from(x).unwrap_or(0);
                let y = u32::try_from(y).unwrap_or(0);
                out.extend_from_slice(&[
                    (x * 255 / x_span) as u8,
                    (y * 255 / y_span) as u8,
                    ((x + y) * 255 / (x_span + y_span)) as u8,
                    255,
                ]);
            }
        }
        out
    }

    /// A 64x40 card crop: a gradient face under a bright, non-zero rim, so the
    /// edge band has real contrast to bend.
    fn solid_card_fixture() -> Vec<u8> {
        let mut out = gradient(64, 40);
        for (index, pixel) in out.chunks_exact_mut(4).enumerate() {
            let (x, y) = (index % 64, index / 64);
            if x < 3 || y < 3 || x >= 61 || y >= 37 {
                pixel.copy_from_slice(&[240, 240, 240, 255]);
            }
        }
        out
    }

    /// A 96x48 crop the inset capsule shell does not fill.
    fn gradient_fixture() -> Vec<u8> {
        gradient(96, 48)
    }

    /// A 64x40 crop with two hard one-texel vertical lines under the card's
    /// refraction band.
    ///
    /// A smooth gradient hides a half-texel registration error inside the
    /// tolerance; a one-pixel step does not. The lines sit at odd x, so they
    /// fall between texel centres rather than on them.
    fn hard_edge_fixture() -> Vec<u8> {
        const LINES: [usize; 2] = [13, 45];
        let (width, height) = (64_usize, 40_usize);
        let mut out = vec![0_u8; width * height * 4];
        for (index, pixel) in out.chunks_exact_mut(4).enumerate() {
            let value = if LINES.contains(&(index % width)) { 255 } else { 0 };
            pixel.copy_from_slice(&[value, value, value, 255]);
        }
        out
    }

    #[allow(clippy::cast_precision_loss, reason = "channel differences fit f32")]
    fn mean_abs(left: &[u8], right: &[u8]) -> f32 {
        let (sum, count) = left
            .iter()
            .zip(right)
            .fold((0u64, 0u64), |(sum, count), (&a, &b)| {
                (sum + u64::from(a.abs_diff(b)), count + 1)
            });
        if count == 0 {
            return 0.0;
        }
        sum as f32 / count as f32
    }

    fn max_abs(left: &[u8], right: &[u8]) -> u8 {
        left.iter()
            .zip(right)
            .map(|(&a, &b)| a.abs_diff(b))
            .max()
            .unwrap_or(0)
    }

    /// Whether this machine can bring up the warp device at all. A machine
    /// without one skips the pixel comparisons instead of failing them, but says
    /// so: a silent return would make a green run indistinguishable from a run
    /// that compared nothing.
    fn gpu_warp_available(test: &str) -> bool {
        if glass::gpu::Device::get().is_some() {
            return true;
        }
        eprintln!("GPU warp skipped: {test} needs a D3D11 device and this machine has none");
        false
    }

    #[test]
    fn gpu_warp_matches_cpu_on_a_card() {
        if !gpu_warp_available("gpu_warp_matches_cpu_on_a_card") {
            return;
        }
        let src = solid_card_fixture(); // 64x40 RGBA8, non-zero edge pixels
        let shell = Shell { x: 0.0, y: 0.0, width: 64.0, height: 40.0, radius: 12.0 };
        let cpu = warp(&src, 64, 40, shell, 1.0, (1920.0, 1080.0), 0.5).unwrap();
        let gpu = glass::gpu::warp_rgba(&src, 64, 40, shell, 1.0, (1920.0, 1080.0), 0.5)
            .unwrap();
        assert_eq!(gpu.len(), cpu.len());
        assert!(mean_abs(&gpu, &cpu) <= 2.0, "mean {}", mean_abs(&gpu, &cpu));
        assert!(max_abs(&gpu, &cpu) <= 8);
    }

    /// The `Cpu` backend is the oracle and nothing else: same bytes, not a
    /// second implementation that merely agrees to within a tolerance.
    #[test]
    fn cpu_backend_matches_optics_warp() {
        let src = solid_card_fixture();
        let shell = Shell { x: 0.0, y: 0.0, width: 64.0, height: 40.0, radius: 12.0 };
        let via = glass::gpu::warp_with(
            &src,
            64,
            40,
            shell,
            1.0,
            (1920.0, 1080.0),
            0.5,
            WarpBackend::Cpu,
        )
        .unwrap();
        let direct = warp(&src, 64, 40, shell, 1.0, (1920.0, 1080.0), 0.5).unwrap();
        assert_eq!(via, direct);
    }

    /// A GPU that cannot answer must not cost the backdrop: the `Gpu` backend
    /// falls back to the oracle, so a machine without a usable device, or one
    /// whose device was removed, still paints glass.
    #[test]
    fn gpu_backend_still_answers_when_the_gpu_cannot() {
        let src = solid_card_fixture();
        let shell = Shell { x: 0.0, y: 0.0, width: 64.0, height: 40.0, radius: 12.0 };
        let direct = warp(&src, 64, 40, shell, 1.0, (1920.0, 1080.0), 0.5).unwrap();
        let via = glass::gpu::warp_with(
            &src,
            64,
            40,
            shell,
            1.0,
            (1920.0, 1080.0),
            0.5,
            WarpBackend::Gpu,
        )
        .unwrap();
        assert_eq!(via.len(), direct.len());
        if glass::gpu::Device::get().is_none() {
            assert_eq!(via, direct, "without a device the GPU backend is the oracle");
        }
        assert!(mean_abs(&via, &direct) <= 2.0, "mean {}", mean_abs(&via, &direct));
    }

    #[test]
    fn gpu_warp_matches_cpu_on_an_inset_capsule() {
        if !gpu_warp_available("gpu_warp_matches_cpu_on_an_inset_capsule") {
            return;
        }
        let src = gradient_fixture(); // 96x48
        let shell = Shell { x: 16.0, y: 8.0, width: 64.0, height: 32.0, radius: 16.0 };
        let cpu = warp(&src, 96, 48, shell, 2.0, (2560.0, 1440.0), 0.5).unwrap();
        let gpu = glass::gpu::warp_rgba(&src, 96, 48, shell, 2.0, (2560.0, 1440.0), 0.5).unwrap();
        assert!(mean_abs(&gpu, &cpu) <= 2.0);
        assert!(max_abs(&gpu, &cpu) <= 8);
    }

    /// The half-texel registration has to hold where the refraction field has
    /// a hard step in it, not only under a smooth gradient. A one-texel line
    /// bent by the card's band is the fixture; the same tolerance applies, so a
    /// half-texel shift of the resample shows up as a failure instead of hiding
    /// inside the mean.
    #[test]
    fn gpu_warp_matches_cpu_on_a_hard_edge() {
        if !gpu_warp_available("gpu_warp_matches_cpu_on_a_hard_edge") {
            return;
        }
        let src = hard_edge_fixture(); // 64x40, one-texel lines at x = 13 and 45
        let shell = Shell { x: 0.0, y: 0.0, width: 64.0, height: 40.0, radius: 12.0 };
        let cpu = warp(&src, 64, 40, shell, 1.0, (1920.0, 1080.0), 0.5).unwrap();
        let gpu = glass::gpu::warp_rgba(&src, 64, 40, shell, 1.0, (1920.0, 1080.0), 0.5).unwrap();
        assert_eq!(gpu.len(), cpu.len());
        assert!(mean_abs(&gpu, &cpu) <= 2.0, "mean {}", mean_abs(&gpu, &cpu));
        assert!(max_abs(&gpu, &cpu) <= 8, "max {}", max_abs(&gpu, &cpu));
    }

    #[test]
    fn gpu_warp_resize_does_not_keep_stale_texels() {
        if !gpu_warp_available("gpu_warp_resize_does_not_keep_stale_texels") {
            return;
        }
        // Small, then larger, then small again: the last frame must rebuild
        // from its own crop rather than keep the larger frame's texels.
        let small = gradient(48, 32);
        let large = gradient(128, 72);
        let small_shell = Shell { x: 4.0, y: 4.0, width: 40.0, height: 24.0, radius: 8.0 };
        let large_shell = Shell { x: 8.0, y: 6.0, width: 112.0, height: 60.0, radius: 16.0 };
        let page = (1280.0, 800.0);

        let first = glass::gpu::warp_rgba(&small, 48, 32, small_shell, 1.0, page, 0.5).unwrap();
        let bigger = glass::gpu::warp_rgba(&large, 128, 72, large_shell, 1.0, page, 0.5).unwrap();
        let again = glass::gpu::warp_rgba(&small, 48, 32, small_shell, 1.0, page, 0.5).unwrap();

        assert_eq!(bigger.len(), 128 * 72 * 4);
        let cpu = warp(&small, 48, 32, small_shell, 1.0, page, 0.5).unwrap();
        assert_eq!(again.len(), cpu.len());
        assert!(mean_abs(&again, &cpu) <= 2.0, "mean {}", mean_abs(&again, &cpu));
        assert!(max_abs(&again, &cpu) <= 8);
        assert_eq!(first, again, "the cached textures kept the larger crop's texels");
    }