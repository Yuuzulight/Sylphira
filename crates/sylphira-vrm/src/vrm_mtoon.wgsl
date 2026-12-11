struct CameraUniform {
    view_proj: mat4x4<f32>,
    view: mat4x4<f32>,
    camera_pos: vec4<f32>,
    light_dir: vec4<f32>,
}

struct MaterialUniform {
    base_color_factor: vec4<f32>,
    shade_color_and_shift: vec4<f32>,
    rim_color_and_power: vec4<f32>,
    emissive_and_rim_lift: vec4<f32>,
    matcap_and_rim_mix: vec4<f32>,
    outline_color_and_width: vec4<f32>,
    base_uv_xform: vec4<f32>,
    shade_uv_xform: vec4<f32>,
    emissive_uv_xform: vec4<f32>,
    outline_uv_xform: vec4<f32>,
    uv_rotations: vec4<f32>,
    params: vec4<f32>,
    flags: vec4<u32>,
}

@group(0) @binding(0) var<uniform> cam: CameraUniform;

@group(1) @binding(0) var base_tex: texture_2d<f32>;
@group(1) @binding(1) var base_sampler: sampler;
@group(1) @binding(2) var shade_tex: texture_2d<f32>;
@group(1) @binding(3) var shade_sampler: sampler;
@group(1) @binding(4) var matcap_tex: texture_2d<f32>;
@group(1) @binding(5) var matcap_sampler: sampler;
@group(1) @binding(6) var emissive_tex: texture_2d<f32>;
@group(1) @binding(7) var emissive_sampler: sampler;
@group(1) @binding(8) var<uniform> mat: MaterialUniform;
@group(1) @binding(9) var outline_width_tex: texture_2d<f32>;
@group(1) @binding(10) var outline_width_sampler: sampler;

struct VertexInput {
    @location(0) position: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(2) uv: vec2<f32>,
}

struct VertexOutput {
    @builtin(position) clip_pos: vec4<f32>,
    @location(0) world_pos: vec3<f32>,
    @location(1) world_normal: vec3<f32>,
    @location(2) uv: vec2<f32>,
}

@vertex
fn vs_main(in: VertexInput) -> VertexOutput {
    var out: VertexOutput;
    let norm = normalize(in.normal);
    var pos = in.position;

    if mat.flags.w != 0u {
        let outline_mode = mat.flags.z;
        let uv_outline = transform_uv(in.uv, mat.outline_uv_xform, mat.uv_rotations.w);
        let width_scale =
            textureSampleLevel(outline_width_tex, outline_width_sampler, uv_outline, 0.0).g;
        let width = mat.outline_color_and_width.w * width_scale;
        if outline_mode == 1u {
            pos = pos + norm * width;
            out.clip_pos = cam.view_proj * vec4<f32>(pos, 1.0);
        } else if outline_mode == 2u {
            let clip = cam.view_proj * vec4<f32>(pos, 1.0);
            let clip_n = (cam.view_proj * vec4<f32>(norm, 0.0)).xy;
            let aspect = max(cam.light_dir.w, 1e-4);
            let aspect_n = vec2<f32>(clip_n.x * aspect, clip_n.y);
            let n_len = max(length(aspect_n), 1e-5);
            let dir = aspect_n / n_len;
            let offset = vec2<f32>(dir.x / aspect, dir.y) * (width * 1.5 * clip.w);
            out.clip_pos = vec4<f32>(clip.xy + offset, clip.z, clip.w);
        } else {
            out.clip_pos = cam.view_proj * vec4<f32>(pos, 1.0);
        }
    } else {
        out.clip_pos = cam.view_proj * vec4<f32>(pos, 1.0);
    }

    out.world_pos = pos;
    out.world_normal = norm;
    out.uv = in.uv;
    return out;
}

fn transform_uv(uv: vec2<f32>, xform: vec4<f32>, rot: f32) -> vec2<f32> {
    let s = sin(rot);
    let c = cos(rot);
    let scaled = uv * xform.zw;
    let rotated = vec2<f32>(scaled.x * c - scaled.y * s, scaled.x * s + scaled.y * c);
    return rotated + xform.xy;
}

