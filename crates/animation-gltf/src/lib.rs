//! Import glTF clips and evaluate their pose through the native pose contract.
use glam::Quat;
use gltf::scene::Transform;
use module_engine_core::{
    ANIMATION_POSE_CONTRACT, BoneMatrix, BoneTrs, KeyInterpolation, NATIVE_POSE_ABI, PoseModel,
    PoseParameter, PoseParameterKind, PoseSolver, PoseTrack, PoseTrackValues,
};
use serde_json::Value;

pub static SOLVER: PoseSolver = PoseSolver {
    id: "animation.gltf",
    version: 1,
    label: "glTF clip",
    owner: "ModuleEngine",
    provides: ANIMATION_POSE_CONTRACT,
    abi: NATIVE_POSE_ABI,
    parameters: &[
        PoseParameter {
            id: "clip",
            label: "Clip",
            kind: PoseParameterKind::Clip,
        },
        PoseParameter {
            id: "speed",
            label: "Speed",
            kind: PoseParameterKind::Number {
                default: 1.,
                min: 0.,
                max: 8.,
            },
        },
    ],
    solve,
};

pub fn sample(
    model: &PoseModel,
    index: usize,
    seconds: f32,
) -> Result<Option<Vec<BoneMatrix>>, String> {
    if !seconds.is_finite() {
        return Err("glTF animation time must be finite".into());
    }
    let clip = model
        .clips
        .get(index)
        .ok_or_else(|| format!("glTF animation clip {index} does not exist"))?;
    if !clip.applicable() {
        return Ok(None);
    }
    let seconds = if clip.duration > 0. {
        seconds.rem_euclid(clip.duration)
    } else {
        0.
    };
    let mut trs = model.nodes.iter().map(|node| node.trs).collect::<Vec<_>>();
    for channel in &clip.tracks {
        apply(
            channel,
            trs.get_mut(channel.node)
                .and_then(Option::as_mut)
                .ok_or("Animated glTF node must use TRS")?,
            seconds,
        )?;
    }
    Ok(Some(
        model
            .nodes
            .iter()
            .zip(trs)
            .map(|(node, trs)| trs.map_or(node.rest, local_matrix))
            .collect(),
    ))
}

fn local_matrix(trs: BoneTrs) -> BoneMatrix {
    let columns = Transform::Decomposed {
        translation: trs.translation,
        rotation: trs.rotation,
        scale: trs.scale,
    }
    .matrix();
    std::array::from_fn(|row| std::array::from_fn(|column| columns[column][row]))
}

fn solve(
    model: &PoseModel,
    seconds: f32,
    parameters: &Value,
) -> Result<Option<Vec<BoneMatrix>>, String> {
    use module_engine_core::hot_path_probe::{Site, sample as measure};
    let index = match measure(Site::AnimationGltfClip, || {
        parameters.get("clip").and_then(serde_json::Value::as_u64)
    }) {
        Some(index) => {
            let index =
                usize::try_from(index).map_err(|_| "glTF animation clip index is out of range")?;
            if !model.clips.get(index).is_some_and(|clip| clip.applicable()) {
                return Err(format!(
                    "glTF animation clip {index} does not apply to this model"
                ));
            }
            index
        }
        None => {
            let Some(index) = model.clips.iter().position(|clip| clip.applicable()) else {
                return Ok(None);
            };
            index
        }
    };
    let speed = measure(Site::AnimationGltfSpeed, || {
        parameters
            .get("speed")
            .and_then(serde_json::Value::as_f64)
            .unwrap_or(1.) as f32
    });
    measure(Site::AnimationGltfPose, || {
        sample(model, index, seconds * speed)
    })
}

