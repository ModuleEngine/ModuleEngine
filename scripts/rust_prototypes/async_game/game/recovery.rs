//! Opt-in, Windows process-replacement experiment. No production save format.
use crate::{
    core::GameCore,
    network::{Command, Entry, LEDGER_CAPACITY, Ledger},
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs::{File, OpenOptions},
    io::Write,
    path::{Path, PathBuf},
    time::Instant,
};

pub const MOTION_GAIN: i64 = 1;
pub const CODE_ID: &str = "v1";
pub const SESSION_RANGE: u64 = 1_000_000;
const MAX_BYTES: usize = 8 * 1024 * 1024;

#[derive(Clone)]
pub struct Config {
    pub root: PathBuf,
    pub port: u16,
    pub action: String,
    pub crash_after_commit_seq: u64,
}
impl Config {
    pub fn parse(value: &Value) -> Result<Self, String> {
        let root = PathBuf::from(value["root"].as_str().ok_or("recovery root")?);
        let port = value["port"]
            .as_u64()
            .filter(|v| *v > 0 && *v <= 65535)
            .ok_or("recovery fixed port")? as u16;
        let action = value["action"]
            .as_str()
            .filter(|v| ["new", "restore"].contains(v))
            .ok_or("recovery action")?
            .to_owned();
        if !root.is_absolute() {
            return Err("absolute recovery root required".into());
        }
        Ok(Self {
            root,
            port,
            action,
            crash_after_commit_seq: value["crash_after_commit_seq"].as_u64().unwrap_or(0),
        })
    }
}
fn sha(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}
fn read(path: &Path) -> Result<Vec<u8>, String> {
    if std::fs::metadata(path).map_err(|e| e.to_string())?.len() > MAX_BYTES as u64 {
        return Err("checkpoint exceeds bound".into());
    }
    std::fs::read(path).map_err(|e| e.to_string())
}
fn plain(path: &Path) -> Result<(), String> {
    for node in path.ancestors() {
        let meta = std::fs::symlink_metadata(node).map_err(|e| e.to_string())?;
        if meta.file_type().is_symlink() {
            return Err("recovery reparse path".into());
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            if meta.file_attributes() & 0x400 != 0 {
                return Err("recovery reparse path".into());
            }
        }
    }
    Ok(())
}
fn root(config: &Config, game_id: &str) -> Result<(), String> {
    plain(&config.root)?;
    let marker: Value = serde_json::from_slice(&read(&config.root.join(".native-recovery.json"))?)
        .map_err(|e| e.to_string())?;
    if marker["schema"] != "moduleengine.native-recovery.fixture.v1" || marker["game_id"] != game_id
    {
        return Err("unowned recovery root".into());
    }
    Ok(())
}
pub fn inspect(config: &Config, game_id: &str, instances: usize) -> Result<Value, String> {
    root(config, game_id)?;
    let bytes = read(&config.root.join("checkpoint.json"))?;
    let envelope: Value = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
    let payload = envelope["payload"].clone();
    let canonical = serde_json::to_vec(&payload).map_err(|e| e.to_string())?;
    if envelope["payload_sha256"] != sha(&canonical) {
        return Err("checkpoint checksum mismatch".into());
    }
    validate(&payload, game_id, instances)?;
    Ok(payload)
}
fn unsigned(v: &Value, key: &str) -> Result<u64, String> {
    v[key].as_u64().ok_or_else(|| format!("checkpoint {key}"))
}
pub fn validate(p: &Value, game_id: &str, instances: usize) -> Result<(), String> {
    if p["schema"] != "moduleengine.native-recovery.checkpoint.v1"
        || p["state_schema"] != 1
        || p["game_id"] != game_id
        || p["instances"] != instances
    {
        return Err("incompatible checkpoint identity/schema".into());
    }
    let world = &p["world"];
    let tick = unsigned(world, "tick")?;
    let revision = unsigned(p, "revision")?;
    if unsigned(p, "attempts")? < tick
        || revision < tick
        || !p["paused"].is_boolean()
        || !(1..=4).contains(&unsigned(world, "speed")?)
        || world["dependency"].as_i64().is_none()
    {
        return Err("invalid checkpoint counters".into());
    }
    let bodies = world["bodies"]
        .as_array()
        .filter(|v| v.len() == 32)
        .ok_or("checkpoint bodies")?;
    for (id, b) in bodies.iter().enumerate() {
        if b["id"] != id + 1
            || b["owner"].as_u64() != Some((id % instances) as u64)
            || ["x_mm", "y_mm", "counter"]
                .iter()
                .any(|key| b[*key].as_i64().is_none())
        {
            return Err("invalid checkpoint body".into());
        }
    }
    let states = p["states"]
        .as_array()
        .filter(|v| v.len() == instances)
        .ok_or("checkpoint states")?;
    for (id, state) in states.iter().enumerate() {
        if state["id"] != id
            || state["source"] != "a"
            || state["counter"].as_i64().is_none()
            || state["last_dependency"].as_i64().is_none()
        {
            return Err("invalid checkpoint instance".into());
        }
    }
    let entries = p["ledger"]
        .as_array()
        .filter(|v| v.len() <= LEDGER_CAPACITY)
        .ok_or("checkpoint ledger")?;
    if unsigned(p, "next_seq")? != entries.len() as u64 + 1
        || unsigned(p, "last_applied")? != entries.len() as u64
    {
        return Err("checkpoint command prefix".into());
    }
    for (index, e) in entries.iter().enumerate() {
        let seq = (index + 1) as u64;
        if e["seq"] != seq
            || e["result"]["op"] != "result"
            || e["result"]["seq"] != seq
            || unsigned(&e["result"], "tick")? > tick
            || unsigned(&e["result"], "revision")? > revision
            || !e["result"]["paused"].is_boolean()
            || !(1..=4).contains(&unsigned(&e["result"], "speed")?)
        {
            return Err("invalid checkpoint command result".into());
        }
        match e["kind"].as_str() {
            Some("pause" | "resume") if e["speed"].is_null() => {}
            Some("speed") if e["speed"].as_u64().is_some_and(|v| (1..=4).contains(&v)) => {}
            _ => return Err("invalid checkpoint command".into()),
        }
    }
    let floor = unsigned(p, "session_floor")?;
    if floor % SESSION_RANGE != 0 || floor > u64::MAX - 2 * SESSION_RANGE {
        return Err("checkpoint session reserve exhausted".into());
    }
    Ok(())
}
pub struct Recovery {
    config: Config,
    game_id: String,
    instances: usize,
    expected: Option<String>,
    _lease: File,
    pub session_floor: u64,
    pub restored: bool,
    pub initial_tick: u64,
    pub initial_revision: u64,
    pub restored_ledger: Ledger,
    pub last_applied: u64,
    pub publications: u64,
}
impl Recovery {
    pub fn open(
        config: Config,
        game_id: &str,
        instances: usize,
        game: &mut GameCore,
    ) -> Result<Self, String> {
        #[cfg(windows)]
        unsafe {
            #[link(name = "kernel32")]
            unsafe extern "system" {
                fn SetErrorMode(mode: u32) -> u32;
            }
            // Suppress only this verification process's crash dialog, never system settings.
            SetErrorMode(1 | 2);
        }
        root(&config, game_id)?;
        let lease = lease(&config.root.join("owner.lock"))?;
        let checkpoint = config.root.join("checkpoint.json");
        let restored = config.action == "restore";
        let mut ledger = Ledger::default();
        let mut last_applied = 0;
        let mut floor = 0;
        let expected = if restored {
            let original = read(&checkpoint)?;
            let p = inspect(&config, game_id, instances)?;
            if read(&checkpoint)? != original {
                return Err("checkpoint changed during restore".into());
            }
            game.world = p["world"].clone();
            game.states = serde_json::from_value(p["states"].clone()).map_err(|e| e.to_string())?;
            game.paused = p["paused"].as_bool().ok_or("paused")?;
            game.revision = unsigned(&p, "revision")?;
            game.attempts = unsigned(&p, "attempts")?;
            floor = unsigned(&p, "session_floor")?;
            last_applied = unsigned(&p, "last_applied")?;
            for e in p["ledger"].as_array().ok_or("ledger")? {
                let seq = unsigned(e, "seq")?;
                ledger.entries.insert(
                    seq,
                    Entry {
                        command: Command {
                            seq,
                            kind: e["kind"].as_str().ok_or("kind")?.into(),
                            speed: e["speed"].as_u64().map(|v| v as u32),
                        },
                        submitted: Instant::now(),
                        result: Some(e["result"].clone()),
                    },
                );
            }
            ledger.next_seq = unsigned(&p, "next_seq")?;
            Some(sha(&original))
        } else {
            if checkpoint.exists() {
                return Err("new recovery refuses existing checkpoint; clean restart needs new root and game_id".into());
            }
            None
        };
        game.config["native_recovery"] = json!(true);
        let initial_tick = game.tick();
        let initial_revision = game.revision;
        Ok(Self {
            config,
            game_id: game_id.into(),
            instances,
            expected,
            _lease: lease,
            session_floor: floor + SESSION_RANGE,
            restored,
            initial_tick,
            initial_revision,
            restored_ledger: ledger,
            last_applied,
            publications: 0,
        })
    }
    pub fn save(
        &mut self,
        game: &GameCore,
        ledger: &Ledger,
        last_applied: u64,
        pending: Option<(u64, &Value)>,
    ) -> Result<(), String> {
        let entries = ledger
            .entries
            .iter()
            .filter_map(|(seq, e)| {
                let result = if pending.as_ref().is_some_and(|(id, _)| id == seq) {
                    pending.as_ref().map(|(_, r)| (*r).clone())
                } else {
                    e.result.clone()
                };
                result.map(
                    |r| json!({"seq":seq,"kind":e.command.kind,"speed":e.command.speed,"result":r}),
                )
            })
            .collect::<Vec<_>>();
        let p = json!({"schema":"moduleengine.native-recovery.checkpoint.v1","state_schema":1,"game_id":self.game_id,"instances":self.instances,
            "code_id":CODE_ID,"motion_gain":MOTION_GAIN,"session_floor":self.session_floor,
            "world":game.world,"states":game.states,"paused":game.paused,"revision":game.revision,"attempts":game.attempts,
            "last_applied":last_applied,"next_seq":last_applied+1,"ledger":entries});
        validate(&p, &self.game_id, self.instances)?;
        let raw = serde_json::to_vec(&p).map_err(|e| e.to_string())?;
        let bytes = serde_json::to_vec(&json!({"payload":p,"payload_sha256":sha(&raw)}))
            .map_err(|e| e.to_string())?;
        if bytes.len() > MAX_BYTES {
            return Err("checkpoint exceeds bound".into());
        }
        let path = self.config.root.join("checkpoint.json");
        match &self.expected {
            Some(expected) if sha(&read(&path)?) != *expected => {
                return Err("stale recovery checkpoint; publication refused".into());
            }
            None if path.exists() => return Err("unexpected recovery checkpoint appeared".into()),
            _ => {}
        }
        let temp = self.config.root.join(format!(
            "checkpoint-{}-{}.tmp",
            std::process::id(),
            self.publications
        ));
        let mut f = OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&temp)
            .map_err(|e| e.to_string())?;
        f.write_all(&bytes)
            .and_then(|_| f.sync_all())
            .map_err(|e| e.to_string())?;
        drop(f);
        replace(&temp, &path)?;
        self.expected = Some(sha(&bytes));
        self.publications += 1;
        Ok(())
    }
    pub fn crash_after_durable_command(&self, seq: u64) {
        if self.config.crash_after_commit_seq == seq {
            std::process::abort();
        }
    }
}
#[cfg(windows)]
fn lease(path: &Path) -> Result<File, String> {
    use std::os::windows::fs::OpenOptionsExt;
    OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .share_mode(0)
        .open(path)
        .map_err(|e| format!("recovery already owned/unavailable: {e}"))
}
#[cfg(not(windows))]
fn lease(_path: &Path) -> Result<File, String> {
    Err("recovery runtime lease requires Windows".into())
}
#[cfg(windows)]
fn replace(from: &Path, to: &Path) -> Result<(), String> {
    use std::os::windows::ffi::OsStrExt;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn MoveFileExW(old: *const u16, new: *const u16, flags: u32) -> i32;
    }
    let old = from
        .as_os_str()
        .encode_wide()
        .chain(Some(0))
        .collect::<Vec<_>>();
    let new = to
        .as_os_str()
        .encode_wide()
        .chain(Some(0))
        .collect::<Vec<_>>();
    if unsafe { MoveFileExW(old.as_ptr(), new.as_ptr(), 1 | 8) } == 0 {
        Err(std::io::Error::last_os_error().to_string())
    } else {
        Ok(())
    }
}
#[cfg(not(windows))]
fn replace(from: &Path, to: &Path) -> Result<(), String> {
    std::fs::rename(from, to).map_err(|e| e.to_string())
}

/// Stable exported ABI for a genuine debugger. No state mutation or IO.
#[unsafe(no_mangle)]
#[inline(never)]
pub extern "C" fn recovery_debug_probe(tick: u64, revision: u64) {
    std::hint::black_box((tick, revision));
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn typed_checkpoint_and_refusals() {
        let game = GameCore::new(8, 1).unwrap();
        let p = json!({"schema":"moduleengine.native-recovery.checkpoint.v1","state_schema":1,"game_id":"g","instances":8,
            "world":game.world,"states":game.states,"paused":false,"revision":0,"attempts":0,
            "next_seq":1,"last_applied":0,"ledger":[],"session_floor":SESSION_RANGE});
        validate(&p, "g", 8).unwrap();
        for key in ["state_schema", "instances", "next_seq"] {
            let mut bad = p.clone();
            bad[key] = json!(999);
            assert!(validate(&bad, "g", 8).is_err());
        }
        let mut bad = p.clone();
        bad["world"]["bodies"][0]["owner"] = json!(99);
        assert!(validate(&bad, "g", 8).is_err());
        assert!(validate(&p, "other", 8).is_err());
    }
}
