//! Loopback IO is wholly off the simulation thread. No IO while ledger/mailbox is locked.
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, VecDeque},
    io::{Read, Write},
    net::{TcpListener, TcpStream},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
        mpsc::{self, Receiver, SyncSender},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

pub const COMMAND_CAPACITY: usize = 8;
pub const LEDGER_CAPACITY: usize = 256;
const CONTROL_CAPACITY: usize = 64;
const REQUEST_LIMIT: usize = 4096;

#[derive(Clone, Debug, PartialEq)]
pub struct Command {
    pub seq: u64,
    pub kind: String,
    pub action: Option<String>,
}
pub struct Entry {
    pub command: Command,
    pub submitted: Instant,
    pub result: Option<Value>,
}
pub struct Ledger {
    pub accepting: bool,
    pub remaining_ticks: u64,
    pub next_seq: u64,
    pub entries: BTreeMap<u64, Entry>,
}
impl Default for Ledger {
    fn default() -> Self {
        Self {
            accepting: true,
            remaining_ticks: 0,
            next_seq: 1,
            entries: BTreeMap::new(),
        }
    }
}

impl Ledger {
    fn admission_capacity(&self, command: &Command) -> Result<(), String> {
        if !self.accepting {
            return Err("game_stopping".into());
        }
        if self.entries.len() >= LEDGER_CAPACITY {
            return Err("ledger_full".into());
        }
        // Keep one terminal slot for resume after the last admissible pause.
        if self.entries.len() >= LEDGER_CAPACITY - 1 && command.kind != "resume" {
            return Err("resume_reserved".into());
        }
        let pending_inputs = self
            .entries
            .values()
            .filter(|e| e.result.is_none() && e.command.kind == "input")
            .count() as u64;
        if command.kind == "input" && pending_inputs >= self.remaining_ticks.saturating_sub(1) {
            return Err("insufficient_ticks".into());
        }
        Ok(())
    }
    /// Admission and final-step closure share this lock with the IO thread.
    pub fn begin_step(&mut self, has_chosen_input: bool) -> bool {
        if self.remaining_ticks == 0 {
            return false;
        }
        // IO can reserve and enqueue after the owner's try_iter. Do not spend
        // the input's reserved tick on an empty tape step in that window.
        // This also drains newly accepted pause/resume before advancing.
        if !has_chosen_input && self.entries.values().any(|e| e.result.is_none()) {
            return false;
        }
        if self.remaining_ticks == 1 {
            if self.entries.values().any(|e| e.result.is_none()) {
                return false;
            }
            self.accepting = false;
        }
        self.remaining_ticks -= 1;
        true
    }
}

