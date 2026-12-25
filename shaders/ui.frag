#version 450
#extension GL_GOOGLE_include_directive : require
#extension GL_EXT_nonuniform_qualifier : require
// Everything the library draws: rounded rects with borders (signed distance
// fields), each filled and bordered with a color or a gradient, and what a shape adds to them
// or cuts out, analytic box shadows outside and inside them, glyphs from
// the two atlases, and images from an array of textures. Writes
// premultiplied linear color into an sRGB target.

#include "common.glsl"

// The pages of the two glyph atlases; a glyph says which in `params.z`.
layout(set = 0, binding = 1) uniform sampler2D mask_atlas[MASK_PAGES];
layout(set = 0, binding = 2) uniform sampler2D color_atlas[COLOR_PAGES];
// Premultiplied sRGB, with mipmaps.
layout(set = 0, binding = 3) uniform sampler2D images[MAX_IMAGES];

// The parts of shapes (`src/shape.rs`), three of these to a part, in
// physical pixels from the center of the box they shape:
//   0: x kind (0 a box, 1 a triangle), y cut out rather than added,
//      z how smoothly it is joined, w how round its corners are
//   1: a box's center and half size; a triangle's first two corners
//   2: a box's turn (cosine, sine); a triangle's third corner
// and gradients (`Painter::gradient`), in physical pixels of the window:
//   0: x form (0 a line, 1 an ellipse), y how many stops, zw where it
//      starts (a line) or its center (an ellipse)
//   1: xy which way a line goes over how long it is, or one over each
//      radius of an ellipse
//   then two to a stop: its color (sRGB, straight alpha), and x its place
// and, for a rect with either gradient, one naming them: x where its
// background's begins, y where its border's does (each plus one, 0: none).
layout(std430, set = 0, binding = 4) readonly buffer Parts { vec4 parts[]; };

layout(location = 0) in vec2 v_pos;
layout(location = 1) flat in uint v_inst;

layout(location = 0) out vec4 out_color;

vec3 to_linear(vec3 c) {
    return mix(c / 12.92, pow((c + 0.055) / 1.055, vec3(2.4)), greaterThan(c, vec3(0.04045)));
}

vec4 premul(vec4 c) {
    return vec4(to_linear(c.rgb) * c.a, c.a);
}

// Premultiplied sRGB (images, color glyphs) made premultiplied linear: back
// to straight sRGB to make it linear, then premultiplied again.
vec4 premul_linear(vec4 c) {
    return c.a > 0.0 ? vec4(to_linear(c.rgb / c.a) * c.a, c.a) : vec4(0.0);
}

// Glyph coverage is meant to be blended in gamma space (as browsers and
// toolkits do); blended in linear space, dark text on light thins out and
// light text on dark bolds up. Adjusting the coverage for the text's
// lightness gives what blending with gamma TEXT_GAMMA over the opposite
// lightness would. Text's shadows, blurred or not, are blended so too, as
// browsers blend them: blended in linear space, a dark one blurred over
// light was half as dark as it is there.
const float TEXT_GAMMA = 2.2;

float glyph_coverage(float a, vec3 srgb) {
    float lightness = dot(srgb, vec3(0.2126, 0.7152, 0.0722));
    float dark = 1.0 - pow(1.0 - a, TEXT_GAMMA);
    float light = pow(a, TEXT_GAMMA);
    return mix(dark, light, clamp(lightness, 0.0, 1.0));
}

// Signed distance to a rounded box centered at the origin; y points down.
float sd_round_rect(vec2 p, vec2 half_size, vec4 r) {
    float rad = p.x > 0.0 ? (p.y > 0.0 ? r.z : r.y) : (p.y > 0.0 ? r.w : r.x);
    // A corner rounder than the box is wide or high is as round as it can be (a pill).
    rad = min(rad, min(half_size.x, half_size.y));
    vec2 q = abs(p) - half_size + rad;
    return min(max(q.x, q.y), 0.0) + length(max(q, 0.0)) - rad;
}

// Anti-aliased coverage of a rounded rect (x, y, w, h) at point p.
float rect_coverage(vec4 rect, vec4 radii, vec2 p) {
    vec2 half_size = rect.zw * 0.5;
    return clamp(0.5 - sd_round_rect(p - (rect.xy + half_size), half_size, radii), 0.0, 1.0);
}

float clip_coverage(Inst inst, vec2 p) {
    // The plain clip is on pixel edges, so it needs no anti-aliasing.
    if (any(lessThan(p, inst.clip.xy)) || any(greaterThanEqual(p, inst.clip.xy + inst.clip.zw))) {
        return 0.0;
    }
    if (inst.round_clip.z <= 0.0) {
        return 1.0;
    }
    return rect_coverage(inst.round_clip, inst.round_clip_radii, p);
}

