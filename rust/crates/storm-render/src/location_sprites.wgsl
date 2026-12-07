struct View {
    projection: mat4x4<f32>,
    right: vec4<f32>,
    up: vec4<f32>,
    fog: vec4<f32>,
    material: vec4<f32>,
};

@group(0) @binding(0) var<uniform> view: View;
@group(1) @binding(0) var atlas: texture_2d<f32>;
@group(1) @binding(1) var atlas_sampler: sampler;

struct SpriteVertex {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) shade_alpha: vec2<f32>,
    @location(2) depth: f32,
};

@vertex
fn vertex(
    @builtin(vertex_index) index: u32,
    @location(0) position_angle: vec4<f32>,
    @location(1) shade_alpha_column_size: vec4<f32>,
) -> SpriteVertex {
    let u = f32(index / 2u);
    let v = f32(index % 2u);
    let x = 2.0 * u - 1.0;
    let y = 1.0 - 2.0 * v;
    let sin_angle = sin(position_angle.w);
    let cos_angle = cos(position_angle.w);
    let extent = 0.5 * shade_alpha_column_size.w;
    let world = vec4(position_angle.xyz, 1.0)
        + extent * (view.right * (x * cos_angle + y * sin_angle)
        + view.up * (y * cos_angle - x * sin_angle));
    let clip = view.projection * world;
    return SpriteVertex(
        clip,
        vec2((shade_alpha_column_size.z + u) * view.material.x, v),
        shade_alpha_column_size.xy,
        clip.w,
    );
}

@fragment
fn fragment(sprite: SpriteVertex) -> @location(0) vec4<f32> {
    let texel = textureSample(atlas, atlas_sampler, sprite.uv);
    let alpha = texel.a * sprite.shade_alpha.y;
    if view.material.y != 0.0 {
        let visibility = exp(-max(sprite.depth, 0.0) * view.fog.w);
        let fog = decode_srgb(view.fog.rgb);
        return vec4(mix(fog, texel.rgb, visibility), alpha);
    }
    // LocFly sends its shade directly as the original diffuse color byte.
    return vec4(decode_srgb(vec3(sprite.shade_alpha.x)), alpha);
}

fn decode_srgb(rgb: vec3<f32>) -> vec3<f32> {
    return select(pow((rgb + 0.055) / 1.055, vec3(2.4)), rgb / 12.92, rgb <= vec3(0.04045));
}
