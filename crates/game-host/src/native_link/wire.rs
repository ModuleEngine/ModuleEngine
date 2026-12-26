use super::{Action, Inspection, Receipt, Revision};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::time::{Duration, Instant};

pub(super) const VERSION: u16 = 1;
pub(super) const PERIOD: Duration = Duration::from_millis(50);
pub(super) const TIMEOUT: Duration = Duration::from_secs(2);
pub(super) const LIMIT: usize = 16 * 1024;

pub(super) struct Ticket {
    pub addr: SocketAddr,
    pub game: u64,
    pub grant: String,
}

impl Ticket {
    pub fn parse(text: &str) -> Result<Self, String> {
        let invalid = "Expected the local ticket printed by a running native game";
        let mut fields = text.trim().split('-');
        if fields.next() != Some("ME2") {
            return Err(invalid.into());
        }
        let port: u16 = fields.next().ok_or(invalid)?.parse().map_err(|_| invalid)?;
        let game = u64::from_str_radix(fields.next().ok_or(invalid)?, 16).map_err(|_| invalid)?;
        let grant = fields.next().ok_or(invalid)?;
        if port == 0
            || grant.len() != 32
            || !grant.bytes().all(|c| c.is_ascii_hexdigit())
            || fields.next().is_some()
        {
            return Err(invalid.into());
        }
        Ok(Self {
            addr: (Ipv4Addr::LOCALHOST, port).into(),
            game,
            grant: grant.into(),
        })
    }
}

pub(super) fn random_id() -> Result<u64, String> {
    let mut bytes = [0; 8];
    getrandom::fill(&mut bytes).map_err(|e| e.to_string())?;
    Ok(u64::from_le_bytes(bytes))
}

#[derive(Serialize, Deserialize)]
pub(super) struct Hello {
    pub version: u16,
    pub game: u64,
}

#[derive(Serialize, Deserialize)]
pub(super) struct Login {
    pub version: u16,
    pub game: u64,
    pub grant: String,
    pub client: u64,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Command {
    pub seq: u64,
    pub expected: Revision,
    pub action: Action,
}

#[derive(Serialize, Deserialize, Default, Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Selection {
    pub selected: Option<u64>,
    pub debug: bool,
    pub revision: u64,
}

#[derive(Serialize, Deserialize, Default)]
pub(super) struct Poll {
    pub selection: Selection,
    pub since: Option<u64>,
    pub command: Option<Command>,
}

#[derive(Serialize, Deserialize)]
pub(super) struct Answer {
    pub next: u64,
    pub receipt: Option<Receipt>,
    pub update: Option<Update>,
}

/// A full selection always includes the bounded directory. Incremental
/// samples omit that directory and carry only a changed selected object.
#[derive(Serialize, Deserialize)]
pub(super) struct Update {
    pub base: Option<u64>,
    pub serial: u64,
    pub same_object: bool,
    pub state: Inspection,
}

pub(super) fn configure(stream: &TcpStream) -> io::Result<()> {
    stream.set_nodelay(true)?;
    stream.set_read_timeout(Some(TIMEOUT))?;
    stream.set_write_timeout(Some(TIMEOUT))
}

pub(super) fn send(stream: &mut TcpStream, value: &impl Serialize) -> io::Result<()> {
    let bytes = serde_json::to_vec(value)?;
    if bytes.len() > LIMIT {
        return Err(io::Error::other("Inspector message too large"));
    }
    let mut frame = Vec::with_capacity(bytes.len() + 4);
    frame.extend_from_slice(&(bytes.len() as u32).to_be_bytes());
    frame.extend_from_slice(&bytes);
    stream.write_all(&frame)
}

pub(super) fn receive<T: DeserializeOwned>(stream: &mut TcpStream) -> io::Result<T> {
    let until = Instant::now() + TIMEOUT;
    let mut read = |mut buf: &mut [u8]| -> io::Result<()> {
        while !buf.is_empty() {
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(io::ErrorKind::TimedOut.into());
            }
            stream.set_read_timeout(Some(left))?;
            let n = stream.read(buf)?;
            if n == 0 {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            buf = &mut buf[n..];
        }
        Ok(())
    };
    let mut header = [0; 4];
    read(&mut header)?;
    let len = u32::from_be_bytes(header) as usize;
    if len > LIMIT {
        return Err(io::Error::other("Inspector message too large"));
    }
    let mut payload = vec![0; len];
    read(&mut payload)?;
    Ok(serde_json::from_slice(&payload)?)
}
