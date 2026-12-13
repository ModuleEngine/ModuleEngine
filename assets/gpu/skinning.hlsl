// One group per posed primitive. The same positions feed the mesh pool and culling.
[[vk::binding(0, 0)]] ByteAddressBuffer bindGeometry;
[[vk::binding(1, 0)]] ByteAddressBuffer frameData;
[[vk::binding(2, 0)]] RWByteAddressBuffer vertices;
[[vk::binding(3, 0)]] RWByteAddressBuffer bounds;
struct SkinDispatch { uint first; };
[[vk::push_constant]] ConstantBuffer<SkinDispatch> dispatch;

groupshared float3 minimum[64];
groupshared float3 maximum[64];

float3 normalizeOrZero(float3 v) {
    float inv = 1.0 / sqrt(dot(v, v));
    return inv > 0.0 && isfinite(inv) ? v * inv : 0.0;
}

uint packDirection(float3 v, float sign) {
    float3 scaled = clamp(v, -1.0, 1.0) * 511.0;
    int3 bits = int3(abs(scaled) + 0.5) * int3(scaled.x < 0.0 ? -1 : 1,
        scaled.y < 0.0 ? -1 : 1, scaled.z < 0.0 ? -1 : 1);
    return (uint(bits.x) & 1023u) | ((uint(bits.y) & 1023u) << 10)
        | ((uint(bits.z) & 1023u) << 20) | ((sign < 0.0 ? 1u : 0u) << 30);
}

[numthreads(64, 1, 1)]
void skin(uint lane : SV_GroupIndex, uint3 group : SV_GroupID) {
    uint record = (dispatch.first + group.x) * 32;
    uint4 layout = frameData.Load4(record);
    uint4 target = frameData.Load4(record + 16);
    uint bindOffset = layout.x;
    uint count = layout.y;
    uint setCount = layout.z;
    uint paletteOffset = layout.w;
    uint vertexOffset = target.x;
    uint boundsOffset = target.y;
    bool hasNormal = (target.z & 1u) != 0u;
    bool hasTangent = (target.z & 2u) != 0u;

    float3 lo = 3.402823466e+38;
    float3 hi = -3.402823466e+38;
    for (uint i = lane; i < count; i += 64) {
        uint input = bindOffset + i * (48 + setCount * 24);
        float3 rest = asfloat(bindGeometry.Load3(input));
        precise float3 position = 0.0;
        precise float3 x = 0.0;
        precise float3 y = 0.0;
        precise float3 z = 0.0;
        for (uint set = 0; set < setCount; ++set) {
            uint influence = input + 48 + 24 * set;
            uint2 pairs = bindGeometry.Load2(influence);
            uint4 joints = uint4(pairs.x & 65535u, pairs.x >> 16, pairs.y & 65535u, pairs.y >> 16);
            float4 weights = asfloat(bindGeometry.Load4(influence + 8));
            for (uint slot = 0; slot < 4; ++slot) {
                float w = weights[slot];
                if (w > 0.0) {
                    uint joint = paletteOffset + joints[slot] * 48;
                    float4 r0 = asfloat(frameData.Load4(joint));
                    float4 r1 = asfloat(frameData.Load4(joint + 16));
                    float4 r2 = asfloat(frameData.Load4(joint + 32));
                    float3 cx = float3(r0.x, r1.x, r2.x);
                    float3 cy = float3(r0.y, r1.y, r2.y);
                    float3 cz = float3(r0.z, r1.z, r2.z);
                    precise float3 p = cx * rest.x;
                    p += cy * rest.y;
                    p += cz * rest.z;
                    p += float3(r0.w, r1.w, r2.w);
                    position += p * w;
                    if (hasNormal) {
                        x += cx * w;
                        y += cy * w;
                        z += cz * w;
                    }
                }
            }
        }
        lo = min(lo, position);
        hi = max(hi, position);
        uint normal = 0;
        uint tangent = 0;
        if (hasNormal) {
            float3 n = asfloat(bindGeometry.Load3(input + 20));
            float3 coX = cross(y, z);
            float handedness = dot(x, coX) < 0.0 ? -1.0 : 1.0;
            normal = packDirection(normalizeOrZero(
                (coX * n.x + cross(z, x) * n.y + cross(x, y) * n.z) * handedness), 1.0);
            if (hasTangent) {
                float4 t = asfloat(bindGeometry.Load4(input + 32));
                tangent = packDirection(normalizeOrZero(x * t.x + y * t.y + z * t.z), t.w * handedness);
            }
        }
        uint output = (vertexOffset + i) * 28;
        vertices.Store3(output, asuint(position));
        vertices.Store2(output + 12, bindGeometry.Load2(input + 12));
        vertices.Store2(output + 20, uint2(normal, tangent));
    }
    minimum[lane] = lo;
    maximum[lane] = hi;
    GroupMemoryBarrierWithGroupSync();
    for (uint span = 32; span > 0; span >>= 1) {
        if (lane < span) {
            minimum[lane] = min(minimum[lane], minimum[lane + span]);
            maximum[lane] = max(maximum[lane], maximum[lane + span]);
        }
        GroupMemoryBarrierWithGroupSync();
    }
    if (lane == 0) {
        bounds.Store4(boundsOffset, asuint(float4(minimum[0], 0.0)));
        bounds.Store4(boundsOffset + 16, asuint(float4(maximum[0], 0.0)));
    }
}
