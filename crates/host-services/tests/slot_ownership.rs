#![cfg(feature = "persistence")]

use module_engine_core::{GameEvent, HostServiceRequest};
use module_engine_host_services::{
    HostServiceContext, HostServiceRegistry, HostServices, install_persistence_at,
};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs,
    io::Read,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{Arc, atomic::AtomicBool},
    time::{Duration, Instant},
};

fn build(root: &Path, slot: &str) -> Result<HostServices, String> {
    let mut registry = HostServiceRegistry::new();
    install_persistence_at(&mut registry, root.to_owned())?;
    registry.build(
        &[HostServiceRequest {
            id: "persistence.json".into(),
            config: json!({"namespace":"ownership-fixture", "slot":slot,
                "data_key":"fixture.progress", "write_event":"fixture.save", "version":1,
                "reset_event":"fixture.reset"}),
            asset_references: Default::default(),
        }],
        &HostServiceContext {
            asset_root: root,
            asset_paths: &BTreeMap::new(),
            resolve_relative: |_, _| Err("No assets in storage fixture".into()),
            retired: Arc::new(AtomicBool::new(false)),
        },
        true,
    )
}

struct Owner(Child);
impl Owner {
    fn start(root: &Path, save: bool) -> Self {
        let child = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "slot_owner_child", "--ignored", "--nocapture"])
            .env("MODULE_ENGINE_SLOT_OWNER_FIXTURE", root)
            .env(
                "MODULE_ENGINE_SLOT_OWNER_SAVE",
                if save { "yes" } else { "no" },
            )
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        let mut owner = Self(child);
        let deadline = Instant::now() + Duration::from_secs(30);
        while !root.join("ready").exists() {
            assert!(
                owner.0.try_wait().unwrap().is_none(),
                "Owner exited before readiness"
            );
            assert!(Instant::now() < deadline, "Owner did not become ready");
            std::thread::sleep(Duration::from_millis(10));
        }
        owner
    }
    fn exit(&mut self) {
        drop(self.0.stdin.take());
        assert!(self.0.wait().unwrap().success());
    }
}
impl Drop for Owner {
    fn drop(&mut self) {
        if self.0.try_wait().unwrap().is_none() {
            self.0.kill().unwrap();
            self.0.wait().unwrap();
        }
    }
}

