#version 450
// Hands a frame on as Wayland wants it. The frame was drawn premultiplied
// in linear light, which is how colors mix rightly, and an sRGB target
// encodes each part of that as it is: sRGB(color × alpha). The compositor
// reads premultiplied sRGB instead, sRGB(color) × alpha, and the two differ
// wherever the frame is translucent and not black: white at a tenth of
// alpha would be stored three times too bright, and show so. So each pixel
// is made straight, encoded, and premultiplied again; written into the
// same sRGB target, it is first decoded, which the target undoes.

layout(set = 0, binding = 0) uniform sampler2D frame;

layout(location = 0) out vec4 out_color;

vec3 encode(vec3 c) {
    return mix(c * 12.92, 1.055 * pow(c, vec3(1.0 / 2.4)) - 0.055, step(0.0031308, c));
}

vec3 decode(vec3 e) {
    return mix(e / 12.92, pow((e + 0.055) / 1.055, vec3(2.4)), step(0.04045, e));
}

void main() {
    vec4 p = texelFetch(frame, ivec2(gl_FragCoord.xy), 0);
    if (p.a <= 0.0 || p.a >= 1.0) {
        out_color = p;
        return;
    }
    vec3 straight = min(p.rgb / p.a, vec3(1.0));
    out_color = vec4(decode(encode(straight) * p.a), p.a);
}
