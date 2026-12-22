use super::transport::{self, Decoder};
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    io::Read,
    net::{Ipv4Addr, SocketAddr, TcpStream},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, SyncSender},
    },
    thread,
    time::Duration,
};

#[derive(Clone)]
pub(crate) struct Snapshot {
    pub tick: u64,
    pub revision: u64,
    pub paused: bool,
    pub speed: u64,
    pub world: Value,
    pub rgba: Vec<u8>,
    pub serial: u64,
}
#[derive(Clone, Default)]
pub(crate) struct View {
    pub generation: u64,
    pub connected: bool,
    pub session: u64,
    pub snapshot: Option<Snapshot>,
    pub completed_intent: u64,
    pub error: Option<String>,
    pub events: VecDeque<Value>,
}
#[derive(Clone, Debug)]
pub(crate) struct Command {
    pub intent: u64,
    pub seq: u64,
    pub kind: String,
    pub speed: Option<u64>,
}
impl Command {
    fn packet(&self, session: u64) -> Value {
        let mut value = json!({"op":"command","session":session,"seq":self.seq,"kind":self.kind});
        if let Some(speed) = self.speed {
            value["speed"] = json!(speed);
        }
        value
    }
}
pub(crate) enum Action {
    Connect(u64),
    Disconnect(u64),
    Command {
        intent: u64,
        kind: String,
        speed: Option<u64>,
    },
}
#[derive(Default)]
struct Core {
    session: u64,
    last_session: u64,
    next_seq: u64,
    pending: Option<Command>,
    tick: u64,
    revision: u64,
    serial: u64,
}
fn number(value: &Value, field: &str) -> Result<u64, String> {
    value[field]
        .as_u64()
        .ok_or_else(|| format!("Missing or invalid {field}"))
}
fn event(view: &mut View, value: Value) -> Result<(), String> {
    if view.events.len() >= 32 {
        return Err("Client event mailbox overflow".into());
    }
    view.events.push_back(value);
    Ok(())
}
impl Core {
    fn reset(&mut self, view: &mut View, generation: u64) {
        self.session = 0;
        // This client is bound to one game. Drop the displayed frame but keep
        // its lower bounds so a new connection cannot replay an older world.
        view.generation = generation;
        view.connected = false;
        view.snapshot = None;
        view.session = 0;
    }
    fn message(
        &mut self,
        value: Value,
        rgba: Vec<u8>,
        game: &str,
        view: &mut View,
    ) -> Result<Option<Value>, String> {
        let op = value["op"].as_str().ok_or("Missing op")?;
        if op == "welcome" {
            let session = number(&value, "session")?;
            let next = number(&value, "next_seq")?;
            if value["game_id"] != game
                || self.session != 0
                || session <= self.last_session
                || next == 0
                || next < self.next_seq
                || next > 257
            {
                return Err("Stale or invalid welcome".into());
            }
            self.session = session;
            self.last_session = session;
            self.next_seq = next;
            view.connected = true;
            view.session = session;
            view.error = None;
            event(
                view,
                json!({"event":"welcome","session":session,"next_seq":next}),
            )?;
            // A lost ACK is reconciled by exact retry of the original intent.
            // Never allocate a new seq or change the payload on reconnect.
            return Ok(self.pending.as_ref().map(|p| p.packet(session)));
        }
        if self.session == 0 {
            return Err("Message before welcome".into());
        }
        if op == "rejected" {
            let seq = number(&value, "seq")?;
            let reason = value["reason"]
                .as_str()
                .unwrap_or("Rejected")
                .chars()
                .take(256)
                .collect::<String>();
            if self.pending.as_ref().is_some_and(|p| p.seq == seq) {
                view.completed_intent = self.pending.take().unwrap().intent;
            }
            view.error = Some(reason.clone());
            event(view, json!({"event":"rejected","seq":seq,"reason":reason}))?;
            return Ok(None);
        }
        if number(&value, "session")? != self.session {
            return Err("Wrong session".into());
        }
        match op {
            "state" => {
                if value["game_id"] != game {
                    return Err("Wrong game identity".into());
                }
                let tick = number(&value, "tick")?;
                let revision = number(&value, "revision")?;
                let speed = number(&value, "speed")?;
                let applied = number(&value, "last_applied")?;
                let paused = value["paused"].as_bool().ok_or("Missing paused")?;
                if tick < self.tick
                    || revision < self.revision
                    || applied > 256
                    || !(1..=4).contains(&speed)
                    || !value["world"].is_object()
                    || (!rgba.is_empty() && rgba.len() != transport::FRAME_BYTES)
                {
                    return Err("Invalid or stale snapshot".into());
                }
                if rgba.as_chunks::<4>().0.iter().any(|pixel| pixel[3] != 255) {
                    return Err("Game RGBA must be opaque".into());
                }
                self.tick = tick;
                self.revision = revision;
                self.serial += 1;
                view.snapshot = Some(Snapshot {
                    tick,
                    revision,
                    paused,
                    speed,
                    world: value["world"].clone(),
                    rgba,
                    serial: self.serial,
                });
            }
            "accepted" => {
                let seq = number(&value, "seq")?;
                if self.pending.as_ref().is_none_or(|p| p.seq != seq) {
                    return Err("Unexpected admission".into());
                }
                event(
                    view,
                    json!({"event":"accepted","session":self.session,"seq":seq}),
                )?;
            }
            "result" => {
                let seq = number(&value, "seq")?;
                let Some(pending) = self.pending.as_ref() else {
                    if seq < self.next_seq {
                        return Ok(None);
                    }
                    return Err("Unexpected command result".into());
                };
                if seq != pending.seq {
                    return Err("Wrong command result seq".into());
                }
                let intent = pending.intent;
                number(&value, "tick")?;
                number(&value, "revision")?;
                let speed = number(&value, "speed")?;
                if !(1..=4).contains(&speed) || !value["paused"].is_boolean() {
                    return Err("Invalid command result".into());
                }
                self.next_seq = self
                    .next_seq
                    .max(seq.checked_add(1).ok_or("Sequence exhausted")?);
                self.pending = None;
                view.completed_intent = intent;
                event(
                    view,
                    json!({"event":"result","intent":intent,"response":value}),
                )?;
            }
            _ => return Err("Unexpected server operation".into()),
        }
        Ok(None)
    }
}

