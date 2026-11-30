/// A logical shell shape: the island's width, height, and corner radius.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GlassShape {
    /// Interpolated width, logical pixels.
    pub width: f32,
    /// Interpolated height, logical pixels.
    pub height: f32,
    /// Corner radius, logical pixels.
    pub radius: f32,
}

impl GlassShape {
    /// "No warp baked". No live shell has a zero width or height, so a
    /// backdrop carrying this shape never matches and always paints its plain
    /// crop.
    pub const ZERO: Self = Self { width: 0.0, height: 0.0, radius: 0.0 };
}

/// Largest per-axis difference at which a warp still counts as baked for the
/// live shell, logical pixels.
///
/// The edge band is a few pixels wide and its displacement decays
/// exponentially, so a sub-pixel difference moves the refraction by less than
/// a pixel. Anything larger must fall back to the plain crop: the baked bands
/// would sit visibly inside or outside the live edge.
pub const SHAPE_MATCH_EPSILON: f32 = 0.5;

/// Whether a warp baked for `baked` can be painted under `live` as-is.
///
/// Exact equality is too strict: the morph interpolates, so the frame that
/// finishes a morph can land a fraction of a pixel away from the resting
/// shape the warp was requested for.
#[must_use]
pub fn same_shape(baked: GlassShape, live: GlassShape) -> bool {
    (baked.width - live.width).abs() <= SHAPE_MATCH_EPSILON
        && (baked.height - live.height).abs() <= SHAPE_MATCH_EPSILON
        && (baked.radius - live.radius).abs() <= SHAPE_MATCH_EPSILON
}

impl From<rustedge::island::Morph> for GlassShape {
    fn from(morph: rustedge::island::Morph) -> Self {
        Self { width: morph.width, height: morph.height, radius: morph.radius }
    }
}

/// A shell rect in image pixels, relative to the crop's top-left.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Shell {
    /// Left edge, image pixels from the crop's left.
    pub x: f32,
    /// Top edge, image pixels from the crop's top.
    pub y: f32,
    /// Shell width in image pixels.
    pub width: f32,
    /// Shell height in image pixels.
    pub height: f32,
    /// Corner radius in image pixels.
    pub radius: f32,
}

impl Shell {
    pub(super) fn half(&self) -> (f32, f32) {
        (self.width / 2.0, self.height / 2.0)
    }
}

/// An axis-aligned rect in whatever frame the caller uses: image pixels for
/// crops, logical pixels for the window.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    /// Left edge.
    pub x: f32,
    /// Top edge.
    pub y: f32,
    /// Extent along x.
    pub width: f32,
    /// Extent along y.
    pub height: f32,
}

impl Rect {
    /// The all-zero rect, for `CropSpec::EMPTY` and "no warp" sentinels.
    pub const ZERO: Self = Self { x: 0.0, y: 0.0, width: 0.0, height: 0.0 };
}

/// Signed distance to a rounded rectangle: negative inside, zero on the
/// edge, positive outside.
#[must_use]
pub fn sd_round_rect(p: (f32, f32), half: (f32, f32), radius: f32) -> f32 {
    let qx = p.0.abs() - half.0 + radius;
    let qy = p.1.abs() - half.1 + radius;
    let ox = qx.max(0.0);
    let oy = qy.max(0.0);
    (ox * ox + oy * oy).sqrt() + qx.max(qy).min(0.0) - radius
}

/// Unit *outward* normal of the SDF at `p`, or `None` on the medial axis
/// where the central difference collapses.
#[must_use]
pub fn sdf_normal(p: (f32, f32), half: (f32, f32), radius: f32) -> Option<(f32, f32)> {
    const EPS: f32 = 1.0;
    let gx = sd_round_rect((p.0 + EPS, p.1), half, radius)
        - sd_round_rect((p.0 - EPS, p.1), half, radius);
    let gy = sd_round_rect((p.0, p.1 + EPS), half, radius)
        - sd_round_rect((p.0, p.1 - EPS), half, radius);
    let len = (gx * gx + gy * gy).sqrt();
    if len < 0.1 { None } else { Some((gx / len, gy / len)) }
}

