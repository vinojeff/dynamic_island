use std::sync::{Arc, OnceLock};

use gpui_kit::RenderImage;

use crate::glass::gpu::{warp_with, WarpBackend};
use crate::glass::optics::{self as glass_optics, GlassShape, Rect};

use super::fingerprint::fingerprint_now;
use super::placement::{compose, REFRACTION_MARGIN, SATURATION};

/// A wallpaper crop ready to bend. Built by `RawGlass::warp` and swapped
/// into the view as one value.
#[derive(Clone)]
pub struct GlassBackdrop {
    /// The refracted crop, one-to-one with the stage plus a lens margin.
    pub image: Arc<RenderImage>,
    /// The same crop with no refraction, for shapes this warp was not baked
    /// for.
    ///
    /// The displacement lives *inside* the baked shell, so a warp painted
    /// under a different shell bends its content at the wrong place. Mapping
    /// it onto the live shell (scaling the baked one to fit) only moves those
    /// bands: the previous panel's edges stretch into a ghost across the new
    /// one. This plain crop sits pixel-exact on the desktop instead, so a
    /// morph reads as clear glass until a warp for the live shape lands.
    pub flat: Arc<RenderImage>,
    /// Mean lightness of the crop, 0.0 dark .. 1.0 bright. Drives the scrim.
    pub luma: f32,
    /// Crop rect in logical pixels relative to the window's top-left.
    pub crop: Rect,
    /// The logical shape the warp was baked for. `ZERO` means unwarped.
    pub shape: GlassShape,
    /// The `RawGlass` generation this image was built from.
    pub generation: u64,
}

/// A decoded, saturated wallpaper crop that has not been refracted yet.
///
/// The view keeps the newest one around so a shape change can re-warp
/// without touching the wallpaper again. Built on the background executor
/// only: a full decode costs hundreds of milliseconds.
pub struct RawGlass {
    /// Saturated RGBA pixels, `width * height * 4`.
    pub rgba: Vec<u8>,
    /// Crop width in image pixels.
    pub width: usize,
    /// Crop height in image pixels.
    pub height: usize,
    /// Crop rect in logical pixels relative to the window's top-left.
    pub crop: Rect,
    /// Image pixels per logical pixel: `scale` static, `scale / factor` live.
    pub image_scale: f32,
    /// Unclipped stage width in logical pixels, for centering the shell.
    pub stage_width: f32,
    /// Logical desktop size. The reference adds its intensity to a page UV,
    /// so this is what turns the intensity into a pixel displacement.
    pub page: (f32, f32),
    /// Mean lightness of the crop, 0.0 dark .. 1.0 bright.
    pub luma: f32,
    /// Bumped per static build and per captured live frame.
    pub generation: u64,
    /// The plain crop, built on the first warp. The bytes never change for a
    /// raw, so every warp of the same crop shares one texture instead of
    /// rebuilding a copy per shape.
    pub flat: OnceLock<Arc<RenderImage>>,
}

impl RawGlass {
    /// Refracts the crop for `shape` into a paintable backdrop.
    ///
    /// `luma` overrides the raw lightness — the live path passes its smoothed
    /// value so a re-warp does not snap the scrim.
    #[must_use]
    pub fn warp(&self, shape: GlassShape, luma: Option<f32>) -> Option<GlassBackdrop> {
        let shell = glass_optics::shell_rect(self.stage_width, shape, self.crop, self.image_scale);
        // The GPU draws the live glass; the oracle behind it keeps a frame
        // coming when the private device is missing or was removed.
        let rgba = warp_with(
            &self.rgba,
            self.width,
            self.height,
            shell,
            self.image_scale,
            self.page,
            glass_optics::FACE_BLUR_SIGMA,
            WarpBackend::Gpu,
        )?;
        let image = render_image_rgba(self.width, self.height, &rgba)?;
        // The refracted image is the blurred crop with its edge band bent;
        // outside the shell the two agree. The plain crop is the fallback for
        // every other shape, so it stays untouched. One raw has exactly one
        // plain crop, so the texture is shared by every warp of it.
        let flat = if let Some(flat) = self.flat.get() {
            Arc::clone(flat)
        } else {
            let built = Arc::new(render_image_rgba(self.width, self.height, &self.rgba)?);
            let _ = self.flat.set(Arc::clone(&built));
            built
        };
        Some(GlassBackdrop {
            image: Arc::new(image),
            flat,
            luma: luma.unwrap_or(self.luma),
            crop: self.crop,
            shape,
            generation: self.generation,
        })
    }

