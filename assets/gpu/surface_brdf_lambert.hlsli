
float3 punctualBrdf(PunctualSurface surface, float3 light, float NoL) {
    return surface.diffuseOverPi * max(NoL, 0.0);
}
