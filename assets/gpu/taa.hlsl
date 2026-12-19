struct Config {
    float4 eyeNear;
    float4 rightAspect;
    float4 upFar;
    float4 forwardFocal;
    float4 values[4];
};
[[vk::push_constant]] ConstantBuffer<Config> config;
[[vk::binding(0, 0)]] Texture2D<float4> color;
[[vk::binding(1, 0)]] Texture2D<float4> normals;
[[vk::binding(2, 0)]] Texture2D<float> depth;
[[vk::binding(3, 0), vk::image_format("rgba32f")]] RWTexture2D<float4> resolved;
[[vk::binding(4, 0)]] Texture2D<float4> previousFrame;
[[vk::binding(5, 0), vk::image_format("rgba32f")]] RWTexture2D<float4> nextFrame;
[[vk::binding(6, 0)]] StructuredBuffer<float4> previousScene;

// Motion uses unjittered screen space. Current raster jitter supplies different
// coverage each frame; it must not translate the accumulated image.
float4 motionVector(int2 pixel, float z, float2 size) {
    float2 unjittered = float2(pixel) - config.values[2].xy;
    // Keep the pixel-center projection separate from motion and filtering.
    // A contracted scale and bias can select a different history footprint.
    precise float2 ndc = (unjittered + 0.5) / size * 2.0 - 1.0;
    float3 ray = config.forwardFocal.xyz
        + config.rightAspect.xyz * (ndc.x * config.rightAspect.w / config.forwardFocal.w)
        - config.upFar.xyz * (ndc.y / config.forwardFocal.w);
    float3 fromPreviousEye = ray;
    if (z > 0.0) {
        float ordinal = normals.Load(int3(pixel, 0)).w;
        if (ordinal < 1.0 || ordinal > previousScene[4].x) return 0.0.xxxx;
        uint firstRow = 5u + (uint(ordinal) - 1u) * 4u;
        if (previousScene[firstRow + 3u].x < 0.5) return 0.0.xxxx;
        float4 current = float4(config.eyeNear.xyz + z * ray, 1.0);
        fromPreviousEye = float3(dot(previousScene[firstRow], current),
            dot(previousScene[firstRow + 1u], current), dot(previousScene[firstRow + 2u], current))
            - previousScene[0].xyz;
    }
    float previousZ = dot(fromPreviousEye, previousScene[3].xyz);
    if (previousZ <= (z > 0.0 ? previousScene[0].w : 0.0001)) return 0.0.xxxx;
    float focal = previousScene[3].w / previousZ;
    float2 projected = float2(dot(fromPreviousEye, previousScene[1].xyz) / previousScene[1].w,
                              -dot(fromPreviousEye, previousScene[2].xyz)) * focal;
    float2 previousPixel = (projected + 1.0) * size * 0.5 - 0.5;
    return float4(previousPixel - unjittered, z > 0.0 ? previousZ : 0.0, 1.0);
}

bool matchesDepth(float sampled, float projected) {
    return sampled >= 0.0
        && (sampled > 0.0) == (projected > 0.0)
        && abs(sampled - projected) <= max(0.015, 0.015 * projected);
}

float4 cubicWeights(float t) {
    float t2 = t * t;
    float t3 = t2 * t;
    return float4(-0.5 * t3 + t2 - 0.5 * t,
                  1.5 * t3 - 2.5 * t2 + 1.0,
                 -1.5 * t3 + 2.0 * t2 + 0.5 * t,
                  0.5 * t3 - 0.5 * t2);
}