fn apply(track: &PoseTrack, transform: &mut BoneTrs, time: f32) -> Result<(), String> {
    let BoneTrs {
        translation,
        rotation: orientation,
        scale,
    } = transform;
    match &track.values {
        PoseTrackValues::Translation(values) => {
            *translation = sample_values(track, values, time, linear);
        }
        PoseTrackValues::Scale(values) => {
            *scale = sample_values(track, values, time, linear);
        }
        PoseTrackValues::Rotation(values) => {
            *orientation = rotation(sample_values(track, values, time, |a, b, t| {
                // All stored rotation keys were validated on import.
                Quat::from_array(a)
                    .normalize()
                    .slerp(Quat::from_array(b).normalize(), t)
                    .to_array()
            }))?
            .to_array();
        }
    }
    Ok(())
}

fn sample_values<const N: usize>(
    track: &PoseTrack,
    values: &[[f32; N]],
    time: f32,
    lerp: impl FnOnce([f32; N], [f32; N], f32) -> [f32; N],
) -> [f32; N] {
    let key = |i| match track.interpolation {
        KeyInterpolation::CubicSpline => values[3 * i + 1],
        _ => values[i],
    };
    let next = track.times.partition_point(|&t| t <= time);
    if next == 0 || next == track.times.len() {
        return key(next.saturating_sub(1));
    }
    let previous = next - 1;
    let a = key(previous);
    if time == track.times[previous] || track.interpolation == KeyInterpolation::Step {
        return a;
    }
    let b = key(next);
    let interval = track.times[next] - track.times[previous];
    let t = (time - track.times[previous]) / interval;
    if track.interpolation == KeyInterpolation::Linear {
        return lerp(a, b, t);
    }
    let out_tangent = values[previous * 3 + 2];
    let in_tangent = values[next * 3];
    let t = f64::from(t);
    let t2 = t * t;
    let t3 = t2 * t;
    std::array::from_fn(|axis| {
        ((2. * t3 - 3. * t2 + 1.) * f64::from(a[axis])
            + (t3 - 2. * t2 + t) * f64::from(interval) * f64::from(out_tangent[axis])
            + (-2. * t3 + 3. * t2) * f64::from(b[axis])
            + (t3 - t2) * f64::from(interval) * f64::from(in_tangent[axis])) as f32
    })
}

fn linear<const N: usize>(a: [f32; N], b: [f32; N], t: f32) -> [f32; N] {
    std::array::from_fn(|i| a[i] * (1. - t) + b[i] * t)
}

fn rotation(value: [f32; 4]) -> Result<Quat, String> {
    let q = Quat::from_array(value);
    let len_sq = q.length_squared();
    if !len_sq.is_finite() || len_sq <= f32::EPSILON * f32::EPSILON {
        return Err("invalid glTF animation quaternion".into());
    }
    Ok(q.normalize())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keyframe_sampling_respects_step_cubic_tangents_and_shortest_rotation() {
        let mut channel = PoseTrack {
            node: 0,
            times: vec![1., 3.],
            values: PoseTrackValues::Translation(Vec::new()),
            interpolation: KeyInterpolation::Step,
        };
        let keys = [[1.], [3.]];
        assert_eq!(sample_values(&channel, &keys, 0., linear), [1.]);
        assert_eq!(sample_values(&channel, &keys, 2.99, linear), [1.]);
        assert_eq!(sample_values(&channel, &keys, 3., linear), [3.]);

        channel.interpolation = KeyInterpolation::CubicSpline;
        // Unit output tangent over the two-second interval. At t=0.5,
        // the Hermite out-tangent basis is 1/8 and all other terms are zero.
        let keys = [[0.], [0.], [1.], [0.], [0.], [0.]];
        assert_eq!(sample_values(&channel, &keys, 2., linear), [0.25]);

        channel.interpolation = KeyInterpolation::Linear;
        channel.values = PoseTrackValues::Rotation(vec![[0., 0., 0., 1.], [0., 0., 0., -1.]]);
        let mut local = BoneTrs {
            translation: [0.; 3],
            rotation: [0., 0., 0., 1.],
            scale: [1.; 3],
        };
        apply(&channel, &mut local, 2.).unwrap();
        assert_eq!(local_matrix(local), module_engine_core::identity_matrix());
    }
}
