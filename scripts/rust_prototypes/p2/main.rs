fn main() {
    if let Err(e) =
        module_engine_rust_p2::runner::dispatch(&module_engine_rust_p2::synthetic::Synthetic)
    {
        eprintln!("P2: {e}");
        std::process::exit(1)
    }
}
