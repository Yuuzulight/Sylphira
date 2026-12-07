struct CompositeParams {
    bg_color: vec4f,
    unpremultiply: u32,
    is_srgb: u32,
    _pad0: u32,
    _pad1: u32,
}

@group(0) @binding(0) var avatar_tex: texture_2d<f32>;
@group(0) @binding(1) var avatar_sampler: sampler;
@group(0) @binding(2) var<uniform> params: CompositeParams;

struct VsOut {
    @builtin(position) pos: vec4f,
    @location(0) uv: vec2f,
}

@vertex
fn vs_main(@builtin(vertex_index) idx: u32) -> VsOut {
    let positions = array(
        vec2f(-1.0, -1.0),
        vec2f(3.0, -1.0),
        vec2f(-1.0, 3.0),
    );
    let p = positions[idx];
    let uv = vec2f(p.x * 0.5 + 0.5, 0.5 - p.y * 0.5);
    return VsOut(vec4f(p, 0.0, 1.0), uv);
}

fn srgb_to_linear(c: vec3f) -> vec3f {
    let low = c / 12.92;
    let high = pow((c + vec3f(0.055)) / 1.055, vec3f(2.4));
    return select(high, low, c <= vec3f(0.04045));
}

@fragment
fn fs_main(in: VsOut) -> @location(0) vec4f {
    let raw = textureSample(avatar_tex, avatar_sampler, in.uv);
    let alpha = clamp(raw.a, 0.0, 1.0);
    let premul_rgb = min(raw.rgb, vec3f(alpha));
    let bg = params.bg_color;
    var out_rgb = premul_rgb + bg.rgb * (1.0 - alpha);
    var out_a = alpha + bg.a * (1.0 - alpha);
    if params.unpremultiply != 0u {
        out_rgb = select(vec3f(0.0), out_rgb / max(out_a, 1e-5), out_a > 1e-5);
    }
    if params.is_srgb != 0u {
        if params.unpremultiply == 0u && out_a > 1e-5 {
            let straight = clamp(out_rgb / out_a, vec3f(0.0), vec3f(1.0));
            out_rgb = srgb_to_linear(straight) * out_a;
        } else {
            out_rgb = srgb_to_linear(clamp(out_rgb, vec3f(0.0), vec3f(1.0)));
        }
    }
    return vec4f(out_rgb, out_a);
}