struct Fixture(PathBuf);
impl Fixture {
    fn new(label: &str) -> Self {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../work/slot-ownership-tests")
            .join(format!(
                "{label}-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
        fs::create_dir_all(&root).unwrap();
        fs::write(
            root.join(".first-slots-parent"),
            b"ModuleEngine isolated slot-ownership test fixture\n",
        )
        .unwrap();
        Self(root.canonicalize().unwrap())
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let parent = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../work/slot-ownership-tests")
            .canonicalize()
            .unwrap();
        assert!(self.0.starts_with(&parent) && self.0 != parent);
        fs::remove_dir_all(&self.0).unwrap();
    }
}

#[test]
#[ignore = "Child process fixture, started only by the ownership regressions"]
fn slot_owner_child() {
    let root = PathBuf::from(
        std::env::var_os("MODULE_ENGINE_SLOT_OWNER_FIXTURE")
            .expect("This helper requires its isolated test fixture"),
    );
    let parent = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../work/slot-ownership-tests")
        .canonicalize()
        .unwrap();
    let root = root.canonicalize().unwrap();
    assert!(root.starts_with(&parent) && root != parent);
    assert!(
        matches!(fs::read(root.join(".first-slots-parent")).as_deref(),
        Ok(bytes) if bytes == b"ModuleEngine isolated slot-ownership test fixture\n"),
        "Missing or invalid parent isolation marker"
    );
    if std::env::var_os("MODULE_ENGINE_SLOT_PROBE").is_some() {
        let result = match build(&root.join("profile"), "shared") {
            Ok(service) => json!({"acquired":true,"loaded":service.initial_module_data().unwrap()}),
            Err(error) => json!({"acquired":false,"error":error}),
        };
        fs::write(
            root.join("probe.json"),
            serde_json::to_vec(&result).unwrap(),
        )
        .unwrap();
        return;
    }
    let mut service = build(&root.join("profile"), "shared").unwrap();
    if std::env::var("MODULE_ENGINE_SLOT_OWNER_SAVE").as_deref() == Ok("yes") {
        service
            .consume(&[GameEvent::new(
                "fixture.save",
                json!({"data":{"winner":true,"opaque":[null,{"future":3}]}}),
            )])
            .unwrap();
    }
    fs::write(root.join("ready"), b"ready").unwrap();
    let mut end = Vec::new();
    std::io::stdin().take(1).read_to_end(&mut end).unwrap();
    drop(service);
}

#[test]
fn another_process_cannot_replace_progress_and_exit_releases_ownership() {
    let fixture = Fixture::new("normal-exit");
    let mut owner = Owner::start(&fixture.0, true);
    let profile = fixture.0.join("profile");
    let before = build(&profile, "shared");
    let error = match before {
        Ok(_) => panic!("Second process acquired a live slot"),
        Err(e) => e,
    };
    assert!(
        error.contains("already owned") && error.contains("shared"),
        "{error}"
    );
    let mut independent = build(&profile, "different").unwrap();
    independent
        .consume(&[GameEvent::new("fixture.save", json!({"data":null}))])
        .unwrap();
    owner.exit();
    let reopened = build(&profile, "shared").unwrap();
    assert_eq!(
        reopened.initial_module_data().unwrap()["fixture.progress"],
        json!({"winner":true,"opaque":[null,{"future":3}]})
    );
    drop(reopened);
    drop(independent);
}

#[test]
fn crash_before_first_save_releases_lease_without_stale_pid_recovery() {
    let fixture = Fixture::new("crash");
    let mut owner = Owner::start(&fixture.0, false);
    let profile = fixture.0.join("profile");
    assert!(build(&profile, "shared").is_err());
    owner.0.kill().unwrap();
    owner.0.wait().unwrap();
    let mut reopened = build(&profile, "shared").unwrap();
    assert!(reopened.initial_module_data().unwrap().is_empty());
    reopened
        .consume(&[GameEvent::new(
            "fixture.save",
            json!({"data":{"after_crash":true}}),
        )])
        .unwrap();
    assert_eq!(
        reopened.diagnostics()["persistence.json"]["writes"],
        Value::from(1)
    );
    drop(reopened);
}

#[test]
fn installed_but_unrequested_storage_does_not_probe_or_claim_another_process_slot() {
    let fixture = Fixture::new("unrequested");
    let profile = fixture.0.join("profile");
    let mut registry = HostServiceRegistry::new();
    install_persistence_at(&mut registry, profile.clone()).unwrap();
    let paths = BTreeMap::new();
    let context = HostServiceContext {
        asset_root: &fixture.0,
        asset_paths: &paths,
        resolve_relative: |_, _| Err("No asset resolution in storage fixture".into()),
        retired: Arc::new(AtomicBool::new(false)),
    };
    let absent = registry.build(&[], &context, true).unwrap();
    assert!(absent.is_empty() && !profile.exists());
    let mut owner = Owner::start(&fixture.0, true);
    let while_owned = registry.build(&[], &context, true).unwrap();
    assert!(while_owned.is_empty());
    owner.exit();
}

fn save_path(profile: &Path) -> PathBuf {
    let mut saves = fs::read_dir(profile)
        .unwrap()
        .flat_map(|entry| fs::read_dir(entry.unwrap().path()).unwrap())
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "json"));
    let save = saves.next().expect("Missing published save");
    assert!(saves.next().is_none());
    save
}

