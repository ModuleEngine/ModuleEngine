struct ShadowClip { float4 rows[4]; };
[[vk::push_constant]] ConstantBuffer<ShadowClip> shadowClip;
[[vk::binding(0, 0)]] ByteAddressBuffer vertices;
[[vk::binding(1, 0)]] ByteAddressBuffer instances;

float4 depthVS(uint vertex : SV_VertexID, uint instance : SV_InstanceID) : SV_Position {
    float3 p = asfloat(vertices.Load3(vertex * 28));
    uint slot = instance * 64;
    float4 x = asfloat(instances.Load4(slot));
    float4 y = asfloat(instances.Load4(slot + 16));
    float4 z = asfloat(instances.Load4(slot + 32));
    precise float3 world = float3(x.x, y.x, z.x) * p.x;
    world += float3(x.y, y.y, z.y) * p.y;
    world += float3(x.z, y.z, z.z) * p.z;
    world += float3(x.w, y.w, z.w);
    float4 worldPosition = float4(world, 1.0);
    return float4(dot(shadowClip.rows[0], worldPosition), dot(shadowClip.rows[1], worldPosition),
                  dot(shadowClip.rows[2], worldPosition), dot(shadowClip.rows[3], worldPosition));
}
