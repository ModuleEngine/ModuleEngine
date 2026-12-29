use crate::{EcsAccess, ResourceStore, ResourceValue};
use std::cell::Cell;
use std::ops::{Deref, DerefMut};
use std::sync::{Arc, Mutex};

thread_local! {
    static JOB_ACTIVE: Cell<bool> = const { Cell::new(false) };
}

pub(crate) struct JobScope(bool);

impl JobScope {
    pub(crate) fn enter() -> Self {
        Self(JOB_ACTIVE.replace(true))
    }

    fn active() -> bool {
        JOB_ACTIVE.get()
    }
}

impl Drop for JobScope {
    fn drop(&mut self) {
        JOB_ACTIVE.set(self.0);
    }
}

/// Evidence belongs to the active node, even if it catches an error or
/// restores an earlier value before returning.
#[derive(Clone, Debug)]
pub(crate) struct AccessAudit(Arc<ActiveAudit>);

#[derive(Debug)]
struct ActiveAudit {
    ecs: Option<EcsAccess>,
    first_violation: Mutex<Option<String>>,
}

impl AccessAudit {
    pub(crate) fn new(ecs: Option<EcsAccess>) -> Self {
        Self(Arc::new(ActiveAudit {
            ecs,
            first_violation: Mutex::new(None),
        }))
    }

    pub(crate) fn reject(&self, describe: impl FnOnce() -> String) {
        self.0
            .first_violation
            .lock()
            .unwrap()
            .get_or_insert_with(describe);
    }

    pub(crate) fn reject_job_write(&self, target: impl FnOnce() -> String) -> Option<String> {
        if JobScope::active() {
            let error = format!(
                "{} job attempted to write {}",
                crate::JOBS_CONTRACT,
                target()
            );
            self.reject(|| error.clone());
            return Some(error);
        }
        None
    }

    pub(crate) fn component(&self, name: &str) {
        if self
            .reject_job_write(|| format!("live ECS component '{name}'"))
            .is_some()
        {
            return;
        }
        if self.0.ecs.is_some_and(|ecs| !ecs.writes.contains(&name)) {
            self.reject(|| format!("undeclared ECS component write '{name}'"));
        }
    }

    pub(crate) fn check(&self) -> Result<(), String> {
        match self.0.first_violation.lock().unwrap().take() {
            Some(error) => Err(error),
            None => Ok(()),
        }
    }

    pub(crate) fn matches(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

/// Verification-build view of a legacy context field. Mutable borrows of the
/// field are treated as writes. Use the bound port methods for staged edits.
pub struct CheckedContextField<'a, T> {
    value: &'a mut T,
    target: fn(&T) -> String,
    pub(crate) audit: Option<AccessAudit>,
}

impl<'a, T> CheckedContextField<'a, T> {
    pub(crate) fn new(value: &'a mut T, target: fn(&T) -> String) -> Self {
        Self {
            value,
            target,
            audit: None,
        }
    }

    pub(crate) fn port_value(&mut self) -> &mut T {
        self.value
    }
}

impl<T> Deref for CheckedContextField<'_, T> {
    type Target = T;

    fn deref(&self) -> &T {
        self.value
    }
}

impl<T> DerefMut for CheckedContextField<'_, T> {
    fn deref_mut(&mut self) -> &mut T {
        if let Some(audit) = &self.audit {
            audit.reject(|| format!("write to {} outside bound port", (self.target)(self.value)));
        }
        self.value
    }
}

impl CheckedContextField<'_, ResourceStore> {
    fn observe_resource(audit: Option<&AccessAudit>, name: &str) {
        if let Some(audit) = audit {
            audit.reject(|| format!("write to resource '{name}' outside bound port"));
        }
    }

    pub fn get_mut(&mut self, name: &str) -> Option<&mut ResourceValue> {
        let value = self.value.get_mut(name)?;
        Self::observe_resource(self.audit.as_ref(), name);
        Some(value)
    }

    pub fn insert(&mut self, name: String, value: ResourceValue) -> Option<ResourceValue> {
        Self::observe_resource(self.audit.as_ref(), &name);
        self.value.insert(name, value)
    }

    pub fn remove(&mut self, name: &str) -> Option<ResourceValue> {
        Self::observe_resource(self.audit.as_ref(), name);
        self.value.remove(name)
    }

    pub fn entry(
        &mut self,
        name: String,
    ) -> std::collections::btree_map::Entry<'_, String, ResourceValue> {
        Self::observe_resource(self.audit.as_ref(), &name);
        self.value.entry(name)
    }

    pub fn iter_mut(
        &mut self,
    ) -> impl ExactSizeIterator<Item = (&String, &mut ResourceValue)> + DoubleEndedIterator {
        let audit = self.audit.as_ref();
        self.value
            .iter_mut()
            .inspect(move |(name, _)| Self::observe_resource(audit, name))
    }

    pub fn values_mut(
        &mut self,
    ) -> impl ExactSizeIterator<Item = &mut ResourceValue> + DoubleEndedIterator {
        self.iter_mut().map(|(_, value)| value)
    }
}

