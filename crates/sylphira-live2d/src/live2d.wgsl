struct VertexInput {
    @location(0) position: vec2f,
    @location(1) uv: vec2f,
    @location(2) multiply: vec4f,
    @location(3) screen: vec4f,
    @location(4) mode: u32,
}

struct VertexOutput {
    @builtin(position) position: vec4f,
    @location(0) uv: vec2f,
    @location(1) @interpolate(flat) multiply: vec4f,
    @location(2) @interpolate(flat) screen: vec4f,
    @location(3) @interpolate(flat) mode: u32,
}

@group(0) @binding(0) var atlas: texture_2d<f32>;
@group(0) @binding(1) var atlas_sampler: sampler;
@group(1) @binding(0) var clipping: texture_2d<f32>;
@group(1) @binding(1) var backdrop: texture_2d<f32>;

@vertex
fn vertex(input: VertexInput) -> VertexOutput {
    return VertexOutput(
        vec4f(input.position, 0.0, 1.0),
        input.uv,
        input.multiply,
        input.screen,
        input.mode,
    );
}

fn color(input: VertexOutput, texel: vec4f, coverage: f32) -> vec4f {
    let tint = texel.rgb * input.multiply.rgb;
    let screened = tint + (vec3f(texel.a) - tint) * input.screen.rgb;
    return vec4f(screened, texel.a) * (input.multiply.a * coverage);
}

fn mask_coverage(input: VertexOutput) -> f32 {
    let coverage = textureLoad(clipping, vec2i(input.position.xy), 0).r;
    return mix(coverage, 1.0 - coverage, input.screen.a);
}

fn load_clamped(tex: texture_2d<f32>, pos: vec4f) -> vec4f {
    let raw = textureLoad(tex, vec2i(pos.xy), 0);
    return vec4f(min(raw.rgb, vec3f(raw.a)), raw.a);
}

fn color_burn_ch(b: f32, s: f32) -> f32 {
    if b >= 1.0 {
        return 1.0;
    }
    if s <= 0.0 {
        return 0.0;
    }
    return clamp(1.0 - min((1.0 - b) / s, 1.0), 0.0, 1.0);
}

fn color_dodge_ch(b: f32, s: f32) -> f32 {
    if b <= 0.0 {
        return 0.0;
    }
    if s >= 1.0 {
        return 1.0;
    }
    return clamp(b / (1.0 - s), 0.0, 1.0);
}

fn overlay_ch(b: f32, s: f32) -> f32 {
    if b <= 0.5 {
        return 2.0 * b * s;
    }
    return 1.0 - 2.0 * (1.0 - b) * (1.0 - s);
}

fn soft_light_ch(b: f32, s: f32) -> f32 {
    if s <= 0.5 {
        return clamp(b - (1.0 - 2.0 * s) * b * (1.0 - b), 0.0, 1.0);
    }
    var d: f32;
    if b <= 0.25 {
        d = ((16.0 * b - 12.0) * b + 4.0) * b;
    } else {
        d = sqrt(max(b, 0.0));
    }
    return clamp(b + (2.0 * s - 1.0) * (d - b), 0.0, 1.0);
}

fn hard_light_ch(b: f32, s: f32) -> f32 {
    if s <= 0.5 {
        return 2.0 * b * s;
    }
    return 1.0 - 2.0 * (1.0 - b) * (1.0 - s);
}

fn lum(c: vec3f) -> f32 {
    return 0.3 * c.r + 0.59 * c.g + 0.11 * c.b;
}

fn clip_color(c: vec3f) -> vec3f {
    let l = clamp(lum(c), 0.0, 1.0);
    let n = min(c.r, min(c.g, c.b));
    let x = max(c.r, max(c.g, c.b));
    var out = c;
    if n < 0.0 && (l - n) > 1e-6 {
        out = vec3f(l) + (out - vec3f(l)) * (l / (l - n));
    }
    if x > 1.0 && (x - l) > 1e-6 {
        out = vec3f(l) + (out - vec3f(l)) * ((1.0 - l) / (x - l));
    }
    return clamp(out, vec3f(0.0), vec3f(1.0));
}

fn set_lum(c: vec3f, target_lum: f32) -> vec3f {
    let d = target_lum - lum(c);
    return clip_color(c + vec3f(d));
}

fn sat(c: vec3f) -> f32 {
    return max(c.r, max(c.g, c.b)) - min(c.r, min(c.g, c.b));
}

fn set_sat(c: vec3f, target_sat: f32) -> vec3f {
    var arr = array<f32, 3>(c.r, c.g, c.b);
    var idx = array<u32, 3>(0u, 1u, 2u);
    if arr[idx[0]] > arr[idx[1]] {
        let t = idx[0];
        idx[0] = idx[1];
        idx[1] = t;
    }
    if arr[idx[1]] > arr[idx[2]] {
        let t = idx[1];
        idx[1] = idx[2];
        idx[2] = t;
    }
    if arr[idx[0]] > arr[idx[1]] {
        let t = idx[0];
        idx[0] = idx[1];
        idx[1] = t;
    }
    let min_i = idx[0];
    let mid_i = idx[1];
    let max_i = idx[2];
    var out = array<f32, 3>(0.0, 0.0, 0.0);
    let range = arr[max_i] - arr[min_i];
    if range > 1e-6 {
        out[mid_i] = ((arr[mid_i] - arr[min_i]) * target_sat) / range;
        out[max_i] = target_sat;
    }
    return vec3f(out[0], out[1], out[2]);
}

