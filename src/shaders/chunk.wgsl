// Flat-shaded opaque geometry for the rendering smoke slice.
//
// No textures and no material lookup: per-vertex color times a single
// directional light plus ambient. Written for the vertex layout in
// `src/render.rs`: position (0), normal (1), color (2).

struct Camera {
    view_proj: mat4x4<f32>,
};

@group(0) @binding(0) var<uniform> camera: Camera;

struct VertexIn {
    @location(0) position: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) color: vec4<f32>,
};

struct VertexOut {
    @builtin(position) clip_position: vec4<f32>,
    @location(0) normal: vec3<f32>,
    @location(1) color: vec4<f32>,
};

@vertex
fn vs_main(in: VertexIn) -> VertexOut {
    var out: VertexOut;
    out.clip_position = camera.view_proj * vec4<f32>(in.position, 1.0);
    out.normal = in.normal;
    out.color = in.color;
    return out;
}

@fragment
fn fs_main(in: VertexOut) -> @location(0) vec4<f32> {
    let light_dir = normalize(vec3<f32>(0.45, 0.85, 0.30));
    let diffuse = max(dot(normalize(in.normal), light_dir), 0.0);
    let lit = 0.35 + 0.65 * diffuse;
    return vec4<f32>(in.color.rgb * lit, in.color.a);
}