pub(crate) struct Client {
    tx: SyncSender<Action>,
    view: Arc<Mutex<View>>,
    stop: Arc<AtomicBool>,
    worker: Option<thread::JoinHandle<()>>,
}
fn send(socket: &mut TcpStream, value: &Value) -> Result<(), String> {
    socket.set_nonblocking(false).map_err(|e| e.to_string())?;
    socket
        .set_write_timeout(Some(Duration::from_millis(500)))
        .map_err(|e| e.to_string())?;
    let result = transport::write_header(socket, value);
    socket.set_nonblocking(true).map_err(|e| e.to_string())?;
    result
}
#[derive(Default)]
struct Connection {
    socket: Option<TcpStream>,
    decoder: Decoder,
    core: Core,
}
impl Connection {
    fn cycle(
        &mut self,
        rx: &mpsc::Receiver<Action>,
        shared: &Mutex<View>,
        port: u16,
        game: &str,
        token: &str,
    ) -> Result<(), String> {
        if let Ok(action) = rx.try_recv() {
            match action {
                Action::Connect(generation) => {
                    self.socket = None;
                    self.decoder = Decoder::default();
                    self.core.reset(&mut shared.lock().unwrap(), generation);
                    let address = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
                    let mut stream =
                        TcpStream::connect_timeout(&address, Duration::from_millis(500))
                            .map_err(|e| e.to_string())?;
                    stream.set_nodelay(true).map_err(|e| e.to_string())?;
                    send(
                        &mut stream,
                        &json!({"op":"hello","game_id":game,"token":token,"image":true}),
                    )?;
                    self.socket = Some(stream);
                }
                Action::Disconnect(generation) => {
                    self.socket = None;
                    self.decoder = Decoder::default();
                    self.core.reset(&mut shared.lock().unwrap(), generation);
                }
                Action::Command {
                    intent,
                    kind,
                    speed,
                } => {
                    if self.core.pending.is_some()
                        || self.core.session == 0
                        || self.core.next_seq > 256
                    {
                        return Err("Cannot admit command in current client state".into());
                    }
                    if !matches!(kind.as_str(), "pause" | "resume" | "speed")
                        || (kind == "speed" && speed.is_none_or(|n| !(1..=4).contains(&n)))
                        || (kind != "speed" && speed.is_some())
                    {
                        return Err("Invalid local command".into());
                    }
                    let command = Command {
                        intent,
                        seq: self.core.next_seq,
                        kind,
                        speed,
                    };
                    let packet = command.packet(self.core.session);
                    self.core.pending = Some(command);
                    send(self.socket.as_mut().ok_or("Disconnected")?, &packet)?;
                }
            }
        }
        if let Some(stream) = self.socket.as_mut() {
            let mut bytes = [0u8; 8192];
            match stream.read(&mut bytes) {
                Ok(0) => return Err("Game connection closed".into()),
                Ok(n) => self.decoder.feed(&bytes[..n])?,
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
                Err(e) => return Err(e.to_string()),
            }
            while let Some((header, rgba)) = self.decoder.next_packet()? {
                let reply = self
                    .core
                    .message(header, rgba, game, &mut shared.lock().unwrap())?;
                if let Some(reply) = reply {
                    send(stream, &reply)?;
                }
            }
        }
        Ok(())
    }
}
fn network_loop(
    port: u16,
    game: String,
    token: String,
    rx: mpsc::Receiver<Action>,
    shared: Arc<Mutex<View>>,
    stopping: Arc<AtomicBool>,
) {
    let mut connection = Connection::default();
    while !stopping.load(Ordering::Acquire) {
        if let Err(error) = connection.cycle(&rx, &shared, port, &game, &token) {
            connection.socket = None;
            connection.decoder = Decoder::default();
            let mut view = shared.lock().unwrap();
            let generation = view.generation;
            connection.core.reset(&mut view, generation);
            view.error = Some(error);
        }
        thread::sleep(Duration::from_millis(2));
    }
}
impl Client {
    pub fn new(port: u16, game: String, token: String) -> Result<Self, String> {
        let (tx, rx) = mpsc::sync_channel(1);
        let view = Arc::new(Mutex::new(View::default()));
        let shared = view.clone();
        let stop = Arc::new(AtomicBool::new(false));
        let stopping = stop.clone();
        let worker = thread::Builder::new()
            .name("async-game-editor-client".into())
            .spawn(move || network_loop(port, game, token, rx, shared, stopping))
            .map_err(|e| e.to_string())?;
        Ok(Self {
            tx,
            view,
            stop,
            worker: Some(worker),
        })
    }
    pub fn action(&self, action: Action) -> Result<(), String> {
        self.tx
            .try_send(action)
            .map_err(|_| "Client action mailbox busy".into())
    }
    pub fn poll(&self) -> View {
        let mut view = self.view.lock().unwrap();
        let result = view.clone();
        view.events.clear();
        result
    }
}
impl Drop for Client {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reconnect_retries_same_intent_and_does_not_advance_on_admission() {
        let mut core = Core::default();
        let mut view = View::default();
        core.message(
            json!({"op":"welcome","game_id":"g","session":1,"next_seq":1}),
            vec![],
            "g",
            &mut view,
        )
        .unwrap();
        core.pending = Some(Command {
            intent: 9,
            seq: 1,
            kind: "speed".into(),
            speed: Some(3),
        });
        core.message(
            json!({"op":"accepted","session":1,"seq":1}),
            vec![],
            "g",
            &mut view,
        )
        .unwrap();
        core.reset(&mut view, 2);
        let retry = core
            .message(
                json!({"op":"welcome","game_id":"g","session":2,"next_seq":2}),
                vec![],
                "g",
                &mut view,
            )
            .unwrap()
            .unwrap();
        assert_eq!(
            retry,
            json!({"op":"command","session":2,"seq":1,"kind":"speed","speed":3})
        );
        assert!(view.snapshot.is_none());
        assert_eq!(view.completed_intent, 0);
    }
    #[test]
    fn stale_session_and_snapshot_refuse() {
        let mut core = Core::default();
        let mut view = View::default();
        core.message(
            json!({"op":"welcome","game_id":"g","session":2,"next_seq":1}),
            vec![],
            "g",
            &mut view,
        )
        .unwrap();
        assert!(
            core.message(json!({"op":"state","session":1}), vec![], "g", &mut view)
                .is_err()
        );
        core.reset(&mut view, 3);
        assert!(
            core.message(
                json!({"op":"welcome","game_id":"g","session":2,"next_seq":1}),
                vec![],
                "g",
                &mut view
            )
            .is_err()
        );
    }
    #[test]
    fn regressing_and_wrong_identity_frames_never_replace_the_accepted_snapshot() {
        let mut core = Core::default();
        let mut view = View::default();
        core.message(
            json!({"op":"welcome","game_id":"g","session":1,"next_seq":1}),
            vec![],
            "g",
            &mut view,
        )
        .unwrap();
        let state = json!({"op":"state","game_id":"g","session":1,"tick":5,"revision":2,"paused":false,
            "speed":1,"last_applied":0,"world":{}});
        core.message(
            state.clone(),
            vec![255; transport::FRAME_BYTES],
            "g",
            &mut view,
        )
        .unwrap();
        let mut stale = state.clone();
        stale["tick"] = json!(4);
        assert!(
            core.message(stale, vec![255; transport::FRAME_BYTES], "g", &mut view)
                .is_err()
        );
        assert_eq!(view.snapshot.as_ref().unwrap().tick, 5);
        let mut wrong = state.clone();
        wrong["game_id"] = json!("other");
        assert!(core.message(wrong, vec![], "g", &mut view).is_err());
        core.reset(&mut view, 2);
        assert!(view.snapshot.is_none());
        assert!(!view.connected);
        core.message(
            json!({"op":"welcome","game_id":"g","session":2,"next_seq":1}),
            vec![],
            "g",
            &mut view,
        )
        .unwrap();
        let mut fresh = state;
        fresh["session"] = json!(2);
        for (key, past) in [("tick", 4), ("revision", 1)] {
            let mut replay = fresh.clone();
            replay[key] = json!(past);
            assert!(
                core.message(replay, vec![255; transport::FRAME_BYTES], "g", &mut view)
                    .is_err()
            );
            assert!(view.snapshot.is_none());
        }
        // The same tick and revision are valid when reconnecting during a pause.
        core.message(fresh, vec![255; transport::FRAME_BYTES], "g", &mut view)
            .unwrap();
        assert_eq!(view.snapshot.as_ref().unwrap().tick, 5);
    }
    #[test]
    fn wrong_ack_cannot_complete_an_intent_and_duplicate_result_does_not_repeat_it() {
        let mut core = Core::default();
        let mut view = View::default();
        core.message(
            json!({"op":"welcome","game_id":"g","session":1,"next_seq":1}),
            vec![],
            "g",
            &mut view,
        )
        .unwrap();
        core.pending = Some(Command {
            intent: 9,
            seq: 1,
            kind: "pause".into(),
            speed: None,
        });
        let mut result = json!({"op":"result","session":1,"seq":2,"tick":5,"revision":3,"paused":true,"speed":1});
        assert!(
            core.message(result.clone(), vec![], "g", &mut view)
                .is_err()
        );
        assert_eq!(view.completed_intent, 0);
        result["seq"] = json!(1);
        core.message(result.clone(), vec![], "g", &mut view)
            .unwrap();
        assert_eq!(view.completed_intent, 9);
        assert_eq!(core.next_seq, 2);
        core.message(result, vec![], "g", &mut view).unwrap();
        assert_eq!(view.completed_intent, 9);
    }
}
