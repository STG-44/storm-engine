struct PointLight {
    position_range: vec4<f32>,
    color_constant: vec4<f32>,
    attenuation: vec4<f32>,
}
struct Camera {
    view_projection: mat4x4<f32>,
    inverse_view_projection: mat4x4<f32>,
    eye_time: vec4<f32>,
    light: vec4<f32>,
    light_count: vec4<u32>,
    point_lights: array<PointLight, 7>,
}
@group(0) @binding(0) var<uniform> camera: Camera;
struct Object { matrix:mat4x4<f32>, damage:vec3<u32>, ambient:u32, uv_offset:vec4<f32>, appearance:vec4<f32>, }
@group(0) @binding(1) var<uniform> object: Object;
const ENVIRONMENT_REFLECTION: u32 = 8u;
@group(1) @binding(0) var surface: texture_2d<f32>;
@group(1) @binding(1) var surface_sampler: sampler;

struct Output {
    @builtin(position) clip: vec4<f32>,
    @location(0) normal: vec3<f32>,
    @location(1) uv: vec2<f32>,
    @location(2) color: vec4<f32>,
    @location(3) world_position: vec3<f32>,
    @location(4) uv1: vec2<f32>,
    @location(5) reflection_direction: vec3<f32>,
}

@vertex fn vertex_main(
    @location(0) position: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) uv: vec2<f32>,
    @location(3) color: vec4<f32>,
    @location(9) uv1: vec2<f32>,
) -> Output {
    return model_vertex(position, normal, uv, uv1, color, object.matrix);
}

@vertex fn instanced_vertex(
    @location(0) position: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) uv: vec2<f32>,
    @location(3) color: vec4<f32>,
    @location(4) vx: vec4<f32>,
    @location(5) vy: vec4<f32>,
    @location(6) vz: vec4<f32>,
    @location(7) translation: vec4<f32>,
    @location(8) atlas: vec4<f32>,
    @location(9) uv1: vec2<f32>,
) -> Output {
    return model_vertex(position, normal, uv * atlas.xy + atlas.zw, uv1, color, mat4x4(vx, vy, vz, translation) * object.matrix);
}

@vertex fn grass_vertex(
    @location(0) position: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) uv: vec2<f32>,
    @location(4) vx: vec4<f32>,
    @location(5) vy: vec4<f32>,
    @location(6) vz: vec4<f32>,
    @location(7) translation: vec4<f32>,
    @location(8) atlas: vec4<f32>,
    @location(10) tint: vec4<f32>,
) -> Output {
    let rgb = vec3u(object.ambient >> 16u, object.ambient >> 8u, object.ambient) & vec3u(255u);
    let color = vec4(vec3f(rgb) / 255.0 + tint.rgb * position.y, tint.a);
    return model_vertex(position, normal, uv * atlas.xy + atlas.zw, vec2f(0.0), color, mat4x4(vx, vy, vz, translation) * object.matrix);
}

fn model_vertex(position:vec3<f32>, normal:vec3<f32>, uv:vec2<f32>, uv1:vec2<f32>, color:vec4<f32>, matrix:mat4x4<f32>) -> Output {
    var output: Output;
    let world_position = matrix * vec4(position, 1.0);
    output.clip = camera.view_projection * world_position;
    output.normal = (matrix * vec4(normal, 0.0)).xyz;
    if ((object.damage.z & 1u) != 0u) {
        // Runtime MODELR roots may include nonuniform scale/shear. Cofactors
        // give the inverse-transpose direction without division before the
        // fragment normalizes it. Preview paths retain their preceding math.
        let x=matrix[0].xyz;
        let y=matrix[1].xyz;
        let z=matrix[2].xyz;
        output.normal=(cross(y,z)*normal.x+cross(z,x)*normal.y+cross(x,y)*normal.z)
            *sign(dot(x,cross(y,z)));
    }
    output.uv = uv + object.uv_offset.xy;
    output.uv1 = uv1 + object.uv_offset.zw;
    if (object.damage.z & ENVIRONMENT_REFLECTION) != 0u {
        // BLADE's inverse view rotation makes the generated reflection world-space.
        // Restore the native Z direction before sampling the authored cube map.
        let incident = world_position.xyz - camera.eye_time.xyz;
        let view_ray = incident * inverseSqrt(max(dot(incident, incident), 1e-12));
        let n = output.normal * inverseSqrt(max(dot(output.normal, output.normal), 1e-12));
        output.reflection_direction = reflect(view_ray, n) * vec3f(1.0, 1.0, -1.0);
    }
    output.color = color;
    output.world_position = world_position.xyz;
    return output;
}

