use crate::Scenario;
use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader, Read, Write},
    process::{Child, Command, Stdio},
    sync::mpsc,
    time::{Duration, Instant},
};
type WriteRequest = (Vec<u8>, mpsc::Sender<Result<(), String>>);
pub struct Pipe {
    child: Child,
    input: mpsc::Sender<WriteRequest>,
    output: mpsc::Receiver<Result<String, String>>,
    pub bytes: u64,
    pub waits_ns: u128,
    pub max_request_bytes: usize,
    pub max_reply_bytes: usize,
}
impl Pipe {
    pub fn spawn(exe: &std::path::Path, role: &str) -> Result<Self, String> {
        let mut c = Command::new(exe)
            .arg(role)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .map_err(|e| e.to_string())?;
        let mut reader = BufReader::new(c.stdout.take().unwrap());
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            loop {
                let mut s = String::new();
                match reader.by_ref().take(64 * 1024 * 1024 + 1).read_line(&mut s) {
                    Ok(0) => {
                        let _ = tx.send(Err("Child exited before reply".into()));
                        break;
                    }
                    Ok(n) => {
                        if n > 64 * 1024 * 1024 {
                            let _ = tx.send(Err("Reply exceeds prototype bound".into()));
                            break;
                        }
                        if tx.send(Ok(s)).is_err() {
                            break;
                        }
                    }
                    Err(e) => {
                        let _ = tx.send(Err(e.to_string()));
                        break;
                    }
                }
            }
        });
        let mut writer = c.stdin.take().unwrap();
        let (wtx, wrx) = mpsc::channel::<WriteRequest>();
        std::thread::spawn(move || {
            for (b, ack) in wrx {
                let result = writer
                    .write_all(&b)
                    .and_then(|_| writer.flush())
                    .map_err(|e| e.to_string());
                let failed = result.is_err();
                let _ = ack.send(result);
                if failed {
                    break;
                }
            }
        });
        Ok(Self {
            input: wtx,
            output: rx,
            child: c,
            bytes: 0,
            waits_ns: 0,
            max_request_bytes: 0,
            max_reply_bytes: 0,
        })
    }
    pub fn pid(&self) -> u32 {
        self.child.id()
    }
    fn send(&mut self, v: &Value, deadline: Instant) -> Result<(), String> {
        let mut b = serde_json::to_vec(v).map_err(|e| e.to_string())?;
        b.push(b'\n');
        if Instant::now() >= deadline {
            return Err("Prototype write deadline elapsed before dispatch".into());
        }
        if b.len() > 64 * 1024 * 1024 {
            return Err("Request exceeds prototype bound".into());
        }
        let n = b.len();
        self.max_request_bytes = self.max_request_bytes.max(n);
        let (tx, rx) = mpsc::channel();
        self.input.send((b, tx)).map_err(|e| e.to_string())?;
        rx.recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .map_err(|e| format!("Prototype write deadline: {e}"))??;
        if Instant::now() >= deadline {
            return Err("Prototype write deadline elapsed after dispatch".into());
        }
        self.bytes += n as u64;
        Ok(())
    }
    fn receive(&mut self, deadline: Instant) -> Result<Value, String> {
        if Instant::now() >= deadline {
            return Err("Prototype reply deadline elapsed before receive".into());
        }
        let t = Instant::now();
        let s = self
            .output
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .map_err(|e| format!("Prototype reply deadline: {e}"))??;
        if Instant::now() >= deadline {
            return Err("Prototype reply deadline elapsed after receive".into());
        }
        self.waits_ns += t.elapsed().as_nanos();
        self.bytes += s.len() as u64;
        self.max_reply_bytes = self.max_reply_bytes.max(s.len());
        let value = serde_json::from_str(&s).map_err(|e| e.to_string())?;
        if Instant::now() >= deadline {
            return Err("Prototype reply deadline elapsed after decode".into());
        }
        Ok(value)
    }
    pub fn call(
        &mut self,
        r: Value,
        query: &mut dyn FnMut(Value) -> Result<Value, String>,
    ) -> Result<Value, String> {
        let deadline = Instant::now() + Duration::from_millis(150);
        self.send(&r, deadline)?;
        let mut answered_queries = 0u64;
        loop {
            let v = self
                .receive(deadline)
                .map_err(|e| format!("{e}; answered_query_requests={answered_queries}"))?;
            if Instant::now() >= deadline {
                return Err(format!(
                    "Prototype call deadline before handling; answered_query_requests={answered_queries}"
                ));
            }
            if let Some(q) = v.get("query") {
                let result = query(q.clone())?;
                if Instant::now() >= deadline {
                    return Err(format!(
                        "Prototype call deadline after query; answered_query_requests={answered_queries}"
                    ));
                }
                self.send(&json!({"query_result":result}), deadline)?;
                answered_queries += 1;
            } else {
                if Instant::now() >= deadline {
                    return Err(format!(
                        "Prototype call deadline before acceptance; answered_query_requests={answered_queries}"
                    ));
                }
                return Ok(v);
            }
        }
    }
    pub fn shutdown(&mut self) -> Result<(), String> {
        self.send(
            &json!({"op":"shutdown"}),
            Instant::now() + Duration::from_secs(5),
        )?;
        let t = Instant::now();
        loop {
            if let Some(s) = self.child.try_wait().map_err(|e| e.to_string())? {
                return if s.success() {
                    Ok(())
                } else {
                    Err(format!("Child exit {s}"))
                };
            }
            if t.elapsed() > Duration::from_secs(5) {
                return Err("Child did not exit".into());
            }
            std::thread::sleep(Duration::from_millis(1))
        }
    }
}
impl Drop for Pipe {
    fn drop(&mut self) {
        if self.child.try_wait().ok().flatten().is_none() {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}
pub fn emit(v: &Value) -> Result<(), String> {
    let mut o = std::io::stdout().lock();
    serde_json::to_writer(&mut o, v).map_err(|e| e.to_string())?;
    writeln!(o)
        .and_then(|_| o.flush())
        .map_err(|e| e.to_string())
}
pub fn worker(s: &dyn Scenario) -> Result<(), String> {
    let mut input = BufReader::new(std::io::stdin());
    let mut config = Value::Null;
    let mut states = std::collections::BTreeMap::new();
    let mut drafts = states.clone();
    let mut seq = 0u64;
    loop {
        let mut line = String::new();
        if input.read_line(&mut line).map_err(|e| e.to_string())? == 0 {
            return Ok(());
        }
        let r: Value = serde_json::from_str(&line).map_err(|e| e.to_string())?;
        match r["op"].as_str().unwrap_or("") {
            "shutdown" => return Ok(()),
            "cpu" => emit(&json!({"cpu_100ns":crate::cpu::current_100ns()?}))?,
            "probe_hang" => {
                std::thread::sleep(Duration::from_secs(2));
                emit(&json!({"unexpected":"late reply"}))?;
            }
            "probe_exit" => std::process::exit(3),
            "init" => {
                config = r["config"].clone();
                for id in r["ids"].as_array().ok_or("ids")? {
                    let id = id.as_u64().ok_or("id")? as usize;
                    states.insert(id, s.state(id, &config));
                }
                emit(&json!({"ready":true}))?;
            }
            "begin" => {
                let n = r["seq"].as_u64().ok_or("seq")?;
                if n != seq + 1 {
                    emit(&json!({"protocol_error":"sequence"}))?;
                    continue;
                }
                seq = n;
                drafts = states.clone();
                emit(&json!({"seq":seq}))?;
            }
            "batch" => {
                if r["seq"].as_u64() != Some(seq) {
                    return Err("Stale batch".into());
                }
                let mut world = r["world"].clone();
                let mut commands = vec![];
                let mut events = vec![];
                let mut outputs = vec![];
                let mut error = None;
                for id in states.keys().copied().collect::<Vec<_>>() {
                    let view = s.view(&world, id, &config);
                    let state = drafts[&id].clone();
                    let mut query = |q| {
                        emit(&json!({"query":q}))?;
                        let mut line = String::new();
                        input.read_line(&mut line).map_err(|e| e.to_string())?;
                        let v: Value = serde_json::from_str(&line).map_err(|e| e.to_string())?;
                        v.get("query_result")
                            .cloned()
                            .ok_or("Missing query result".into())
                    };
                    match s.step(&view, &state, &r["input"], id, &config, &mut query) {
                        Ok(e) => {
                            s.apply(&mut world, &e.commands)?;
                            drafts.insert(id, e.state);
                            commands.extend(e.commands);
                            events.extend(e.events);
                            outputs.extend(e.outputs)
                        }
                        Err(e) => {
                            error = Some(e);
                            break;
                        }
                    }
                }
                let state = drafts.values().cloned().collect::<Vec<_>>();
                emit(
                    &json!({"seq":seq,"states":state,"commands":commands,"events":events,"outputs":outputs,"error":error}),
                )?;
            }
            "step" => {
                if r["seq"].as_u64() != Some(seq) {
                    emit(&json!({"protocol_error":"sequence"}))?;
                    continue;
                }
                let id = r["id"].as_u64().ok_or("id")? as usize;
                let Some(state) = drafts.get(&id).cloned() else {
                    emit(&json!({"protocol_error":"foreign-instance"}))?;
                    continue;
                };
                let mut query = |q| {
                    emit(&json!({"query":q}))?;
                    let mut line = String::new();
                    input.read_line(&mut line).map_err(|e| e.to_string())?;
                    let v: Value = serde_json::from_str(&line).map_err(|e| e.to_string())?;
                    v.get("query_result")
                        .cloned()
                        .ok_or("Missing query result".into())
                };
                match s.step(&r["view"], &state, &r["input"], id, &config, &mut query) {
                    Ok(e) => {
                        drafts.insert(id, e.state.clone());
                        emit(&json!({"effect":e,"seq":seq,"id":id}))?;
                    }
                    Err(e) => emit(&json!({"error":e,"seq":seq,"id":id}))?,
                }
            }
            "commit" => {
                if r["seq"].as_u64() != Some(seq) {
                    return Err("Stale commit".into());
                }
                states = drafts.clone();
                emit(&json!({"committed":true}))?;
            }
            "abort" => {
                drafts = states.clone();
                emit(&json!({"aborted":true}))?;
            }
            _ => return Err("Unknown operation".into()),
        }
    }
}
