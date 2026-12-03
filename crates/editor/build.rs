use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    env, fs,
    path::{Path, PathBuf},
    process::Command,
};

fn package_root(root: &Path, manifest: &str) -> String {
    let manifest = PathBuf::from(manifest)
        .canonicalize()
        .expect("Cargo package manifest");
    let relative = manifest
        .parent()
        .expect("Cargo package directory")
        .strip_prefix(root)
        .expect("native delivery package must be inside the source workspace");
    relative
        .to_str()
        .expect("UTF-8 package path")
        .replace('\\', "/")
}

fn paths(value: &Value) -> impl Iterator<Item = &str> {
    value
        .as_array()
        .expect("native delivery path list")
        .iter()
        .map(|path| path.as_str().expect("native delivery path"))
}

fn declare(list: &mut BTreeSet<String>, directory: Option<&str>, path: &str) {
    let validate = |relative: &str| {
        assert!(
            !relative.contains(['\\', ':', '\0'])
                && relative
                    .split('/')
                    .all(|part| !matches!(part, "" | "." | "..")),
            "Invalid native delivery path {relative:?}"
        );
    };
    validate(path);
    let path = if let Some(directory) = directory {
        validate(directory);
        format!("{directory}/{path}")
    } else {
        path.to_owned()
    };
    assert!(
        list.insert(path.clone()),
        "Duplicate native delivery path {path}"
    );
}

fn main() {
    if env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc")
        && env::var("PROFILE").as_deref() == Ok("release")
    {
        // Team copies this binary. Keep the release PE independent of link time.
        println!("cargo:rustc-link-arg-bin=module-engine-editor=/Brepro");
        println!("cargo:rustc-link-arg-bin=module-engine-editor=/DEBUG:NONE");
    }
    let crate_dir =
        PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").expect("Cargo crate directory"));
    let root = crate_dir
        .join("../..")
        .canonicalize()
        .expect("source workspace");
    println!(
        "cargo:rerun-if-changed={}",
        root.join("Cargo.toml").display()
    );
    println!("cargo:rerun-if-changed=build.rs");
    let output = Command::new(env::var_os("CARGO").expect("Cargo executable"))
        .args([
            "metadata",
            "--format-version",
            "1",
            "--no-deps",
            "--offline",
            "--locked",
            "--manifest-path",
        ])
        .arg(root.join("Cargo.toml"))
        .output()
        .expect("read workspace Cargo metadata");
    assert!(
        output.status.success(),
        "Cannot read native delivery declarations: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let metadata: Value = serde_json::from_slice(&output.stdout).expect("Cargo metadata JSON");
    let packages: BTreeMap<_, _> = metadata["packages"]
        .as_array()
        .expect("workspace packages")
        .iter()
        .map(|package| {
            let manifest = package["manifest_path"]
                .as_str()
                .expect("workspace manifest location");
            println!("cargo:rerun-if-changed={manifest}");
            (
                package["name"].as_str().expect("package name"),
                package_root(&root, manifest),
            )
        })
        .collect();
    let declarations = &metadata["metadata"]["moduleengine-native"];
    let mut native = BTreeSet::new();
    for path in paths(&declarations["shared"]) {
        declare(&mut native, None, path);
    }
    for (name, files) in declarations["packages"]
        .as_object()
        .expect("native packages")
    {
        let root = packages
            .get(name.as_str())
            .unwrap_or_else(|| panic!("Unknown native package {name}"));
        declare(&mut native, Some(root), "Cargo.toml");
        for path in paths(files) {
            declare(&mut native, Some(root), path);
        }
    }
    for (vendor, files) in declarations["vendors"]
        .as_object()
        .expect("vendored packages")
    {
        for path in paths(files) {
            declare(&mut native, Some(vendor), path);
        }
    }
    let mut extra = BTreeSet::new();
    for path in paths(&declarations["sdk-extra"]) {
        assert!(
            path.starts_with("crates/engine-core/src/") && !native.contains(path),
            "SDK extra must be an additional Core source: {path}"
        );
        declare(&mut extra, None, path);
    }

    let rust_array = |name: &str, paths: &BTreeSet<String>| {
        let mut source = format!("const {name}: &[&str] = &[\n");
        for path in paths {
            source.push_str(&format!("    {path:?},\n"));
        }
        source.push_str("];\n");
        source
    };
    let generated = rust_array("NATIVE_FILES", &native) + &rust_array("SDK_CORE_EXTRA", &extra);
    fs::write(
        PathBuf::from(env::var_os("OUT_DIR").expect("Cargo output directory"))
            .join("native-delivery.rs"),
        generated,
    )
    .expect("write native delivery inventory");
}
