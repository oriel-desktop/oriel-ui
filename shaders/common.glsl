// Shared between ui.vert and ui.frag. Must match `Instance` in src/gpu/mod.rs.
// Everything is in physical pixels of the window, y down.

struct Inst {
    vec4 rect;          // the quad: x, y, w, h
    vec4 radii;         // corner radii: top left, top right, bottom right, bottom left
    vec4 fill;          // sRGB, straight alpha
    vec4 border_color;  // inset shadows: x how far the hole is drawn in, y and z how
                        // far it is moved; images: xy its turn (cosine, sine)
    vec4 border;        // border widths: top, right, bottom, left (inset shadows too);
                        // shadows: x how much the box and the parts of its shape are
                        // grown, y and z how far it is moved from the box that casts it,
                        // w 1 for a text's line's, which is not cut out where that box
                        // is and is blended as text is;
                        // images: center (xy) and half size (zw), which `rect` holds
                        // the bounding box of
    vec4 uv;            // glyphs: place in the atlas (x, y, w, h); shadows: the box casting it;
                        // rects and inset shadows: the box, which `rect` is wider than
                        // by what its shape adds;
                        // images: the part shown (u0, v0, u1, v1)
    vec4 params;        // x: kind; glyphs: y 1 for a shadow (a color glyph's outline),
                        // z the page of the atlas; shadows: y sigma; images: y
                        // texture; rects: y where the `vec4`
                        // naming its gradients is in `parts`, plus one (0: none); rects and
                        // shadows: z where the parts of its shape begin, w how many
                        // (0: a plain box)
    vec4 clip;          // a plain clip rect
    vec4 round_clip;    // a rounded clip rect (w = 0: none)
    vec4 round_clip_radii;
};

layout(std430, set = 0, binding = 0) readonly buffer Insts { Inst insts[]; };

layout(push_constant) uniform PC {
    vec2 viewport;
    vec2 atlas_size;
} pc;

const float KIND_RECT = 0.0;
const float KIND_GLYPH = 1.0;
const float KIND_COLOR_GLYPH = 2.0;
const float KIND_SHADOW = 3.0;
const float KIND_IMAGE = 4.0;
const float KIND_INSET_SHADOW = 5.0;

const int MAX_IMAGES = 512;
// As `MASK_PAGES` and `COLOR_PAGES` in src/text/mod.rs.
const int MASK_PAGES = 8;
const int COLOR_PAGES = 4;

bool is_kind(Inst inst, float k) {
    return abs(inst.params.x - k) < 0.5;
}
