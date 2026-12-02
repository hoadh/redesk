//! Compiles `shaders/quad.hlsl` to DXBC with `fxc.exe` from the Windows SDK; the bytecode is
//! embedded with `include_bytes!` (no runtime shader compiler, no D3DCompile dependency).
//!
//! fxc lookup order: `FXC` env var, `WindowsSdkDir`/`WindowsSdkVerBinPath`, then the newest
//! `Windows Kits\10\bin\<ver>\{x64,arm64,x86}\fxc.exe` under Program Files, then `PATH`.

use std::env;
use std::path::{Path, PathBuf};
use std::process::Command;

const SHADER: &str = "shaders/quad.hlsl";

fn main() {
    println!("cargo:rerun-if-changed={SHADER}");
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed=FXC");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return; // the crate is empty off Windows; nothing includes the bytecode
    }
    let fxc = find_fxc().unwrap_or_else(|| {
        panic!(
            "fxc.exe not found. Install the Windows 11 SDK (10.0.22000+) or set the FXC env var \
             to the full path of fxc.exe."
        )
    });
    let out = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR is set by cargo"));
    for (profile, entry, file) in [
        ("vs_4_0", "vs_main", "quad_vs.cso"),
        ("ps_4_0", "ps_main", "quad_ps.cso"),
    ] {
        let status = Command::new(&fxc)
            .args(["/nologo", "/O3", "/WX", "/T", profile, "/E", entry, "/Fo"])
            .arg(out.join(file))
            .arg(SHADER)
            .status()
            .unwrap_or_else(|e| panic!("failed to run {}: {e}", fxc.display()));
        assert!(status.success(), "fxc failed for {entry} ({profile})");
    }
}

fn find_fxc() -> Option<PathBuf> {
    if let Some(p) = env::var_os("FXC")
        .map(PathBuf::from)
        .filter(|p| p.is_file())
    {
        return Some(p);
    }
    let archs = ["x64", "arm64", "x86"];
    if let Some(p) = env::var_os("WindowsSdkVerBinPath")
        .map(PathBuf::from)
        .and_then(|dir| {
            archs
                .iter()
                .map(|a| dir.join(a).join("fxc.exe"))
                .find(|p| p.is_file())
        })
    {
        return Some(p);
    }
    let mut roots: Vec<PathBuf> = Vec::new();
    if let Some(dir) = env::var_os("WindowsSdkDir") {
        roots.push(Path::new(&dir).join("bin"));
    }
    for var in ["ProgramFiles(x86)", "ProgramFiles"] {
        if let Some(pf) = env::var_os(var) {
            roots.push(Path::new(&pf).join("Windows Kits").join("10").join("bin"));
        }
    }
    for bin in roots {
        let Ok(entries) = std::fs::read_dir(&bin) else {
            continue;
        };
        let mut versions: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
        versions.sort(); // 10.0.NNNNN.0: lexicographic order matches numeric order for 5-digit builds
        for v in versions.iter().rev() {
            if let Some(p) = archs
                .iter()
                .map(|a| v.join(a).join("fxc.exe"))
                .find(|p| p.is_file())
            {
                return Some(p);
            }
        }
    }
    env::var_os("PATH").and_then(|paths| {
        env::split_paths(&paths)
            .map(|d| d.join("fxc.exe"))
            .find(|p| p.is_file())
    })
}
