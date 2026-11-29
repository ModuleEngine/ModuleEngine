#ifdef MODULE_ENGINE_SHADOW_ATLAS
[[vk::binding(10, 0)]] Texture2D<float> shadowAtlas;

// lightExtent().w is the first light-to-view row. A zero index means unshadowed.
// Each view has four clip rows, a tile row and a cascade transition row.
uint shadowView(uint id) {
    return asuint(lightData[lightExtent().w + id].x);
}

float shadowPcf(uint view, float3 world) {
    float4 tile = lightData[view + 4u];
    float4 p = float4(world, 1.0);
    float4 clip = float4(dot(lightData[view], p), dot(lightData[view + 1u], p),
                         dot(lightData[view + 2u], p), dot(lightData[view + 3u], p));
    if (clip.w <= 0.0) return 1.0;
    float3 ndc = clip.xyz / clip.w;
    if (any(abs(ndc.xy) > 1.0) || ndc.z <= 0.0 || ndc.z >= 1.0) return 1.0;
    float2 texel = tile.xy + (ndc.xy * 0.5 + 0.5) * tile.z - 0.5;
    int2 lo = int2(tile.xy);
    int2 hi = lo + (int)tile.z - 1;
    int2 center = int2(floor(texel + 0.5));
    float visibility = 0.0;
    // The raster pass already applies a depth bias. The receiver tolerance
    // covers FP interpolation differences between the raster and compute paths.
    float compare = ndc.z - 0.00004;
    [unroll] for (int y = -1; y <= 1; ++y) {
        [unroll] for (int x = -1; x <= 1; ++x) {
            int2 tap = clamp(center + int2(x, y), lo, hi);
            visibility += compare <= shadowAtlas.Load(int3(tap, 0)) ? 1.0 : 0.0;
        }
    }
    return visibility / 9.0;
}

float sunShadow(uint id, float3 world, float viewDepth) {
    uint view = shadowView(id);
    if (view == 0u) return 1.0;
    [unroll] for (uint cascade = 0u; cascade < 4u; ++cascade) {
        uint entry = view + cascade * 6u;
        float2 transition = lightData[entry + 5u].xy;
        if (viewDepth <= transition.y) {
            float a = shadowPcf(entry, world);
            if (viewDepth < transition.x) return a;
            float b = cascade < 3u ? shadowPcf(entry + 6u, world) : 1.0;
            return lerp(a, b, smoothstep(transition.x, transition.y, viewDepth));
        }
    }
    return 1.0;
}

uint pointShadowFace(float3 direction) {
    float3 a = abs(direction);
    if (a.x >= a.y && a.x >= a.z) return direction.x >= 0.0 ? 0u : 1u;
    if (a.y >= a.z) return direction.y >= 0.0 ? 2u : 3u;
    return direction.z >= 0.0 ? 4u : 5u;
}

float localShadow(uint id, float3 world, float3 lightDirection, bool spot) {
    uint view = shadowView(id);
    if (view == 0u) return 1.0;
    uint face = spot ? 0u : pointShadowFace(-lightDirection);
    return shadowPcf(view + face * 6u, world);
}
#endif
