#version 450
#extension GL_GOOGLE_include_directive : require
// One quad (two triangles) per instance.

#include "common.glsl"

layout(location = 0) out vec2 v_pos;
layout(location = 1) flat out uint v_inst;

const vec2 CORNERS[6] = vec2[](vec2(0, 0), vec2(1, 0), vec2(0, 1), vec2(0, 1), vec2(1, 0), vec2(1, 1));

void main() {
    Inst inst = insts[gl_InstanceIndex];
    vec2 corner = CORNERS[gl_VertexIndex];
    // Shapes get a pixel of margin for their anti-aliased edges; glyphs are pixel-exact.
    float pad = (is_kind(inst, KIND_GLYPH) || is_kind(inst, KIND_COLOR_GLYPH)) ? 0.0 : 1.0;
    vec2 pos = inst.rect.xy - pad + corner * (inst.rect.zw + 2.0 * pad);
    v_pos = pos;
    v_inst = gl_InstanceIndex;
    gl_Position = vec4(pos / pc.viewport * 2.0 - 1.0, 0.0, 1.0);
}
