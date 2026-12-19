#[cfg(not(target_family = "wasm"))]
fn main() -> std::process::ExitCode {
    nanoflush::main_entry()
}

#[cfg(target_family = "wasm")]
fn main() {}
