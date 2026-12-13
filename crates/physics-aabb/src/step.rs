use crate::{
    BOX_BODY,
    schema::{BodyKind, BoxBody, MAX_POSITION, MAX_SIZE, bounded},
};
use module_engine_core::{EcsWorld, ExecutableSystem, SystemContext};
use serde::Deserialize;
use serde_json::Value;
use std::sync::Arc;

const DT: f32 = 1. / 60.;

#[derive(Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Settings {
    gravity: [f32; 3],
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            gravity: [0., -9.81, 0.],
        }
    }
}

pub(crate) struct Step {
    gravity: [f32; 3],
    live: Arc<Snapshot>,
    previous: Option<Arc<Snapshot>>,
}

#[derive(Clone, Copy)]
pub(crate) struct Body {
    pub id: u64,
    pub lifetime: u64,
    pub spec: BoxBody,
    pub center: [f32; 3],
    velocity: [f32; 3],
}

#[derive(Default)]
pub(crate) struct Snapshot(pub Vec<Body>);

impl Snapshot {
    pub fn get(&self, id: u64) -> Option<&Body> {
        self.0
            .binary_search_by_key(&id, |body| body.id)
            .ok()
            .map(|index| &self.0[index])
    }

    fn read(world: &EcsWorld, previous: &Self) -> Result<Self, String> {
        let rows = world.entities_with(&[BOX_BODY]);
        let mut bodies = Vec::with_capacity(rows.len());
        for id in rows {
            let object = world.object(id).ok_or("Physics box object disappeared")?;
            let lifetime = world
                .lifetime(id)
                .ok_or("Physics box lifetime disappeared")?;
            let spec = *world.typed_component::<BoxBody>(id).ok_or_else(|| {
                format!("Axis-aligned physics box {id} has invalid component data")
            })?;
            spec.validate(&object)?;
            let velocity = previous
                .get(id)
                .filter(|body| body.lifetime == lifetime && body.spec == spec)
                .map_or(spec.linear_velocity, |body| body.velocity);
            bodies.push(Body {
                id,
                lifetime,
                spec,
                center: object.transform.translation,
                velocity,
            });
        }
        bodies.sort_unstable_by_key(|body| body.id);
        Ok(Self(bodies))
    }

    fn advance(&mut self, gravity: [f32; 3]) -> Result<(), String> {
        let fixed: Vec<_> = self
            .0
            .iter()
            .copied()
            .filter(|body| body.spec.kind == BodyKind::Fixed && !body.spec.sensor)
            .collect();
        for body in self
            .0
            .iter_mut()
            .filter(|body| body.spec.kind == BodyKind::Dynamic)
        {
            body.advance(gravity, if body.spec.sensor { &[] } else { &fixed })?;
        }
        Ok(())
    }
}

impl Body {
    fn bounds_at(&self, fixed: &Self, axis: usize) -> (f32, f32) {
        let extent = self.spec.half_extents[axis] + fixed.spec.half_extents[axis];
        (fixed.center[axis] - extent, fixed.center[axis] + extent)
    }

    fn penetrates_axis(&self, fixed: &Self, axis: usize) -> bool {
        let (min, max) = self.bounds_at(fixed, axis);
        min < self.center[axis] && self.center[axis] < max
    }

    fn advance(&mut self, gravity: [f32; 3], fixed: &[Self]) -> Result<(), String> {
        if let Some(blocker) = fixed
            .iter()
            .find(|blocker| (0..3).all(|axis| self.penetrates_axis(blocker, axis)))
        {
            return Err(format!(
                "Dynamic axis-aligned physics box {} starts inside fixed box {}",
                self.id, blocker.id
            ));
        }

        // Sweep each axis against the fixed geometry. A blocked axis loses its
        // velocity while the remaining axes can slide along the obstacle.
        for (axis, acceleration) in gravity.into_iter().enumerate() {
            self.velocity[axis] += acceleration * DT;
            let start = self.center[axis];
            let mut end = start + self.velocity[axis] * DT;
            let mut blocked = false;
            for obstacle in fixed {
                if !(0..3)
                    .filter(|&other| other != axis)
                    .all(|other| self.penetrates_axis(obstacle, other))
                {
                    continue;
                }
                let (min, max) = self.bounds_at(obstacle, axis);
                if start <= min && end >= min && self.velocity[axis] > 0. {
                    end = min;
                    blocked = true;
                }
                if start >= max && end <= max && self.velocity[axis] < 0. {
                    end = max;
                    blocked = true;
                }
            }
            self.center[axis] = end;
            if blocked {
                self.velocity[axis] = 0.;
            }
        }
        if !bounded(self.center, MAX_POSITION) {
            return Err(format!(
                "Axis-aligned physics box {} moved out of range",
                self.id
            ));
        }
        Ok(())
    }
}

impl Step {
    pub fn new(params: &Value) -> Result<Self, String> {
        let settings = if params.is_null() {
            Settings::default()
        } else {
            Settings::deserialize(params)
                .map_err(|error| format!("AABB physics settings: {error}"))?
        };
        if !bounded(settings.gravity, MAX_SIZE) {
            return Err("AABB physics gravity must be finite and within ±10000".into());
        }
        Ok(Self {
            gravity: settings.gravity,
            live: Arc::new(Snapshot::default()),
            previous: None,
        })
    }
}

impl ExecutableSystem for Step {
    fn accesses_module_data(&self) -> bool {
        false
    }

    fn step(&mut self, ctx: &mut SystemContext<'_>, _: &mut Value) -> Result<(), String> {
        self.previous = None;
        if ctx.dt != DT {
            return Err("AABB physics requires the 60 Hz game tick".into());
        }
        let mut next = Snapshot::read(&ctx.world("world")?.world, &self.live)?;
        next.advance(self.gravity)?;

        let world = &mut ctx.world_mut("world")?.world;
        for body in next
            .0
            .iter()
            .filter(|body| body.spec.kind == BodyKind::Dynamic)
        {
            if world
                .transform(body.id)
                .is_some_and(|transform| transform.translation != body.center)
            {
                world
                    .transform_mut(body.id)
                    .ok_or("Physics box transform disappeared")?
                    .translation = body.center;
            }
        }

        let next = Arc::new(next);
        ctx.publish_physics_queries(next.clone())?;
        self.previous = Some(std::mem::replace(&mut self.live, next));
        Ok(())
    }

    fn rollback_tick(&mut self) -> Result<(), String> {
        // Core restores staged transforms and events, including when a later
        // commit hook rejects. Restore the solver's velocity history as well.
        if let Some(previous) = self.previous.take() {
            self.live = previous;
        }
        Ok(())
    }
}
