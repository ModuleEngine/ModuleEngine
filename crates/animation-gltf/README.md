# animation-gltf

[English](README.md) | [Русский](README.ru.md)

The default native provider of [animation.pose@1](../../docs/content.md#animation-pose-contract). It evaluates decoded glTF translation, rotation, and scale tracks. Omitting the clip uses the first applicable clip in file order. Playback starts at speed 1, loops at the duration, and uses Game simulation time. The content crate turns the resulting local pose into the existing CPU skin and rigid mesh transforms.
