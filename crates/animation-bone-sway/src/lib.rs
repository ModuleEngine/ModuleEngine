//! A procedural local roll around the selected bone's Z axis.
use module_engine_core::{
    ANIMATION_POSE_CONTRACT, BoneMatrix, NATIVE_POSE_ABI, PoseModel, PoseParameter,
    PoseParameterKind, PoseSolver, multiply_matrices,
};
use serde_json::Value;

const AMP_DEFAULT: f64 = 25.;
const TAU: f32 = std::f32::consts::TAU;

pub static SOLVER: PoseSolver = PoseSolver {
    id: "animation.bone-sway",
    version: 1,
    label: "Bone sway",
    owner: "ModuleEngine",
    provides: ANIMATION_POSE_CONTRACT,
    abi: NATIVE_POSE_ABI,
    parameters: &[
        PoseParameter {
            id: "bone",
            label: "Bone",
            kind: PoseParameterKind::Bone,
        },
        PoseParameter {
            id: "amplitude_degrees",
            label: "Amplitude (°)",
            kind: PoseParameterKind::Number {
                default: AMP_DEFAULT,
                min: 0.,
                max: 90.,
            },
        },
    ],
    solve,
};

fn solve(
    model: &PoseModel,
    seconds: f32,
    parameters: &Value,
) -> Result<Option<Vec<BoneMatrix>>, String> {
    if !seconds.is_finite() {
        return Err("Bone sway requires finite simulation time".into());
    }
    let unique_joint = |name: &str| {
        let mut matches = model
            .nodes
            .iter()
            .enumerate()
            .filter(|(_, node)| node.joint && node.name.as_deref() == Some(name));
        let (index, _) = matches.next()?;
        matches.next().is_none().then_some(index)
    };
    let index = if let Some(name) = parameters.get("bone").and_then(Value::as_str) {
        unique_joint(name)
            .ok_or_else(|| format!("Bone sway joint '{name}' is absent or ambiguous"))?
    } else {
        let Some(index) = model
            .nodes
            .iter()
            .filter(|node| node.joint)
            .filter_map(|node| node.name.as_deref())
            .find_map(unique_joint)
        else {
            return Ok(None);
        };
        index
    };
    let amplitude = parameters
        .get("amplitude_degrees")
        .and_then(Value::as_f64)
        .unwrap_or(AMP_DEFAULT);
    if !(0. ..=90.).contains(&amplitude) {
        return Err("Bone sway amplitude must be between 0 and 90 degrees".into());
    }
    if amplitude == 0. {
        return Ok(None);
    }

    let angle = (amplitude as f32).to_radians() * (TAU * seconds.rem_euclid(1.)).sin();
    let (sin, cos) = angle.sin_cos();
    let roll = [
        [cos, -sin, 0., 0.],
        [sin, cos, 0., 0.],
        [0., 0., 1., 0.],
        [0., 0., 0., 1.],
    ];
    let mut pose = model.nodes.iter().map(|node| node.rest).collect::<Vec<_>>();
    pose[index] = multiply_matrices(pose[index], roll);
    Ok(Some(pose))
}

#[cfg(test)]
mod tests {
    use super::*;
    use module_engine_core::{PoseNode, identity_matrix};
    use serde_json::json;

    #[test]
    fn named_joint_sways_both_ways_and_zero_amplitude_uses_rest() {
        let mut rest = identity_matrix();
        rest[0][3] = 2.;
        let nodes = [
            PoseNode {
                name: None,
                parent: None,
                rest: identity_matrix(),
                trs: None,
                joint: false,
            },
            PoseNode {
                name: Some("Right arm".into()),
                parent: Some(0),
                rest,
                trs: None,
                joint: true,
            },
        ];
        let model = PoseModel {
            nodes: nodes.into(),
            clips: Vec::new(),
        };
        let sample = |seconds, amplitude| {
            solve(
                &model,
                seconds,
                &json!({"bone":"Right arm","amplitude_degrees":amplitude}),
            )
            .unwrap()
        };
        let positive = sample(0.25, 45.).unwrap();
        let negative = sample(0.75, 45.).unwrap();
        assert_eq!(positive[0], identity_matrix());
        assert_eq!(positive[1][0][3], 2.);
        assert_eq!(positive[1][1][0], -negative[1][1][0]);
        assert!(positive[1][1][0] > sample(0.25, 18.).unwrap()[1][1][0]);
        assert!(sample(0.25, 0.).is_none());
    }
}
