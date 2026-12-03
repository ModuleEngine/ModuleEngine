//! Native pose evaluation contract. Matrices are row-major, local to each parent.
use crate::{ContractRef, ModuleCost, ModuleImplementation, ModuleManifest, RUST_STATIC_ABI};
use serde_json::{Value, json};
use std::collections::BTreeMap;

pub const ANIMATION_POSE_CONTRACT: &str = "animation.pose@1";
pub const NATIVE_POSE_ABI: &str = RUST_STATIC_ABI;
pub const MESH_ANIMATION_KEY: &str = "animation";
pub type BoneMatrix = [[f32; 4]; 4];
pub type PoseSolution = Result<Option<Vec<BoneMatrix>>, String>;

#[derive(Clone, Debug)]
pub struct PoseNode {
    pub name: Option<String>,
    pub parent: Option<usize>,
    pub rest: BoneMatrix,
    pub trs: Option<BoneTrs>,
    pub joint: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct BoneTrs {
    pub translation: [f32; 3],
    pub rotation: [f32; 4],
    pub scale: [f32; 3],
}

/// Imported model data in the traversal order used by mesh deformation.
#[derive(Clone, Debug, Default)]
pub struct PoseModel {
    pub nodes: Vec<PoseNode>,
    pub clips: Vec<PoseClip>,
}

#[derive(Clone, Debug)]
pub struct PoseClip {
    pub name: Option<String>,
    pub duration: f32,
    pub tracks: Vec<PoseTrack>,
}

impl PoseClip {
    pub fn applicable(&self) -> bool {
        !self.tracks.is_empty()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyInterpolation {
    Step,
    Linear,
    CubicSpline,
}

#[derive(Clone, Debug)]
pub enum PoseTrackValues {
    Translation(Vec<[f32; 3]>),
    Rotation(Vec<[f32; 4]>),
    Scale(Vec<[f32; 3]>),
}

#[derive(Clone, Debug)]
pub struct PoseTrack {
    pub node: usize,
    pub times: Vec<f32>,
    pub values: PoseTrackValues,
    pub interpolation: KeyInterpolation,
}

#[derive(Clone, Copy, Debug)]
pub enum PoseParameterKind {
    Clip,
    Bone,
    Number { default: f64, min: f64, max: f64 },
}

#[derive(Clone, Copy, Debug)]
pub struct PoseParameter {
    pub id: &'static str,
    pub label: &'static str,
    pub kind: PoseParameterKind,
}

#[derive(Clone, Copy)]
pub struct PoseSolver {
    pub id: &'static str,
    pub version: u32,
    pub label: &'static str,
    pub owner: &'static str,
    pub provides: &'static str,
    pub abi: &'static str,
    pub parameters: &'static [PoseParameter],
    /// None uses the baked rest pose. A pose must cover exactly the input nodes
    /// in index order, including non-joint ancestors and animated rigid nodes.
    pub solve: fn(&PoseModel, f32, &Value) -> PoseSolution,
}

impl PoseSolver {
    pub fn manifest(&self) -> Result<ModuleManifest, String> {
        let mut manifest = ModuleManifest::new(
            self.id,
            &self.version.to_string(),
            self.owner,
            self.abi.parse()?,
            ModuleImplementation::Crate,
        );
        manifest.cost = ModuleCost::Hot;
        manifest.provides.push(self.provides.parse()?);
        manifest.settings = self
            .parameters
            .iter()
            .map(|parameter| parameter.id.into())
            .collect();
        Ok(manifest)
    }

    pub fn selection(&self) -> Value {
        json!({"id":self.id,"version":self.version})
    }

    fn validate_parameters(&self, parameters: &Value) -> Result<(), String> {
        if parameters.is_null() {
            return Ok(());
        }
        let parameters = parameters
            .as_object()
            .ok_or("Animation parameters must be an object")?;
        for parameter in self.parameters {
            let Some(value) = parameters.get(parameter.id) else {
                continue;
            };
            let valid = match parameter.kind {
                PoseParameterKind::Clip => value.is_null() || value.as_u64().is_some(),
                PoseParameterKind::Bone => {
                    value.is_null() || value.as_str().is_some_and(|name| !name.is_empty())
                }
                PoseParameterKind::Number { min, max, .. } => value
                    .as_f64()
                    .is_some_and(|number| (min..=max).contains(&number)),
            };
            if !valid {
                return Err(format!(
                    "Invalid {} value for '{}'",
                    parameter.label, self.id
                ));
            }
        }
        Ok(())
    }
}

#[derive(Clone, Default)]
pub struct PoseRegistry {
    default: Option<&'static str>,
    solvers: BTreeMap<&'static str, &'static PoseSolver>,
}

impl PoseRegistry {
    pub fn register(
        &mut self,
        solver: &'static PoseSolver,
        legacy_default: bool,
    ) -> Result<(), String> {
        let diagnostic = |error| format!("Solver '{}': {error}", solver.id);
        let manifest = solver.manifest().map_err(diagnostic)?;
        manifest.validate().map_err(diagnostic)?;
        let pose: ContractRef = ANIMATION_POSE_CONTRACT
            .parse()
            .expect("pose contract constant");
        let abi: ContractRef = NATIVE_POSE_ABI.parse().expect("pose ABI constant");
        pose.require("pose", &manifest.provides)
            .map_err(diagnostic)?;
        abi.require("pose ABI", std::slice::from_ref(&manifest.abi))
            .map_err(diagnostic)?;
        if self.solvers.contains_key(solver.id) || legacy_default && self.default.is_some() {
            return Err(format!(
                "Conflicting {ANIMATION_POSE_CONTRACT} registration for '{}'",
                solver.id
            ));
        }
        self.solvers.insert(solver.id, solver);
        if legacy_default {
            self.default = Some(solver.id);
        }
        Ok(())
    }

    pub fn default_solver(&self) -> Option<&'static PoseSolver> {
        self.default.and_then(|id| self.solvers.get(id).copied())
    }

    pub fn solvers(&self) -> impl Iterator<Item = &'static PoseSolver> {
        self.solvers.values().copied()
    }