#[test]
fn external_byte_revision_blocks_write_and_reset_until_exact_source_is_restored() {
    let fixture = Fixture::new("external-bytes");
    let profile = fixture.0.join("profile");
    let mut service = build(&profile, "shared").unwrap();
    service
        .consume(&[GameEvent::new("fixture.save", json!({"data":{"old":1}}))])
        .unwrap();
    let path = save_path(&profile);
    let original = fs::read(&path).unwrap();
    let changed = [original.as_slice(), b"\n"].concat();
    fs::write(&path, &changed).unwrap();
    assert!(
        service
            .consume(&[GameEvent::new("fixture.save", json!({"data":{"new":2}}))])
            .unwrap_err()
            .contains("changed")
    );
    assert!(
        service
            .consume(&[GameEvent::new("fixture.reset", json!({"confirm":true}))])
            .unwrap_err()
            .contains("changed")
    );
    assert_eq!(fs::read(&path).unwrap(), changed);
    assert_eq!(service.diagnostics()["persistence.json"]["writes"], 1);
    assert_eq!(service.diagnostics()["persistence.json"]["resets"], 0);
    assert_eq!(
        service.initial_module_data().unwrap()["fixture.progress"],
        json!({"old":1})
    );
    fs::write(&path, &original).unwrap();
    service
        .consume(&[GameEvent::new("fixture.save", json!({"data":{"new":2}}))])
        .unwrap();
    assert!(service.diagnostics()["persistence.json"]["last_error"].is_null());
    assert_eq!(service.diagnostics()["persistence.json"]["writes"], 2);
    drop(service);
}

#[test]
fn missing_and_newly_appeared_save_are_distinct_source_revisions() {
    let fixture = Fixture::new("external-delete-create");
    let profile = fixture.0.join("profile");
    let mut seed = build(&profile, "shared").unwrap();
    seed.consume(&[GameEvent::new(
        "fixture.save",
        json!({"data":{"legacy":true}}),
    )])
    .unwrap();
    let path = save_path(&profile);
    let original = fs::read(&path).unwrap();
    fs::remove_file(&path).unwrap();
    assert!(
        seed.consume(&[GameEvent::new(
            "fixture.save",
            json!({"data":{"old_live_state":1}})
        )])
        .is_err()
    );
    assert!(!path.exists());
    drop(seed);
    let mut absent = build(&profile, "shared").unwrap();
    assert!(absent.initial_module_data().unwrap().is_empty());
    fs::write(&path, &original).unwrap();
    assert!(
        absent
            .consume(&[GameEvent::new(
                "fixture.save",
                json!({"data":{"new_live_state":1}})
            )])
            .is_err()
    );
    assert!(
        absent
            .consume(&[GameEvent::new("fixture.reset", json!({"confirm":true}))])
            .is_err()
    );
    assert_eq!(fs::read(&path).unwrap(), original);
    assert_eq!(absent.diagnostics()["persistence.json"]["writes"], 0);
    drop(absent);
    let loaded = build(&profile, "shared").unwrap();
    assert_eq!(
        loaded.initial_module_data().unwrap()["fixture.progress"],
        json!({"legacy":true})
    );
    drop(loaded);
}

#[test]
fn oversized_payload_preserves_last_publication_and_remains_retryable() {
    let fixture = Fixture::new("size-limit");
    let profile = fixture.0.join("profile");
    let mut service = build(&profile, "shared").unwrap();
    service
        .consume(&[GameEvent::new(
            "fixture.save",
            json!({"data":{"accepted":true}}),
        )])
        .unwrap();
    let path = save_path(&profile);
    let accepted = fs::read(&path).unwrap();
    let too_large = Value::String("x".repeat(8 * 1024 * 1024));
    let error = service
        .consume(&[GameEvent::new("fixture.save", json!({"data":too_large}))])
        .unwrap_err();
    assert!(error.contains("exceeds 8388608 bytes"), "{error}");
    assert_eq!(fs::read(&path).unwrap(), accepted);
    assert_eq!(service.diagnostics()["persistence.json"]["writes"], 1);
    assert_eq!(
        service.initial_module_data().unwrap()["fixture.progress"],
        json!({"accepted":true})
    );
    service
        .consume(&[GameEvent::new(
            "fixture.save",
            json!({"data":{"retry":true}}),
        )])
        .unwrap();
    assert!(service.diagnostics()["persistence.json"]["last_error"].is_null());
    assert_eq!(service.diagnostics()["persistence.json"]["writes"], 2);
    drop(service);
}

