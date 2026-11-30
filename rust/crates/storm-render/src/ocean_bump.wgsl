@group(1) @binding(0) var bump_volume: texture_3d<f32>;
@group(1) @binding(1) var bump_sampler: sampler;
@group(1) @binding(2) var<uniform> bump: vec4<f32>; // scale, phase, enabled, simple

fn water_normal(
    point: vec2<f32>,
    normal: vec3<f32>,
    ray: vec3<f32>,
    ray_dx: vec3<f32>,
    ray_dy: vec3<f32>,
    distance: f32,
) -> vec3<f32> {
    if bump.z == 0.0 { return normal; }
    // SEA uses world X/Z displaced by the geometric normal. Native Z is reflected.
    let scale = vec2(bump.x, -bump.x);
    let uv = (point - normal.xz * 5.3) * scale;
    let ddx = distance * (ray_dx.xz - ray.xz * (ray_dx.y / ray.y)) * scale;
    let ddy = distance * (ray_dy.xz - ray.xz * (ray_dy.y / ray.y)) * scale;
    // Naga emits incompatible Metal gradients for 3D textures with textureSampleGrad.
    let footprint_squared = max(dot(ddx, ddx), dot(ddy, ddy)) * (128.0 * 128.0);
    let lod = 0.5 * log2(max(footprint_squared, 1.0));
    let local = textureSampleLevel(bump_volume, bump_sampler, vec3(uv, bump.y), lod).bgr * 2.0 - 1.0;
    if bump.w != 0.0 {
        // Sea3 uses the packed X/Z values to perturb reflections.
        return normalize(normal + 0.08 * vec3(local.x, 0.0, -local.z));
    }
    let tangent = normalize(vec3(1.0, 0.0, 0.0) - normal * normal.x);
    let bitangent = cross(tangent, normal);
    return normalize(local.x * tangent + local.y * normal - local.z * bitangent);
}
