//! Explicit, bounded stand protocol. Never used by an ordinary Player launch.
use serde::Deserialize;
use std::{
    io::Read,
    path::{Path, PathBuf},
    sync::OnceLock,
    time::{Duration, Instant},
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Config {
    version: u32,
    token: String,
    pub through_tick: u64,
    ready_timeout_seconds: u64,
    run_timeout_seconds: u64,
    pub diagnostic_lockstep: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Start {
    version: u32,
    pid: u32,
    token: String,
}

pub(super) struct Control {
    pub config: Config,
    folder: PathBuf,
    created: Instant,
    announced: OnceLock<Instant>,
    stable_since: Option<Instant>,
    started: Option<Instant>,
    permission_seen_ms: Option<f64>,
    last_poll: Option<Instant>,
    pub failure: Option<String>,
}

impl Control {
    pub fn read(path: &str, folder: &Path) -> Result<Self, String> {
        let data = read_bounded(Path::new(path)).map_err(|e| format!("Read stand config: {e}"))?;
        if data.len() > 4096 {
            return Err("Stand config exceeds 4096 bytes".into());
        }
        let config: Config = serde_json::from_slice(&data).map_err(|e| e.to_string())?;
        config.validate()?;
        if folder.join("stand-start.json").exists()
            || folder.join("stand-ready.json").exists()
            || folder.join("stand-ready.tmp").exists()
        {
            return Err("Stand requires a fresh report directory".into());
        }
        Ok(Self {
            config,
            folder: folder.into(),
            created: Instant::now(),
            announced: OnceLock::new(),
            stable_since: None,
            started: None,
            permission_seen_ms: None,
            last_poll: None,
            failure: None,
        })
    }

    pub fn announce(&self, window_id: String) -> Result<(), String> {
        let value = serde_json::json!({"version":1,"pid":std::process::id(),
            "exe":std::env::current_exe().map_err(|e|e.to_string())?,
            "token":self.config.token,"window_id":window_id,
            "title":"ModuleEngine / Native Player benchmark",
            "simulation_started":false,"required_stable_ms":500,
            "through_tick":self.config.through_tick,
            "diagnostic_lockstep":self.config.diagnostic_lockstep});
        let temp = self.folder.join("stand-ready.tmp");
        std::fs::write(
            &temp,
            serde_json::to_vec_pretty(&value).map_err(|e| e.to_string())?,
        )
        .and_then(|()| std::fs::rename(temp, self.folder.join("stand-ready.json")))
        .map_err(|e| format!("Publish stand identity: {e}"))?;
        let _ = self.announced.set(Instant::now());
        Ok(())
    }

    /// No focus changes, desktop capture or input. The external operator must
    /// first validate HWND/PID/path/title; local state is a second condition.
    pub fn poll(&mut self, now: Instant, own_window_ready: bool) -> bool {
        if self.started.is_some() || self.failure.is_some() {
            return false;
        }
        if own_window_ready {
            self.stable_since.get_or_insert(now);
        } else {
            self.stable_since = None;
        }
        if now.duration_since(self.created).as_secs() >= self.config.ready_timeout_seconds {
            self.failure = Some("Stand readiness timeout before simulation".into());
            return false;
        }
        if self
            .last_poll
            .is_some_and(|old| now.duration_since(old) < Duration::from_millis(50))
        {
            return false;
        }
        self.last_poll = Some(now);
        let path = self.folder.join("stand-start.json");
        let data = match read_bounded(&path) {
            Ok(v) => v,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return false,
            Err(e) => {
                self.failure = Some(format!("Read stand permission: {e}"));
                return false;
            }
        };
        let start = serde_json::from_slice::<Start>(&data);
        if data.len() > 4096
            || !start.is_ok_and(|s| {
                s.version == 1 && s.pid == std::process::id() && s.token == self.config.token
            })
        {
            self.failure = Some("Stand permission does not match this process/token".into());
            return false;
        }
        self.permission_seen_ms
            .get_or_insert(now.duration_since(self.created).as_secs_f64() * 1000.);
        if !self
            .stable_since
            .is_some_and(|v| now.duration_since(v) >= Duration::from_millis(500))
        {
            return false;
        }
        self.started = Some(now);
        true
    }

    pub fn watchdog(&self, now: Instant) -> bool {
        self.started.is_some_and(|start| {
            now.duration_since(start).as_secs() >= self.config.run_timeout_seconds
        })
    }

    pub fn report(&self) -> serde_json::Value {
        let ready_ms = self
            .announced
            .get()
            .map(|v| v.duration_since(self.created).as_secs_f64() * 1000.);
        let start_ms = self
            .started
            .map(|s| s.duration_since(self.created).as_secs_f64() * 1000.);
        serde_json::json!({"version":1,"through_tick":self.config.through_tick,
            "diagnostic_lockstep":self.config.diagnostic_lockstep,
            "ready_announced_since_control_ms":ready_ms,
            "permission_seen_since_control_ms":self.permission_seen_ms,
            "simulation_start_since_control_ms":start_ms,
            "permission_seen_since_ready_ms":self.permission_seen_ms.zip(ready_ms).map(|(permission,ready)|permission-ready),
            "simulation_start_since_ready_ms":start_ms.zip(ready_ms).map(|(start,ready)|start-ready),
            "failure":self.failure,"os_display_observed":false,
            "scope":"External identity permission and local focus/visibility gate; does not establish OS scanout"})
    }
}

fn read_bounded(path: &Path) -> std::io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    std::fs::File::open(path)?
        .take(4097)
        .read_to_end(&mut bytes)?;
    Ok(bytes)
}

impl Config {
    fn validate(&self) -> Result<(), String> {
        if self.version != 1
            || !(16..=128).contains(&self.token.len())
            || !self
                .token
                .bytes()
                .all(|v| v.is_ascii_alphanumeric() || v == b'-' || v == b'_')
            || !(62..=35984).contains(&self.through_tick)
            || !(1..=600).contains(&self.ready_timeout_seconds)
            || !(1..=120).contains(&self.run_timeout_seconds)
        {
            return Err("Invalid bounded stand config v1".into());
        }
        Ok(())
    }
}

/// Completion needs distinct completed source frames on both sides of the
/// requested interval. A high FPS or fixed number of frames cannot replace it.
pub(super) fn covered(
    first_tick: Option<u64>,
    last_tick: Option<u64>,
    through: u64,
    committed: u64,
) -> bool {
    first_tick.is_some_and(|v| v <= 60)
        && last_tick.is_some_and(|v| v >= through + 15)
        && committed >= through + 15
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn permission_cannot_start_wrong_process_or_unfocused_window_and_wait_is_bounded() {
        let folder = std::env::current_dir().unwrap().join("work").join(format!(
            "stand-control-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&folder).unwrap();
        let start = Instant::now();
        let mut control = Control {
            config: Config {
                version: 1,
                token: "unique-test-token-2026".into(),
                through_tick: 300,
                ready_timeout_seconds: 120,
                run_timeout_seconds: 45,
                diagnostic_lockstep: false,
            },
            folder: folder.clone(),
            created: start,
            announced: OnceLock::new(),
            stable_since: None,
            started: None,
            permission_seen_ms: None,
            last_poll: None,
            failure: None,
        };
        assert!(!control.poll(start, true)); // Focus alone is no permission.
        let permission = folder.join("stand-start.json");
        let value =
            serde_json::json!({"version":1,"pid":std::process::id(),"token":control.config.token});
        std::fs::write(&permission, serde_json::to_vec(&value).unwrap()).unwrap();
        assert!(!control.poll(start + Duration::from_millis(600), false));
        assert!(!control.poll(start + Duration::from_millis(700), true));
        assert!(control.poll(start + Duration::from_millis(1200), true));
        assert!(!control.poll(start + Duration::from_millis(1300), true)); // Single start.
        assert!(!control.watchdog(start + Duration::from_secs(46)));
        assert!(control.watchdog(start + Duration::from_secs(47)));
        control.started = None;
        control.stable_since = None;
        control.last_poll = None;
        let mut wrong = value;
        wrong["pid"] = serde_json::json!(0);
        std::fs::write(&permission, serde_json::to_vec(&wrong).unwrap()).unwrap();
        assert!(!control.poll(start + Duration::from_secs(2), true));
        assert!(control.failure.as_ref().unwrap().contains("does not match"));
        control.failure = None;
        control.last_poll = None;
        assert!(!control.poll(start + Duration::from_secs(120), true));
        assert!(control.failure.as_ref().unwrap().contains("timeout"));
        std::fs::remove_file(permission).unwrap();
        std::fs::remove_dir(folder).unwrap();
    }
    #[test]
    fn coverage_requires_both_boundaries_and_committed_successor() {
        assert!(covered(Some(60), Some(315), 300, 315));
        for (a, b, c) in [
            (None, Some(315), 315),
            (Some(61), Some(315), 315),
            (Some(60), Some(314), 315),
            (Some(60), None, 315),
            (Some(60), Some(315), 314),
        ] {
            assert!(!covered(a, b, 300, c));
        }
    }

    #[test]
    fn malformed_or_unbounded_config_is_rejected() {
        let mut value = serde_json::json!({"version":1,"token":"unique-test-token-2026",
            "through_tick":300,"ready_timeout_seconds":120,"run_timeout_seconds":45,
            "diagnostic_lockstep":false});
        assert!(
            serde_json::from_value::<Config>(value.clone())
                .unwrap()
                .validate()
                .is_ok()
        );
        for (key, invalid) in [
            ("version", serde_json::json!(2)),
            ("through_tick", serde_json::json!(35985)),
            ("ready_timeout_seconds", serde_json::json!(0)),
            ("run_timeout_seconds", serde_json::json!(121)),
            ("token", serde_json::json!("../../outside-directory")),
        ] {
            let mut candidate = value.clone();
            candidate[key] = invalid;
            assert!(
                serde_json::from_value::<Config>(candidate)
                    .unwrap()
                    .validate()
                    .is_err()
            );
        }
        value["unexpected"] = serde_json::json!(true);
        assert!(serde_json::from_value::<Config>(value).is_err());
    }
}