#[cfg(test)]
mod tests {
    use crate::*;
    use serde_json::{Value, json};
    use std::collections::BTreeMap;

    type Step = fn(&mut SystemContext<'_>) -> Result<(), String>;
    struct Fixture(Step);

    impl ExecutableSystem for Fixture {
        fn step(&mut self, ctx: &mut SystemContext<'_>, _: &mut Value) -> Result<(), String> {
            (self.0)(ctx)
        }
    }

    fn fixture(
        access: Option<&'static [&'static str]>,
        scalar: ResourceAccess,
        step: Step,
    ) -> (SystemExecutor, GameState) {
        let mut registry = SystemRegistry::default();
        registry.enable_system_access_checks();
        let ports = [
            ("world", "level", "GameWorld", ResourceAccess::ReadWrite),
            (
                "events",
                "event-stream",
                "GameEvents",
                ResourceAccess::ReadWrite,
            ),
            ("value", "counter", "Scalar", scalar),
        ];
        let descriptor = SystemDescriptor {
            id: "fixture.access".into(),
            state_schema: "fixture/1".into(),
            components: vec![],
            ports: ports
                .iter()
                .map(|(name, _, kind, access)| SystemPort {
                    name: (*name).into(),
                    data_type: (*kind).into(),
                    access: *access,
                })
                .collect(),
            requires: vec![],
        };
        let factory = move |_: &Value| -> Result<Box<dyn ExecutableSystem>, String> {
            Ok(Box::new(Fixture(step)))
        };
        if let Some(writes) = access {
            registry
                .register_with_access(descriptor, EcsAccess { reads: &[], writes }, factory)
                .unwrap();
        } else {
            registry.register(descriptor, factory).unwrap();
        }
        let graph = ExecutionGraph {
            resources: ports
                .iter()
                .map(|(_, id, kind, _)| SystemResource {
                    name: (*id).into(),
                    data_type: (*kind).into(),
                    external: true,
                    initial: json!(4),
                })
                .collect(),
            stages: vec![SystemStage {
                name: "update".into(),
                nodes: vec![SystemNode {
                    id: "authored-node".into(),
                    module: "fixture.access".into(),
                    params: Value::Null,
                    bindings: ports
                        .iter()
                        .map(|(port, id, _, _)| ((*port).into(), (*id).into()))
                        .collect(),
                    after: vec![],
                }],
            }],
        };
        let world = EcsWorld::from_entities(vec![GameEntity {
            object: WorldObject {
                id: 1,
                parent: None,
                transform: Transform::default(),
                color: [255; 4],
            },
            components: BTreeMap::from([("health".into(), json!(8))]),
            references: BTreeMap::new(),
        }])
        .unwrap();
        (
            SystemExecutor::new(&graph, &registry).unwrap(),
            GameState {
                scene: "fixture".into(),
                time: 0.,
                tick: 0,
                world,
                module_data: Default::default(),
                control: Default::default(),
            },
        )
    }

    #[test]
    fn detects_and_rolls_back_attempted_undeclared_ecs_write() {
        let (mut executor, mut game) =
            fixture(Some(&[ECS_TRANSFORM]), ResourceAccess::Write, |ctx| {
                ctx.world_mut("world")?
                    .world
                    .transform_mut(1)
                    .unwrap()
                    .translation[0] = 1.;
                Ok(())
            });
        executor
            .step(&mut game, &GameInput::default(), 0.01, &mut vec![])
            .unwrap();
        assert_eq!(game.world.transform(1).unwrap().translation[0], 1.);

        let (mut executor, mut game) =
            fixture(Some(&[ECS_TRANSFORM]), ResourceAccess::Write, |ctx| {
                ctx.set_resource("value", json!(5))?;
                ctx.events_resource_mut("events")?
                    .push(GameEvent::new("fixture.event", Value::Null));
                let world = &mut ctx.world_mut("world")?.world;
                world.transform_mut(1).unwrap().translation[0] = 1.;
                let health = world.component_mut(1, "health").unwrap();
                *health = json!(1);
                *health = json!(8);
                Ok(())
            });
        let mut events = vec![];
        let before = game.clone();
        let error = executor
            .step(&mut game, &GameInput::default(), 0.01, &mut events)
            .unwrap_err();
        assert!(
            error.contains("authored-node") && error.contains("health"),
            "{error}"
        );
        assert_eq!(game, before);
        assert!(events.is_empty());
        assert_eq!(executor.resources()["counter"].value, json!(4));
    }

    #[test]
    fn explicit_empty_ecs_writes_still_allow_a_writable_resource_port() {
        let (mut executor, mut game) = fixture(Some(&[]), ResourceAccess::Write, |ctx| {
            ctx.set_resource("value", json!(5))
        });
        executor
            .step(&mut game, &GameInput::default(), 0.01, &mut vec![])
            .unwrap();
        assert_eq!(executor.resources()["counter"].value, json!(5));

        let (mut executor, mut game) = fixture(Some(&[]), ResourceAccess::Write, |ctx| {
            ctx.world_mut("world")?
                .world
                .transform_mut(1)
                .unwrap()
                .translation[0] = 1.;
            Ok(())
        });
        let before = game.clone();
        let error = executor
            .step(&mut game, &GameInput::default(), 0.01, &mut vec![])
            .unwrap_err();
        assert!(
            error.contains("authored-node") && error.contains(ECS_TRANSFORM),
            "{error}"
        );
        assert_eq!(game, before);
    }

