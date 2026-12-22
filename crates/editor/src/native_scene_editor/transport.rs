//! One authenticated connection, one latest frame and a bounded command FIFO.
use super::{
    Config,
    viewer::{self, SceneFrame, SharedView},
};
use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader, Read, Write},
    net::{IpAddr, Ipv4Addr, Shutdown, SocketAddr, TcpStream},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, SyncSender},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

const PROTOCOL: &str = "moduleengine.native_scene.v1";
const HEADER_LIMIT: usize = 256 * 1024;

pub(super) struct Connection {
    pub commands: SyncSender<Value>,
    socket: TcpStream,
    stop: Arc<AtomicBool>,
    reader: JoinHandle<()>,
    writer: JoinHandle<()>,
}

fn header(
    reader: &mut BufReader<TcpStream>,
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

fn payload(
    reader: &mut BufReader<TcpStream>,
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
        let mut writer_socket = socket.try_clone().map_err(|e| e.to_string())?;
        let reader = thread::spawn(move || {
            let result = (|| {
                let mut previous: Option<(u64, u64, u64)> = None;
                loop {
                    let mut row = header(&mut reader, &reader_stop, deadline)?;
                    if row["op"] != "state"
                        || row["protocol"] != PROTOCOL
                        || row["game_id"] != game_id
                        || row["session"] != reader_session
                        || row["width"] != viewer::WIDTH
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
                    reader_shared.publish(Arc::new(SceneFrame {
                        header: row,
                        rgba: Arc::new(rgba),
                    }))?;
                    previous = Some((seq, tick, revision));
                    if completed {
                        reader_shared.completed.store(true, Ordering::Release);
                        return Ok(());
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
                        if let Err(error) = write_json(&mut writer_socket, &command) {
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