    /// Whether a warp of `other` still fits this crop.
    ///
    /// A new capture frame keeps the same geometry between morphs and slides;
    /// only the pixels and the generation change. A warp baked from an older
    /// frame of the same crop is still the right glass, so installing it is
    /// better than dropping it and waiting another capture interval.
    #[must_use]
    pub fn same_geometry(&self, other: &Self) -> bool {
        self.width == other.width
            && self.height == other.height
            && self.crop == other.crop
            && self.image_scale.to_bits() == other.image_scale.to_bits()
            && self.stage_width.to_bits() == other.stage_width.to_bits()
            && self.page.0.to_bits() == other.page.0.to_bits()
            && self.page.1.to_bits() == other.page.1.to_bits()
    }
}

/// Decodes the wallpaper and crops the stage plus a lens margin, without
/// refracting anything.
///
/// Runs on the background executor only: a full decode plus resize costs
/// hundreds of milliseconds, and the view keeps the result around so a shape
/// change can re-warp without touching the wallpaper again. Any failure —
/// unreadable file, undecodable bytes, degenerate rect — yields `None`, and
/// the caller still records the fingerprint so a broken wallpaper does not
/// re-trigger a decode every poll. The returned `generation` is 0 — the
/// caller stamps its own before use.
#[must_use]
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "clamped to the u32 screen bounds"
)]
pub fn build_raw(
    display: (u32, u32),
    rect: (i32, i32, u32, u32),
    scale: f32,
) -> Option<RawGlass> {
    let fingerprint = fingerprint_now(rect)?;
    if display.0 == 0 || display.1 == 0 || !scale.is_finite() || scale <= 0.0 {
        return None;
    }
    let bytes = std::fs::read(&fingerprint.path).ok()?;
    let wall = image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .ok()?
        .decode()
        .ok()?
        .to_rgba8();
    // Draw the wallpaper the way Windows does, then crop the stage *plus* a
    // margin out of that display-sized canvas. The warp reads the margin to
    // bend the desktop outside the panel into the rim.
    let composed = compose(&wall, display, fingerprint.position);
    let (sx, sy, sw, sh) = stage_crop((composed.width(), composed.height()), rect)?;
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_precision_loss,
        reason = "inputs are 0..=255 and every result clamps to that range \
                  before the narrowing cast"
    )]
    let margin = (REFRACTION_MARGIN * scale).round().max(0.0) as u32;
    let left = sx.saturating_sub(margin);
    let top = sy.saturating_sub(margin);
    let right = (sx + sw + margin).min(composed.width());
    let bottom = (sy + sh + margin).min(composed.height());
    let w = right.saturating_sub(left);
    let h = bottom.saturating_sub(top);
    if w == 0 || h == 0 {
        return None;
    }
    let mut crop_raw = image::imageops::crop_imm(&composed, left, top, w, h)
        .to_image()
        .into_raw();
    let cw = w as usize;
    let ch = h as usize;
    saturate(&mut crop_raw, SATURATION);
    let luma = mean_luma(&crop_raw);
    let crop = crop_rect(left, top, right, bottom, (rect.0, rect.1), scale);
    #[allow(clippy::cast_precision_loss, reason = "pixel counts are far under 2^24")]
    let stage_width = rect.2 as f32 / scale;
    #[allow(clippy::cast_precision_loss, reason = "display pixel counts are far under 2^24")]
    let page = (display.0 as f32 / scale, display.1 as f32 / scale);
    Some(RawGlass {
        rgba: crop_raw,
        width: cw,
        height: ch,
        crop,
        image_scale: scale,
        stage_width,
        page,
        luma,
        generation: 0,
        flat: OnceLock::new(),
    })
}

/// Clips the stage rect to the display, in display pixels.
///
/// Returns `None` when the stage is entirely off-screen or the display has no
/// usable size.
#[must_use]
pub fn stage_crop(
    display: (u32, u32),
    rect: (i32, i32, u32, u32),
) -> Option<(u32, u32, u32, u32)> {
    if display.0 == 0 || display.1 == 0 {
        return None;
    }
    let x = u32::try_from(rect.0.max(0)).ok()?;
    let y = u32::try_from(rect.1.max(0)).ok()?;
    let width = rect.2.min(display.0.saturating_sub(x));
    let height = rect.3.min(display.1.saturating_sub(y));
    if width == 0 || height == 0 {
        return None;
    }
    Some((x, y, width, height))
}

