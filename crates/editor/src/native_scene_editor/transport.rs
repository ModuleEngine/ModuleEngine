//! One authenticated connection, one latest frame and a bounded command FIFO.
use super::{
    Config,
    viewer::{self, SceneFrame, SharedView},
};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    io::{BufRead, BufReader, Read, Write},
    net::{IpAddr, Ipv4Addr, Shutdown, SocketAddr, TcpStream},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, SyncSender},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

const PROTOCOL: &str = "moduleengine.native_scene.v1";
const HEADER_LIMIT: usize = 256 * 1024;

#[derive(Default)]
struct Replies {
    sent: BTreeMap<u64, (Value, bool, bool)>,
}

impl Replies {
    fn sent(&mut self, command: &Value) -> Result<(), String> {
        let seq = command["seq"]
            .as_u64()
            .filter(|&seq| seq > 0)
            .ok_or("Invalid outgoing command sequence")?;
        if self.sent.len() >= 256 || seq != self.sent.len() as u64 + 1 {
            return Err("Outgoing scene command ledger capacity or order violated".into());
        }
        self.sent.insert(seq, (command.clone(), false, false));
        Ok(())
    }

    fn complete(&self) -> bool {
        self.sent.values().all(|(_, _, result)| *result)
    }

    fn final_ready(&self, last_applied: u64) -> Result<bool, String> {
        if !self.complete() {
            return Ok(false);
        }
        if last_applied != self.sent.len() as u64 {
            return Err("Final scene does not reflect the completed command sequence".into());
        }
        Ok(true)
    }
}

/// Only states carry a raw image. Control replies are correlated with commands
/// actually sent on this authenticated connection, never interpreted as frames.
fn is_state(
    row: &Value,
    game_id: &str,
    session: &Value,
    replies: &mut Replies,
) -> Result<bool, String> {
    for (key, expected) in [
        ("protocol", json!(PROTOCOL)),
        ("game_id", json!(game_id)),
        ("session", session.clone()),
    ] {
        if row.get(key).is_some_and(|actual| actual != &expected) {
            return Err(format!("Unexpected scene reply {key}"));
        }
    }
    if row["op"] == "state" {
        if row["protocol"] != PROTOCOL || row["game_id"] != game_id || &row["session"] != session {
            return Err("Unexpected scene state identity".into());
        }
        return Ok(true);
    }
    let op = row["op"].as_str().ok_or("Missing scene response op")?;
    if !["accepted", "result", "rejected"].contains(&op) {
        return Err("Unknown scene response op".into());
    }
    if op != "rejected" && &row["session"] != session {
        return Err("Missing scene control session".into());
    }
    let seq = row["seq"]
        .as_u64()
        .ok_or("Invalid scene control sequence")?;
    let (command, accepted, result) = replies
        .sent
        .get_mut(&seq)
        .ok_or("Scene reply names an unsent command")?;
    if *result {
        return Err("Duplicate scene command result".into());
    }
    match op {
        "accepted" => {
            if *accepted {
                return Err("Duplicate scene command acceptance".into());
            }
            *accepted = true;
        }
        "rejected" => {
            // The current server omits session on rejected. Correlate its seq
            // with this stream's sent ledger; reject any supplied stale identity.
            let reason = row["reason"]
                .as_str()
                .filter(|s| !s.is_empty())
                .ok_or("Missing scene rejection reason")?;
            return Err(format!("Scene command {seq} rejected: {reason}"));
        }
        "result" => {
            if !*accepted || row["kind"] != command["kind"] || row["action"] != command["action"] {
                return Err("Scene command result differs from accepted command".into());
            }
            for key in ["applied_tick", "revision", "applied_qpc"] {
                if row[key].as_u64().is_none() {
                    return Err(format!("Invalid scene result {key}"));
                }
            }
            let ok = row["ok"].as_bool().ok_or("Missing scene command outcome")?;
            if !ok {
                let reason = row["reason"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .ok_or("Missing scene failure reason")?;
                return Err(format!("Scene command {seq} failed: {reason}"));
            }
            if !row["reason"].is_null() {
                return Err("Successful scene result has a failure reason".into());
            }
            *result = true;
        }
        _ => unreachable!(),
    }
    Ok(false)
}

pub(super) struct Connection {
    pub commands: SyncSender<Value>,
    socket: TcpStream,
    stop: Arc<AtomicBool>,
    reader: JoinHandle<()>,
    writer: JoinHandle<()>,
}

fn header<R: BufRead>(
    reader: &mut R,
    stop: &AtomicBool,
    deadline: Instant,
) -> Result<Value, String> {
    let mut line = Vec::with_capacity(1024);
    loop {
        if stop.load(Ordering::Acquire) {
            return Err("Scene connection stopped".into());
        }
        if Instant::now() >= deadline {
            return Err("Scene header deadline exceeded".into());
        }
        let available = match reader.fill_buf() {
            Ok([]) => return Err("Scene connection ended before final state".into()),
            Ok(bytes) => bytes,
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) =>
            {
                continue;
            }
            Err(e) => return Err(e.to_string()),
        };
        let count = available
            .iter()
            .position(|&b| b == b'\n')
            .map_or(available.len(), |at| at + 1);
        if line.len() + count > HEADER_LIMIT {
            return Err("Scene header capacity exceeded".into());
        }
        line.extend_from_slice(&available[..count]);
        let complete = line.last() == Some(&b'\n');
        reader.consume(count);
        if complete {
            return serde_json::from_slice(&line)
                .map_err(|e| format!("Invalid scene JSON header: {e}"));
        }
    }
}