    #[test]
    fn checked_legacy_nodes_cannot_bypass_read_ports_or_edit_context_state() {
        for (step, target) in [
            (
                (|ctx: &mut SystemContext<'_>| {
                    ctx.resources.get_mut("counter").unwrap().value = json!(999);
                    Ok(())
                }) as Step,
                "resource 'counter'",
            ),
            (
                (|ctx: &mut SystemContext<'_>| {
                    ctx.resources
                        .values_mut()
                        .find(|value| value.data_type == "Scalar")
                        .unwrap()
                        .value = json!(999);
                    Ok(())
                }) as Step,
                "resource 'counter'",
            ),
            (
                (|ctx: &mut SystemContext<'_>| {
                    let _ = ctx.set_resource("value", json!(999));
                    Ok(())
                }) as Step,
                "resource 'counter'",
            ),
            (
                (|ctx: &mut SystemContext<'_>| {
                    ctx.game.control.halted = true;
                    Ok(())
                }) as Step,
                "game state",
            ),
            (
                (|ctx: &mut SystemContext<'_>| {
                    ctx.events
                        .push(GameEvent::new("fixture.event", Value::Null));
                    Ok(())
                }) as Step,
                "events",
            ),
        ] {
            let (mut executor, mut game) = fixture(None, ResourceAccess::Read, step);
            let before = game.clone();
            let mut events = vec![];
            let error = executor
                .step(&mut game, &GameInput::default(), 0.01, &mut events)
                .unwrap_err();
            assert!(
                error.contains("authored-node") && error.contains(target),
                "{error}"
            );
            assert_eq!(executor.resources()["counter"].value, json!(4));
            assert_eq!(game, before);
            assert!(events.is_empty());
        }
    }

    #[test]
    fn a_legacy_context_cannot_rebind_a_writable_port() {
        let (mut executor, mut game) = fixture(Some(&[]), ResourceAccess::Write, |ctx| {
            static BINDINGS: std::sync::LazyLock<BTreeMap<String, String>> =
                std::sync::LazyLock::new(|| {
                    BTreeMap::from([("value".into(), "event-stream".into())])
                });
            ctx.bindings = &BINDINGS;
            let _ = ctx.set_resource("value", json!([]));
            Ok(())
        });
        let mut events = vec![GameEvent::new("fixture.event", Value::Null)];
        let error = executor
            .step(&mut game, &GameInput::default(), 0.01, &mut events)
            .unwrap_err();
        assert!(
            error.contains("authored-node") && error.contains("event-stream"),
            "{error}"
        );
        assert_eq!(events.len(), 1);
    }

    #[test]
    fn empty_access_rejects_object_removal_through_each_world_route() {
        for step in [
            (|ctx: &mut SystemContext<'_>| {
                ctx.world_mut("world")?.world.clear();
                Ok(())
            }) as Step,
            (|ctx: &mut SystemContext<'_>| {
                ctx.world_mut("world")?
                    .apply_commands(&[WorldCommand::Remove { id: 1 }])
            }) as Step,
            (|ctx: &mut SystemContext<'_>| {
                let mut replacement = ctx.game_state().clone();
                replacement.world.clear();
                ctx.set_resource("world", serde_json::to_value(replacement).unwrap())
            }) as Step,
        ] {
            let (mut executor, mut game) = fixture(Some(&[]), ResourceAccess::Write, step);
            game.apply_commands(&[WorldCommand::Spawn {
                object: WorldObject {
                    id: 2,
                    parent: Some(1),
                    transform: Transform::default(),
                    color: [255; 4],
                },
            }])
            .unwrap();
            let before = game.clone();
            let error = executor
                .step(&mut game, &GameInput::default(), 0.01, &mut vec![])
                .unwrap_err();
            assert!(
                error.contains("authored-node") && error.contains(ECS_OBJECT_DATA),
                "{error}"
            );
            assert_eq!(game, before);
        }
    }

    #[test]
    fn omitted_access_warns_only_once_and_keeps_using_bound_ports() {
        let (mut executor, mut game) = fixture(None, ResourceAccess::Write, |ctx| {
            ctx.world_mut("world")?
                .world
                .transform_mut(1)
                .unwrap()
                .translation[0] += 1.;
            Ok(())
        });
        for _ in 0..3 {
            executor
                .step(&mut game, &GameInput::default(), 0.01, &mut vec![])
                .unwrap();
        }
        assert_eq!(game.world.transform(1).unwrap().translation[0], 3.);
        assert_eq!(executor.system_access_warnings().len(), 1);
        assert!(executor.system_access_warnings()[0].contains("authored-node"));
    }
}
