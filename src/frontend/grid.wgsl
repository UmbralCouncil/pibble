struct VertexOut {
    @builtin(position) position: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) color: vec3<f32>,
}

@group(0) @binding(0) var atlas: texture_2d<f32>;
@group(0) @binding(1) var atlas_sampler: sampler;

@group(0) @binding(2) var logo: texture_2d<f32>;

@vertex
fn vertex(
    @builtin(vertex_index) index: u32,
    @location(0) rect: vec4<f32>,
    @location(1) uv_rect: vec4<f32>,
    @location(2) color: vec3<f32>,
) -> VertexOut {
    let corners = array(
        vec2(0.0, 0.0), vec2(0.0, 1.0), vec2(1.0, 0.0),
        vec2(1.0, 0.0), vec2(0.0, 1.0), vec2(1.0, 1.0),
    );
    let corner = corners[index];
    return VertexOut(
        vec4(mix(rect.xy, rect.zw, corner), 0.0, 1.0),
        mix(uv_rect.xy, uv_rect.zw, corner),
        color,
    );
}

@fragment
fn fragment(input: VertexOut) -> @location(0) vec4<f32> {
    if input.uv.x < 0.0 {
        return textureSampleLevel(logo, atlas_sampler, input.uv + vec2(2.0, 0.0), 0.0);
    }
    if input.uv.x > 1.0 {
        return textureSampleLevel(atlas, atlas_sampler, input.uv - vec2(2.0, 0.0), 0.0);
    }
    return vec4(input.color, textureSampleLevel(atlas, atlas_sampler, input.uv, 0.0).a);
}
