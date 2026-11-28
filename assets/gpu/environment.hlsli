#ifdef MODULE_ENGINE_ENVIRONMENT
[[vk::binding(11, 0)]] TextureCube<float4> environmentCube;
[[vk::binding(12, 0)]] Texture2D<float4> environmentBrdfLut;
[[vk::binding(13, 0)]] SamplerState environmentSampler;
[[vk::binding(14, 0)]] StructuredBuffer<float4> environmentRows;

float3 environmentDirection(float3 direction) {
    float2 rotation = environmentRows[9].xy;
    return float3(
        rotation.x * direction.x + rotation.y * direction.z,
        direction.y,
        rotation.x * direction.z - rotation.y * direction.x
    );
}

float3 environmentSky(float3 direction) {
    return environmentCube.SampleLevel(environmentSampler, environmentDirection(direction), 0.0).rgb
        * environmentRows[9].z;
}

float3 environmentDiffuse(float3 n) {
    float x = n.x, y = n.y, z = n.z;
    float basis[9] = {
        0.2820948,
        0.48860252 * y, 0.48860252 * z, 0.48860252 * x,
        1.0925485 * x * y, 1.0925485 * y * z, 0.31539157 * (3.0 * z * z - 1.0),
        1.0925485 * x * z, 0.54627424 * (x * x - y * y)
    };
    float3 irradiance = 0.0.xxx;
    [unroll] for (uint band = 0; band < 9; ++band) {
        irradiance += environmentRows[band].rgb * basis[band];
    }
    return max(0.0.xxx, irradiance);
}

float3 environmentLight(float3 base, float3 normal, float3 view, float roughness,
                        float metallic, float occlusion) {
    float3 f0 = lerp(0.04.xxx, base, metallic);
    float NoV = saturate(dot(normal, view));
    float2 splitSum = environmentBrdfLut.SampleLevel(
        environmentSampler, float2(NoV, roughness), 0.0
    ).rg;
    float3 reflected = environmentDirection(reflect(-view, normal));
    float3 specular = environmentCube.SampleLevel(
        environmentSampler, reflected, roughness * environmentRows[9].w
    ).rgb * (f0 * splitSum.x + splitSum.y);
    float3 diffuse = base * (1.0 - metallic) * (1.0 - f0)
        * environmentDiffuse(environmentDirection(normal));
    return (diffuse + specular) * (occlusion * environmentRows[9].z);
}
#endif
