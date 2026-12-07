struct View {
    projection: mat4x4<f32>,
    right: vec4<f32>,
    up: vec4<f32>,
};

@group(0) @binding(0) var<uniform> view: View;
@group(1) @binding(0) var atlas: texture_2d<f32>;
@group(1) @binding(1) var atlas_sampler: sampler;

struct SpriteVertex {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) shade_alpha: vec2<f32>,
};

@vertex
fn vertex(
    @builtin(vertex_index) index: u32,
    @location(0) position_angle: vec4<f32>,
    @location(1) shade_alpha_u: vec3<f32>,
) -> SpriteVertex {
    let u = f32(index / 2u);
    let v = f32(index % 2u);
    let x = 2.0 * u - 1.0;
    let y = 1.0 - 2.0 * v;
    let sin_angle = sin(position_angle.w);
    let cos_angle = cos(position_angle.w);
    let world = vec4(position_angle.xyz, 1.0)
        + view.right * (x * cos_angle + y * sin_angle)
        + view.up * (y * cos_angle - x * sin_angle);
    return SpriteVertex(
        view.projection * world,
        vec2(shade_alpha_u.z + u * 0.25, v),
        shade_alpha_u.xy,
    );
}

@fragment
fn fragment(sprite: SpriteVertex) -> @location(0) vec4<f32> {
    let alpha = textureSample(atlas, atlas_sampler, sprite.uv).a * sprite.shade_alpha.y;
    // LocFly sends its shade directly as the original diffuse color byte.
    let shade = sprite.shade_alpha.x;
    let linear_shade = select(pow((shade + 0.055) / 1.055, 2.4), shade / 12.92, shade <= 0.04045);
    return vec4(vec3(linear_shade), alpha);
}
