// Fullscreen blit for the painted menu image.
//
// The menu is painted on the CPU (`lithicraft::ui::paint`) and uploaded as a
// texture; this shader draws that texture over the whole target with nearest
// sampling, so the pixels the window shows are the pixels the paint produced.
// The texture is sRGB so sampling decodes to linear and the sRGB target encodes
// back to the same bytes; a non-sRGB target would shift the colours.

struct VertexOutput {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
};

@group(0) @binding(0) var menu_texture: texture_2d<f32>;
@group(0) @binding(1) var menu_sampler: sampler;

@vertex
fn vs_main(
    @location(0) position: vec2<f32>,
    @location(1) uv: vec2<f32>,
) -> VertexOutput {
    var out: VertexOutput;
    out.position = vec4<f32>(position, 0.0, 1.0);
    out.uv = uv;
    return out;
}

@fragment
fn fs_main(in: VertexOutput) -> @location(0) vec4<f32> {
    return textureSample(menu_texture, menu_sampler, in.uv);
}
