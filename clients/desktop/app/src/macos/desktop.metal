// SPDX-License-Identifier: Apache-2.0
#include <metal_stdlib>
using namespace metal;

struct Vertex {
    float4 position [[position]];
    float2 uv;
};

vertex Vertex desktop_vertex(uint id [[vertex_id]]) {
    float2 uv = float2(id & 1u, id >> 1u);
    return {float4(uv * float2(2, -2) + float2(-1, 1), 0, 1), uv};
}

fragment float4 desktop_pixel(Vertex point [[stage_in]], texture2d<float> desktop [[texture(0)]]) {
    constexpr sampler sample_pixel(coord::normalized, address::clamp_to_edge, filter::linear);
    return float4(desktop.sample(sample_pixel, point.uv).rgb, 1);
}
