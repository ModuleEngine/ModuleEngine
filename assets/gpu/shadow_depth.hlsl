struct ShadowClip {
    float4 rows[4];
};
[[vk::push_constant]] ConstantBuffer<ShadowClip> shadowClip;

float4 lightClip(float3 world) {
    float4 p = float4(world, 1.0);
    return float4(dot(shadowClip.rows[0], p), dot(shadowClip.rows[1], p),
                  dot(shadowClip.rows[2], p), dot(shadowClip.rows[3], p));
}

float4 depthVS(float3 world : POSITION0) : SV_Position {
    return lightClip(world);
}

struct MaskedVertex {
    float3 world : POSITION0;
    float2 uv : TEXCOORD0;
    float4 rect : TEXCOORD1;
    float2 alphaCutoff : TEXCOORD2;
};

struct MaskedCaster {
    float4 position : SV_Position;
    float2 uv : TEXCOORD0;
    nointerpolation float4 rect : TEXCOORD1;
    nointerpolation float2 alphaCutoff : TEXCOORD2;
};

MaskedCaster maskVS(MaskedVertex vertex) {
    MaskedCaster output;
    output.position = lightClip(vertex.world);
    output.uv = vertex.uv;
    output.rect = vertex.rect;
    output.alphaCutoff = vertex.alphaCutoff;
    return output;
}

[[vk::binding(0, 0)]] Texture2D<float4> shadowAlpha;

void maskPS(MaskedCaster vertex) {
    float2 pixel = vertex.rect.xy + min(floor(frac(vertex.uv) * vertex.rect.zw), vertex.rect.zw - 1.0);
    float alpha = vertex.alphaCutoff.x * shadowAlpha.Load(int3(int2(pixel), 0)).a;
    if (alpha < vertex.alphaCutoff.y) discard;
}