    /// Missing selection uses the legacy registered provider. An explicit null
    /// selection disables evaluation and keeps the model's baked rest pose.
    pub fn select(&self, binding: Option<&Value>) -> Result<Option<&'static PoseSolver>, String> {
        let Some(binding) = binding else {
            return Ok(self.default_solver());
        };
        let binding = binding
            .as_object()
            .ok_or("Mesh animation must be an object")?;
        if let Some(settings) = binding.get("settings")
            && !settings.is_object()
        {
            return Err("Animation settings must be an object".into());
        }
        let selection = match binding.get("solver") {
            None => {
                let default = self.default_solver();
                if let Some(solver) = default {
                    solver.validate_parameters(
                        binding
                            .get("settings")
                            .and_then(|settings| settings.get(solver.id))
                            .unwrap_or(&Value::Null),
                    )?;
                }
                return Ok(default);
            }
            Some(Value::Null) => return Ok(None),
            Some(selection) => selection,
        };
        let id = selection
            .get("id")
            .and_then(Value::as_str)
            .ok_or("Animation selection needs a solver ID")?;
        let version = selection
            .get("version")
            .and_then(Value::as_u64)
            .ok_or("Animation selection needs an exact solver version")?;
        let solver = self
            .solvers
            .get(id)
            .copied()
            .filter(|solver| u64::from(solver.version) == version)
            .ok_or_else(|| {
                format!("Unavailable {ANIMATION_POSE_CONTRACT} solver '{id}' version {version}")
            })?;
        solver.validate_parameters(
            binding
                .get("settings")
                .and_then(|value| value.get(id))
                .unwrap_or(&Value::Null),
        )?;
        Ok(Some(solver))
    }
}

pub fn pose_parameters<'a>(binding: Option<&'a Value>, solver: &PoseSolver) -> &'a Value {
    binding
        .and_then(|binding| binding.get("settings"))
        .and_then(|settings| settings.get(solver.id))
        .unwrap_or(&Value::Null)
}

#[cfg(test)]
mod tests {
    use super::*;

    static FIRST: PoseSolver = PoseSolver {
        id: "test.first",
        version: 1,
        label: "First",
        owner: "Test",
        provides: ANIMATION_POSE_CONTRACT,
        abi: NATIVE_POSE_ABI,
        parameters: &[PoseParameter {
            id: "number",
            label: "Number",
            kind: PoseParameterKind::Number {
                default: 1.,
                min: 0.,
                max: 2.,
            },
        }],
        solve: |_, _, _| Ok(None),
    };
    static SECOND: PoseSolver = PoseSolver {
        id: "test.second",
        version: 2,
        label: "Second",
        owner: "Test",
        provides: ANIMATION_POSE_CONTRACT,
        abi: NATIVE_POSE_ABI,
        parameters: &[],
        solve: |_, _, _| Ok(None),
    };

    #[test]
    fn invalid_solver_registration_preserves_the_working_pose() {
        static EMPTY: PoseSolver = PoseSolver { id: "", ..FIRST };
        static WRONG_POSE: PoseSolver = PoseSolver {
            provides: "animation.pose@2",
            ..FIRST
        };
        static WRONG_ABI: PoseSolver = PoseSolver {
            abi: "rust-static@2",
            ..FIRST
        };
        let mut registry = PoseRegistry::default();
        registry.register(&FIRST, true).unwrap();

        for (solver, expected) in [
            (&EMPTY, "Solver '': Module manifest needs a nonempty ID"),
            (
                &WRONG_POSE,
                "Solver 'test.first': Input 'pose' expects animation.pose@1, provider offers animation.pose@2",
            ),
            (
                &WRONG_ABI,
                "Solver 'test.first': Input 'pose ABI' expects rust-static@1, provider offers rust-static@2",
            ),
        ] {
            assert_eq!(registry.register(solver, true).unwrap_err(), expected);
            assert_eq!(registry.solvers().count(), 1);
            assert!(std::ptr::eq(
                registry.select(None).unwrap().unwrap(),
                &FIRST
            ));
        }
    }

    #[test]
    fn provider_is_exact_and_off_ignores_inactive_parameters() {
        let mut registry = PoseRegistry::default();
        registry.register(&FIRST, true).unwrap();
        registry.register(&SECOND, false).unwrap();
        assert!(registry.register(&SECOND, false).is_err());
        assert_eq!(registry.select(None).unwrap().unwrap().id, FIRST.id);
        let mut binding = json!({"solver":SECOND.selection(),"settings":{
            (FIRST.id): {"number":1.5,"opaque":null},
            (SECOND.id): {"unknown":true},
        }});
        assert_eq!(
            registry.select(Some(&binding)).unwrap().unwrap().id,
            SECOND.id
        );
        binding["solver"]["version"] = json!(1);
        assert!(registry.select(Some(&binding)).is_err());
        binding["solver"] = Value::Null;
        assert!(registry.select(Some(&binding)).unwrap().is_none());
        binding["solver"] = FIRST.selection();
        let solver = registry.select(Some(&binding)).unwrap().unwrap();
        assert_eq!(
            pose_parameters(Some(&binding), solver),
            &json!({"number":1.5,"opaque":null})
        );
        binding["settings"][FIRST.id]["number"] = json!(99.);
        assert!(registry.select(Some(&binding)).is_err());
    }
}