float4 reproject(float2 position, float previousZ, int2 limit) {
    int2 origin = int2(floor(position));
    float2 fraction = frac(position);
    float3 result = 0.0.xxx;
    float totalWeight = 0.0;
    [unroll] for (uint tap = 0; tap < 4; ++tap) {
        int2 delta = int2(tap & 1u, tap >> 1u);
        int2 at = origin + delta;
        if (any(at < 0) || any(at > limit)) continue;
        float4 sampleColor = previousFrame.Load(int3(at, 0));
        if (!matchesDepth(sampleColor.a, previousZ)) continue;
        float2 weight = lerp(1.0 - fraction, fraction, float2(delta));
        float bilinear = weight.x * weight.y;
        result += sampleColor.rgb * bilinear;
        totalWeight += bilinear;
    }
    float4 bilinear = float4(result / max(totalWeight, 1e-5), totalWeight);
    if (totalWeight < 0.999 || any(origin < 1) || any(origin + 2 > limit)
        || all(min(fraction, 1.0 - fraction) < 0.01)) {
        return bilinear;
    }

    // Repeated bilinear resampling softens details in motion. The wider
    // Catmull–Rom kernel is safe only while its footprint follows one surface.
    float4 wx = cubicWeights(fraction.x);
    float4 wy = cubicWeights(fraction.y);
    float3 cubic = 0.0.xxx;
    [loop] for (int dy = 0; dy < 4; ++dy) {
        [unroll] for (int dx = 0; dx < 4; ++dx) {
            float weight = wx[dx] * wy[dy];
            if (abs(weight) < 1e-6) continue;
            float4 tap = previousFrame.Load(int3(origin + int2(dx, dy) - 1, 0));
            if (!matchesDepth(tap.a, previousZ)) return bilinear;
            cubic += tap.rgb * weight;
        }
    }
    return float4(cubic, totalWeight);
}

struct Neighborhood {
    float3 current;
    float3 low;
    float3 high;
};

Neighborhood reconstructCurrent(int2 pixel, int2 limit, float3 center, float2 jitter) {
    float3 lo = center, hi = center;
    float3 sum = 0.0.xxx, sumSquared = 0.0.xxx, reconstructed = 0.0.xxx;
    float totalWeight = 0.0;
    [unroll] for (int dy = -1; dy <= 1; ++dy) {
        [unroll] for (int dx = -1; dx <= 1; ++dx) {
            float4 sample = color.Load(int3(clamp(pixel + int2(dx, dy), 0, limit), 0));
            // A transparent contribution has unknown depth and motion.
            float3 sampleColor = sample.a < 0.0 ? center : sample.rgb;
            float2 offset = float2(dx, dy) - jitter;
            float weight = exp2(-3.6 * dot(offset, offset));
            reconstructed += sampleColor * weight;
            totalWeight += weight;
            lo = min(lo, sampleColor);
            hi = max(hi, sampleColor);
            sum += sampleColor;
            sumSquared += sampleColor * sampleColor;
        }
    }
    float3 mean = sum / 9.0;
    float3 deviation = sqrt(max(0.0, sumSquared / 9.0 - mean * mean));
    Neighborhood result;
    result.current = reconstructed / totalWeight;
    result.low = max(lo, mean - 1.25 * deviation);
    result.high = min(hi, mean + 1.25 * deviation);
    return result;
}

[numthreads(8, 8, 1)]
void main(uint3 id : SV_DispatchThreadID) {
    uint2 size;
    resolved.GetDimensions(size.x, size.y);
    if (any(id.xy >= size)) return;
    int2 pixel = int2(id.xy);
    int2 limit = int2(size) - 1;
    float4 current = color.Load(int3(pixel, 0));
    float z = depth.Load(int3(pixel, 0));
    bool reactive = current.a < 0.0;
    float3 sample = current.rgb;
    if (!reactive && config.values[3].z > 0.5 && config.values[0].x > 0.0) {
        Neighborhood local = reconstructCurrent(pixel, limit, sample, config.values[2].xy);
        sample = local.current;
        float4 motion = motionVector(pixel, z, float2(size));
        float2 position = float2(pixel) + motion.xy;
        if (motion.w > 0.5 && all(isfinite(position)) && all(position >= -1.0)
            && all(position <= float2(size))) {
            float4 accumulated = reproject(position, motion.z, limit);
            float confidence = saturate(accumulated.a) * rcp(1.0 + 0.03 * length(motion.xy));
            float3 history = clamp(accumulated.rgb, local.low, local.high);
            sample = lerp(sample, history, config.values[0].x * confidence);
        }
    }
    resolved[pixel] = float4(sample, current.a);
    nextFrame[pixel] = float4(sample, reactive ? -1.0 : z);
}
