//! Decode and validate glTF tracks without selecting a pose solver.
use glam::Quat;
use gltf::{
    accessor::{DataType, Dimensions},
    animation::{Interpolation, Property, util::ReadOutputs},
    scene::Transform,
};
use module_engine_core::{KeyInterpolation, PoseClip, PoseTrack, PoseTrackValues};
use std::collections::{BTreeMap, BTreeSet};

pub(super) fn read_clips(
    document: &gltf::Document,
    node_indices: &BTreeMap<usize, usize>,
    buffers: &[Vec<u8>],
) -> Result<Vec<PoseClip>, String> {
    let mut clips = Vec::new();
    let mut value_budget = 8_000_000;
    for animation in document.animations() {
        let mut duration: f32 = 0.;
        let mut channels = Vec::new();
        let mut seen = BTreeSet::new();
        for channel in animation.channels() {
            let target = channel.target();
            let node = target.node();
            let property = target.property();
            if !seen.insert((node.index(), property as u8)) {
                return Err("glTF animation repeats a node property".into());
            }
            if matches!(node.transform(), Transform::Matrix { .. }) {
                return Err("Animated glTF node must use TRS".into());
            }
            let resolved = node_indices.get(&node.index()).copied();
            let track = read_track(
                &channel,
                property,
                buffers,
                &mut value_budget,
                resolved.unwrap_or_default(),
            )
            .map_err(|error| format!("glTF animation {}: {error}", animation.index()))?;
            duration = duration.max(*track.times.last().unwrap());
            if resolved.is_some() {
                channels.push(track);
            }
        }
        if seen.is_empty() {
            return Err("glTF animation has no channels".into());
        }
        clips.push(PoseClip {
            name: animation.name().map(str::to_owned),
            duration,
            tracks: channels,
        });
    }
    Ok(clips)
}

fn read_track(
    channel: &gltf::animation::Channel<'_>,
    property: Property,
    buffers: &[Vec<u8>],
    value_budget: &mut usize,
    node: usize,
) -> Result<PoseTrack, String> {
    let sampler = channel.sampler();
    let input = sampler.input();
    let output = sampler.output();
    let interpolation = sampler.interpolation();
    let cubic = interpolation == Interpolation::CubicSpline;
    let step = if cubic { 3 } else { 1 };
    if input.data_type() != DataType::F32
        || input.dimensions() != Dimensions::Scalar
        || input.normalized()
        || input.count() < if cubic { 2 } else { 1 }
        || output.count() != input.count() * step
    {
        return Err("incompatible keyframe input and output accessors".into());
    }
    let valid_output = match property {
        Property::Translation | Property::Scale => {
            output.dimensions() == Dimensions::Vec3
                && output.data_type() == DataType::F32
                && !output.normalized()
        }
        Property::Rotation => {
            output.dimensions() == Dimensions::Vec4
                && match output.data_type() {
                    DataType::F32 => !output.normalized(),
                    DataType::I8 | DataType::U8 | DataType::I16 | DataType::U16 => {
                        output.normalized()
                    }
                    _ => false,
                }
        }
        Property::MorphTargetWeights => {
            return Err("glTF morph target animation is unsupported".into());
        }
    };
    if !valid_output {
        return Err("invalid keyframe output type".into());
    }
    *value_budget = value_budget
        .checked_sub(input.count() + output.count() * output.dimensions().multiplicity())
        .ok_or("glTF exceeds eight million animation sample components")?;

    let reader = channel.reader(|buffer| buffers.get(buffer.index()).map(Vec::as_slice));
    let times = reader
        .read_inputs()
        .ok_or("unreadable keyframe times")?
        .collect::<Vec<_>>();
    if times.len() != input.count()
        || times.iter().any(|t| !t.is_finite() || *t < 0.)
        || times.windows(2).any(|pair| pair[0] >= pair[1])
    {
        return Err(
            "keyframe times must be finite and strictly increasing from zero or later".into(),
        );
    }
    let values = match reader.read_outputs().ok_or("unreadable keyframe outputs")? {
        ReadOutputs::Translations(values) => {
            PoseTrackValues::Translation(checked_values(values, output.count())?)
        }
        ReadOutputs::Scales(values) => {
            PoseTrackValues::Scale(checked_values(values, output.count())?)
        }
        ReadOutputs::Rotations(values) => {
            let values = checked_values(values.into_f32(), output.count())?;
            for &key in values.iter().skip(usize::from(cubic)).step_by(step) {
                rotation(key)?;
            }
            PoseTrackValues::Rotation(values)
        }
        ReadOutputs::MorphTargetWeights(_) => {
            return Err("glTF morph target animation is unsupported".into());
        }
    };
    Ok(PoseTrack {
        node,
        times,
        values,
        interpolation: match interpolation {
            Interpolation::Step => KeyInterpolation::Step,
            Interpolation::Linear => KeyInterpolation::Linear,
            Interpolation::CubicSpline => KeyInterpolation::CubicSpline,
        },
    })
}

fn checked_values<const N: usize>(
    values: impl Iterator<Item = [f32; N]>,
    count: usize,
) -> Result<Vec<[f32; N]>, String> {
    let values = values.collect::<Vec<_>>();
    if values.len() != count || values.iter().flatten().any(|v| !v.is_finite()) {
        return Err("invalid or nonfinite keyframe values".into());
    }
    Ok(values)
}

fn rotation(value: [f32; 4]) -> Result<Quat, String> {
    let q = Quat::from_array(value);
    let len_sq = q.length_squared();
    if !len_sq.is_finite() || len_sq <= f32::EPSILON * f32::EPSILON {
        return Err("invalid glTF animation quaternion".into());
    }
    Ok(q.normalize())
}
