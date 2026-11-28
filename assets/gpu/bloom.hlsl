struct Config {
    float4 eyeNear;
    float4 rightAspect;
    float4 upFar;
    float4 forwardFocal;
    float4 values[4];
};
[[vk::push_constant]] ConstantBuffer<Config> config;
[[vk::binding(0, 0)]] Texture2D<float4> color;
[[vk::binding(1, 0), vk::image_format("rgba32f")]] RWTexture2D<float4> outputColor;

float3 highlights(int2 pixel, int2 limit, float threshold, float knee) {
    float3 radiance = clamp(color.Load(int3(clamp(pixel, 0, limit), 0)).rgb, 0.0, 1e20);
    float luma = dot(radiance, float3(0.2126, 0.7152, 0.0722));
    float shoulder = clamp(luma - threshold + knee, 0.0, 2.0 * knee);
    float softThreshold = shoulder * shoulder / max(4.0 * knee, 1e-6);
    return radiance * saturate(max(luma - threshold, softThreshold) / max(luma, 1e-6));
}

[numthreads(8, 8, 1)]
void main(uint3 id : SV_DispatchThreadID) {
    uint width, height;
    outputColor.GetDimensions(width, height);
    if (id.x >= width || id.y >= height) return;

    int2 pixel = int2(id.xy);
    float4 source = color.Load(int3(pixel, 0));
    float4 settings = config.values[0]; // luminance threshold, knee width, intensity, radius in pixels
    if (settings.z == 0.0) {
        outputColor[pixel] = source;
        return;
    }
    int2 limit = int2(width, height) - 1;
    int step = int(round(settings.w));
    const int2 directions[4] = { int2(1, 0), int2(0, 1), int2(-1, 0), int2(0, -1) };
    float3 glow = 0.20 * highlights(pixel, limit, settings.x, settings.y);
    [unroll] for (uint i = 0; i < 4; ++i) {
        int2 direction = directions[i];
        int2 diagonal = direction + directions[(i + 1) % 4];
        glow += 0.12 * highlights(pixel + direction * step, limit, settings.x, settings.y);
        glow += 0.06 * highlights(pixel + diagonal * step, limit, settings.x, settings.y);
        glow += 0.02 * highlights(pixel + direction * (2 * step), limit, settings.x, settings.y);
    }
    outputColor[pixel] = float4(source.rgb + settings.z * glow, source.a);
}
