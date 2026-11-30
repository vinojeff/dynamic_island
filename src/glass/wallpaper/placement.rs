use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetSystemMetrics, SM_CXSCREEN, SM_CYSCREEN,
};

/// Saturation applied to the crop. The reference shader samples the page
/// unchanged, so the glass keeps the wallpaper's own color.
pub const SATURATION: f32 = 1.0;

/// How Windows places the wallpaper on the primary display.
///
/// Mirrors `HKCU\Control Panel\Desktop\WallpaperStyle` plus `TileWallpaper`.
/// `Span` is accepted but approximated as [`Self::Fill`] on the primary
/// display; a true virtual-desktop span needs per-monitor geometry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WallpaperPosition {
    /// Native size, centered; anything outside the display is cropped.
    Center,
    /// Native size, repeated across the display.
    Tile,
    /// Non-uniform stretch to the display size.
    Stretch,
    /// Uniform scale to fit, with transparent letterbox margins.
    Fit,
    /// Uniform scale to cover, centered and cropped.
    Fill,
    /// Virtual-desktop span, approximated as [`Self::Fill`] on the primary.
    Span,
}

impl WallpaperPosition {
    /// Parses the two registry strings. Tile wins over the style value.
    ///
    /// Missing or unknown styles use `Fill`, the modern Windows default.
    #[must_use]
    pub fn from_registry(style: &str, tile: &str) -> Self {
        if tile.trim() == "1" {
            return Self::Tile;
        }
        match style.trim() {
            "0" => Self::Center,
            "2" => Self::Stretch,
            "6" => Self::Fit,
            "22" => Self::Span,
            _ => Self::Fill,
        }
    }
}

/// How much wallpaper the crop keeps around the stage, logical pixels.
///
/// The edge band samples the desktop *outside* the panel. The reference
/// scales its displacement by the page size: on a 2560x1440 page the edge
/// layer pulls `0.035 * 2560 ≈ 90` px sideways, and the corner term adds a
/// diagonal push of about the same size. 128 covers both on a page up to
/// roughly 3600 px wide; past that the sampler clamps to the crop, exactly
/// as the reference clamps to the page edge.
pub const REFRACTION_MARGIN: f32 = 128.0;

/// Physical display size the wallpaper currently covers. Primary monitor.
#[must_use]
pub fn screen_size() -> (u32, u32) {
    // SAFETY: GetSystemMetrics has no precondition beyond an initialized
    // desktop, which a windowed process has.
    #[allow(
        clippy::cast_sign_loss,
        reason = "screen metrics are non-negative; a negative reply reads as 0"
    )]
    {
        (
            unsafe { GetSystemMetrics(SM_CXSCREEN) }.max(0) as u32,
            unsafe { GetSystemMetrics(SM_CYSCREEN) }.max(0) as u32,
        )
    }
}

/// Draws the wallpaper into a display-sized canvas using the Windows placement.
///
/// `Fill`, `Span`, and `Stretch` cover every pixel; `Fit` and `Center` leave
/// transparent margins so the real desktop background shows through; `Tile`
/// repeats the native image. `imageops::replace` clips negative placements,
/// so a covered image crops instead of failing.
#[must_use]
pub(super) fn compose(
    wall: &image::RgbaImage,
    display: (u32, u32),
    position: WallpaperPosition,
) -> image::RgbaImage {
    let mut canvas =
        image::RgbaImage::from_pixel(display.0, display.1, image::Rgba([0, 0, 0, 0]));
    let (wall_w, wall_h) = wall.dimensions();
    if wall_w == 0 || wall_h == 0 || display.0 == 0 || display.1 == 0 {
        return canvas;
    }
    match position {
        WallpaperPosition::Stretch => {
            let resized = resize_wall(wall, display.0, display.1);
            image::imageops::replace(&mut canvas, &resized, 0, 0);
        }
        WallpaperPosition::Fill | WallpaperPosition::Span => {
            let scale = (f64::from(display.0) / f64::from(wall_w))
                .max(f64::from(display.1) / f64::from(wall_h));
            let (width, height) = scaled_dimensions(wall_w, wall_h, scale);
            let resized = resize_wall(wall, width, height);
            let x = (i64::from(display.0) - i64::from(width)) / 2;
            let y = (i64::from(display.1) - i64::from(height)) / 2;
            image::imageops::replace(&mut canvas, &resized, x, y);
        }
        WallpaperPosition::Fit => {
            let scale = (f64::from(display.0) / f64::from(wall_w))
                .min(f64::from(display.1) / f64::from(wall_h));
            let (width, height) = scaled_dimensions(wall_w, wall_h, scale);
            let resized = resize_wall(wall, width, height);
            let x = (i64::from(display.0) - i64::from(width)) / 2;
            let y = (i64::from(display.1) - i64::from(height)) / 2;
            image::imageops::replace(&mut canvas, &resized, x, y);
        }
        WallpaperPosition::Center => {
            let x = (i64::from(display.0) - i64::from(wall_w)) / 2;
            let y = (i64::from(display.1) - i64::from(wall_h)) / 2;
            image::imageops::replace(&mut canvas, wall, x, y);
        }
        WallpaperPosition::Tile => {
            let mut y = 0i64;
            while y < i64::from(display.1) {
                let mut x = 0i64;
                while x < i64::from(display.0) {
                    image::imageops::replace(&mut canvas, wall, x, y);
                    x += i64::from(wall_w);
                }
                y += i64::from(wall_h);
            }
        }
    }
    canvas
}

/// Scales a wallpaper without changing its aspect ratio. The result is at
/// least one pixel on each axis.
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "positive dimensions scaled by a finite positive factor round to \
              a small u32; the sanitiser keeps the result above zero"
)]
fn scaled_dimensions(width: u32, height: u32, scale: f64) -> (u32, u32) {
    let scaled_w = (f64::from(width) * scale).round().max(1.0) as u32;
    let scaled_h = (f64::from(height) * scale).round().max(1.0) as u32;
    (scaled_w, scaled_h)
}

/// One triangle-filter resize, the same filter the old stretch path used.
fn resize_wall(wall: &image::RgbaImage, width: u32, height: u32) -> image::RgbaImage {
    image::imageops::resize(wall, width, height, image::imageops::FilterType::Triangle)
}
