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

float3 aces(float3 color) {
    return saturate(color * (2.51 * color + 0.03) / (color * (2.43 * color + 0.59) + 0.14));
}

// AgX Base contrast, with Rec. 2020 working primaries. The output is linear sRGB.
// Color transforms and sigmoid coefficients follow the three.js real-time approximation.
float3 agx(float3 color) {
    const float3x3 toWorking = float3x3(
        0.6274, 0.3293, 0.0433,
        0.0691, 0.9195, 0.0113,
        0.0164, 0.0880, 0.8956);
    const float3x3 inset = float3x3(
        0.85662715, 0.09512124, 0.04825161,
        0.13731897, 0.76124199, 0.10143904,
        0.11189821, 0.07679942, 0.81130237);
    const float3x3 outset = float3x3(
         1.12710058, -0.11060664, -0.01649394,
        -0.14132976,  1.15782370, -0.01649394,
        -0.14132976, -0.11060664,  1.25193641);
    const float3x3 toDisplay = float3x3(
         1.6605, -0.5876, -0.0728,
        -0.1246,  1.1329, -0.0083,
        -0.0182, -0.1006,  1.1187);
    float3 insetColor = mul(inset, mul(toWorking, color));
    float3 logColor = log2(max(insetColor, 1e-10));
    float3 x = saturate((logColor + 12.47393) / 16.5);
    float3 contrast = (((((15.5 * x - 40.14) * x + 31.96) * x - 6.868) * x + 0.4298) * x + 0.1191) * x - 0.00232;
    return saturate(mul(toDisplay, pow(max(mul(outset, contrast), 0.0), 2.2)));
}

[numthreads(8, 8, 1)]
void main(uint3 id : SV_DispatchThreadID) {
    uint width, height;
    outputColor.GetDimensions(width, height);
    if (id.x >= width || id.y >= height) return;

    float4 source = color.Load(int3(id.xy, 0));
    float4 camera = config.values[0]; // f-number, shutter seconds, ISO, compensation in stops
    // ISO saturation-based EV100, with a lens transmission factor of 0.65.
    float inverseExposure = 1.2 * camera.x * camera.x / (camera.y * (camera.z / 100.0));
    float exposure = exp2(camera.w) / inverseExposure;
    float3 exposed = min(max(source.rgb, 0.0), 1e20) * exposure;
    // Both curves have saturated well before this limit. It also avoids overflow in the ACES polynomial.
    exposed = min(exposed, 1e6);
    float3 result = config.values[1].x > 0.5 ? agx(exposed) : aces(exposed);
    outputColor[id.xy] = float4(result, source.a);
}