#[test]
fn save_size_diagnostic_records_synchronous_publication_cost_without_a_new_budget() {
    let fixture = Fixture::new("save-cost");
    let profile = fixture.0.join("profile");
    let mut service = build(&profile, "shared").unwrap();
    for length in [1024, 64 * 1024, 1024 * 1024, 4 * 1024 * 1024] {
        let mut samples = vec![];
        for sequence in 0..6 {
            let event = GameEvent::new(
                "fixture.save",
                json!({
                    "data":{"sequence":sequence,"padding":"x".repeat(length)}
                }),
            );
            let before = Instant::now();
            service.consume(&[event]).unwrap();
            let elapsed = before.elapsed().as_secs_f64() * 1000.;
            if sequence > 0 {
                samples.push(elapsed);
            }
        }
        println!(
            "FIRST_SLOTS_SAVE_COST {}",
            json!({
                "padding_bytes":length, "published_bytes":fs::metadata(save_path(&profile)).unwrap().len(),
                "samples_ms":samples,
                "scope":"One warmup and five distinct synchronous service publications, excludes input construction; not game frame or Player latency, no new performance threshold"
            })
        );
    }
    assert_eq!(service.diagnostics()["persistence.json"]["writes"], 24);
    drop(service);
}

#[test]
fn legacy_envelope_and_noop_preserve_exact_whitespace_null_and_unknown_payload() {
    let fixture = Fixture::new("legacy-bytes");
    let profile = fixture.0.join("profile");
    let mut seed = build(&profile, "shared").unwrap();
    let data = json!({"literal.key":null,"future":{"opaque":[false,1.0]}});
    seed.consume(&[GameEvent::new("fixture.save", json!({"data":data}))])
        .unwrap();
    let path = save_path(&profile);
    drop(seed);
    let bytes = [
        b" \n".as_slice(),
        fs::read(&path).unwrap().as_slice(),
        b"\n\n",
    ]
    .concat();
    fs::write(&path, &bytes).unwrap();
    let mut legacy = build(&profile, "shared").unwrap();
    assert_eq!(
        legacy.initial_module_data().unwrap()["fixture.progress"],
        data
    );
    legacy
        .consume(&[GameEvent::new("fixture.save", json!({"data":data}))])
        .unwrap();
    assert_eq!(fs::read(&path).unwrap(), bytes);
    assert_eq!(legacy.diagnostics()["persistence.json"]["writes"], 0);
    drop(legacy);
}

fn probe_process(root: &Path) -> Value {
    let result = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "slot_owner_child", "--ignored", "--nocapture"])
        .env("MODULE_ENGINE_SLOT_OWNER_FIXTURE", root)
        .env("MODULE_ENGINE_SLOT_PROBE", "yes")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "Probe failed: {}",
        String::from_utf8_lossy(&result.stderr)
    );
    serde_json::from_slice(&fs::read(root.join("probe.json")).unwrap()).unwrap()
}

#[test]
fn child_refuses_an_unmarked_parent_fixture_before_profile_access() {
    let fixture = Fixture::new("unmarked-child");
    fs::remove_file(fixture.0.join(".first-slots-parent")).unwrap();
    let result = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "slot_owner_child", "--ignored", "--nocapture"])
        .env("MODULE_ENGINE_SLOT_OWNER_FIXTURE", &fixture.0)
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(!result.status.success());
    assert!(
        String::from_utf8_lossy(&result.stderr)
            .contains("Missing or invalid parent isolation marker")
    );
    assert!(!fixture.0.join("profile").exists());
}

