struct Config {
    float4 eyeNear;
    float4 rightAspect;
    float4 upFar;
    float4 forwardFocal;
    float4 values[4];
};
[[vk::push_constant]] ConstantBuffer<Config> config;
[[vk::binding(0, 0)]] Texture2D<float4> color;
[[vk::binding(1, 0), vk::image_format("rgba32f")]] RWTexture2D<float4> result;
[[vk::binding(2, 0)]] RWStructuredBuffer<float> exposureHistory;

groupshared float logLuminance[64];

float meter(float2 position, uint2 extent) {
    uint2 pixel = min(uint2(position * extent), extent - 1);
    float3 sampleColor = max(color.Load(int3(pixel, 0)).rgb, 0.0);
    float luminance = dot(sampleColor, float3(0.2126, 0.7152, 0.0722));
    return log2(clamp(luminance, 1e-5, 1e8));
}

[numthreads(8, 8, 1)]
void main(uint3 pixel : SV_DispatchThreadID, uint3 thread : SV_GroupThreadID, uint index : SV_GroupIndex) {
    uint2 extent;
    color.GetDimensions(extent.x, extent.y);
    if (config.values[3].y > 0.5) {
        const float2 base = (2.0 * float2(thread.xy) + 0.5) / 16.0;
        const float step = 1.0 / 16.0;
        logLuminance[index] = meter(base, extent) + meter(base + float2(step, 0), extent)
            + meter(base + float2(0, step), extent) + meter(base + step, extent);
        GroupMemoryBarrierWithGroupSync();
        [unroll] for (uint count = 32; count > 0; count /= 2) {
            if (index < count) logLuminance[index] += logLuminance[index + count];
            GroupMemoryBarrierWithGroupSync();
        }
        if (index == 0) {
            const float3 settings = config.values[0].xyz; // target luminance, half-life in seconds, EV limit
            float desired = clamp(log2(settings.x) - logLuminance[0] / 256.0, -settings.z, settings.z);
            if (config.values[3].z > 0.5) {
                float weight = 1.0 - exp2(-config.values[3].x / settings.y);
                float boundedHistory = clamp(exposureHistory[0], -settings.z, settings.z);
                desired = lerp(boundedHistory, desired, weight);
            }
            exposureHistory[0] = desired;
        }
    } else if (all(pixel.xy < extent)) {
        float4 source = color.Load(int3(pixel.xy, 0));
        result[pixel.xy] = float4(source.rgb * exp2(exposureHistory[0]), source.a);
    }
}
