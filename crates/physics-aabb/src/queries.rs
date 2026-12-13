use crate::{
    BOX_BODY,
    schema::{MAX_SIZE, MIN_SIZE, bounded},
    step::{Body, Snapshot},
};
use module_engine_core::{
    EcsWorld, MAX_PHYSICS_OVERLAPS, PhysicsHit, PhysicsPose, PhysicsQueries, PhysicsQuery,
    PhysicsQueryError, PhysicsQueryFilter, PhysicsQueryResponse, PhysicsQueryResult, PhysicsShape,
};
use parry3d::{
    glamx::EulerRot,
    math::{Pose, Rotation, Vector},
    query::{Ray, RayCast, ShapeCastOptions, Unsupported, cast_shapes, intersection_test},
    shape::{Cuboid, SharedShape},
};

const QUERY_LIMIT: f32 = 1.0e7;

fn invalid(message: &str) -> PhysicsQueryError {
    PhysicsQueryError::InvalidInput(message.into())
}

fn checked_pose(pose: PhysicsPose) -> Result<Pose, PhysicsQueryError> {
    if !bounded(pose.position, QUERY_LIMIT) || !bounded(pose.rotation, QUERY_LIMIT) {
        return Err(invalid("invalid query pose"));
    }
    let [x, y, z] = pose.rotation;
    Ok(Pose::from_parts(
        Vector::from_array(pose.position),
        Rotation::from_euler(EulerRot::ZYX, z, y, x),
    ))
}

fn direction(values: [f32; 3], distance: f32) -> Result<Vector, PhysicsQueryError> {
    if !(0.0..=QUERY_LIMIT).contains(&distance) {
        return Err(invalid("invalid cast distance"));
    }
    let vector = Vector::from_array(values);
    let largest = vector.abs().max_element();
    if !largest.is_finite() || largest <= 0. {
        return Err(invalid("direction must be finite and nonzero"));
    }
    (vector / largest)
        .try_normalize()
        .ok_or_else(|| invalid("direction must be finite and nonzero"))
}

fn checked_shape(shape: PhysicsShape) -> Result<SharedShape, PhysicsQueryError> {
    let valid = |size| (MIN_SIZE..=MAX_SIZE).contains(&size);
    match shape {
        PhysicsShape::Ball { radius } if valid(radius) => Ok(SharedShape::ball(radius)),
        PhysicsShape::Box { half_extents } if half_extents.into_iter().all(valid) => Ok(
            SharedShape::cuboid(half_extents[0], half_extents[1], half_extents[2]),
        ),
        PhysicsShape::CapsuleY {
            half_height,
            radius,
        } if valid(half_height) && valid(radius) => Ok(SharedShape::capsule_y(half_height, radius)),
        _ => Err(invalid(
            "shape dimensions must be within 0.001–10000 world units",
        )),
    }
}

impl Body {
    fn is_current(&self, world: &EcsWorld) -> bool {
        world.lifetime(self.id) == Some(self.lifetime)
            && world.component(self.id, BOX_BODY).is_some()
    }

    fn geometry(&self) -> (Pose, Cuboid) {
        (
            Pose::from_translation(Vector::from_array(self.center)),
            Cuboid::new(Vector::from_array(self.spec.half_extents)),
        )
    }
}

impl Snapshot {
    fn matching<'a>(
        &'a self,
        world: &'a EcsWorld,
        filter: PhysicsQueryFilter,
    ) -> impl Iterator<Item = &'a Body> {
        self.0.iter().filter(move |body| {
            (filter.include_sensors || !body.spec.sensor)
                && filter.exclude_object != Some(body.id)
                && body.is_current(world)
        })
    }
}

fn hit<'a>(
    bodies: impl Iterator<Item = &'a Body>,
    origin: Vector,
    direction: Vector,
    mut cast: impl FnMut(Pose, Cuboid) -> Result<Option<f32>, Unsupported>,
) -> PhysicsQueryResponse {
    let mut first: Option<PhysicsHit> = None;
    for body in bodies {
        let (pose, shape) = body.geometry();
        if let Some(distance) =
            cast(pose, shape).map_err(|_| invalid("unsupported query geometry"))?
            && first.is_none_or(|previous| distance < previous.distance)
        {
            first = Some(PhysicsHit {
                object: body.id,
                distance,
                position: (origin + direction * distance).to_array(),
            });
        }
    }
    Ok(PhysicsQueryResult::Hit(first))
}

impl PhysicsQueries for Snapshot {
    fn is_solid_obstacle(&self, world: &EcsWorld, object: u64) -> bool {
        self.get(object)
            .is_some_and(|body| !body.spec.sensor && body.is_current(world))
    }

    fn query(&self, world: &EcsWorld, query: &PhysicsQuery) -> PhysicsQueryResponse {
        match *query {
            PhysicsQuery::Ray {
                origin,
                direction: values,
                max_distance,
                filter,
            } => {
                if !bounded(origin, QUERY_LIMIT) {
                    return Err(invalid("invalid ray origin"));
                }
                let origin = Vector::from_array(origin);
                let unit = direction(values, max_distance)?;
                let ray = Ray::new(origin, unit);
                hit(self.matching(world, filter), origin, unit, |pose, shape| {
                    Ok(shape.cast_ray(&pose, &ray, max_distance, true))
                })
            }
            PhysicsQuery::Cast {
                shape,
                pose,
                direction: values,
                max_distance,
                filter,
            } => {
                let shape = checked_shape(shape)?;
                let pose = checked_pose(pose)?;
                let unit = direction(values, max_distance)?;
                let options = ShapeCastOptions::with_max_time_of_impact(max_distance);
                hit(
                    self.matching(world, filter),
                    pose.translation,
                    unit,
                    |target, cuboid| {
                        cast_shapes(
                            &pose,
                            unit,
                            shape.as_ref(),
                            &target,
                            Vector::ZERO,
                            &cuboid,
                            options,
                        )
                        .map(|result| result.map(|hit| hit.time_of_impact))
                    },
                )
            }
            PhysicsQuery::Overlap {
                shape,
                pose,
                filter,
            } => {
                let shape = checked_shape(shape)?;
                let pose = checked_pose(pose)?;
                let mut objects = Vec::new();
                for body in self.matching(world, filter) {
                    let (target, cuboid) = body.geometry();
                    if intersection_test(&pose, shape.as_ref(), &target, &cuboid)
                        .map_err(|_| invalid("unsupported query geometry"))?
                        .intersecting
                    {
                        if objects.len() == MAX_PHYSICS_OVERLAPS {
                            return Err(PhysicsQueryError::TooManyHits);
                        }
                        objects.push(body.id);
                    }
                }
                Ok(PhysicsQueryResult::Overlap(objects))
            }
        }
    }
}