@group(1) @binding(2) var auxiliary_texture:texture_2d<f32>;
@group(1) @binding(3) var mask_wrap:sampler;
@group(1) @binding(4) var mask_mirror_u:sampler;
@group(1) @binding(5) var environment_map: texture_cube<f32>;
fn sail_mask_uv(uv:vec2<f32>)->vec2<f32> {
    // SAILONE::SetTexGrid tu3/tv3. V offset distinguishes the two topologies.
    return vec2(1.0+uv.x*0.5,uv.y*0.5+select(0.0,0.5,object.damage.y!=0u));
}
fn shade(input:Output,texel:vec4<f32>,alpha:f32)->vec4<f32> {
    let face_normal=cross(dpdx(input.world_position),dpdy(input.world_position));
    let candidate=select(face_normal,input.normal,dot(input.normal,input.normal)>1e-8);
    let normal=candidate*inverseSqrt(max(dot(candidate,candidate),1e-12));
    let light=0.35+0.65*abs(dot(normal,normalize(camera.light.xyz)));
    return vec4(texel.rgb*input.color.rgb*light*vec3(1.02,1.0,0.96),alpha);
}
@fragment fn sail_intact_fragment(input:Output)->@location(0) vec4<f32> {
    let texel=textureSample(surface,surface_sampler,input.uv);
    let alpha=texel.a*textureSample(auxiliary_texture,mask_wrap,sail_mask_uv(input.uv)).a;
    if alpha<=160.0/255.0 {discard;}
    return shade(input,texel,alpha);
}
@fragment fn sail_hole_fragment(input:Output)->@location(0) vec4<f32> {
    let texel=textureSample(surface,surface_sampler,input.uv);
    let alpha=texel.a*textureSample(auxiliary_texture,mask_mirror_u,sail_mask_uv(input.uv)).a;
    if alpha<=160.0/255.0 {discard;}
    return shade(input,texel,alpha);
}
fn model_normal(input: Output) -> vec3<f32> {
    // Some original models (including cannon_x.gm) contain only zero normals.
    let face_normal = cross(dpdx(input.world_position), dpdy(input.world_position));
    let candidate = select(face_normal, input.normal, dot(input.normal, input.normal) > 1e-8);
    return candidate * inverseSqrt(max(dot(candidate, candidate), 1e-12));
}

fn model_point_light(input: Output, normal: vec3<f32>) -> vec3<f32> {
    var result = vec3f(0.0);
    for (var i = 0u; i < camera.light_count.x; i += 1u) {
        let light = camera.point_lights[i];
        let to_light = light.position_range.xyz - input.world_position;
        let squared = dot(to_light, to_light);
        let distance = sqrt(squared);
        if distance > 0.0 && distance < light.position_range.w {
            let cosine = max(0.0, dot(normal, to_light / distance));
            let attenuation = light.color_constant.w + dot(light.attenuation.xy, vec2f(distance, squared));
            if attenuation > 0.0 {
                result += light.color_constant.rgb * (cosine / attenuation);
            }
        }
    }
    return result;
}

fn lit_model_color(input: Output, color: vec3<f32>) -> vec3<f32> {
    let normal = model_normal(input);
    let points = model_point_light(input, normal);
    if object.ambient != 0u {
        let rgb = vec3u(object.ambient >> 16u, object.ambient >> 8u, object.ambient) & vec3u(255u);
        let ambient = vec3f(rgb) / 255.0;
        let direct = 0.65 * abs(dot(normal, normalize(camera.light.xyz)));
        return color * input.color.rgb * saturate(ambient + vec3f(direct) + points);
    }
    let light = 0.35 + 0.65 * abs(dot(normal, normalize(camera.light.xyz)));
    return color * input.color.rgb * (light * vec3(1.02, 1.0, 0.96) + points);
}