fn blend_straight(cb: vec3f, cs: vec3f, mode: u32) -> vec3f {
    switch mode {
        case 3u: {
            return min(cb + cs, vec3f(1.0));
        }
        case 5u: {
            return min(cb, cs);
        }
        case 6u: {
            return cb * cs;
        }
        case 7u: {
            return vec3f(
                color_burn_ch(cb.r, cs.r),
                color_burn_ch(cb.g, cs.g),
                color_burn_ch(cb.b, cs.b),
            );
        }
        case 8u: {
            return max(cb + cs - vec3f(1.0), vec3f(0.0));
        }
        case 9u: {
            return max(cb, cs);
        }
        case 10u: {
            return cb + cs - cb * cs;
        }
        case 11u: {
            return vec3f(
                color_dodge_ch(cb.r, cs.r),
                color_dodge_ch(cb.g, cs.g),
                color_dodge_ch(cb.b, cs.b),
            );
        }
        case 12u: {
            return vec3f(
                overlay_ch(cb.r, cs.r),
                overlay_ch(cb.g, cs.g),
                overlay_ch(cb.b, cs.b),
            );
        }
        case 13u: {
            return vec3f(
                soft_light_ch(cb.r, cs.r),
                soft_light_ch(cb.g, cs.g),
                soft_light_ch(cb.b, cs.b),
            );
        }
        case 14u: {
            return vec3f(
                hard_light_ch(cb.r, cs.r),
                hard_light_ch(cb.g, cs.g),
                hard_light_ch(cb.b, cs.b),
            );
        }
        case 15u: {
            return clamp(cb + 2.0 * cs - vec3f(1.0), vec3f(0.0), vec3f(1.0));
        }
        case 16u: {
            return set_lum(set_sat(cs, sat(cb)), lum(cb));
        }
        case 17u: {
            return set_lum(cs, lum(cb));
        }
        default: {
            return cs;
        }
    }
}

fn blend_extended(src: vec4f, pos: vec4f, mode: u32) -> vec4f {
    let dst = load_clamped(backdrop, pos);
    let out_a = clamp(src.a + dst.a * (1.0 - src.a), 0.0, 1.0);
    if mode == 4u {
        return vec4f(clamp(src.rgb + dst.rgb, vec3f(0.0), vec3f(out_a)), out_a);
    }
    if src.a <= 1e-6 || dst.a <= 1e-6 {
        let out_rgb = src.rgb + dst.rgb * (1.0 - src.a);
        return vec4f(clamp(out_rgb, vec3f(0.0), vec3f(out_a)), out_a);
    }
    let cb = clamp(dst.rgb / dst.a, vec3f(0.0), vec3f(1.0));
    let cs = clamp(src.rgb / src.a, vec3f(0.0), vec3f(1.0));
    let blended = blend_straight(cb, cs, mode);
    let out_rgb = (1.0 - dst.a) * src.rgb + (1.0 - src.a) * dst.rgb + src.a * dst.a * blended;
    return vec4f(clamp(out_rgb, vec3f(0.0), vec3f(out_a)), out_a);
}

@fragment
fn plain(input: VertexOutput) -> @location(0) vec4f {
    return color(input, textureSample(atlas, atlas_sampler, input.uv), 1.0);
}

@fragment
fn clipped(input: VertexOutput) -> @location(0) vec4f {
    return color(input, textureSample(atlas, atlas_sampler, input.uv), mask_coverage(input));
}

@fragment
fn plain_ext(input: VertexOutput) -> @location(0) vec4f {
    let src = color(input, textureSample(atlas, atlas_sampler, input.uv), 1.0);
    return blend_extended(src, input.position, input.mode);
}

@fragment
fn clipped_ext(input: VertexOutput) -> @location(0) vec4f {
    let src = color(input, textureSample(atlas, atlas_sampler, input.uv), mask_coverage(input));
    return blend_extended(src, input.position, input.mode);
}

@fragment
fn offscreen_plain(input: VertexOutput) -> @location(0) vec4f {
    return color(input, load_clamped(atlas, input.position), 1.0);
}

@fragment
fn offscreen_clipped(input: VertexOutput) -> @location(0) vec4f {
    return color(input, load_clamped(atlas, input.position), mask_coverage(input));
}

@fragment
fn offscreen_plain_ext(input: VertexOutput) -> @location(0) vec4f {
    let src = color(input, load_clamped(atlas, input.position), 1.0);
    return blend_extended(src, input.position, input.mode);
}

@fragment
fn offscreen_clipped_ext(input: VertexOutput) -> @location(0) vec4f {
    let src = color(input, load_clamped(atlas, input.position), mask_coverage(input));
    return blend_extended(src, input.position, input.mode);
}

@fragment
fn mask(input: VertexOutput) -> @location(0) vec4f {
    let alpha = textureSample(atlas, atlas_sampler, input.uv).a;
    return vec4f(alpha);
}

@vertex
fn fullscreen(@builtin(vertex_index) i: u32) -> @builtin(position) vec4f {
    let positions = array(vec2f(-1.0, -1.0), vec2f(3.0, -1.0), vec2f(-1.0, 3.0));
    return vec4f(positions[i], 0.0, 1.0);
}

@fragment
fn finish_frame(@builtin(position) position: vec4f) -> @location(0) vec4f {
    // Classic additive blending preserves destination alpha. Clamp its RGB
    // to that alpha so compositors can consume the resulting frame directly.
    return load_clamped(atlas, position);
}
