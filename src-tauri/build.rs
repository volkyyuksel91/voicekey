use std::{path::PathBuf, process::Command};

fn main() {
    // whisper.cpp's Metal backend uses `@available`, which needs a helper
    // (`___isPlatformVersionAtLeast`) from clang's runtime; rustc does not link
    // it by default.
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        if let Some(dir) = clang_rt_dir() {
            println!("cargo:rustc-link-search=native={}", dir.display());
            println!("cargo:rustc-link-lib=static=clang_rt.osx");
        } else {
            println!("cargo:warning=could not locate libclang_rt.osx.a");
        }
    }
    tauri_build::build()
}

fn clang_rt_dir() -> Option<PathBuf> {
    let run = |cmd: &str, args: &[&str]| -> Option<String> {
        let out = Command::new(cmd).args(args).output().ok()?;
        out.status
            .success()
            .then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
    };

    if let Some(p) = run("clang", &["--print-file-name=libclang_rt.osx.a"]) {
        let p = PathBuf::from(p);
        if p.is_absolute() && p.exists() {
            return p.parent().map(|d| d.to_path_buf());
        }
    }

    // Fallback: <toolchain>/usr/lib/clang/<version>/lib/darwin
    let clang = PathBuf::from(run("xcrun", &["--find", "clang"])?);
    let lib = clang.parent()?.parent()?.join("lib").join("clang");
    for entry in std::fs::read_dir(lib).ok()?.flatten() {
        let dir = entry.path().join("lib").join("darwin");
        if dir.join("libclang_rt.osx.a").exists() {
            return Some(dir);
        }
    }
    None
}