// The original fixed-function stages interpolate and multiply encoded
// channels. Encoded material views bypass sampler sRGB decoding.
fn decode_srgb(rgb: vec3<f32>) -> vec3<f32> {
    return select(pow((rgb + 0.055) / 1.055, vec3f(2.4)), rgb / 12.92, rgb <= vec3f(0.04045));
}
fn model_color(input: Output, base: vec3<f32>) -> vec3<f32> {
    if (object.damage.z & 2u) != 0u {
        var diffuse_input = base;
        if (object.damage.z & 4u) != 0u {
            let detail = textureSample(auxiliary_texture, mask_wrap, input.uv1).rgb;
            diffuse_input = saturate(2.0 * diffuse_input * detail);
        }
        let diffuse = input.color.rgb + model_point_light(input, model_normal(input));
        return decode_srgb(saturate(2.0 * diffuse_input * diffuse));
    }
    return lit_model_color(input, base);
}

@fragment fn fragment_main(input: Output) -> @location(0) vec4<f32> {
    let texel = textureSample(surface, surface_sampler, input.uv);
    let color = model_color(input, texel.rgb);
    if texel.a < 0.25 {
        discard;
    }
    return vec4(color, 1.0);
}

fn animation_diffuse(input: Output, base: vec3<f32>) -> vec3<f32> {
    let diffuse = saturate(lit_model_color(input, vec3f(1.0)));
    return saturate(2.0 * base * diffuse);
}

@fragment fn character_animation_fragment(input: Output) -> @location(0) vec4<f32> {
    let base = textureSample(surface, surface_sampler, input.uv);
    return vec4(decode_srgb(animation_diffuse(input, base.rgb)), object.appearance.x);
}

@fragment fn character_item_fragment(input: Output) -> @location(0) vec4<f32> {
    let texel = textureSample(surface, surface_sampler, input.uv);
    var rgb = animation_diffuse(input, texel.rgb);
    if (object.damage.z & ENVIRONMENT_REFLECTION) != 0u {
        let environment = textureSample(environment_map, surface_sampler, input.reflection_direction);
        rgb = mix(rgb, environment.rgb, texel.a);
    }
    return vec4(decode_srgb(rgb), 1.0);
}

@fragment fn location_windows_fragment(input: Output) -> @location(0) vec4<f32> {
    let texel = textureSample(surface, surface_sampler, input.uv);
    return vec4(model_color(input, texel.rgb), texel.a);
}

@fragment fn location_waterfall_fragment(input: Output) -> @location(0) vec4<f32> {
    let base = textureSample(surface, surface_sampler, input.uv);
    var opacity = base.a;
    if (object.damage.z & 4u) != 0u {
        opacity *= textureSample(auxiliary_texture, mask_wrap, input.uv1).a;
    }
    return vec4(decode_srgb(saturate(2.0 * base.rgb * input.color.rgb)), opacity);
}

@fragment fn grass_fragment(input: Output) -> @location(0) vec4<f32> {
    let texel = textureSample(surface, surface_sampler, input.uv);
    let coverage = texel.a * input.color.a;
    if coverage <= 80.0 / 255.0 {
        discard;
    }
    return vec4(decode_srgb(saturate(texel.rgb * input.color.rgb)), coverage);
}

@fragment fn particle_fragment(input: Output) -> @location(0) vec4<f32> {
    let texel=textureSample(surface,surface_sampler,input.uv);
    return vec4(texel.rgb*input.color.rgb,texel.a*input.color.a);
}


@fragment fn menu_fragment(input: Output) -> @location(0) vec4<f32> {
    let texel = textureSample(surface, surface_sampler, input.uv);
    if texel.a < 1.0 / 255.0 {
        discard;
    }
    return texel;
}
