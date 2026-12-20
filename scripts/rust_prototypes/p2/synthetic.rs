use crate::{Effect, Scenario};
use parry3d::{
    math::{Pose, Vector},
    query::{Ray, RayCast},
    shape::Cuboid,
};
use serde_json::{Value, json};
#[path = "source_a.rs"]
mod a;
#[path = "source_b.rs"]
mod b;
pub struct Synthetic;
fn number(v: &Value, k: &str) -> i64 {
    v[k].as_i64().expect("typed fixture integer")
}
impl Scenario for Synthetic {
    fn world(&self, c: &Value) -> Value {
        let n = c["instances"].as_u64().unwrap() as usize;
        let total = if c["work"] == "fixed" {
            if n == 0 {
                0
            } else {
                c["fixed_bodies"].as_u64().unwrap_or(64) as usize
            }
        } else {
            n * c["bodies_per_instance"].as_u64().unwrap_or(64) as usize
        };
        json!({"tick":0,"dependency":0,"bodies":(0..total).map(|i|json!({"id":i+1,"owner":i%n,"x_mm":i as i64*10,"y_mm":0,"counter":0})).collect::<Vec<_>>(),"resources":(0..c["resources"].as_u64().unwrap_or(0)).map(|i|(format!("unused-{i}"),json!({"payload":i}))).collect::<serde_json::Map<String,Value>>()})
    }
    fn state(&self, id: usize, c: &Value) -> Value {
        json!({"id":id,"source":if c["sources"]=="different"&&id%2==1{"b"}else{"a"},"counter":0,"last_dependency":0})
    }
    fn view(&self, w: &Value, id: usize, c: &Value) -> Value {
        let owned = w["bodies"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|b| b["owner"] == id)
            .cloned()
            .collect::<Vec<_>>();
        let read = match c["read"].as_str().unwrap() {
            "empty" => Value::Null,
            "compact" => json!(
                w["bodies"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .take(2)
                    .collect::<Vec<_>>()
            ),
            "dynamic" => w.clone(),
            _ => panic!("read mode"),
        };
        json!({"owned":owned,"dependency":w["dependency"],"read":read})
    }
    fn step(
        &self,
        v: &Value,
        state: &Value,
        input: &Value,
        id: usize,
        _: &Value,
        q: &mut dyn FnMut(Value) -> Result<Value, String>,
    ) -> Result<Effect, String> {
        if input["reject_system"].as_u64() == Some(id as u64) {
            return Err("system_rejected".into());
        }
        let prior = number(v, "dependency");
        let counter = number(state, "counter");
        let (next, dependent) = if state["source"] == "b" {
            b::advance(counter, prior)
        } else {
            a::advance(counter, prior)
        };
        // Force the requested additional read to be consumed, not optimized away.
        let read_bytes = serde_json::to_vec(&v["read"]).map_err(|e| e.to_string())?;
        let checksum = read_bytes
            .iter()
            .fold(0u64, |s, b| s.wrapping_add(*b as u64));
        let mut commands = vec![];
        let mut outputs = vec![];
        for body in v["owned"].as_array().ok_or("owned")? {
            let request =
                json!({"body":body["id"],"origin_mm":[body["x_mm"],1000,0],"direction":[0,-1,0]});
            let answer = q(request.clone())?;
            if answer["object"] != 900000 {
                return Err("Expected ground collider".into());
            }
            outputs.push(json!({"query":request,"result":answer}));
            commands.push(json!({"op":"body","id":body["id"],"counter":next,"x_mm":number(body,"x_mm")+1,"y_mm":0}));
        }
        commands.push(json!({"op":"dependency","value":dependent}));
        Ok(Effect {
            state: json!({"id":id,"source":state["source"],"counter":next,"last_dependency":prior}),
            commands,
            events: vec![json!({"id":format!("system-{id:03}"),"counter":next,"dependency":prior})],
            outputs: vec![json!({"read_checksum":checksum,"physics":outputs})],
        })
    }
    fn apply(&self, w: &mut Value, commands: &[Value]) -> Result<(), String> {
        for command in commands {
            match command["op"].as_str() {
                Some("dependency") => w["dependency"] = command["value"].clone(),
                Some("body") => {
                    let body = w["bodies"]
                        .as_array_mut()
                        .ok_or("bodies")?
                        .iter_mut()
                        .find(|b| b["id"] == command["id"])
                        .ok_or("Unknown body")?;
                    for k in ["counter", "x_mm", "y_mm"] {
                        body[k] = command[k].clone();
                    }
                }
                _ => return Err("Unknown command".into()),
            }
        }
        Ok(())
    }
    fn query(&self, _: &Value, q: &Value) -> Result<Value, String> {
        let x = q["origin_mm"][0].as_i64().ok_or("ray x")? as f32 / 1000.;
        let shape = Cuboid::new(Vector::new(10000., 0.1, 10000.));
        let pose = Pose::translation(0., -0.1, 0.);
        let ray = Ray::new(Vector::new(x, 1., 0.), Vector::new(0., -1., 0.));
        let distance = shape
            .cast_ray(&pose, &ray, 10., true)
            .ok_or("Ground miss")?;
        Ok(json!({"object":900000,"distance_um":(distance as f64*1_000_000.).round()as i64}))
    }
    fn frame(&self, w: &Value, st: &[Value]) -> Value {
        json!({"world":w,"states":st})
    }
    fn finish(&self, w: &mut Value) -> Result<(), String> {
        w["tick"] = json!(number(w, "tick") + 1);
        Ok(())
    }
}
