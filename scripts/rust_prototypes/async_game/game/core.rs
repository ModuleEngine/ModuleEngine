//! One rule set for the opt-in prototype, never the production Player.
use module_engine_rust_p2::synthetic::Synthetic;
use module_engine_rust_p2::{Effect, Scenario, Snapshot, local_tick};
use serde_json::{Value, json};

pub const WIDTH: usize = 160;
pub const HEIGHT: usize = 90;
pub const FRAME_BYTES: usize = WIDTH * HEIGHT * 4;

pub struct GameScenario;

impl Scenario for GameScenario {
    fn world(&self, config: &Value) -> Value {
        let mut world = Synthetic.world(config);
        world["speed"] = json!(config["speed"].as_u64().unwrap_or(1));
        world
    }
    fn state(&self, id: usize, config: &Value) -> Value {
        Synthetic.state(id, config)
    }
    fn view(&self, world: &Value, id: usize, config: &Value) -> Value {
        let mut view = Synthetic.view(world, id, config);
        view["speed"] = world["speed"].clone();
        view
    }
    fn step(
        &self,
        view: &Value,
        state: &Value,
        input: &Value,
        id: usize,
        config: &Value,
        query: &mut dyn FnMut(Value) -> Result<Value, String>,
    ) -> Result<Effect, String> {
        // This executes the same independent states, ordered dependency, events,
        // consumed read and real Parry ray queries as P2 before modifying motion.
        let mut effect = Synthetic.step(view, state, input, id, config, query)?;
        let speed = view["speed"].as_i64().ok_or("invalid speed")?;
        let axis = input["axis"]
            .as_i64()
            .ok_or("invalid deterministic input")?;
        let gain = if config["native_recovery"] == true {
            crate::recovery::MOTION_GAIN
        } else {
            1
        };
        if !(-1..=1).contains(&axis) {
            return Err("invalid axis".into());
        }
        for command in &mut effect.commands {
            if command["op"] == "body" {
                let old_plus_one = command["x_mm"].as_i64().ok_or("body coordinate")?;
                command["x_mm"] = json!(
                    old_plus_one
                        .checked_sub(1)
                        .and_then(|v| speed
                            .checked_mul(axis)
                            .and_then(|d| d.checked_mul(gain))
                            .and_then(|d| v.checked_add(d)))
                        .ok_or("motion overflow")?
                );
            }
        }
        Ok(effect)
    }
    fn apply(&self, world: &mut Value, commands: &[Value]) -> Result<(), String> {
        Synthetic.apply(world, commands)
    }
    fn query(&self, world: &Value, request: &Value) -> Result<Value, String> {
        Synthetic.query(world, request)
    }
    fn frame(&self, world: &Value, states: &[Value]) -> Value {
        Synthetic.frame(world, states)
    }
    fn finish(&self, world: &mut Value) -> Result<(), String> {
        Synthetic.finish(world)
    }
}

pub fn config(instances: usize, speed: u32) -> Result<Value, String> {
    if ![8, 32].contains(&instances) || !(1..=4).contains(&speed) {
        return Err("instances must be 8 or 32, speed 1..4".into());
    }
    Ok(
        json!({"instances":instances,"work":"fixed","fixed_bodies":32,
        "read":"compact","sources":"same","resources":0,"speed":speed}),
    )
}

/// Pure deterministic input selected by caller. Every execution mode consumes
/// this exact object rather than deriving input from wall-clock time.
pub fn input(attempt: u64) -> Value {
    json!({"axis":if (attempt / 30) % 2 == 0 {1} else {-1},
        "pulse":attempt % 7,"late_failure":false})
}

pub struct GameCore {
    pub config: Value,
    pub world: Value,
    pub states: Vec<Value>,
    pub paused: bool,
    pub revision: u64,
    pub attempts: u64,
}

impl GameCore {
    pub fn new(instances: usize, speed: u32) -> Result<Self, String> {
        let config = config(instances, speed)?;
        let world = GameScenario.world(&config);
        let states = (0..instances)
            .map(|id| GameScenario.state(id, &config))
            .collect();
        Ok(Self {
            config,
            world,
            states,
            paused: false,
            revision: 0,
            attempts: 0,
        })
    }
    pub fn tick(&self) -> u64 {
        self.world["tick"].as_u64().expect("owned tick")
    }
    pub fn speed(&self) -> u32 {
        self.world["speed"].as_u64().expect("owned speed") as u32
    }
    pub fn set_speed(&mut self, speed: u32) -> Result<(), String> {
        if !(1..=4).contains(&speed) {
            return Err("speed must be 1..4".into());
        }
        if self.speed() != speed {
            self.world["speed"] = json!(speed);
            self.revision += 1;
        }
        Ok(())
    }
    pub fn set_paused(&mut self, paused: bool) {
        if self.paused != paused {
            self.paused = paused;
            self.revision += 1;
        }
    }
    /// No timer or transport here. Rejected attempts publish no effects.
    pub fn advance(&mut self, input: &Value) -> Snapshot {
        self.attempts += 1;
        let snapshot = local_tick(
            &GameScenario,
            &self.world,
            &self.states,
            input,
            &self.config,
        );
        if snapshot.accepted {
            self.world = snapshot.world.clone();
            self.states = snapshot.states.clone();
            self.revision += 1;
        }
        snapshot
    }
    pub fn rgba(&self) -> Vec<u8> {
        rgba(&self.world)
    }
}