// --- Shapes: the distance to a box joined with its parts.

float sd_triangle(vec2 p, vec2 a, vec2 b, vec2 c) {
    vec2 e0 = b - a, e1 = c - b, e2 = a - c;
    vec2 v0 = p - a, v1 = p - b, v2 = p - c;
    vec2 n0 = v0 - e0 * clamp(dot(v0, e0) / dot(e0, e0), 0.0, 1.0);
    vec2 n1 = v1 - e1 * clamp(dot(v1, e1) / dot(e1, e1), 0.0, 1.0);
    vec2 n2 = v2 - e2 * clamp(dot(v2, e2) / dot(e2, e2), 0.0, 1.0);
    float s = sign(e0.x * e2.y - e0.y * e2.x);
    vec2 d = min(min(vec2(dot(n0, n0), s * (v0.x * e0.y - v0.y * e0.x)),
                     vec2(dot(n1, n1), s * (v1.x * e1.y - v1.y * e1.x))),
                 vec2(dot(n2, n2), s * (v2.x * e2.y - v2.y * e2.x)));
    return -sqrt(d.x) * sign(d.y);
}

float sd_part(int i, vec2 p) {
    vec4 head = parts[i], a = parts[i + 1], b = parts[i + 2];
    if (head.x > 0.5) {
        return sd_triangle(p, a.xy, a.zw, b.xy) - head.w;
    }
    vec2 v = p - a.xy;
    v = vec2(b.x * v.x + b.y * v.y, b.x * v.y - b.y * v.x);
    return sd_round_rect(v, a.zw, vec4(head.w));
}

// The lesser of two distances, rounded off where they are within k of each other.
float smooth_min(float a, float b, float k) {
    if (k <= 0.0) {
        return min(a, b);
    }
    float h = max(k - abs(a - b), 0.0) / k;
    return min(a, b) - h * h * k * 0.25;
}

// The distance from p to `box` with `count` parts from `first` on joined
// to it in turn, each `grow` bigger (what is cut out, that much smaller):
// the inner edge of a border and a shadow that spreads are the same shape
// a little smaller or bigger. The parts are placed from `center`.
float sd_shape(vec4 box, vec4 radii, vec2 center, vec2 p, int first, int count, float grow) {
    vec2 half_size = box.zw * 0.5;
    float d = sd_round_rect(p - (box.xy + half_size), half_size, radii);
    for (int i = 0; i < count; i++) {
        int at = first + i * 3;
        float part = sd_part(at, p - center);
        float k = parts[at].z;
        if (parts[at].y > 0.5) {
            d = -smooth_min(-d, part + grow, k);
        } else {
            d = smooth_min(d, part - grow, k);
        }
    }
    return d;
}

// Anti-aliased coverage from a distance. Where parts are joined smoothly
// the distance changes by less than a pixel a pixel, so it is put back
// to scale by how fast it changes here.
float sd_coverage(float d) {
    float slope = clamp(length(vec2(dFdx(d), dFdy(d))), 0.5, 1.0);
    return clamp(0.5 - d / slope, 0.0, 1.0);
}

// --- Box shadows: a Gaussian-blurred rounded rect, after Evan Wallace's
// "Fast Rounded Rectangle Shadows".
vec2 erf2(vec2 x) {
    vec2 s = sign(x), a = abs(x);
    x = 1.0 + (0.278393 + (0.230389 + 0.078108 * (a * a)) * a) * a;
    x *= x;
    return s - s / (x * x);
}

float gaussian(float x, float sigma) {
    return exp(-(x * x) / (2.0 * sigma * sigma)) / (2.50662827463 * sigma);
}

float shadow_x(float x, float y, float sigma, float corner, vec2 half_size) {
    float delta = min(half_size.y - corner - abs(y), 0.0);
    float curved = half_size.x - corner + sqrt(max(0.0, corner * corner - delta * delta));
    vec2 integral = 0.5 + 0.5 * erf2((x + vec2(-curved, curved)) * (0.70710678 / sigma));
    return integral.y - integral.x;
}