pub struct Frame {
    pub session: u64,
    pub header: Vec<u8>,
    pub rgba: Arc<Vec<u8>>,
}
#[derive(Default)]
pub struct Stats {
    pub sent: AtomicU64,
    pub received: AtomicU64,
    pub frames: AtomicU64,
    pub replaced: AtomicU64,
    pub peak_pending: AtomicUsize,
    pub write_would_block: AtomicU64,
    pub partial_writes: AtomicU64,
    pub first_would_block_tick: AtomicU64,
    pub last_would_block_tick: AtomicU64,
    pub tick_while_blocked: AtomicU64,
}
pub struct Shared {
    pub stop: AtomicBool,
    pub session: AtomicU64,
    pub image: AtomicBool,
    pub refresh: AtomicBool,
    pub completed_tick: AtomicU64,
    pub socket_blocked: AtomicBool,
    pub latest: Mutex<Option<Frame>>,
    pub ledger: Mutex<Ledger>,
    pub stats: Stats,
}
pub struct Server {
    pub port: u16,
    pub shared: Arc<Shared>,
    pub commands: Receiver<Command>,
    handle: Option<JoinHandle<()>>,
}
impl Server {
    pub fn start(game_id: String, token: String, ticks: u64) -> Result<Self, String> {
        let listener = TcpListener::bind(("127.0.0.1", 0)).map_err(|e| e.to_string())?;
        listener.set_nonblocking(true).map_err(|e| e.to_string())?;
        let port = listener.local_addr().map_err(|e| e.to_string())?.port();
        let shared = Arc::new(Shared {
            stop: AtomicBool::new(false),
            session: AtomicU64::new(0),
            image: AtomicBool::new(false),
            refresh: AtomicBool::new(false),
            completed_tick: AtomicU64::new(0),
            socket_blocked: AtomicBool::new(false),
            latest: Mutex::new(None),
            ledger: Mutex::new(Ledger {
                remaining_ticks: ticks,
                ..Ledger::default()
            }),
            stats: Stats::default(),
        });
        let (tx, commands) = mpsc::sync_channel(COMMAND_CAPACITY);
        let io = shared.clone();
        let handle = thread::spawn(move || serve(listener, &game_id, &token, io, tx));
        Ok(Self {
            port,
            shared,
            commands,
            handle: Some(handle),
        })
    }
    pub fn stop(&mut self) {
        self.close_admission();
        self.shared.stop.store(true, Ordering::Release);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
    pub fn close_admission(&self) {
        // Same lock covers admission check, reservation and bounded send.
        // After this returns no new command can enter the game queue.
        self.shared.ledger.lock().expect("ledger").accepting = false;
    }
}
impl Drop for Server {
    fn drop(&mut self) {
        self.stop();
    }
}

pub fn publish(shared: &Shared, frame: Frame) {
    let mut latest = shared.latest.lock().expect("mailbox");
    if latest.replace(frame).is_some() {
        shared.stats.replaced.fetch_add(1, Ordering::Relaxed);
    }
    shared.stats.peak_pending.fetch_max(1, Ordering::Relaxed);
}
struct Packet {
    bytes: Vec<u8>,
    rgba: Option<Arc<Vec<u8>>>,
    at: usize,
    frame: bool,
}
impl Packet {
    fn len(&self) -> usize {
        self.bytes.len() + self.rgba.as_ref().map_or(0, |b| b.len())
    }
    fn remaining(&self) -> &[u8] {
        if self.at < self.bytes.len() {
            &self.bytes[self.at..]
        } else {
            &self.rgba.as_ref().expect("frame body")[self.at - self.bytes.len()..]
        }
    }
}
struct Peer {
    socket: TcpStream,
    input: Vec<u8>,
    session: u64,
    controls: VecDeque<Vec<u8>>,
    writing: Option<Packet>,
    delivered: BTreeMap<u64, bool>,
    opened: Instant,
}
impl Peer {
    fn new(socket: TcpStream) -> std::io::Result<Self> {
        socket.set_nonblocking(true)?;
        socket.set_nodelay(true)?;
        Ok(Self {
            socket,
            input: vec![],
            session: 0,
            controls: VecDeque::new(),
            writing: None,
            delivered: BTreeMap::new(),
            opened: Instant::now(),
        })
    }
    fn control(&mut self, v: Value) -> Result<(), String> {
        if self.controls.len() >= CONTROL_CAPACITY {
            return Err("control_backpressure".into());
        }
        let mut b = serde_json::to_vec(&v).map_err(|e| e.to_string())?;
        b.push(b'\n');
        self.controls.push_back(b);
        Ok(())
    }
    fn read(&mut self, shared: &Shared) -> Result<Vec<Value>, String> {
        let mut rows = vec![];
        let mut b = [0u8; 1024];
        for _ in 0..8 {
            match self.socket.read(&mut b) {
                Ok(0) => {
                    if rows.is_empty() {
                        return Err("disconnected".into());
                    }
                    break;
                }
                Ok(n) => {
                    shared.stats.received.fetch_add(n as u64, Ordering::Relaxed);
                    for byte in &b[..n] {
                        if *byte == b'\n' {
                            rows.push(
                                serde_json::from_slice(&self.input)
                                    .map_err(|_| "malformed".to_string())?,
                            );
                            self.input.clear();
                        } else {
                            if self.input.len() >= REQUEST_LIMIT {
                                return Err("request_too_large".into());
                            }
                            self.input.push(*byte);
                        }
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                Err(e) => return Err(e.to_string()),
            }
        }
        Ok(rows)
    }
    fn flush(&mut self, shared: &Shared) -> Result<(), String> {
        if self.writing.is_none() {
            if let Some(bytes) = self.controls.pop_front() {
                self.writing = Some(Packet {
                    bytes,
                    rgba: None,
                    at: 0,
                    frame: false,
                });
            } else if self.session > 0 {
                let frame = shared.latest.lock().expect("mailbox").take();
                if let Some(frame) = frame {
                    if frame.session != self.session {
                        shared.stats.replaced.fetch_add(1, Ordering::Relaxed);
                        return Ok(());
                    }
                    self.writing = Some(Packet {
                        bytes: frame.header,
                        rgba: Some(frame.rgba),
                        at: 0,
                        frame: true,
                    });
                }
            }
        }
        if let Some(packet) = &mut self.writing {
            let remaining = packet.len() - packet.at;
            match self.socket.write(packet.remaining()) {
                Ok(0) => return Err("socket closed".into()),
                Ok(n) => {
                    shared.socket_blocked.store(false, Ordering::Release);
                    if n < remaining {
                        shared.stats.partial_writes.fetch_add(1, Ordering::Relaxed);
                    }
                    packet.at += n;
                    shared.stats.sent.fetch_add(n as u64, Ordering::Relaxed);
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    let tick = shared.completed_tick.load(Ordering::Acquire);
                    if shared
                        .stats
                        .write_would_block
                        .fetch_add(1, Ordering::Relaxed)
                        == 0
                    {
                        shared
                            .stats
                            .first_would_block_tick
                            .store(tick, Ordering::Relaxed);
                    }
                    shared
                        .stats
                        .last_would_block_tick
                        .store(tick, Ordering::Relaxed);
                    shared.socket_blocked.store(true, Ordering::Release);
                    return Ok(());
                }
                Err(e) => return Err(e.to_string()),
            }
            if packet.at == packet.len() {
                if packet.frame {
                    shared.stats.frames.fetch_add(1, Ordering::Relaxed);
                }
                self.writing = None;
            }
        }
        Ok(())
    }
}

pub(crate) fn parse_command(v: &Value, session: u64) -> Result<Command, String> {
    let fields = v.as_object().ok_or("bad_command")?;
    if fields
        .keys()
        .any(|key| !["op", "session", "seq", "kind", "action"].contains(&key.as_str()))
    {
        return Err("unknown_command_field".into());
    }
    if v["op"] != "command" || v["session"].as_u64() != Some(session) {
        return Err("stale_session".into());
    }
    let seq = v["seq"].as_u64().filter(|v| *v > 0).ok_or("bad_sequence")?;
    let kind = v["kind"].as_str().ok_or("bad_command")?;
    let action = match kind {
        "pause" | "resume" => {
            if v.get("action").is_some() {
                return Err("unexpected_action".into());
            }
            None
        }
        "input" => Some(
            v["action"]
                .as_str()
                .filter(|a| {
                    [
                        "g1.east",
                        "g1.west",
                        "g1.north",
                        "g1.south",
                        "g1.restart",
                        "g1.undo",
                    ]
                    .contains(a)
                })
                .ok_or("bad_action")?
                .to_owned(),
        ),
        _ => return Err("bad_command".into()),
    };
    Ok(Command {
        seq,
        kind: kind.into(),
        action,
    })
}
fn admit(
    peer: &mut Peer,
    v: &Value,
    shared: &Shared,
    tx: &SyncSender<Command>,
) -> Result<(), String> {
    let seq = v["seq"].as_u64().unwrap_or(0);
    let answer: Result<Value, String> = (|| {
        let command = parse_command(v, peer.session)?;
        if shared.session.load(Ordering::Acquire) != peer.session {
            return Err("stale_session".into());
        }
        let mut ledger = shared.ledger.lock().expect("ledger");
        if let Some(entry) = ledger.entries.get(&seq) {
            if entry.command != command {
                return Err("conflicting_retry".into());
            }
            if let Some(result) = &entry.result {
                let mut r = result.clone();
                r["session"] = json!(peer.session);
                return Ok(r);
            }
            return Ok(json!({"op":"accepted","session":peer.session,"seq":seq}));
        }
        if seq != ledger.next_seq {
            return Err("sequence_gap".into());
        }
        ledger.admission_capacity(&command)?;
        let submitted = Instant::now();
        tx.try_send(command.clone())
            .map_err(|_| "overloaded".to_string())?;
        ledger.entries.insert(
            seq,
            Entry {
                command,
                submitted,
                result: None,
            },
        );
        ledger.next_seq += 1;
        Ok(json!({"op":"accepted","session":peer.session,"seq":seq}))
    })();
    let response = match answer {
        Ok(v) => v,
        Err(reason) => json!({"op":"rejected","seq":seq,"reason":reason}),
    };
    if response["op"] == "accepted" {
        peer.delivered.entry(seq).or_insert(false);
    }
    if response["op"] == "result" {
        peer.delivered.insert(seq, true);
    }
    peer.control(response)
}
fn deliver_results(peer: &mut Peer, shared: &Shared) -> Result<(), String> {
    let ready = {
        let ledger = shared.ledger.lock().expect("ledger");
        ledger
            .entries
            .iter()
            .filter_map(|(seq, e)| {
                if peer.delivered.get(seq) != Some(&false) {
                    None
                } else {
                    e.result.as_ref().map(|v| (*seq, v.clone()))
                }
            })
            .take(CONTROL_CAPACITY.saturating_sub(peer.controls.len()))
            .collect::<Vec<_>>()
    };
    for (seq, mut result) in ready {
        result["session"] = json!(peer.session);
        peer.control(result)?;
        peer.delivered.insert(seq, true);
    }
    Ok(())
}
fn disconnect(shared: &Shared) {
    shared.socket_blocked.store(false, Ordering::Release);
    shared.session.store(0, Ordering::Release);
    shared.image.store(false, Ordering::Release);
    if shared.latest.lock().expect("mailbox").take().is_some() {
        shared.stats.replaced.fetch_add(1, Ordering::Relaxed);
    }
}
fn serve(
    listener: TcpListener,
    game_id: &str,
    token: &str,
    shared: Arc<Shared>,
    tx: SyncSender<Command>,
) {
    let mut active: Option<Peer> = None;
    let mut pending: Option<Peer> = None;
    let mut session = 0u64;
    let mut drain_deadline = None;
    loop {
        if shared.stop.load(Ordering::Acquire) && drain_deadline.is_none() {
            drain_deadline = Some(Instant::now() + Duration::from_millis(500));
        }
        if drain_deadline.is_some_and(|end| Instant::now() >= end) {
            break;
        }
        for _ in 0..if drain_deadline.is_some() { 0 } else { 8 } {
            match listener.accept() {
                Ok((stream, address)) => {
                    if address.ip().is_loopback()
                        && let Ok(peer) = Peer::new(stream)
                    {
                        pending = Some(peer);
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                Err(_) => break,
            }
        }
        let mut authenticated = false;
        let mut bad = false;
        if let Some(peer) = &mut pending {
            if peer.opened.elapsed() > Duration::from_secs(2) {
                bad = true;
            } else {
                match peer.read(&shared) {
                    Ok(rows) => {
                        if !rows.is_empty() {
                            let hello = &rows[0];
                            if rows.len() != 1
                                || hello["op"] != "hello"
                                || hello["protocol"] != "moduleengine.native_scene.v1"
                                || hello["game_id"] != game_id
                                || hello["token"] != token
                                || !hello["image"].is_boolean()
                            {
                                bad = true;
                            } else {
                                authenticated = true;
                                shared
                                    .image
                                    .store(hello["image"] == true, Ordering::Release);
                            }
                        }
                    }
                    Err(_) => bad = true,
                }
            }
        }
        if bad {
            pending = None;
        }
        if authenticated {
            shared.socket_blocked.store(false, Ordering::Release);
            session = match session.checked_add(1) {
                Some(s) => s,
                None => break,
            };
            let mut peer = pending.take().expect("authenticated peer");
            peer.session = session;
            let next = shared.ledger.lock().expect("ledger").next_seq;
            if peer
                .control(
                    json!({"op":"welcome","protocol":"moduleengine.native_scene.v1","game_id":game_id,"session":session,"next_seq":next,"clock":crate::clock::metadata()}),
                )
                .is_err()
            {
                continue;
            }
            active = Some(peer);
            *shared.latest.lock().expect("mailbox") = None;
            shared.session.store(session, Ordering::Release);
            shared.refresh.store(true, Ordering::Release);
        }
        let mut failed = false;
        if let Some(peer) = &mut active {
            match peer.read(&shared) {
                Ok(rows) => {
                    for row in rows {
                        if row["op"] == "ping" {
                            if peer.control(json!({"op":"pong","nonce":row["nonce"],"qpc":crate::clock::now(),"clock":crate::clock::metadata()})).is_err() { failed=true; break; }
                            continue;
                        }
                        if admit(peer, &row, &shared, &tx).is_err() {
                            failed = true;
                            break;
                        }
                    }
                }
                Err(_) => failed = true,
            }
            if !failed && (deliver_results(peer, &shared).is_err() || peer.flush(&shared).is_err())
            {
                failed = true;
            }
        }
        if failed {
            active = None;
            disconnect(&shared);
        }
        if drain_deadline.is_some() {
            // Results are authoritative in the ledger/result.json even if a stalled
            // client cannot consume this bounded final transport drain.
            let drained = active.as_ref().is_none_or(|peer| {
                peer.controls.is_empty()
                    && peer.writing.is_none()
                    && peer.delivered.values().all(|sent| *sent)
                    && shared.latest.lock().expect("mailbox").is_none()
            });
            if drained {
                break;
            }
        }
        thread::sleep(Duration::from_millis(1));
    }
    disconnect(&shared);
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn command_validation() {
        assert!(
            parse_command(
                &json!({"op":"command","session":1,"seq":1,"kind":"input","action":"g1.east"}),
                1
            )
            .is_ok()
        );
        for v in [
            json!({"op":"command","session":1,"seq":1,"kind":"input","action":"unknown"}),
            json!({"op":"command","session":2,"seq":1,"kind":"pause"}),
            json!({"op":"command","session":1,"seq":0,"kind":"resume"}),
            json!({"op":"command","session":1,"seq":1,"kind":"pause","action":"g1.east"}),
        ] {
            assert!(parse_command(&v, 1).is_err());
        }
    }
}

#[cfg(test)]
mod final_boundary_tests {
    use super::*;
    fn command(seq: u64, kind: &str) -> Command {
        Command {
            seq,
            kind: kind.into(),
            action: (kind == "input").then(|| "g1.east".into()),
        }
    }
    fn reserve(l: &mut Ledger, c: Command) {
        l.admission_capacity(&c).unwrap();
        l.entries.insert(
            c.seq,
            Entry {
                command: c,
                submitted: Instant::now(),
                result: None,
            },
        );
    }
    #[test]
    fn native_scene_final_boundary() {
        let mut l = Ledger {
            remaining_ticks: 2,
            ..Ledger::default()
        };
        reserve(&mut l, command(1, "input"));
        assert_eq!(
            l.admission_capacity(&command(2, "input")).unwrap_err(),
            "insufficient_ticks"
        );
        // Owner already polled an empty channel; IO then accepted seq1.
        assert!(!l.begin_step(false));
        assert_eq!(l.remaining_ticks, 2);
        // The next poll drains seq1. Its actual input can still consume the
        // penultimate tick, then publish a result before terminal closure.
        assert!(l.begin_step(true));
        assert_eq!(l.remaining_ticks, 1);
        assert!(!l.begin_step(false));
        l.entries.get_mut(&1).unwrap().result = Some(json!({"op":"result","seq":1}));
        reserve(&mut l, command(2, "pause"));
        assert!(!l.begin_step(false));
        l.entries.get_mut(&2).unwrap().result = Some(json!({"op":"result","seq":2}));
        assert!(l.admission_capacity(&command(3, "resume")).is_ok());
        reserve(&mut l, command(3, "resume"));
        assert!(!l.begin_step(false));
        l.entries.get_mut(&3).unwrap().result = Some(json!({"op":"result","seq":3}));
        assert!(l.begin_step(false));
        assert_eq!(
            l.admission_capacity(&command(4, "resume")).unwrap_err(),
            "game_stopping"
        );
        assert!(l.entries.values().all(|e| e.result.is_some()));
        // Retry lookup precedes the closed admission gate; exact outcomes remain.
        assert_eq!(l.entries[&1].command, command(1, "input"));
        assert_ne!(l.entries[&1].command, command(1, "pause"));
    }
    #[test]
    fn native_scene_final_boundary_multiple_and_controls() {
        let mut l = Ledger {
            remaining_ticks: 3,
            ..Ledger::default()
        };
        reserve(&mut l, command(1, "input"));
        reserve(&mut l, command(2, "input"));
        assert!(!l.begin_step(false));
        assert_eq!(l.remaining_ticks, 3);
        assert!(l.begin_step(true));
        l.entries.get_mut(&1).unwrap().result = Some(json!({"seq":1}));
        assert!(l.begin_step(true));
        l.entries.get_mut(&2).unwrap().result = Some(json!({"seq":2}));
        reserve(&mut l, command(3, "pause"));
        assert!(!l.begin_step(false));
        assert_eq!(l.remaining_ticks, 1);
        l.entries.get_mut(&3).unwrap().result = Some(json!({"seq":3}));
        reserve(&mut l, command(4, "resume"));
        assert!(!l.begin_step(false));
        assert_eq!(l.remaining_ticks, 1);
        l.entries.get_mut(&4).unwrap().result = Some(json!({"seq":4}));
        assert!(l.begin_step(false));
        assert!(l.entries.values().all(|e| e.result.is_some()));
    }
}
