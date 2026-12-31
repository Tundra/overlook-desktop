use std::path::PathBuf;
use std::process::Command;

fn main() {
    // `embed_migrations!` does not notice a new migration by itself.
    println!("cargo:rerun-if-changed=migrations");
    link_clang_runtime();
    tauri_build::build();
}

/// llama.cpp's Metal backend uses `@available`, which calls `__isPlatformVersionAtLeast`.
/// Release LTO drops the copy in Rust's std before the C objects are linked, so take it
/// from clang's runtime, which rustc does not link by default.
fn link_clang_runtime() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("macos") {
        return;
    }
    let output = Command::new("clang")
        .arg("--print-file-name=libclang_rt.osx.a")
        .output()
        .expect("clang is needed to locate its runtime library");
    let library = PathBuf::from(String::from_utf8_lossy(&output.stdout).trim());
    let directory = library
        .parent()
        .filter(|_| library.is_file())
        .unwrap_or_else(|| panic!("clang runtime not found at {}", library.display()));
    println!("cargo:rustc-link-search=native={}", directory.display());
    println!("cargo:rustc-link-lib=clang_rt.osx");
}