// One corner's rounding is worked out for the whole of the shadow, so
// with corners that differ it is the one of the quarter the pixel is in:
// a seam on the middle lines shows only when the blur is as wide as the box.
float box_shadow(vec4 box, vec2 p, float sigma, vec4 radii) {
    vec2 half_size = box.zw * 0.5;
    p -= box.xy + half_size;
    float corner = p.x > 0.0 ? (p.y > 0.0 ? radii.z : radii.y) : (p.y > 0.0 ? radii.w : radii.x);
    corner = min(corner, min(half_size.x, half_size.y));
    float low = p.y - half_size.y;
    float high = p.y + half_size.y;
    float start = clamp(-3.0 * sigma, low, high);
    float end = clamp(3.0 * sigma, low, high);
    float step = (end - start) / 4.0;
    float y = start + step * 0.5;
    float value = 0.0;
    for (int i = 0; i < 4; i++) {
        value += shadow_x(p.x, p.y - y, sigma, corner, half_size) * gaussian(y, sigma) * step;
        y += step;
    }
    return value;
}

// --- Gradients: the color at p of the gradient at `at` in `parts`, mixed
// premultiplied in sRGB as CSS mixes them, and given back premultiplied
// linear. A little noise, less than a step of the target's 8 bits, keeps
// a slow gradient from showing bands.
vec4 gradient(int at, vec2 p) {
    vec4 head = parts[at];
    int n = int(head.y);
    vec2 d = p - head.zw;
    float t = head.x > 0.5 ? length(d * parts[at + 1].xy) : dot(d, parts[at + 1].xy);
    vec4 c = parts[at + 2];
    vec4 color = vec4(c.rgb * c.a, c.a);
    float before = parts[at + 3].x;
    for (int i = 1; i < n; i++) {
        vec4 s = parts[at + 2 + 2 * i];
        vec4 next = vec4(s.rgb * s.a, s.a);
        float place = parts[at + 3 + 2 * i].x;
        if (t <= before) {
            break;
        }
        if (t < place) {
            color = mix(color, next, (t - before) / (place - before));
            break;
        }
        color = next;
        before = place;
    }
    float noise = fract(52.9829189 * fract(dot(gl_FragCoord.xy, vec2(0.06711056, 0.00583715))));
    color.rgb = clamp(color.rgb + (noise - 0.5) / 255.0 * color.a, vec3(0.0), vec3(color.a));
    return premul_linear(color);
}

// The inner edge of a border: the box shrunk by each side's width (`b` is
// top, right, bottom, left); corner radii shrink by the larger adjacent width.
vec4 inner_box(vec4 rect, vec4 b) {
    return vec4(rect.xy + vec2(b.w, b.x), max(rect.zw - vec2(b.y + b.w, b.x + b.z), vec2(0.0)));
}

vec4 inner_radii(vec4 r, vec4 b) {
    return max(r - vec4(max(b.w, b.x), max(b.y, b.x), max(b.y, b.z), max(b.w, b.z)), vec4(0.0));
}