pub fn rgba(world: &Value) -> Vec<u8> {
    let speed = world["speed"].as_u64().unwrap_or(1);
    let mut frame = vec![0; FRAME_BYTES];
    for y in 0..HEIGHT {
        for x in 0..WIDTH {
            let i = (y * WIDTH + x) * 4;
            frame[i..i + 4].copy_from_slice(&if (10..80).contains(&y) {
                [42, 48, 58, 255]
            } else {
                [14, 24, 32, 255]
            });
            // Fixed reference border and dashed markings are image data, not UI metadata.
            if y == 9 || y == 80 {
                frame[i..i + 4].copy_from_slice(&[235, 235, 215, 255]);
            }
            if (10..80).contains(&y) && (y - 10) % 11 == 0 && x % 16 < 8 {
                frame[i..i + 4].copy_from_slice(&[175, 185, 190, 255]);
            }
        }
    }
    if let Some(bodies) = world["bodies"].as_array() {
        for body in bodies {
            let id = body["id"].as_u64().unwrap_or(0);
            let x = 3 + body["x_mm"]
                .as_i64()
                .unwrap_or(0)
                .rem_euclid((WIDTH - 16) as i64) as usize;
            let y = 12 + ((id as usize - 1) % 6) * 11;
            let color = speed_color(speed);
            // Mini-car silhouette: tyres, coloured body, bright windscreen.
            // Its exact horizontal coordinate comes from the same physics world.
            for dy in 0..7 {
                for dx in 0..11 {
                    let i = ((y + dy) * WIDTH + x + dx) * 4;
                    let wheel = (dy == 0 || dy == 6) && (dx == 2 || dx == 3 || dx == 8 || dx == 9);
                    let body = (1..=5).contains(&dy);
                    let glass = (2..=4).contains(&dy) && (6..=8).contains(&dx);
                    if wheel {
                        frame[i..i + 4].copy_from_slice(&[5, 8, 12, 255]);
                    } else if glass {
                        frame[i..i + 4].copy_from_slice(&[220, 245, 255, 255]);
                    } else if body {
                        frame[i..i + 4].copy_from_slice(&color);
                    }
                }
            }
        }
    }
    // Four explicit speed indicators, sufficiently different for an actual HWND crop.
    for level in 0..4usize {
        for y in 2..7 {
            for x in (5 + level * 12)..(14 + level * 12) {
                let i = (y * WIDTH + x) * 4;
                frame[i..i + 4].copy_from_slice(&if (level as u64) < speed {
                    speed_color(speed)
                } else {
                    [55, 65, 75, 255]
                });
            }
        }
    }
    frame
}

fn speed_color(speed: u64) -> [u8; 4] {
    match speed {
        1 => [55, 220, 105, 255],
        2 => [40, 190, 250, 255],
        3 => [255, 145, 25, 255],
        _ => [220, 65, 245, 255],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn same_tick_and_late_rollback() {
        let mut a = GameCore::new(8, 1).unwrap();
        let mut b = GameCore::new(8, 1).unwrap();
        for seq in 0..64 {
            let mut v = input(seq);
            if seq == 19 {
                v["late_failure"] = json!(true);
            }
            let before = (a.world.clone(), a.states.clone(), a.rgba());
            let one = a.advance(&v);
            let two = b.advance(&v);
            assert_eq!(one, two);
            assert_eq!(a.rgba(), b.rgba());
            if seq == 19 {
                assert!(!one.accepted);
                assert!(one.commands.is_empty());
                assert!(one.events.is_empty());
                assert!(one.outputs.is_empty());
                assert_eq!(before, (a.world.clone(), a.states.clone(), a.rgba()));
            } else {
                assert_eq!(one.outputs.len(), 8);
                assert!(
                    one.outputs
                        .iter()
                        .all(|v| v["physics"].as_array().unwrap().len() == 4)
                );
            }
        }
        assert_eq!(a.tick(), 63);
    }
    #[test]
    fn speed_changes_world_and_real_pixels() {
        let mut a = GameCore::new(8, 1).unwrap();
        let mut b = GameCore::new(8, 1).unwrap();
        b.set_speed(3).unwrap();
        a.advance(&input(0));
        b.advance(&input(0));
        assert_ne!(a.world, b.world);
        assert_ne!(a.rgba(), b.rgba());
        assert_eq!(a.rgba().len(), FRAME_BYTES);
        let before = b.world.clone();
        assert!(b.set_speed(0).is_err());
        assert_eq!(before, b.world);
    }
}
