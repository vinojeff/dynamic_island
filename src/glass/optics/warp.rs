use super::blur::{blur, worker_count};
use super::sdf::{GlassShape, Rect, Shell, refraction_offset};

/// The shell rect inside one crop, in image pixels.
///
/// `stage_width` is the unclipped stage width in logical pixels — the same
/// measure `crop_rects` centers against — and `crop` is the crop rect
/// relative to the window's top-left, so a window hanging off the screen
/// yields a negative `shell.x`.
#[must_use]
pub fn shell_rect(stage_width: f32, shape: GlassShape, crop: Rect, image_scale: f32) -> Shell {
    let (shell, _) = crop_rects(stage_width, shape, crop);
    Shell {
        x: (shell.x - crop.x) * image_scale,
        y: (shell.y - crop.y) * image_scale,
        width: shape.width * image_scale,
        height: shape.height * image_scale,
        radius: shape.radius * image_scale,
    }
}

/// The shell rect and the crop's natural rect, in logical pixels relative to
/// the window's top-left. The shell's top sits on the window's top edge and
/// the shell is centered horizontally; `crop` is returned unchanged.
#[must_use]
pub fn crop_rects(stage_width: f32, shape: GlassShape, crop: Rect) -> (Rect, Rect) {
    let offset = (stage_width - shape.width) / 2.0;
    let shell = Rect { x: offset, y: 0.0, width: shape.width, height: shape.height };
    (shell, crop)
}

/// One CPU resampling pass: Gaussian-blur the whole crop (the reference blurs
/// after displacement), then bend the edge band along the SDF normal. The
/// rest of the blurred face is kept verbatim.
///
/// `shell` is in image pixels relative to the crop; `image_scale` is image
/// pixels per logical pixel; `page` is the logical desktop size the reference
/// multiplies its intensity by; `blur_sigma` is logical pixels. Returns `None`
/// when the buffer or the scale is unusable.
#[must_use]
#[allow(clippy::cast_precision_loss, reason = "pixel counts are far under f32's 24-bit mantissa")]
pub fn warp(
    src: &[u8],
    width: usize,
    height: usize,
    shell: Shell,
    image_scale: f32,
    page: (f32, f32),
    blur_sigma: f32,
) -> Option<Vec<u8>> {
    if width == 0 || height == 0 || src.len() != width * height * 4 {
        return None;
    }
    if !image_scale.is_finite() || image_scale <= 0.0 {
        return None;
    }
    let mut blurred = src.to_vec();
    blur(&mut blurred, width, height, blur_sigma * image_scale);
    let mut out = blurred.clone();
    let half = shell.half();
    if half.0 <= 0.0 || half.1 <= 0.0 {
        return Some(out);
    }
    let workers = worker_count(height);
    let rows_per = height.div_ceil(workers);
    let row_bytes = width * 4;
    if workers == 1 {
        warp_rows(&blurred, &mut out, width, height, 0, shell, image_scale, page);
    } else {
        let src: &[u8] = &blurred;
        std::thread::scope(|scope| {
            for (chunk, y0) in out
                .chunks_mut(rows_per * row_bytes)
                .zip((0..).step_by(rows_per))
            {
                scope.spawn(move || {
                    warp_rows(src, chunk, width, height, y0, shell, image_scale, page);
                });
            }
        });
    }
    Some(out)
}

/// Warps the rows in `dst`, whose first row is `y0` in the full image.
#[allow(
    clippy::too_many_arguments,
    clippy::cast_precision_loss,
    reason = "the optics need the full frame geometry; pixel counts fit f32"
)]
fn warp_rows(
    blurred: &[u8],
    dst: &mut [u8],
    width: usize,
    height: usize,
    y0: usize,
    shell: Shell,
    image_scale: f32,
    page: (f32, f32),
) {
    let half = shell.half();
    let inv = 1.0 / image_scale;
    let half_logical = (half.0 * inv, half.1 * inv);
    let radius = shell.radius * inv;
    // The shell's center, not its top-left: `local` is centre-relative.
    let center = (shell.x * inv + half_logical.0, shell.y * inv + half_logical.1);
    let page = (page.0.abs(), page.1.abs());
    for (row_index, row) in dst.chunks_exact_mut(width * 4).enumerate() {
        let y = y0 + row_index;
        for (x, chunk) in row.chunks_exact_mut(4).enumerate() {
            let px = x as f32 + 0.5;
            let py = y as f32 + 0.5;
            let local = (px * inv - center.0, py * inv - center.1);
            let Some((dx, dy)) = refraction_offset(local, half_logical, radius, page) else {
                continue;
            };
            let sample = sample_bilinear(
                blurred,
                width,
                height,
                px + dx * image_scale,
                py + dy * image_scale,
            );
            chunk.copy_from_slice(&sample);
        }
    }
}

/// Clamped bilinear RGBA sample.
#[allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "clamped coordinates index the crop; the result rounds back to 0..=255"
)]
pub(super) fn sample_bilinear(src: &[u8], width: usize, height: usize, x: f32, y: f32) -> [u8; 4] {
    let x = x.clamp(0.0, (width - 1) as f32);
    let y = y.clamp(0.0, (height - 1) as f32);
    let x0 = x.floor() as usize;
    let y0 = y.floor() as usize;
    let x1 = (x0 + 1).min(width - 1);
    let y1 = (y0 + 1).min(height - 1);
    let fx = x - x0 as f32;
    let fy = y - y0 as f32;
    let at = |px: usize, py: usize| {
        let base = (py * width + px) * 4;
        [
            f32::from(src.get(base).copied().unwrap_or(0)),
            f32::from(src.get(base + 1).copied().unwrap_or(0)),
            f32::from(src.get(base + 2).copied().unwrap_or(0)),
            f32::from(src.get(base + 3).copied().unwrap_or(0)),
        ]
    };
    let (tl, tr, bl, br) = (at(x0, y0), at(x1, y0), at(x0, y1), at(x1, y1));
    let corners = tl.iter().zip(tr.iter()).zip(bl.iter().zip(br.iter()));
    let mut out = [0u8; 4];
    for (slot, ((&tl, &tr), (&bl, &br))) in out.iter_mut().zip(corners) {
        let top = tl + (tr - tl) * fx;
        let bottom = bl + (br - bl) * fx;
        let value = top + (bottom - top) * fy;
        *slot = value.round().clamp(0.0, 255.0) as u8;
    }
    out
}
