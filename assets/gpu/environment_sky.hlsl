struct Config {
    float4 eyeNear; float4 rightAspect; float4 upFar; float4 forwardFocal;
    float4 values[4];
};
[[vk::push_constant]] ConstantBuffer<Config> config;

[[vk::binding(0, 0)]] Texture2D<float4> sceneColor;
[[vk::binding(1, 0)]] Texture2D<float> sceneDepth;
[[vk::binding(2, 0), vk::image_format("rgba32f")]] RWTexture2D<float4> colorWithSky;

[numthreads(8, 8, 1)]
void main(uint3 id : SV_DispatchThreadID) {
    uint width, height;
    colorWithSky.GetDimensions(width, height);
    if (id.x >= width || id.y >= height) return;
    int2 pixel = int2(id.xy);
    float4 color = sceneColor.Load(int3(pixel, 0));
    if (sceneDepth.Load(int3(pixel, 0)) <= 0.0) {
        float2 ndc = (float2(pixel) + 0.5 - config.values[2].xy) / float2(width, height) * 2.0 - 1.0;
        float3 direction = config.forwardFocal.xyz
            + config.rightAspect.xyz * (ndc.x * config.rightAspect.w / config.forwardFocal.w)
            - config.upFar.xyz * (ndc.y / config.forwardFocal.w);
        color.rgb = environmentSky(normalize(direction));
    }
    colorWithSky[pixel] = color;
}