fn payload<R: Read>(
    reader: &mut R,
    stop: &AtomicBool,
    deadline: Instant,
) -> Result<Vec<u8>, String> {
    let mut bytes = vec![0; viewer::FRAME_BYTES];
    let mut count = 0;
    while count < bytes.len() {
        if stop.load(Ordering::Acquire) {
            return Err("Scene connection stopped".into());
        }
        if Instant::now() >= deadline {
            return Err("Scene image deadline exceeded".into());
        }
        match reader.read(&mut bytes[count..]) {
            Ok(0) => return Err("Scene image truncated".into()),
            Ok(size) => count += size,
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) => {}
            Err(e) => return Err(e.to_string()),
        }
    }
    Ok(bytes)
}

fn write_json(socket: &mut TcpStream, value: &Value) -> Result<(), String> {
    let bytes = serde_json::to_vec(value).map_err(|e| e.to_string())?;
    if bytes.len() + 1 > 4096 {
        return Err("Scene input capacity exceeded".into());
    }
    socket
        .write_all(&bytes)
        .and_then(|_| socket.write_all(b"\n"))
        .map_err(|e| e.to_string())
}

impl Connection {
    pub fn start(config: &Config, shared: Arc<SharedView>) -> Result<Self, String> {
        let address = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), config.port);
        let mut socket = TcpStream::connect_timeout(&address, Duration::from_secs(10))
            .map_err(|e| e.to_string())?;
        socket.set_nodelay(true).map_err(|e| e.to_string())?;
        socket
            .set_read_timeout(Some(Duration::from_millis(200)))
            .map_err(|e| e.to_string())?;
        socket
            .set_write_timeout(Some(Duration::from_millis(500)))
            .map_err(|e| e.to_string())?;
        write_json(
            &mut socket,
            &json!({"op":"hello","protocol":PROTOCOL,
            "game_id":config.game_id,"token":config.token,"image":true}),
        )?;
        let stop = Arc::new(AtomicBool::new(false));
        let deadline = Instant::now() + Duration::from_millis(config.timeout_ms);
        let mut reader =
            BufReader::with_capacity(65536, socket.try_clone().map_err(|e| e.to_string())?);
        let welcome = header(&mut reader, &stop, deadline)?;
        if welcome["op"] != "welcome"
            || welcome["protocol"] != PROTOCOL
            || welcome["game_id"] != config.game_id
            || !welcome["session"].is_u64()
        {
            return Err("Unexpected scene welcome".into());
        }
        let session = welcome["session"].clone();
        let game_id = config.game_id.clone();
        let reader_stop = stop.clone();
        let reader_shared = shared.clone();
        let reader_session = session.clone();
        let replies = Arc::new(Mutex::new(Replies::default()));
        let reader_replies = replies.clone();
        let mut writer_socket = socket.try_clone().map_err(|e| e.to_string())?;
        let reader = thread::spawn(move || {
            let result = (|| {
                let mut previous: Option<(u64, u64, u64)> = None;
                let mut final_received = None;
                loop {
                    let mut row = header(&mut reader, &reader_stop, deadline)?;
                    let mut replies = reader_replies
                        .lock()
                        .map_err(|_| "Scene replies lock poisoned")?;
                    if !is_state(&row, &game_id, &reader_session, &mut replies)? {
                        if let Some(last) = final_received
                            && replies.final_ready(last)?
                        {
                            reader_shared.completed.store(true, Ordering::Release);
                            return Ok(());
                        }
                        continue;
                    }
                    if row["last_applied"]
                        .as_u64()
                        .is_none_or(|last| last > replies.sent.len() as u64)
                    {
                        return Err("Scene state names an unsent applied command".into());
                    }
                    drop(replies);
                    if final_received.is_some() {
                        return Err("Scene state arrived after final frame".into());
                    }
                    if row["width"] != viewer::WIDTH
                        || row["height"] != viewer::HEIGHT
                        || row["frame_len"] != viewer::FRAME_BYTES
                    {
                        return Err("Unexpected scene identity or payload".into());
                    }
                    let seq = row["frame_seq"]
                        .as_u64()
                        .ok_or("Invalid scene frame sequence")?;
                    let tick = row["tick"].as_u64().ok_or("Invalid scene tick")?;
                    let revision = row["revision"].as_u64().ok_or("Invalid scene revision")?;
                    for key in ["render_done_qpc", "tick_done_qpc", "last_applied"] {
                        if row[key].as_u64().is_none() {
                            return Err(format!("Invalid scene {key}"));
                        }
                    }
                    if previous.is_some_and(|(s, t, r)| seq <= s || tick < t || revision < r) {
                        return Err("Stale or out-of-order scene state".into());
                    }
                    let rgba = payload(&mut reader, &reader_stop, deadline)?;
                    row["received_qpc"] = json!(viewer::qpc()?);
                    let completed = row["completed"]
                        .as_bool()
                        .ok_or("Missing scene completed flag")?;
                    let last_applied = row["last_applied"]
                        .as_u64()
                        .ok_or("Invalid final applied command")?;
                    reader_shared.publish(Arc::new(SceneFrame {
                        header: row,
                        rgba: Arc::new(rgba),
                    }))?;
                    previous = Some((seq, tick, revision));
                    if completed {
                        final_received = Some(last_applied);
                        if reader_replies
                            .lock()
                            .map_err(|_| "Scene replies lock poisoned")?
                            .final_ready(last_applied)?
                        {
                            reader_shared.completed.store(true, Ordering::Release);
                            return Ok(());
                        }
                    }
                }
            })();
            if let Err(error) = result
                && !reader_stop.load(Ordering::Acquire)
            {
                *reader_shared
                    .failure
                    .lock()
                    .unwrap_or_else(|e| e.into_inner()) = Some(error);
            }
        });
        let (commands, incoming) = mpsc::sync_channel::<Value>(16);
        let writer_stop = stop.clone();
        let writer = thread::spawn(move || {
            while !writer_stop.load(Ordering::Acquire) {
                match incoming.recv_timeout(Duration::from_millis(50)) {
                    Ok(mut command) => {
                        command["session"] = session.clone();
                        let result = replies
                            .lock()
                            .map_err(|_| "Scene replies lock poisoned".to_string())
                            .and_then(|mut replies| replies.sent(&command))
                            .and_then(|_| write_json(&mut writer_socket, &command));
                        if let Err(error) = result {
                            *shared.failure.lock().unwrap_or_else(|e| e.into_inner()) = Some(error);
                            break;
                        }
                    }
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                }
            }
        });
        Ok(Self {
            commands,
            socket,
            stop,
            reader,
            writer,
        })
    }

    pub fn finish(self) -> Result<(), String> {
        self.stop.store(true, Ordering::Release);
        let _ = self.socket.shutdown(Shutdown::Both);
        self.reader.join().map_err(|_| "Scene reader panicked")?;
        self.writer.join().map_err(|_| "Scene writer panicked")?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn command(seq: u64) -> Value {
        json!({"op":"command","session":7,"seq":seq,"kind":"input","action":"g1.restart"})
    }
    fn result(seq: u64) -> Value {
        json!({"op":"result","session":7,"seq":seq,"kind":"input","action":"g1.restart",
            "ok":true,"reason":null,"applied_tick":60,"revision":1,"applied_qpc":1234})
    }
    fn frame(seq: u64, last: u64) -> Value {
        json!({"op":"state","protocol":PROTOCOL,"game_id":"game","session":7,"frame_seq":seq,
            "frame_len":viewer::FRAME_BYTES,"last_applied":last})
    }
    fn append(bytes: &mut Vec<u8>, row: &Value, image: bool) {
        bytes.extend(serde_json::to_vec(row).unwrap());
        bytes.push(b'\n');
        if image {
            bytes.resize(bytes.len() + viewer::FRAME_BYTES, 255);
        }
    }

    #[test]
    fn interleaved_frames_and_command_replies_preserve_identity_and_completion() {
        let session = json!(7);
        let mut replies = Replies::default();
        replies.sent(&command(1)).unwrap();
        let mut wire = Vec::new();
        append(&mut wire, &frame(1, 0), true);
        append(
            &mut wire,
            &json!({"op":"accepted","session":7,"seq":1}),
            false,
        );
        append(&mut wire, &frame(2, 1), true);
        append(&mut wire, &result(1), false);
        let mut reader = Cursor::new(wire);
        let stop = AtomicBool::new(false);
        let deadline = Instant::now() + Duration::from_secs(10);
        let first = header(&mut reader, &stop, deadline).unwrap();
        assert!(is_state(&first, "game", &session, &mut replies).unwrap());
        assert_eq!(
            payload(&mut reader, &stop, deadline).unwrap().len(),
            viewer::FRAME_BYTES
        );
        let accepted = header(&mut reader, &stop, deadline).unwrap();
        assert!(!is_state(&accepted, "game", &session, &mut replies).unwrap());
        assert!(
            !replies.final_ready(1).unwrap(),
            "Acceptance is not an applied result"
        );
        let final_frame = header(&mut reader, &stop, deadline).unwrap();
        assert!(is_state(&final_frame, "game", &session, &mut replies).unwrap());
        assert_eq!(
            payload(&mut reader, &stop, deadline).unwrap().len(),
            viewer::FRAME_BYTES
        );
        assert!(
            !replies.final_ready(1).unwrap(),
            "Final pixels do not replace the command result"
        );
        let applied = header(&mut reader, &stop, deadline).unwrap();
        assert!(!is_state(&applied, "game", &session, &mut replies).unwrap());
        assert!(replies.final_ready(1).unwrap());
        assert!(
            replies.final_ready(0).is_err(),
            "An old final snapshot is not completion"
        );
        assert_eq!(reader.position(), reader.get_ref().len() as u64);

        replies.sent(&command(2)).unwrap();
        let refusal = json!({"op":"rejected","seq":2,"reason":"overloaded"});
        append(reader.get_mut(), &refusal, false);
        let refusal = header(&mut reader, &stop, deadline).unwrap();
        let error = is_state(&refusal, "game", &session, &mut replies).unwrap_err();
        assert!(error.contains("command 2 rejected: overloaded"));
        assert!(
            !replies.complete(),
            "Rejection cannot produce successful completion"
        );
        assert_eq!(reader.position(), reader.get_ref().len() as u64);
    }

    #[test]
    fn command_replies_reject_substituted_identity_sequence_and_results() {
        let session = json!(7);
        let mut stale = frame(1, 0);
        stale["protocol"] = json!("other");
        for row in [
            json!({"op":"accepted","session":8,"seq":1}),
            json!({"op":"accepted","session":7,"seq":2}),
            json!({"op":"accepted","session":7,"seq":1,"game_id":"other"}),
            json!({"op":"rejected","session":8,"seq":1,"reason":"no"}),
            json!({"op":"rejected","seq":1}),
            json!({"op":"unrecognised","session":7,"seq":1}),
            stale,
        ] {
            let mut replies = Replies::default();
            replies.sent(&command(1)).unwrap();
            assert!(
                is_state(&row, "game", &session, &mut replies).is_err(),
                "{row}"
            );
            assert!(!replies.complete());
        }
        let mut replies = Replies::default();
        replies.sent(&command(1)).unwrap();
        assert!(is_state(&result(1), "game", &session, &mut replies).is_err());
        let accepted = json!({"op":"accepted","session":7,"seq":1});
        is_state(&accepted, "game", &session, &mut replies).unwrap();
        assert!(is_state(&accepted, "game", &session, &mut replies).is_err());
        let mut failed = result(1);
        failed["ok"] = json!(false);
        failed["reason"] = json!("input_rejected");
        assert!(
            is_state(&failed, "game", &session, &mut replies)
                .unwrap_err()
                .contains("failed: input_rejected")
        );
        assert!(!replies.complete());
        is_state(&result(1), "game", &session, &mut replies).unwrap();
        assert!(is_state(&result(1), "game", &session, &mut replies).is_err());
        for field in ["session", "seq", "kind", "action", "applied_qpc", "ok"] {
            let mut replies = Replies::default();
            replies.sent(&command(1)).unwrap();
            is_state(
                &json!({"op":"accepted","session":7,"seq":1}),
                "game",
                &session,
                &mut replies,
            )
            .unwrap();
            let mut row = result(1);
            row[field] = match field {
                "session" => json!(8),
                "seq" => json!(2),
                "kind" => json!("pause"),
                "action" => json!("g1.east"),
                _ => Value::Null,
            };
            assert!(
                is_state(&row, "game", &session, &mut replies).is_err(),
                "{field}"
            );
            assert!(!replies.complete());
        }
    }
}