#[test]
fn transactional_same_process_replacement_shares_lease_until_last_owner_and_resolves_path_aliases()
{
    let fixture = Fixture::new("replacement");
    let profile = fixture.0.join("profile");
    let mut original = build(&profile, "shared").unwrap();
    original
        .consume(&[GameEvent::new(
            "fixture.save",
            json!({"data":{"accepted":1}}),
        )])
        .unwrap();
    let path = save_path(&profile);
    let bytes = fs::read(&path).unwrap();
    original.set_enabled(false);
    assert_eq!(probe_process(&fixture.0)["acquired"], false);
    original.set_enabled(true);
    let rejected_candidate = build(&profile.join("../profile"), "shared").unwrap();
    assert_eq!(
        rejected_candidate.initial_module_data().unwrap()["fixture.progress"],
        json!({"accepted":1})
    );
    drop(rejected_candidate);
    assert_eq!(fs::read(&path).unwrap(), bytes);
    assert_eq!(probe_process(&fixture.0)["acquired"], false);
    let mut accepted_candidate = build(&profile.join("."), "shared").unwrap();
    drop(original);
    assert_eq!(probe_process(&fixture.0)["acquired"], false);
    accepted_candidate.stop();
    assert_eq!(probe_process(&fixture.0)["acquired"], false);
    accepted_candidate.set_enabled(true);
    accepted_candidate
        .consume(&[GameEvent::new(
            "fixture.save",
            json!({"data":{"accepted":2}}),
        )])
        .unwrap();
    drop(accepted_candidate);
    let marker = path.with_extension("json.lock");
    fs::write(&marker, b"stale marker contents are not ownership").unwrap();
    let probe = probe_process(&fixture.0);
    assert_eq!(probe["acquired"], true);
    assert_eq!(probe["loaded"]["fixture.progress"], json!({"accepted":2}));
    assert_eq!(
        fs::read(&marker).unwrap(),
        b"stale marker contents are not ownership"
    );
    let other_profile = fixture.0.join("new-profile");
    let fresh = build(&other_profile, "shared").unwrap();
    assert!(fresh.initial_module_data().unwrap().is_empty());
    drop(fresh);
}

#[test]
fn concurrent_same_process_instances_publish_once_and_reject_the_stale_candidate() {
    let fixture = Fixture::new("same-process-race");
    let profile = fixture.0.join("profile");
    let left = build(&profile, "shared").unwrap();
    let right = build(&profile, "shared").unwrap();
    let barrier = Arc::new(std::sync::Barrier::new(3));
    let start = |mut service: HostServices, side: &'static str| {
        let barrier = barrier.clone();
        std::thread::spawn(move || {
            barrier.wait();
            let result = service.consume(&[GameEvent::new(
                "fixture.save",
                json!({"data":{"side":side}}),
            )]);
            (side, result, service.diagnostics())
        })
    };
    let left = start(left, "left");
    let right = start(right, "right");
    barrier.wait();
    let results = [left.join().unwrap(), right.join().unwrap()];
    assert_eq!(
        results
            .iter()
            .filter(|(_, result, _)| result.is_ok())
            .count(),
        1
    );
    let winner = results
        .iter()
        .find(|(_, result, _)| result.is_ok())
        .unwrap()
        .0;
    let loser = results
        .iter()
        .find(|(_, result, _)| result.is_err())
        .unwrap();
    assert!(loser.1.as_ref().unwrap_err().contains("changed"));
    assert_eq!(loser.2["persistence.json"]["writes"], 0);
    let save: Value = serde_json::from_slice(&fs::read(save_path(&profile)).unwrap()).unwrap();
    assert_eq!(save["data"], json!({"side":winner}));
}
