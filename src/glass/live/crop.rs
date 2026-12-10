use crate::glass::optics::{GlassShape, Rect};
use crate::glass::wallpaper::{self, REFRACTION_MARGIN};

/// The physical crop plus the geometry the warp and lens need.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct CropGeometry {
    pub left: u32,
    pub top: u32,
    pub right: u32,
    pub bottom: u32,
    /// Integer downsampling factor, 1..=3.
    pub factor: u32,
    /// Crop rect in logical px relative to the window's top-left.
    pub crop: Rect,
    /// Image pixels per logical pixel: `scale / factor`.
    pub image_scale: f32,
    /// Unclipped stage width in logical pixels.
    pub stage_width: f32,
    /// Logical desktop size; the reference scales its intensity by it.
    pub page: (f32, f32),
}

/// One physical crop of the primary monitor, plus the shape to bake.
///
/// `shape` changes every morph tick while `geometry` only moves on a slide or
/// a DPI change; only a geometry change invalidates the last raw frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct CropSpec {
    pub geometry: CropGeometry,
    pub shape: GlassShape,
    /// Whether the capture thread should bake a warp for this frame. Set
    /// whenever a shape is known, including mid-morph: the lens paints the
    /// refraction on every frame and the view installs every newer bake, so a
    /// bake withheld here would only leave the previous shape's field on
    /// screen.
    pub warp: bool,
}

impl CropSpec {
    pub(super) const EMPTY: Self = Self {
        geometry: CropGeometry {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
            factor: 1,
            crop: Rect::ZERO,
            image_scale: 1.0,
            stage_width: 0.0,
            page: (0.0, 0.0),
        },
        shape: GlassShape::ZERO,
        warp: false,
    };
}

/// The stage clipped to the primary monitor, in physical pixels.
fn stage_on_screen(
    stage: (i32, i32, u32, u32),
    screen: (u32, u32),
) -> Option<(u32, u32, u32, u32)> {
    let left = i64::from(stage.0).max(0);
    let top = i64::from(stage.1).max(0);
    let right = (i64::from(stage.0) + i64::from(stage.2)).min(i64::from(screen.0));
    let bottom = (i64::from(stage.1) + i64::from(stage.3)).min(i64::from(screen.1));
    if right <= left || bottom <= top {
        return None;
    }
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "clamped to the u32 screen bounds"
    )]
    Some((left as u32, top as u32, (right - left) as u32, (bottom - top) as u32))
}

/// Physical crop for one stage rect, plus the logical margin the lens uses.
///
/// Width and height are rounded down to a multiple of the downsampling factor
/// so the output has no leftover pixels. Rounding trims the right/bottom edge;
/// on a screen-clipped side that shaves at most `factor - 1` physical pixels of
/// an edge the lens cannot sample past anyway.
pub(crate) fn crop_spec(
    stage: (i32, i32, u32, u32),
    scale: f32,
    screen: (u32, u32),
    shape: GlassShape,
) -> Option<CropSpec> {
    if screen.0 == 0 || screen.1 == 0 || !scale.is_finite() || scale <= 0.0 {
        return None;
    }
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_precision_loss,
        reason = "scale is a small positive DPI factor"
    )]
    let factor = (scale.round() as u32).clamp(1, 3);
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_precision_loss,
        reason = "128 logical pixels times a small DPI factor"
    )]
    let margin = (REFRACTION_MARGIN * scale).round().max(0.0) as u32;
    let (sx, sy, sw, sh) = stage_on_screen(stage, screen)?;
    let left = sx.saturating_sub(margin);
    let top = sy.saturating_sub(margin);
    let right = (sx + sw + margin).min(screen.0);
    let bottom = (sy + sh + margin).min(screen.1);
    let right = left + ((right - left) / factor) * factor;
    let bottom = top + ((bottom - top) / factor) * factor;
    if right <= left || bottom <= top {
        return None;
    }
    let crop = wallpaper::crop_rect(left, top, right, bottom, (stage.0, stage.1), scale);
    #[allow(
        clippy::cast_precision_loss,
        reason = "pixel counts are far under f32's 24-bit mantissa"
    )]
    let image_scale = scale / factor as f32;
    #[allow(
        clippy::cast_precision_loss,
        reason = "pixel counts are far under f32's 24-bit mantissa"
    )]
    let stage_width = stage.2 as f32 / scale;
    #[allow(
        clippy::cast_precision_loss,
        reason = "screen pixel counts are far under f32's 24-bit mantissa"
    )]
    let page = (screen.0 as f32 / scale, screen.1 as f32 / scale);
    Some(CropSpec {
        geometry: CropGeometry {
            left,
            top,
            right,
            bottom,
            factor,
            crop,
            image_scale,
            stage_width,
            page,
        },
        shape,
        warp: true,
    })
}

/// Box-averages `factor x factor` blocks of an RGBA frame.
///
/// `pitch` is the source row stride in bytes; it may exceed `width * 4` because
/// D3D staging textures pad rows. Leftover rows/columns are dropped.
pub(super) fn downsample(
    src: &[u8],
    width: u32,
    height: u32,
    pitch: u32,
    factor: u32,
) -> Option<(Vec<u8>, u32, u32)> {
    if width == 0 || height == 0 || factor == 0 {
        return None;
    }
    let out_width = width / factor;
    let out_height = height / factor;
    if out_width == 0 || out_height == 0 {
        return None;
    }
    let block = factor as usize;
    let row_bytes = width as usize * 4;
    let pitch = pitch as usize;
    if pitch < row_bytes || src.len() < pitch * height as usize {
        return None;
    }
    let mut out = vec![0_u8; out_width as usize * out_height as usize * 4];
    let block_area = block * block;
    for oy in 0..out_height as usize {
        for ox in 0..out_width as usize {
            let mut sum = [0_usize; 4];
            for by in 0..block {
                let start = (oy * block + by) * pitch + ox * block * 4;
                let pixels = src.get(start..start + block * 4)?;
                for pixel in pixels.chunks_exact(4) {
                    for (channel, value) in sum.iter_mut().zip(pixel) {
                        *channel += usize::from(*value);
                    }
                }
            }
            let offset = (oy * out_width as usize + ox) * 4;
            let target = out.get_mut(offset..offset + 4)?;
            for (channel, value) in sum.iter().zip(target) {
                #[allow(
                    clippy::cast_possible_truncation,
                    reason = "mean of u8 stays in u8"
                )]
                let mean = (*channel / block_area) as u8;
                *value = mean;
            }
        }
    }
    Some((out, out_width, out_height))
}
