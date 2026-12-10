// Liquid-glass warp for the desktop island.
//
// Three pixel-shader entry points, all ps_5_0:
//   BlurH / BlurV  separable Gaussian, taps clamped to the crop edge
//   Refract        the rounded-rect SDF edge displacement, ported literally
//                  from src/glass/optics/sdf.rs
//
// The render target is the crop at 1:1, so SV_Position is already in image
// pixels and lands on pixel centers (x + 0.5, y + 0.5).
//
// Pass order, bound in Task 3: Refract's g_src is BlurV's output, never the
// raw crop. The sigma the blur is handed is FACE_BLUR_SIGMA * image_scale.

Texture2D<float4> g_src : register(t0);
SamplerState g_sampler : register(s0);

cbuffer Glass : register(b0) {
    float2 origin;      // shell top-left in image pixels
    float2 half_px;     // shell half-size in image pixels
    float  radius_px;   // shell radius in image pixels
    float  image_scale;
    float2 page;        // logical desktop size
    float2 src_size;    // crop size in pixels
    float  blur_sigma;  // already multiplied by image_scale
    float  _pad;
};

// Copied verbatim from src/glass/optics/sdf.rs.
static const float EDGE_INTENSITY = 0.035;
static const float EDGE_DISTANCE = 0.240;
static const float RIM_INTENSITY = 0.0;
static const float RIM_DISTANCE = 0.5;
static const float BASE_INTENSITY = 0.009;
static const float BASE_DISTANCE = 0.16;
static const float CORNER_BOOST = 0.018;
static const float RIPPLE_EFFECT = 0.06;
static const bool  CENTER_WARP = false;
static const float REFRACTION_SPAN = 48.0;
static const float CORNER_DISTANCE = 0.3;
static const float RIPPLE_FREQUENCY = 25.0;

// Signed distance to a rounded rectangle: negative inside, zero on the edge,
// positive outside.
float sd_round_rect(float2 p, float2 half_size, float radius) {
    float qx = abs(p.x) - half_size.x + radius;
    float qy = abs(p.y) - half_size.y + radius;
    float ox = max(qx, 0.0);
    float oy = max(qy, 0.0);
    return sqrt(ox * ox + oy * oy) + min(max(qx, qy), 0.0) - radius;
}

// Unit outward normal of the SDF at p. False on the medial axis where the
// central difference collapses.
bool sdf_normal(float2 p, float2 half_size, float radius, out float2 normal) {
    const float EPS = 1.0;
    float gx = sd_round_rect(p + float2(EPS, 0.0), half_size, radius)
             - sd_round_rect(p - float2(EPS, 0.0), half_size, radius);
    float gy = sd_round_rect(p + float2(0.0, EPS), half_size, radius)
             - sd_round_rect(p - float2(0.0, EPS), half_size, radius);
    float len = sqrt(gx * gx + gy * gy);
    if (len < 0.1) {
        normal = float2(0.0, 0.0);
        return false;
    }
    normal = float2(gx / len, gy / len);
    return true;
}

// Sample displacement for one point, in logical page pixels. False copies the
// source pixel: outside the shell (more than a pixel), past REFRACTION_SPAN,
// or on the medial axis.
bool refraction_offset(
    float2 p,
    float2 half_size,
    float radius,
    float2 page_size,
    out float2 offset
) {
    offset = float2(0.0, 0.0);
    float width = half_size.x * 2.0;
    float height = half_size.y * 2.0;
    float min_dim = min(width, height);
    if (min_dim <= 0.0) {
        return false;
    }
    float d = -sd_round_rect(p, half_size, radius);
    // Pixel centers sit half a pixel off the geometry: a center up to one
    // pixel outside the silhouette still gets the silhouette's bend instead
    // of leaving a gap under the antialiased mask.
    if (d < -1.0 || (!CENTER_WARP && d >= REFRACTION_SPAN)) {
        return false;
    }
    d = max(d, 0.0);
    float2 normal;
    if (!sdf_normal(p, half_size, radius, normal)) {
        return false;
    }
    float base = CENTER_WARP ? (1.0 - exp(-d * BASE_DISTANCE)) * BASE_INTENSITY : 0.0;
    float rim = exp(-d * RIM_DISTANCE) * RIM_INTENSITY;
    float push = exp(-d * EDGE_DISTANCE) * EDGE_INTENSITY + rim + base;
    // The corner boost is measured from the farther pair of edges: it is
    // largest where both normalized distances are small.
    float nx = clamp(min(p.x + half_size.x, width - p.x - half_size.x) / width, 0.0, 0.5);
    float ny = clamp(min(p.y + half_size.y, height - p.y - half_size.y) / height, 0.0, 0.5);
    float corner = exp(-(max(nx, ny) * min_dim) * CORNER_DISTANCE) * CORNER_BOOST;
    // The ripple rides the rim layer, so a zero rim gain means no ripple.
    float ripple = sin(d / min_dim * RIPPLE_FREQUENCY) * RIPPLE_EFFECT * rim;
    // Outward normal for the layers, tangent for the ripple.
    offset = float2(
        (normal.x * (push + corner) - normal.y * ripple) * page_size.x,
        (normal.y * (push + corner) + normal.x * ripple) * page_size.y
    );
    return true;
}

// Separable Gaussian along `dir` (a unit texel direction). radius =
// ceil(3 * min(sigma, 8)), taps clamped to the crop edge, weights normalized.
float4 blur_along(float2 uv, float2 dir) {
    float sigma = min(max(blur_sigma, 0.0), 8.0);
    int radius = (int)ceil(3.0 * sigma);
    if (radius <= 0) {
        return g_src.SampleLevel(g_sampler, uv, 0.0);
    }
    float2 step_uv = dir / src_size;
    float weight_sum = 0.0;
    float4 sum = float4(0.0, 0.0, 0.0, 0.0);
    [loop] for (int i = -radius; i <= radius; ++i) {
        float w = exp(-(float)(i * i) / (2.0 * sigma * sigma));
        sum += g_src.SampleLevel(g_sampler, uv + step_uv * (float)i, 0.0) * w;
        weight_sum += w;
    }
    return sum / weight_sum;
}

float4 BlurH(float4 pos : SV_Position) : SV_Target {
    return blur_along(pos.xy / src_size, float2(1.0, 0.0));
}

float4 BlurV(float4 pos : SV_Position) : SV_Target {
    return blur_along(pos.xy / src_size, float2(0.0, 1.0));
}

float4 Refract(float4 pos : SV_Position) : SV_Target {
    // The SDF math is in logical pixels; the crop is in image pixels.
    float scale = max(image_scale, 1e-6);
    float2 p_img = pos.xy;
    float2 p_logical = (p_img - (origin + half_px)) / scale;
    float2 offset_logical;
    float2 uv = p_img / src_size;
    if (refraction_offset(p_logical, half_px / scale, radius_px / scale, page, offset_logical)) {
        uv = (p_img + offset_logical * scale) / src_size;
    }
    return g_src.SampleLevel(g_sampler, uv, 0.0);
}