void main() {
    Inst inst = insts[v_inst];
    vec2 p = v_pos;
    float clip = clip_coverage(inst, gl_FragCoord.xy);
    if (clip <= 0.0) {
        discard;
    }
    vec4 color;
    if (is_kind(inst, KIND_GLYPH)) {
        vec2 uv = (inst.uv.xy + (p - inst.rect.xy) / inst.rect.zw * inst.uv.zw) / pc.atlas_size;
        float a = texture(mask_atlas[nonuniformEXT(int(inst.params.z))], uv).r;
        color = premul(inst.fill) * glyph_coverage(a, inst.fill.rgb);
    } else if (is_kind(inst, KIND_COLOR_GLYPH)) {
        vec2 uv = (inst.uv.xy + (p - inst.rect.xy) / inst.rect.zw * inst.uv.zw) / pc.atlas_size;
        vec4 c = texture(color_atlas[nonuniformEXT(int(inst.params.z))], uv);
        // Color glyph bitmaps are premultiplied sRGB; a shadow of one
        // takes only its outline, in the shadow's color.
        color = inst.params.y > 0.5 ? premul(inst.fill) * c.a : premul_linear(c) * inst.fill.a;
    } else if (is_kind(inst, KIND_IMAGE)) {
        vec2 half_size = inst.border.zw;
        vec2 d = p - inst.border.xy;
        vec2 local = vec2(inst.border_color.x * d.x + inst.border_color.y * d.y,
                          inst.border_color.x * d.y - inst.border_color.y * d.x);
        vec2 t = local / max(half_size * 2.0, vec2(1e-3)) + 0.5;
        vec4 c = texture(images[nonuniformEXT(int(inst.params.y))], mix(inst.uv.xy, inst.uv.zw, t));
        float cov = clamp(0.5 - sd_round_rect(local, half_size, inst.radii), 0.0, 1.0);
        // A tinted image keeps only its alpha, painted in the fill's color.
        color = (inst.params.z > 0.5 ? premul(inst.fill) * c.a : premul_linear(c) * inst.fill.a) * cov;
    } else if (is_kind(inst, KIND_SHADOW)) {
        int count = int(inst.params.w);
        float sigma = inst.params.y;
        float spread = inst.border.x;
        // The box that casts it, where it is: the shadow is not drawn
        // there, as CSS has it, so that it does not show through an
        // element that is not opaque.
        vec4 own = vec4(inst.uv.xy - inst.border.yz + spread, inst.uv.zw - 2.0 * spread);
        vec4 own_radii = max(inst.radii - vec4(spread), vec4(0.0));
        float shade;
        float inside;
        if (count > 0) {
            // The shadow of a shape, from how far out of it the pixel is:
            // what a straight edge casts, a little darker inside corners.
            int first = int(inst.params.z);
            vec2 center = inst.uv.xy + inst.uv.zw * 0.5;
            float d = sd_shape(inst.uv, inst.radii, center, p, first, count, spread);
            shade = 0.5 - 0.5 * erf2(vec2(d * (0.70710678 / sigma))).x;
            inside = sd_coverage(sd_shape(own, own_radii, own.xy + own.zw * 0.5, p, first, count, 0.0));
        } else {
            shade = box_shadow(inst.uv, p, sigma, inst.radii);
            inside = rect_coverage(own, own_radii, p);
        }
        // The shadow of a text's line shows under the line, as its glyphs'
        // shadows show under them, and is blended as they are.
        if (inst.border.w > 0.5) {
            inside = 0.0;
            shade = glyph_coverage(clamp(shade, 0.0, 1.0), inst.fill.rgb);
        }
        color = premul(inst.fill) * shade * (1.0 - inside);
    } else if (is_kind(inst, KIND_INSET_SHADOW)) {
        // Inside the border, darkened by the blurred edge of a hole: that
        // box moved, and drawn in by the spread.
        int count = int(inst.params.w);
        float sigma = inst.params.y;
        vec4 b = inst.border;
        float spread = inst.border_color.x;
        vec2 moved = inst.border_color.yz;
        vec4 pad = inner_box(inst.uv, b);
        vec4 pad_radii = inner_radii(inst.radii, b);
        vec4 hole = vec4(pad.xy + moved + spread, max(pad.zw - 2.0 * spread, vec2(0.0)));
        vec4 hole_radii = max(pad_radii - vec4(spread), vec4(0.0));
        float inside;
        float shade;
        if (count > 0) {
            int first = int(inst.params.z);
            vec2 center = inst.uv.xy + inst.uv.zw * 0.5;
            float w = max(max(b.x, b.y), max(b.z, b.w));
            inside = sd_coverage(sd_shape(pad, pad_radii, center, p, first, count, -w));
            float d = sd_shape(hole, hole_radii, center + moved, p, first, count, -w - spread);
            shade = 0.5 + 0.5 * erf2(vec2(d * (0.70710678 / sigma))).x;
        } else {
            inside = rect_coverage(pad, pad_radii, p);
            shade = 1.0 - box_shadow(hole, p, sigma, hole_radii);
        }
        color = premul(inst.fill) * clamp(shade, 0.0, 1.0) * inside;
    } else {
        int count = int(inst.params.w);
        vec4 b = inst.border;
        bool bordered = any(greaterThan(b, vec4(0.0)));
        float outer;
        float inner = 1.0;
        if (count > 0) {
            int first = int(inst.params.z);
            vec4 box = inst.uv;
            vec2 center = box.xy + box.zw * 0.5;
            outer = sd_coverage(sd_shape(box, inst.radii, center, p, first, count, 0.0));
            if (bordered) {
                // Around its parts the border is as wide as its widest side.
                float w = max(max(b.x, b.y), max(b.z, b.w));
                inner = sd_coverage(sd_shape(inner_box(box, b), inner_radii(inst.radii, b),
                                             center, p, first, count, -w));
            }
        } else {
            outer = rect_coverage(inst.rect, inst.radii, p);
            if (bordered) {
                inner = rect_coverage(inner_box(inst.rect, b), inner_radii(inst.radii, b), p);
            }
        }
        // Each gradient is worked out only where it shows: the border's
        // outside the inner edge, the background's inside it.
        int g = int(inst.params.y);
        ivec2 at = g > 0 ? ivec2(parts[g - 1].xy) : ivec2(0);
        vec4 fill = vec4(0.0);
        vec4 edge = vec4(0.0);
        if (inner > 0.0) {
            fill = at.x > 0 ? gradient(at.x - 1, p) * inst.fill.a : premul(inst.fill);
        }
        if (inner < 1.0) {
            edge = at.y > 0 ? gradient(at.y - 1, p) * inst.border_color.a : premul(inst.border_color);
        }
        color = mix(edge, fill, inner) * outer;
    }
    out_color = color * clip;
}
