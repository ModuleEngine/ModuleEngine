use crate::Mesh;
use std::{fmt, sync::Arc};

type Matrix = [[f32; 4]; 4];

/// One ordered glTF influence set, with weights normalized across all sets.
#[derive(Clone, Debug)]
pub struct SkinInfluences {
    pub joints: Vec<[u16; 4]>,
    pub weights: Vec<[f32; 4]>,
}

/// Immutable mesh and skin shared by all owners of an imported primitive.
pub trait SkinGeometry: Send + Sync {
    fn bind_mesh(&self) -> &Mesh;
    fn influences(&self) -> &[SkinInfluences];
    fn deform_cpu(&self, palette: &[Matrix]) -> Result<Mesh, String>;
}

/// Transient render data. The palette maps bind positions into scene space.
#[derive(Clone)]
pub struct SkinPose {
    pub geometry: Arc<dyn SkinGeometry>,
    pub palette: Arc<[Matrix]>,
    /// Conservative local position limit for affine overflow checks.
    pub extent: f32,
}

impl fmt::Debug for SkinPose {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SkinPose")
            .field("vertices", &self.geometry.bind_mesh().vertices.len())
            .field("joints", &self.palette.len())
            .finish()
    }
}

impl PartialEq for SkinPose {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.geometry, &other.geometry)
            && (Arc::ptr_eq(&self.palette, &other.palette)
                || self
                    .palette
                    .iter()
                    .flatten()
                    .flatten()
                    .map(|value| value.to_bits())
                    .eq(other
                        .palette
                        .iter()
                        .flatten()
                        .flatten()
                        .map(|value| value.to_bits())))
    }
}