/// The crop rect in logical pixels relative to the window's top-left.
///
/// `left/top/right/bottom` are the physical crop bounds and `stage` is the
/// window's physical origin. x/y are negative while the crop reaches past the
/// window, and turn positive once the window hangs off the screen.
#[must_use]
#[allow(
    clippy::cast_precision_loss,
    reason = "pixel counts are far under f32's 24-bit mantissa"
)]
pub(crate) fn crop_rect(
    left: u32,
    top: u32,
    right: u32,
    bottom: u32,
    stage: (i32, i32),
    scale: f32,
) -> Rect {
    Rect {
        x: (left as f32 - stage.0 as f32) / scale,
        y: (top as f32 - stage.1 as f32) / scale,
        width: (right - left) as f32 / scale,
        height: (bottom - top) as f32 / scale,
    }
}

/// Scales RGB saturation by `factor` around each pixel's luma, clamped.
///
/// 1.0 changes nothing; extremes clamp to their own channel range.
#[allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "inputs are 0..=255 and every result clamps to that range \
              before the narrowing cast"
)]
pub fn saturate(buffer: &mut [u8], factor: f32) {
    if (factor - 1.0).abs() < f32::EPSILON {
        return;
    }
    for chunk in buffer.chunks_exact_mut(4) {
        let [r, g, b, ..] = *chunk else {
            continue;
        };
        let (r, g, b) = (f32::from(r), f32::from(g), f32::from(b));
        let luma = 0.299 * r + 0.587 * g + 0.114 * b;
        for (slot, value) in chunk.iter_mut().take(3).zip([r, g, b]) {
            *slot = (luma + (value - luma) * factor).round().clamp(0.0, 255.0) as u8;
        }
    }
}

/// Mean per-pixel lightness over an RGBA buffer, 0.0 dark .. 1.0 bright.
#[must_use]
pub fn mean_luma(buffer: &[u8]) -> f32 {
    let chunks = buffer.len() / 4;
    if chunks == 0 {
        return 0.0;
    }
    let total: f64 = buffer
        .chunks_exact(4)
        .map(|chunk| {
            let [r, g, b, ..] = *chunk else {
                return 0.0;
            };
            0.299 * f64::from(r) + 0.587 * f64::from(g) + 0.114 * f64::from(b)
        })
        .sum();
    #[allow(
        clippy::cast_precision_loss,
        clippy::cast_possible_truncation, // a 0..1 mean fits f32 easily
        reason = "a 0..1 mean loses nothing to f32"
    )]
    let luma = (total / 255.0 / chunks as f64) as f32;
    luma
}

/// Swaps RGB to BGRA and wraps one opaque frame, the exact construction
/// `media::decode_cover` uses so color order stays consistent app-wide. The
/// caller wraps the frame in a [`RenderImage`].
pub(super) fn frame_from_rgba(width: usize, height: usize, rgba: &[u8]) -> Option<image::Frame> {
    if width == 0 || height == 0 {
        return None;
    }
    let mut bgra = Vec::with_capacity(rgba.len());
    for chunk in rgba.chunks_exact(4) {
        let Some(&[red, green, blue, alpha]) = chunk.get(..4) else {
            break;
        };
        bgra.extend_from_slice(&[blue, green, red, alpha]);
    }
    #[allow(
        clippy::cast_possible_truncation,
        reason = "dimensions came from a decoded image's u32 fields"
    )]
    let buffer =
        image::ImageBuffer::<image::Rgba<u8>, _>::from_raw(width as u32, height as u32, bgra)?;
    Some(image::Frame::new(buffer))
}

/// RGBA bytes to the opaque [`RenderImage`] the glass lens paints.
///
/// One construction shared by the wallpaper crop and live capture frames, so
/// channel order stays identical app-wide.
#[must_use]
pub(crate) fn render_image_rgba(width: usize, height: usize, rgba: &[u8]) -> Option<RenderImage> {
    let frame = frame_from_rgba(width, height, rgba)?;
    Some(RenderImage::new(smallvec::smallvec![frame]))
}
