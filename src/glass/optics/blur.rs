/// Gaussian blur of an RGBA buffer in place.
///
/// Separable and normalized; `sigma` is in image pixels. A gaussian this
/// narrow is what keeps the reference's face crisp while the edge band is
/// heavily displaced.
#[allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_possible_wrap,
    reason = "the kernel is at most 49 taps and pixel counts are far under \
              f32's 24-bit mantissa"
)]
pub fn blur(rgba: &mut [u8], width: usize, height: usize, sigma: f32) {
    const SCALE: u32 = 1 << 14;
    if width == 0 || height == 0 || rgba.len() != width * height * 4 {
        return;
    }
    if !sigma.is_finite() || sigma <= 0.0 {
        return;
    }
    // Beyond sigma 8 the reference's 13x13 kernel has already saturated;
    // capping keeps the tap count (and this loop) bounded.
    let sigma = sigma.min(8.0);
    let radius = (sigma * 3.0).ceil() as usize;
    if radius == 0 {
        return;
    }
    let denom = 2.0 * sigma * sigma;
    let mut kernel = Vec::with_capacity(radius * 2 + 1);
    for step in -(radius as i64)..=(radius as i64) {
        let distance = step as f32;
        let weight = (-(distance * distance) / denom).exp();
        kernel.push((weight * SCALE as f32).round() as u32);
    }
    let total: u32 = kernel.iter().sum();
    if total == 0 {
        return;
    }
    let mut temp = vec![0u8; rgba.len()];
    blur_pass(rgba, &mut temp, width, height, &kernel, total, true);
    blur_pass(&temp, rgba, width, height, &kernel, total, false);
}

/// How many row chunks to split an image into.
///
/// Threading only pays for itself on a full-size crop; a small buffer (a test,
/// or the tucked line) stays on one thread.
pub(super) fn worker_count(rows: usize) -> usize {
    const MIN_ROWS_PER_WORKER: usize = 32;
    if rows < 2 * MIN_ROWS_PER_WORKER {
        return 1;
    }
    let cpus = std::thread::available_parallelism().map_or(1, std::num::NonZeroUsize::get);
    cpus.min(8).min(rows / MIN_ROWS_PER_WORKER).max(1)
}

/// Rounded division by the kernel total, via a reciprocal multiply-shift.
///
/// `(sum + total/2) / total` costs one integer division per channel per pixel
/// — millions on a live crop, and the blur was the bulk of a warp. `recip` is
/// `ceil(2^48 / total)`. The kernel always contains its 16384-weight centre
/// tap, so `total >= 16384`, `recip <= 2^34`, and `sum < 255.5 * total < 2^28`
/// keep the product inside `u64`. The rounding error is `sum * e / 2^48` with
/// `e < total <= 802816`, which stays below 1, so the shift is exact.
#[inline]
#[allow(clippy::cast_possible_truncation, reason = "the quotient is at most 255")]
fn div_round(sum: u32, total: u32, recip: u64) -> u8 {
    let rounded = u64::from(sum) + u64::from(total / 2);
    ((rounded * recip) >> 48) as u8
}

/// One separable pass: `horizontal` scans rows, else columns.
///
/// Both orientations produce one output row at a time, so the pass is split
/// into row chunks that threads can own outright. The vertical pass walks tap
/// rows contiguously, which also stops the old column-strided reads.
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss,
    reason = "the tap weight times u8 stays in u32; offsets are a few pixels"
)]
fn blur_pass(
    src: &[u8],
    dst: &mut [u8],
    width: usize,
    height: usize,
    kernel: &[u32],
    total: u32,
    horizontal: bool,
) {
    let recip = (1u64 << 48).div_ceil(u64::from(total));
    let workers = worker_count(height);
    let rows_per = height.div_ceil(workers);
    let row_bytes = width * 4;
    if workers == 1 {
        blur_rows(src, dst, width, height, 0, kernel, total, recip, horizontal);
        return;
    }
    std::thread::scope(|scope| {
        for (chunk, y0) in dst
            .chunks_mut(rows_per * row_bytes)
            .zip((0..).step_by(rows_per))
        {
            scope.spawn(move || {
                blur_rows(src, chunk, width, height, y0, kernel, total, recip, horizontal);
            });
        }
    });
}

#[allow(
    clippy::too_many_arguments,
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss,
    reason = "the row needs the full frame geometry; the tap weight times u8 \
              stays in u32 and offsets are a few pixels"
)]
fn blur_rows(
    src: &[u8],
    dst: &mut [u8],
    width: usize,
    height: usize,
    y0: usize,
    kernel: &[u32],
    total: u32,
    recip: u64,
    horizontal: bool,
) {
    let radius = kernel.len() / 2;
    let last_x = width.saturating_sub(1) as i64;
    let last_y = height.saturating_sub(1) as i64;
    if horizontal {
        for (row_index, row) in dst.chunks_exact_mut(width * 4).enumerate() {
            let y = y0 + row_index;
            for (x, pixel) in row.chunks_exact_mut(4).enumerate() {
                let mut sums = [0u32; 4];
                for (tap, weight) in kernel.iter().enumerate() {
                    let offset = tap as i64 - radius as i64;
                    let sx = (x as i64 + offset).clamp(0, last_x) as usize;
                    let base = (y * width + sx) * 4;
                    if let Some(src_pixel) = src.get(base..base + 4) {
                        for (sum, value) in sums.iter_mut().zip(src_pixel) {
                            *sum += weight * u32::from(*value);
                        }
                    }
                }
                for (channel, sum) in pixel.iter_mut().zip(sums) {
                    *channel = div_round(sum, total, recip);
                }
            }
        }
    } else {
        let mut sums = vec![[0u32; 4]; width];
        for (row_index, row) in dst.chunks_exact_mut(width * 4).enumerate() {
            let y = y0 + row_index;
            sums.fill([0u32; 4]);
            for (tap, weight) in kernel.iter().enumerate() {
                let offset = tap as i64 - radius as i64;
                let sy = (y as i64 + offset).clamp(0, last_y) as usize;
                let base = sy * width * 4;
                if let Some(src_row) = src.get(base..base + width * 4) {
                    for (sum, pixel) in sums.iter_mut().zip(src_row.chunks_exact(4)) {
                        for (channel, value) in sum.iter_mut().zip(pixel) {
                            *channel += weight * u32::from(*value);
                        }
                    }
                }
            }
            for (pixel, sum) in row.chunks_exact_mut(4).zip(&sums) {
                for (channel, &sum) in pixel.iter_mut().zip(sum) {
                    *channel = div_round(sum, total, recip);
                }
            }
        }
    }
}