/// Edge layer gain at the silhouette. The target screenshot's `edgeIntensity`.
pub const EDGE_INTENSITY: f32 = 0.035;
/// Edge layer falloff per logical pixel. `edgeDistance` in the reference.
pub const EDGE_DISTANCE: f32 = 0.240;
/// Rim layer gain. `0.0` in the target screenshot.
pub const RIM_INTENSITY: f32 = 0.0;
/// Rim layer falloff per logical pixel. `rimDistance` in the reference.
pub const RIM_DISTANCE: f32 = 0.5;
/// Center-warp gain. `baseIntensity` in the reference.
pub const BASE_INTENSITY: f32 = 0.009;
/// Center-warp growth per logical pixel. `baseDistance` in the reference.
pub const BASE_DISTANCE: f32 = 0.16;
/// Extra push within a few pixels of each corner. `cornerBoost`.
pub const CORNER_BOOST: f32 = 0.018;
/// Tangential ripple amplitude. `rippleEffect`.
pub const RIPPLE_EFFECT: f32 = 0.06;
/// The reference's "Enable Center Warp" is off in the target screenshot.
pub const CENTER_WARP: bool = false;
/// Gaussian sigma of the face blur, logical pixels.
///
/// The reference computing `sigma = blurRadius / 2`; the target screenshot's
/// `blurRadius` is 1.0, so the face stays crisp and the softness lives in the
/// edge displacement itself.
pub const FACE_BLUR_SIGMA: f32 = 0.5;

/// Longest inward distance the edge layers can still bend anything.
pub(super) const REFRACTION_SPAN: f32 = 48.0;
/// Corner falloff per logical pixel (reference `exp(-c * 0.3)`).
const CORNER_DISTANCE: f32 = 0.3;
/// Ripple frequency (reference `sin(distFromEdge * 25)`).
const RIPPLE_FREQUENCY: f32 = 25.0;

/// The unweighted edge falloff, shared by the ripple and the edge layer.
fn edge_falloff(d: f32) -> f32 {
    (-d * EDGE_DISTANCE).exp()
}

/// The rim falloff, shared by the ripple and the rim layer.
fn rim_falloff(d: f32) -> f32 {
    (-d * RIM_DISTANCE).exp()
}

/// Sample displacement for one point, in **logical page pixels**.
///
/// `p` is relative to the shell's center in logical pixels. `None` copies the
/// source pixel: outside the shell (more than a pixel), past
/// [`REFRACTION_SPAN`], or on the medial axis.
#[must_use]
pub(super) fn refraction_offset(
    p: (f32, f32),
    half: (f32, f32),
    radius: f32,
    page: (f32, f32),
) -> Option<(f32, f32)> {
    let width = half.0 * 2.0;
    let height = half.1 * 2.0;
    let min_dim = width.min(height);
    if min_dim <= 0.0 {
        return None;
    }
    let d = -sd_round_rect(p, half, radius);
    // Pixel centers sit half a pixel off the geometry: a center up to one
    // pixel outside the silhouette still gets the silhouette's bend instead
    // of leaving a gap under the antialiased mask.
    if d < -1.0 || (!CENTER_WARP && d >= REFRACTION_SPAN) {
        return None;
    }
    let d = d.max(0.0);
    let normal = sdf_normal(p, half, radius)?;
    let base = if CENTER_WARP { (1.0 - (-d * BASE_DISTANCE).exp()) * BASE_INTENSITY } else { 0.0 };
    let rim = rim_falloff(d) * RIM_INTENSITY;
    let push = edge_falloff(d) * EDGE_INTENSITY + rim + base;
    // The reference measures the corner boost from the *farther* pair of
    // edges: it is largest where both normalized distances are small.
    let nx = ((p.0 + half.0).min(width - p.0 - half.0) / width).clamp(0.0, 0.5);
    let ny = ((p.1 + half.1).min(height - p.1 - half.1) / height).clamp(0.0, 0.5);
    let corner = (-(nx.max(ny) * min_dim) * CORNER_DISTANCE).exp() * CORNER_BOOST;
    // The ripple rides the rim layer, so a zero rim gain means no ripple.
    let ripple = (d / min_dim * RIPPLE_FREQUENCY).sin() * RIPPLE_EFFECT * rim;
    // Outward normal for the layers, tangent for the ripple.
    Some((
        (normal.0 * (push + corner) - normal.1 * ripple) * page.0,
        (normal.1 * (push + corner) + normal.0 * ripple) * page.1,
    ))
}
