//! 把 `assets/claude-hud.ico` 编译成 Win32 资源并链进 exe（资源 ID 1）。
//!
//! 窗口/任务栏图标在 `native.rs` 里按资源 ID 1 取（取不到退回系统默认图标）；
//! 资源嵌进 exe 后，资源管理器/桌面快捷方式也显示同一个图标。
//!
//! 用 Windows SDK 自带的 `rc.exe`（不引新 crate，保持离线可构建）。
//! 找不到 `rc.exe` 时只告警、不失败：程序照常编译，图标退回默认。

use std::env;
use std::path::{Path, PathBuf};
use std::process::Command;

/// 找 `rc.exe`：优先 `RC` 环境变量，其次 Windows Kits 10 各版本（取最高版本）。
fn find_rc() -> Option<PathBuf> {
    if let Ok(p) = env::var("RC") {
        let p = PathBuf::from(p);
        if p.is_file() {
            return Some(p);
        }
    }
    let kits = [
        env::var("ProgramFiles(x86)").ok(),
        env::var("ProgramFiles").ok(),
    ];
    let mut best: Option<(u32, PathBuf)> = None;
    for base in kits.into_iter().flatten() {
        let bin = Path::new(&base).join("Windows Kits").join("10").join("bin");
        let Ok(rd) = std::fs::read_dir(&bin) else { continue };
        for ent in rd.flatten() {
            let dir = ent.path();
            let rc = dir.join("x64").join("rc.exe");
            if !rc.is_file() {
                continue;
            }
            let ver = dir
                .file_name()
                .and_then(|s| s.to_str())
                .and_then(|s| s.split('.').next())
                .and_then(|s| s.parse::<u32>().ok())
                .unwrap_or(0);
            if best.as_ref().is_none_or(|(v, _)| ver > *v) {
                best = Some((ver, rc));
            }
        }
    }
    best.map(|(_, p)| p)
}

fn main() {
    println!("cargo:rerun-if-changed=assets/claude-hud.ico");
    println!("cargo:rerun-if-changed=assets/claude-hud.rc");
    println!("cargo:rerun-if-changed=build.rs");

    let manifest = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let assets = manifest.join("assets");
    let out_res = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR")).join("claude-hud.res");

    let Some(rc) = find_rc() else {
        println!("cargo:warning=rc.exe not found; exe icon resource skipped (falls back to default icon)");
        return;
    };
    let status = Command::new(&rc)
        .arg("/nologo")
        .arg("/fo")
        .arg(&out_res)
        .arg("claude-hud.rc")
        .current_dir(&assets)
        .status();
    match status {
        Ok(s) if s.success() => {
            println!("cargo:rustc-link-arg-bins={}", out_res.display());
        }
        other => {
            println!("cargo:warning=rc.exe failed ({other:?}); exe icon resource skipped");
        }
    }
}
