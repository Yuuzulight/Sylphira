struct VertexInput {
    @location(0) position: vec2f,
    @location(1) uv: vec2f,
    @location(2) multiply: vec4f,
    @location(3) screen: vec4f,
}

struct VertexOutput {
    @builtin(position) position: vec4f,
    @location(0) uv: vec2f,
    @location(1) @interpolate(flat) multiply: vec4f,
    @location(2) @interpolate(flat) screen: vec4f,
}

@group(0) @binding(0) var atlas: texture_2d<f32>;
@group(0) @binding(1) var atlas_sampler: sampler;
@group(1) @binding(0) var clipping: texture_2d<f32>;

@vertex
fn vertex(input: VertexInput) -> VertexOutput {
    return VertexOutput(vec4f(input.position, 0.0, 1.0), input.uv, input.multiply, input.screen);
}

fn color(input: VertexOutput, texel: vec4f, coverage: f32) -> vec4f {
    let tint = texel.rgb * input.multiply.rgb;
    let screened = tint + (vec3f(texel.a) - tint) * input.screen.rgb;
    return vec4f(screened, texel.a) * (input.multiply.a * coverage);
}

@fragment
fn plain(input: VertexOutput) -> @location(0) vec4f {
    return color(input, textureSample(atlas, atlas_sampler, input.uv), 1.0);
}

@fragment
fn clipped(input: VertexOutput) -> @location(0) vec4f {
    let coverage = textureLoad(clipping, vec2i(input.position.xy), 0).r;
    let alpha = mix(coverage, 1.0 - coverage, input.screen.a);
    return color(input, textureSample(atlas, atlas_sampler, input.uv), alpha);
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
    let color = textureLoad(atlas, vec2i(position.xy), 0);
    // Classic additive blending preserves destination alpha. Clamp its RGB
    // to that alpha so compositors can consume the resulting frame directly.
    return vec4f(min(color.rgb, vec3f(color.a)), color.a);
}
