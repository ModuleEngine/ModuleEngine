fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    let host = std::env::var("HOST").expect("Cargo HOST");
    let target = std::env::var("TARGET").expect("Cargo TARGET");
    assert_eq!(
        host, target,
        "MODULE_ENGINE_NATIVE_TARGET_REQUIRED: Player requires HOST=TARGET; remove a foreign build.target/CARGO_BUILD_TARGET"
    );
    // Independently exported Players must have the same bytes and package seal.
    // Leave developer builds that request debug information alone.
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc")
        && std::env::var("PROFILE").as_deref() == Ok("release")
        && std::env::var("DEBUG").as_deref() == Ok("false")
    {
        println!("cargo:rustc-link-arg-bin=module-engine-player=/Brepro");
        println!("cargo:rustc-link-arg-bin=module-engine-player=/DEBUG:NONE");
    }
    // Shared Cargo product collector verifies the native Player target.
    println!("cargo:rustc-env=MODULE_ENGINE_PLAYER_BUILD_HOST={host}");
    println!("cargo:rustc-env=MODULE_ENGINE_PLAYER_BUILD_TARGET={target}");
}
