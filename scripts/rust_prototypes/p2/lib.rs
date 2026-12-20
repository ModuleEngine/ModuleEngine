//! Experimental process protocol. Not the production Custom protocol or Player.
pub mod cpu;
pub mod runner;
pub mod synthetic;
pub mod transport;
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Effect {
    pub state: Value,
    pub commands: Vec<Value>,
    pub events: Vec<Value>,
    pub outputs: Vec<Value>,
}
/// Each adapter executable links exactly the same scenario into all process roles.
/// External effects must be staged until commit. No UI, storage or audio is implicit.
pub trait Scenario {
    fn world(&self, config: &Value) -> Value;
    fn state(&self, id: usize, config: &Value) -> Value;
    fn view(&self, world: &Value, id: usize, config: &Value) -> Value;
    fn step(
        &self,
        view: &Value,
        state: &Value,
        input: &Value,
        id: usize,
        config: &Value,
        query: &mut dyn FnMut(Value) -> Result<Value, String>,
    ) -> Result<Effect, String>;
    fn apply(&self, world: &mut Value, commands: &[Value]) -> Result<(), String>;
    fn query(&self, world: &Value, request: &Value) -> Result<Value, String>;
    fn frame(&self, world: &Value, states: &[Value]) -> Value;
    fn finish(&self, _world: &mut Value) -> Result<(), String> {
        Ok(())
    }
}
#[derive(Clone, Serialize, Deserialize, PartialEq, Debug)]
pub struct Snapshot {
    pub world: Value,
    pub states: Vec<Value>,
    pub frame: Value,
    pub commands: Vec<Value>,
    pub events: Vec<Value>,
    pub outputs: Vec<Value>,
    pub accepted: bool,
    pub error: Option<String>,
}
pub fn local_tick(
    s: &dyn Scenario,
    world: &Value,
    states: &[Value],
    input: &Value,
    config: &Value,
) -> Snapshot {
    let mut w = world.clone();
    let mut st = states.to_vec();
    let (mut commands, mut events, mut outputs) = (vec![], vec![], vec![]);
    let result = (|| {
        for id in 0..st.len() {
            let view = s.view(&w, id, config);
            let mut query = |q| s.query(&w, &q);
            let e = s.step(&view, &st[id], input, id, config, &mut query)?;
            s.apply(&mut w, &e.commands)?;
            st[id] = e.state;
            commands.extend(e.commands);
            events.extend(e.events);
            outputs.extend(e.outputs);
        }
        s.finish(&mut w)?;
        if input["late_failure"] == true {
            return Err("late_failure".into());
        }
        Ok::<(), String>(())
    })();
    if let Err(e) = result {
        return Snapshot {
            world: world.clone(),
            states: states.to_vec(),
            frame: s.frame(world, states),
            commands: vec![],
            events: vec![],
            outputs: vec![],
            accepted: false,
            error: Some(e),
        };
    }
    Snapshot {
        frame: s.frame(&w, &st),
        world: w,
        states: st,
        commands,
        events,
        outputs,
        accepted: true,
        error: None,
    }
}