fn linear_to_srgb(c: vec3<f32>) -> vec3<f32> {
    let clamped = clamp(c, vec3<f32>(0.0), vec3<f32>(1.0));
    let low = clamped * 12.92;
    let high = 1.055 * pow(clamped, vec3<f32>(1.0 / 2.4)) - vec3<f32>(0.055);
    return select(high, low, clamped <= vec3<f32>(0.0031308));
}

@fragment
fn fs_main(in: VertexOutput, @builtin(front_facing) front_facing: bool) -> @location(0) vec4<f32> {
    let uv_base = transform_uv(in.uv, mat.base_uv_xform, mat.uv_rotations.x);
    let uv_shade = transform_uv(in.uv, mat.shade_uv_xform, mat.uv_rotations.y);
    let uv_emissive = transform_uv(in.uv, mat.emissive_uv_xform, mat.uv_rotations.z);

    let base_sample = textureSample(base_tex, base_sampler, uv_base);
    let shade_sample = textureSample(shade_tex, shade_sampler, uv_shade);
    let emissive_sample = textureSample(emissive_tex, emissive_sampler, uv_emissive);

    let raw_alpha = clamp(base_sample.a * mat.base_color_factor.a, 0.0, 1.0);
    let alpha_mode = mat.flags.x;
    if alpha_mode == 1u && raw_alpha < mat.params.y {
        discard;
    }

    var n = normalize(in.world_normal);
    if !front_facing {
        n = -n;
    }
    let l = normalize(cam.light_dir.xyz);
    let ndotl = dot(n, l);

    let shade_shift = mat.shade_color_and_shift.w;
    let shade_toony = clamp(mat.params.x, 0.0, 1.0);
    let min_val = shade_shift;
    let max_val = mix(1.0, min_val, shade_toony);
    var light_intensity: f32;
    if max_val <= min_val + 1e-4 {
        light_intensity = select(0.0, 1.0, ndotl >= min_val);
    } else {
        light_intensity = smoothstep(min_val, max_val, ndotl);
    }

    let lit_col = base_sample.rgb * mat.base_color_factor.rgb;
    let shade_col = shade_sample.rgb * mat.shade_color_and_shift.rgb;

    // Outline pass
    if mat.flags.w != 0u {
        let out_col_base = mat.outline_color_and_width.xyz;
        let out_mix = clamp(mat.params.z, 0.0, 1.0);
        let out_rgb = mix(out_col_base, out_col_base * lit_col, out_mix);
        let out_srgb = linear_to_srgb(out_rgb);
        return vec4<f32>(out_srgb, 1.0);
    }

    var color: vec3<f32>;
    if mat.flags.y != 0u {
        color = lit_col;
    } else {
        color = mix(shade_col, lit_col, light_intensity);

        // Rim lighting
        let v = normalize(cam.camera_pos.xyz - in.world_pos);
        let rim_raw = clamp(1.0 - max(dot(n, v), 0.0) + mat.emissive_and_rim_lift.w, 0.0, 1.0);
        let rim_pow = max(mat.rim_color_and_power.w, 0.01);
        let rim_fresnel = pow(rim_raw, rim_pow);
        let rim_mix = mix(1.0, light_intensity, clamp(mat.matcap_and_rim_mix.w, 0.0, 1.0));
        color += mat.rim_color_and_power.xyz * (rim_fresnel * rim_mix);

        // Matcap additive highlight
        let view_n = normalize((cam.view * vec4<f32>(n, 0.0)).xyz);
        let matcap_uv = clamp(
            vec2<f32>(view_n.x * 0.5 + 0.5, 0.5 - view_n.y * 0.5),
            vec2<f32>(0.001, 0.001),
            vec2<f32>(0.999, 0.999),
        );
        let matcap_sample = textureSample(matcap_tex, matcap_sampler, matcap_uv);
        color += matcap_sample.rgb * mat.matcap_and_rim_mix.xyz;
    }

    color += emissive_sample.rgb * mat.emissive_and_rim_lift.xyz;

    let alpha = select(raw_alpha, 1.0, alpha_mode != 2u);
    let srgb = linear_to_srgb(color);
    return vec4<f32>(srgb * alpha, alpha);
}
