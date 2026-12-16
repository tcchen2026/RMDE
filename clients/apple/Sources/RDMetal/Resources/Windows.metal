// SPDX-License-Identifier: Apache-2.0
#include <metal_stdlib>
using namespace metal;
struct DrawInfo { float2 canvas; float2 origin; float2 extent; float2 reserved; };
struct QuadOut { float4 position [[position]]; float2 pixel; };
vertex QuadOut windowVertex(uint index [[vertex_id]], constant DrawInfo &u [[buffer(0)]]) {
    const float2 corners[4]={float2(0,0),float2(1,0),float2(0,1),float2(1,1)};
    float2 p=corners[index]*u.extent;
    QuadOut out;out.pixel=p;out.position=float4((u.origin+p)/u.canvas*float2(2,-2)+float2(-1,1),0,1);return out;
}
fragment float4 windowFragment(QuadOut in [[stage_in]],
                              texture2d<uint,access::read> pixels [[texture(0)]],
                              texture2d<uint,access::read> valid [[texture(1)]]) {
    uint2 p=uint2(clamp(in.pixel,float2(0),float2(pixels.get_width()-1,pixels.get_height()-1)));
    if(valid.read(p/uint2(64,32)).r==0) return float4(float3(224.0f/255.0f),1);
    uint2 sample=pixels.read(p).rg;uint q=sample.r,a=sample.g;
    // EXACT integer expansion used by the server reference decoder; NO sRGB transform.
    uint3 rgb=uint3(((q>>5)&7)*255/7,((q>>2)&7)*255/7,(q&3)*255/3);
    rgb=min(rgb,uint3(a));return float4(float3(rgb)/255.0f,float(a)/255.0f);
}
