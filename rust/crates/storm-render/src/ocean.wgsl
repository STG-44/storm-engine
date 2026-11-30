// Preview water shading/ray intersection; optionally samples retained scalar SEA.
struct Camera {
    view_projection: mat4x4<f32>,
    inverse_view_projection: mat4x4<f32>,
    eye_time: vec4<f32>,
    light: vec4<f32>,
}
@group(0) @binding(0) var<uniform> camera: Camera;

struct Vertex {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
}

@vertex fn vertex_main(@builtin(vertex_index) index: u32) -> Vertex {
    let p = array(vec2(-1.0, -1.0), vec2(3.0, -1.0), vec2(-1.0, 3.0))[index];
    var output: Vertex;
    output.position = vec4(p, 0.0, 1.0);
    output.uv = vec2(p.x * 0.5 + 0.5, 0.5 - p.y * 0.5);
    return output;
}

fn sky(ray: vec3<f32>) -> vec3<f32> {
    let sun = pow(max(dot(ray, normalize(camera.light.xyz)), 0.0), 700.0);
    return mix(vec3(0.62, 0.78, 0.84), vec3(0.13, 0.36, 0.59), sqrt(max(ray.y, 0.0)))
        + sun * vec3(2.0, 1.7, 1.2);
}

struct Pixel {
    @location(0) color: vec4<f32>,
    @builtin(frag_depth) depth: f32,
}

@fragment fn fragment_main(input: Vertex) -> Pixel {
    let far = camera.inverse_view_projection
        * vec4(input.uv.x * 2.0 - 1.0, 1.0 - input.uv.y * 2.0, 1.0, 1.0);
    let eye = camera.eye_time.xyz;
    let ray = normalize(far.xyz / far.w - eye);
    let ray_dx = dpdx(ray);
    let ray_dy = dpdy(ray);
    var output: Pixel;
    output.color = vec4(sky(ray), 1.0);
    output.depth = 1.0;
    if ray.y < -0.0001 && eye.y > 0.0 {
        // Bracket the ray in the full crest/trough envelope, then bisect the
        // actual height field. This also supplies water depth for hull occlusion.
        let amplitude = select(waves.components[0].w + waves.components[1].w, native_sea.bounds.x, native_sea.camera.w != 0.0);
        var near = max(0.0, (amplitude - eye.y) / ray.y);
        var far_distance = (-amplitude - eye.y) / ray.y;
        if amplitude > 0.0 {
            for (var i = 0u; i < 18u; i += 1u) {
                let middle = (near + far_distance) * 0.5;
                let point = eye + ray * middle;
                var height = 0.0;
                if native_sea.camera.w != 0.0 { height = native_sea_surface(point.xz, false).x; }
                else { height = wave_surface(point.xz, camera.eye_time.w).x; }
                if point.y > height {
                    near = middle;
                } else {
                    far_distance = middle;
                }
            }
        }
        let distance = (near + far_distance) * 0.5;
        let p = eye + ray * distance;
        let time = camera.eye_time.w;
        let fade = 1.0 - smoothstep(camera.light.w * 3.0, camera.light.w * 12.0, distance);
        let surface = wave_surface(p.xz, time);
        var normal = normalize(vec3(
            fade * (-surface.y + 0.055 * cos(p.x * 0.6 + p.z * 0.28 - time * 1.1)
                + 0.025 * sin(p.z * 1.9 + time)),
            1.0,
            fade * (-surface.z + 0.06 * cos(p.z * 0.7 + p.x * 0.18 - time * 0.8)),
        ));
        if native_sea.camera.w != 0.0 { normal = native_sea_surface(p.xz, true).yzw; }
        normal = water_normal(p.xz, normal, ray, ray_dx, ray_dy, distance);
        let fresnel = 0.025 + 0.975 * pow(1.0 - max(dot(-ray, normal), 0.0), 5.0);
        let reflection = sky(reflect(ray, normal));
        let specular = pow(max(dot(reflect(-normalize(camera.light.xyz), normal), -ray), 0.0), 120.0);
        let water = mix(vec3(0.012, 0.095, 0.125), reflection, fresnel)
            + specular * vec3(0.9, 0.8, 0.56);
        let visibility = exp(-distance / (camera.light.w * 120.0));
        if native_sea.bounds.y > 0.5 {
            // The configured sky and horizon fog are already in the color target.
            output.color = vec4(water, visibility);
        } else {
            output.color = vec4(mix(output.color.rgb, water, visibility), 1.0);
        }
        let clip = camera.view_projection * vec4(p, 1.0);
        output.depth = clamp(clip.z / clip.w, 0.0, 1.0);
    } else if native_sea.bounds.y > 0.5 {
        discard;
    }
    return output;
}
