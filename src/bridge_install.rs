//! 安装 / 卸载两个桥接（DeepSeek Harness 与 Hermes）。
//!
//! 桥接源码以 `include_bytes!` 嵌进 exe（方案 dsh §7 / hermes §5.1），安装时解出：
//!
//! - **dsh**：复制到 `%APPDATA%\claude-hud\dsh-bridge`，改 profile 的 `package.json`
//!   （`dependencies` 里的 `link:` + `dsh.profile.bundles`），再复制到
//!   `node_modules\dsh-hud-bridge`。不改 profile 的其他内容，改前留 `.claude-hud.bak`。
//! - **Hermes**：先把文件写到 Windows 临时目录，再由 `wsl.exe` 复制进
//!   `~/.hermes/plugins/hermes-hud-bridge` 并 `hermes plugins enable`。
//!   网关会热加载插件（2026-11-30 实测），通常不必重启。
//!
//! 两条命令都是幂等的；失败时返回**原文错误**，由 `main.rs` 弹框并 `exit(1)`。

use std::fs;
use std::path::Path;
use std::process::Command;

use serde_json::{json, Value};

/// dsh 桥接需要解出的文件（相对路径 → 内容）。
const DSH_FILES: &[(&str, &[u8])] = &[
    (
        "package.json",
        include_bytes!("../dsh-bridge/package.json"),
    ),
    (
        "cordis.patch.yml",
        include_bytes!("../dsh-bridge/cordis.patch.yml"),
    ),
    ("src/host.js", include_bytes!("../dsh-bridge/src/host.js")),
];

/// Hermes 桥接需要解出的文件。`config.json` 在安装时按真实路径生成，不在列表里。
const HERMES_FILES: &[(&str, &[u8])] = &[
    ("plugin.yaml", include_bytes!("../hermes-bridge/plugin.yaml")),
    ("__init__.py", include_bytes!("../hermes-bridge/__init__.py")),
    ("bridge.py", include_bytes!("../hermes-bridge/bridge.py")),
];

const HERMES_PLUGIN_NAME: &str = "hermes-hud-bridge";

// ---- 通用 ---------------------------------------------------------------------

fn write_files(base: &Path, files: &[(&str, &[u8])]) -> Result<(), String> {
    for (rel, bytes) in files {
        let path = base.join(rel);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("创建 {} 失败：{e}", parent.display()))?;
        }
        fs::write(&path, bytes).map_err(|e| format!("写入 {} 失败：{e}", path.display()))?;
    }
    Ok(())
}

/// Windows 路径 → WSL 路径（`C:\x` → `/mnt/c/x`）。只处理盘符路径。
pub fn wsl_path(path: &Path) -> Option<String> {
    let text = path.to_string_lossy().replace('\\', "/");
    let bytes = text.as_bytes();
    if bytes.len() < 2 || bytes[1] != b':' {
        return None;
    }
    let drive = (bytes[0] as char).to_ascii_lowercase();
    if !drive.is_ascii_alphabetic() {
        return None;
    }
    // `C:relative` 是"该盘当前目录"，不是根目录 —— 直接拼会得到 `/mnt/crelative`。
    if bytes.get(2) != Some(&b'/') {
        return None;
    }
    Some(format!("/mnt/{drive}{}", &text[2..]))
}

/// 删除状态目录里属于某个 provider 的文件（只删自己的）。
pub fn delete_provider_state_files(sessions_dir: &Path, provider: &str) -> Result<usize, String> {
    let entries = match fs::read_dir(sessions_dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(0),
        Err(e) => return Err(format!("读取 {} 失败：{e}", sessions_dir.display())),
    };
    let mut removed = 0;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|x| x.to_str()) != Some("json") {
            continue;
        }
        let Ok(text) = fs::read_to_string(&path) else {
            continue;
        };
        let Ok(value) = serde_json::from_str::<Value>(&text) else {
            continue;
        };
        if value.get("provider").and_then(|v| v.as_str()) == Some(provider)
            && fs::remove_file(&path).is_ok()
        {
            // 只有真的删掉了才计数：卸载提示里的 N 不能把失败算进去。
            removed += 1;
        }
    }
    Ok(removed)
}

// ---- dsh ----------------------------------------------------------------------

fn dsh_link(app_dir: &Path) -> String {
    // dsh 的 `dependencies` 用 `link:` 前缀表示本地目录（`install-spec.js` 的
    // `kind: 'path'`）。少这个前缀会被当成版本号 / 包名解析，启动即失败。
    format!(
        "link:{}",
        app_dir
            .join("dsh-bridge")
            .to_string_lossy()
            .replace('\\', "/")
    )
}

/// 在 profile 的 package.json 里登记桥接（幂等）。返回是否有改动。
pub fn apply_dsh_profile(value: &mut Value, link: &str) -> Result<bool, String> {
    let obj = value
        .as_object_mut()
        .ok_or_else(|| "profile 的 package.json 不是 JSON 对象".to_string())?;
    let mut changed = false;

    let deps = obj
        .entry("dependencies")
        .or_insert_with(|| json!({}))
        .as_object_mut()
        .ok_or_else(|| "profile 的 package.json 里 `dependencies` 不是对象".to_string())?;
    if deps.get("dsh-hud-bridge").and_then(|v| v.as_str()) != Some(link) {
        deps.insert("dsh-hud-bridge".into(), json!(link));
        changed = true;
    }

    let dsh = obj
        .entry("dsh")
        .or_insert_with(|| json!({}))
        .as_object_mut()
        .ok_or_else(|| "profile 的 package.json 里 `dsh` 不是对象".to_string())?;
    let profile = dsh
        .entry("profile")
        .or_insert_with(|| json!({}))
        .as_object_mut()
        .ok_or_else(|| "profile 的 package.json 里 `dsh.profile` 不是对象".to_string())?;
    let bundles = profile
        .entry("bundles")
        .or_insert_with(|| json!([]))
        .as_array_mut()
        .ok_or_else(|| "profile 的 package.json 里 `dsh.profile.bundles` 不是数组".to_string())?;
    if !bundles.iter().any(|v| v.as_str() == Some("dsh-hud-bridge")) {
        bundles.push(json!("dsh-hud-bridge"));
        changed = true;
    }
    Ok(changed)
}

/// 从 profile 的 package.json 摘掉桥接（幂等）。返回是否有改动。
pub fn remove_dsh_profile(value: &mut Value) -> Result<bool, String> {
    let Some(obj) = value.as_object_mut() else {
        return Err("profile 的 package.json 不是 JSON 对象".to_string());
    };
    let mut changed = false;
    if let Some(deps) = obj.get_mut("dependencies").and_then(|v| v.as_object_mut()) {
        if deps.remove("dsh-hud-bridge").is_some() {
            changed = true;
        }
    }
    if let Some(bundles) = obj
        .get_mut("dsh")
        .and_then(|v| v.get_mut("profile"))
        .and_then(|v| v.get_mut("bundles"))
        .and_then(|v| v.as_array_mut())
    {
        let before = bundles.len();
        bundles.retain(|v| v.as_str() != Some("dsh-hud-bridge"));
        changed |= bundles.len() != before;
    }
    Ok(changed)
}

/// 安装 dsh 桥接。`app_dir` = `%APPDATA%\claude-hud`，`home` = `%USERPROFILE%`。
pub fn install_dsh(app_dir: &Path, home: &Path) -> Result<String, String> {
    let bridge_dir = app_dir.join("dsh-bridge");
    fs::create_dir_all(&bridge_dir)
        .map_err(|e| format!("创建 {} 失败：{e}", bridge_dir.display()))?;
    write_files(&bridge_dir, DSH_FILES)?;

    let profile = home.join(".dsh").join("profiles").join("desktop");
    let pkg_path = profile.join("package.json");
    if !pkg_path.exists() {
        return Ok(format!(
            "已解出桥接文件：\n{}\n\n未检测到 DeepSeek Harness 的 desktop profile（{}）。\n启动 dsh 后再运行一次本命令即可接入。",
            bridge_dir.display(),
            pkg_path.display()
        ));
    }

    let original = fs::read(&pkg_path)
        .map_err(|e| format!("读取 {} 失败：{e}", pkg_path.display()))?;
    let mut value: Value = serde_json::from_slice(&original)
        .map_err(|e| format!("{} 不是合法 JSON，未做任何修改：{e}", pkg_path.display()))?;
    let link = dsh_link(app_dir);
    let changed = apply_dsh_profile(&mut value, &link)?;
    if changed {
        fs::write(
            pkg_path.with_file_name("package.json.claude-hud.bak"),
            &original,
        )
        .map_err(|e| format!("备份 package.json 失败：{e}"))?;
        let pretty = serde_json::to_string_pretty(&value)
            .map_err(|e| format!("序列化 package.json 失败：{e}"))?;
        fs::write(&pkg_path, pretty)
            .map_err(|e| format!("写入 {} 失败：{e}", pkg_path.display()))?;
    }

    let node_pkg = profile.join("node_modules").join("dsh-hud-bridge");
    write_files(&node_pkg, DSH_FILES)?;

    Ok(format!(
        "DeepSeek Harness 桥接已安装。\n\n桥接目录：{}\nprofile：{}\n\n重启 DeepSeek Harness 后生效。",
        bridge_dir.display(),
        pkg_path.display()
    ))
}

/// 卸载 dsh 桥接。
pub fn uninstall_dsh(app_dir: &Path, home: &Path, sessions_dir: &Path) -> Result<String, String> {
    let profile = home.join(".dsh").join("profiles").join("desktop");
    let pkg_path = profile.join("package.json");
    let mut note = String::new();
    if pkg_path.exists() {
        let original = fs::read(&pkg_path)
            .map_err(|e| format!("读取 {} 失败：{e}", pkg_path.display()))?;
        match serde_json::from_slice::<Value>(&original) {
            // 合法但不是对象（例如 `[]`）：按"没有可摘除的内容"处理，继续清理 ——
            // 一个坏 profile 不许把桥接目录与状态文件留在盘上。
            Ok(mut value) => match remove_dsh_profile(&mut value) {
                Ok(true) => {
                    let pretty = serde_json::to_string_pretty(&value)
                        .map_err(|e| format!("序列化 package.json 失败：{e}"))?;
                    fs::write(&pkg_path, pretty)
                        .map_err(|e| format!("写入 {} 失败：{e}", pkg_path.display()))?;
                }
                Ok(false) => {}
                Err(e) => {
                    note = format!("\n注意：profile 未改动（{e}），其余清理已完成。");
                }
            },
            Err(e) => note = format!("\n注意：{} 不是合法 JSON，profile 未改动（{e}）。", pkg_path.display()),
        }
    }
    let _ = fs::remove_dir_all(profile.join("node_modules").join("dsh-hud-bridge"));
    let _ = fs::remove_dir_all(app_dir.join("dsh-bridge"));
    let removed = delete_provider_state_files(sessions_dir, crate::state::PROVIDER_DSH)?;
    let _ = fs::remove_file(sessions_dir.parent().unwrap_or(sessions_dir).join("dsh-bridge.json"));
    let _ = fs::remove_file(sessions_dir.parent().unwrap_or(sessions_dir).join("dsh-bridge.log"));

    Ok(format!(
        "DeepSeek Harness 桥接已卸载（清掉 {removed} 个状态文件）。\n\n重启 DeepSeek Harness 后生效。{note}"
    ))
}

// ---- Hermes -------------------------------------------------------------------

fn shell_quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', r"'\''"))
}

/// 合并桥接的 `config.json`：把 `sessions_dir` 换成当前挂件的位置，**其它键原样保留**。
///
/// 旧版安装器"文件已存在就跳过"，于是挂件换过位置（或改过 AppData 重定向）之后，
/// 重装仍然指着老路径，桥接会把行写到一个没人读的目录 —— 而且不报错。用户手写的
/// `hidden_platforms` 必须留着，所以是**合并**而不是覆盖。
///
/// 读不懂的旧文件（非法 JSON、不是对象）按空表处理；调用方在 shell 里先把旧文件
/// 备份成 `config.json.bak`，丢掉的只可能是本来就没法用的内容。
fn merge_hermes_config(existing: Option<&str>, sessions_dir: &str) -> String {
    let mut map = existing
        .and_then(|text| serde_json::from_str::<Value>(text).ok())
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default();
    map.insert("sessions_dir".to_string(), Value::String(sessions_dir.to_string()));
    serde_json::to_string_pretty(&Value::Object(map)).expect("JSON 对象总能序列化")
}

/// 安装 Hermes 桥接：写暂存目录，再交给 WSL 内的 bash。
pub fn install_hermes(sessions_dir: &Path) -> Result<String, String> {
    let staging = std::env::temp_dir().join("claude-hud-hermes-bridge");
    fs::create_dir_all(&staging)
        .map_err(|e| format!("创建暂存目录失败：{e}"))?;
    write_files(&staging, HERMES_FILES)?;

    let sessions_wsl = wsl_path(sessions_dir)
        .ok_or_else(|| format!("无法把 {} 转成 WSL 路径", sessions_dir.display()))?;
    let staging_wsl = wsl_path(&staging)
        .ok_or_else(|| format!("无法把 {} 转成 WSL 路径", staging.display()))?;
    // 重装时只更新 `sessions_dir`，用户写在 config.json 里的其它键（hidden_platforms 等）保留。
    let existing = run_wsl(&format!(
        "cat \"$HOME/.hermes/plugins/{HERMES_PLUGIN_NAME}/config.json\" 2>/dev/null || true"
    ))
    .unwrap_or_default();
    let existing = existing.trim();
    fs::write(
        staging.join("config.json"),
        merge_hermes_config(
            if existing.is_empty() { None } else { Some(existing) },
            &sessions_wsl,
        ),
    )
    .map_err(|e| format!("写入暂存 config.json 失败：{e}"))?;

    let script = format!(
        r#"set -e
if [ ! -d "$HOME/.hermes/hermes-agent" ]; then echo "NO_HERMES"; exit 3; fi
dest="$HOME/.hermes/plugins/{name}"
mkdir -p "$dest"
cp -f {staging}/plugin.yaml {staging}/__init__.py {staging}/bridge.py "$dest/"
if [ -f "$dest/config.json" ]; then cp -f "$dest/config.json" "$dest/config.json.bak"; fi
cp -f {staging}/config.json "$dest/config.json"
HB="$HOME/.local/bin/hermes"
[ -x "$HB" ] || HB="$(command -v hermes || true)"
if [ -z "$HB" ]; then echo "NO_HERMES_CLI"; exit 4; fi
"$HB" plugins enable {name} --no-allow-tool-override >/dev/null 2>&1 || "$HB" plugins enable {name}
echo "OK:$dest""#,
        name = HERMES_PLUGIN_NAME,
        staging = shell_quote(&staging_wsl),
    );

    run_wsl(&script).map(|out| {
        format!(
            "Hermes 桥接已安装到 WSL。\n\n{}\n\n首次安装会被网关热加载，立即生效。\
             升级桥接代码时网关不会重新导入模块，需要重启一次网关\
             （sudo hermes gateway restart --system）。",
            out.trim()
        )
    })
}

pub fn uninstall_hermes(sessions_dir: &Path) -> Result<String, String> {
    let sessions_wsl = wsl_path(sessions_dir)
        .ok_or_else(|| format!("无法把 {} 转成 WSL 路径", sessions_dir.display()))?;
    // 路径以 **Python 字面量**（JSON 字符串）传进 heredoc，而不是 shell 转义后再拼进
    // Python 源码：Windows 用户名含 `'` 时后者会直接 SyntaxError。
    let sessions_literal = serde_json::to_string(&sessions_wsl)
        .map_err(|e| format!("序列化路径失败：{e}"))?;
    let script = format!(
        r#"set -e
if [ ! -d "$HOME/.hermes/hermes-agent" ]; then echo "NO_HERMES"; exit 3; fi
HB="$HOME/.local/bin/hermes"
[ -x "$HB" ] || HB="$(command -v hermes || true)"
if [ -n "$HB" ]; then "$HB" plugins disable {name} >/dev/null 2>&1 || true; fi
rm -rf "$HOME/.hermes/plugins/{name}"
python3 - <<'PY'
import glob, json, os
d = {sessions}
for f in glob.glob(os.path.join(d, '*.json')):
    try:
        data = json.load(open(f, encoding='utf-8'))
    except Exception:
        continue
    if not isinstance(data, dict):
        continue
    if data.get('provider') == 'hermes':
        try:
            os.remove(f)
        except OSError:
            pass
root = os.path.dirname(d)
for name in ('hermes-bridge.json', 'hermes-bridge.log', 'hermes-bridge.log.1'):
    p = os.path.join(root, name)
    if os.path.exists(p):
        os.remove(p)
PY
echo "OK""#,
        name = HERMES_PLUGIN_NAME,
        sessions = sessions_literal,
    );
    run_wsl(&script).map(|_| "Hermes 桥接已卸载（插件目录、状态文件与心跳已清）。".to_string())
}

fn run_wsl(script: &str) -> Result<String, String> {
    let output = Command::new("wsl.exe")
        .arg("-e")
        .arg("bash")
        .arg("-lc")
        .arg(script)
        .output()
        .map_err(|e| format!("无法启动 wsl.exe：{e}\n\n本命令需要 Windows Subsystem for Linux。"))?;
    let stdout = String::from_utf8_lossy(&output.stdout).to_string();
    let stderr = String::from_utf8_lossy(&output.stderr).to_string();
    if output.status.success() {
        return Ok(stdout);
    }
    if stdout.contains("NO_HERMES") || stderr.contains("NO_HERMES") {
        return Err("未检测到 Hermes（WSL 里没有 ~/.hermes/hermes-agent）。".to_string());
    }
    Err(format!(
        "WSL 命令失败（退出码 {:?}）：\n{}{}",
        output.status.code(),
        stdout.trim(),
        stderr.trim()
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::testtmp::TempDir;

    #[test]
    fn wsl_paths_are_drive_letter_mapped() {
        assert_eq!(
            wsl_path(Path::new(r"C:\Users\m\AppData\Roaming\claude-hud\sessions")).as_deref(),
            Some("/mnt/c/Users/m/AppData/Roaming/claude-hud/sessions")
        );
        assert_eq!(wsl_path(Path::new(r"D:\work")).as_deref(), Some("/mnt/d/work"));
        assert_eq!(wsl_path(Path::new(r"relative\dir")), None);
        // `C:relative` 是"该盘当前目录"，不是根目录；拼成 /mnt/crelative 会写错地方。
        assert_eq!(wsl_path(Path::new("C:relative")), None);
    }

    #[test]
    fn reinstall_updates_sessions_dir_and_keeps_user_keys() {
        let existing = r#"{
            "sessions_dir": "/mnt/c/Users/old/AppData/Roaming/claude-hud/sessions",
            "hidden_platforms": ["feishu", "telegram"]
        }"#;
        let merged: Value =
            serde_json::from_str(&merge_hermes_config(Some(existing), "/mnt/d/new/sessions")).unwrap();
        assert_eq!(merged["sessions_dir"], "/mnt/d/new/sessions");
        assert_eq!(
            merged["hidden_platforms"],
            json!(["feishu", "telegram"]),
            "用户写在 config.json 里的键不许丢"
        );
    }

    #[test]
    fn a_broken_or_absent_old_config_still_yields_a_valid_one() {
        let merged: Value =
            serde_json::from_str(&merge_hermes_config(Some("not json"), "/mnt/d/new/sessions")).unwrap();
        assert_eq!(merged["sessions_dir"], "/mnt/d/new/sessions");
        assert_eq!(merged.as_object().unwrap().len(), 1);

        // 合法但不是对象：同样按空表处理，不能把数组塞回对象里。
        let merged: Value =
            serde_json::from_str(&merge_hermes_config(Some("[1,2,3]"), "/mnt/d/new/sessions")).unwrap();
        assert_eq!(merged["sessions_dir"], "/mnt/d/new/sessions");

        let merged: Value = serde_json::from_str(&merge_hermes_config(None, "/mnt/d/new/sessions")).unwrap();
        assert_eq!(merged["sessions_dir"], "/mnt/d/new/sessions");
    }

    #[test]
    fn dsh_profile_patch_is_idempotent_and_reversible() {
        let mut v = json!({
            "name": "p",
            "dependencies": {"other": "1.0"},
            "dsh": {"profile": {"bundles": ["base"]}}
        });
        assert!(apply_dsh_profile(&mut v, "link:C:/x").unwrap());
        assert!(!apply_dsh_profile(&mut v, "link:C:/x").unwrap(), "第二次不应再改");
        assert_eq!(v["dependencies"]["dsh-hud-bridge"], "link:C:/x");
        assert_eq!(v["dsh"]["profile"]["bundles"], json!(["base", "dsh-hud-bridge"]));
        assert_eq!(v["dependencies"]["other"], "1.0", "别的依赖不许动");

        assert!(remove_dsh_profile(&mut v).unwrap());
        assert!(!remove_dsh_profile(&mut v).unwrap());
        assert!(v["dependencies"].get("dsh-hud-bridge").is_none());
        assert_eq!(v["dsh"]["profile"]["bundles"], json!(["base"]));
    }

    #[test]
    fn dsh_profile_patch_refuses_broken_shapes() {
        let mut v = json!({"dependencies": "nope"});
        assert!(apply_dsh_profile(&mut v, "link:x").is_err());
        let mut v = json!(["not", "an", "object"]);
        assert!(apply_dsh_profile(&mut v, "link:x").is_err());
    }

    #[test]
    fn dsh_install_writes_files_and_patches_a_real_profile() {
        let d = TempDir::new("bridgeinstall", "dsh");
        let app = d.join("AppData").join("claude-hud");
        let home = d.join("home");
        let profile = home.join(".dsh").join("profiles").join("desktop");
        fs::create_dir_all(&profile).unwrap();
        fs::write(
            profile.join("package.json"),
            r#"{"name":"p","dependencies":{},"dsh":{"profile":{"bundles":[]}}}"#,
        )
        .unwrap();

        let msg = install_dsh(&app, &home).unwrap();
        assert!(msg.contains("已安装"), "{msg}");
        assert!(app.join("dsh-bridge").join("src").join("host.js").exists());
        assert!(profile.join("node_modules").join("dsh-hud-bridge").join("package.json").exists());
        let patched: Value =
            serde_json::from_str(&fs::read_to_string(profile.join("package.json")).unwrap()).unwrap();
        assert_eq!(
            patched["dependencies"]["dsh-hud-bridge"],
            json!(dsh_link(&app))
        );
        assert!(
            patched["dependencies"]["dsh-hud-bridge"]
                .as_str()
                .unwrap()
                .starts_with("link:"),
            "dsh 的本地依赖必须带 `link:` 前缀"
        );
        assert!(profile.join("package.json.claude-hud.bak").exists());

        // 幂等：第二次不再产生新备份（内容没变），也不重复加 bundle。
        install_dsh(&app, &home).unwrap();
        let again: Value =
            serde_json::from_str(&fs::read_to_string(profile.join("package.json")).unwrap()).unwrap();
        assert_eq!(again["dsh"]["profile"]["bundles"], json!(["dsh-hud-bridge"]));
    }

    #[test]
    fn dsh_install_without_a_profile_only_extracts_files() {
        let d = TempDir::new("bridgeinstall", "nodsh");
        let app = d.join("AppData").join("claude-hud");
        let home = d.join("home");
        let msg = install_dsh(&app, &home).unwrap();
        assert!(msg.contains("未检测到"), "{msg}");
        assert!(app.join("dsh-bridge").join("package.json").exists());
    }

    #[test]
    fn uninstall_removes_only_our_own_state_files() {
        let d = TempDir::new("bridgeinstall", "uninstall");
        let app = d.join("AppData").join("claude-hud");
        let home = d.join("home");
        let sessions = app.join("sessions");
        fs::create_dir_all(&sessions).unwrap();
        fs::write(
            sessions.join("session-1.json"),
            r#"{"session_id":"session-1","provider":"dsh"}"#,
        )
        .unwrap();
        fs::write(
            sessions.join("claude-1.json"),
            r#"{"session_id":"claude-1"}"#,
        )
        .unwrap();
        let profile = home.join(".dsh").join("profiles").join("desktop");
        fs::create_dir_all(&profile).unwrap();
        fs::write(
            profile.join("package.json"),
            r#"{"dependencies":{"dsh-hud-bridge":"link:x"},"dsh":{"profile":{"bundles":["dsh-hud-bridge"]}}}"#,
        )
        .unwrap();

        uninstall_dsh(&app, &home, &sessions).unwrap();
        assert!(!sessions.join("session-1.json").exists(), "dsh 状态文件要删");
        assert!(sessions.join("claude-1.json").exists(), "Claude 状态文件绝不能删");
        let now: Value =
            serde_json::from_str(&fs::read_to_string(profile.join("package.json")).unwrap()).unwrap();
        assert!(now["dependencies"].get("dsh-hud-bridge").is_none());
        assert_eq!(now["dsh"]["profile"]["bundles"], json!([]));
    }

    /// 合法的非对象 JSON（例如 `[]`）不许中断卸载：桥接目录与状态文件都要清掉。
    #[test]
    fn uninstall_dsh_still_cleans_when_the_profile_is_not_an_object() {
        let d = TempDir::new("bridgeinstall", "nonobj");
        let app = d.join("AppData").join("claude-hud");
        let home = d.join("home");
        let sessions = app.join("sessions");
        fs::create_dir_all(&sessions).unwrap();
        fs::write(
            sessions.join("session-1.json"),
            r#"{"session_id":"session-1","provider":"dsh"}"#,
        )
        .unwrap();
        let bridge_dir = app.join("dsh-bridge");
        fs::create_dir_all(&bridge_dir).unwrap();
        let profile = home.join(".dsh").join("profiles").join("desktop");
        fs::create_dir_all(&profile).unwrap();
        fs::write(profile.join("package.json"), "[]").unwrap();

        let msg = uninstall_dsh(&app, &home, &sessions).unwrap();
        assert!(msg.contains("profile 未改动"), "{msg}");
        assert!(!bridge_dir.exists(), "桥接目录必须清掉");
        assert!(!sessions.join("session-1.json").exists(), "dsh 状态文件必须清掉");
    }

    #[cfg(windows)]
    #[test]
    fn delete_provider_state_files_counts_only_successful_deletions() {
        let d = TempDir::new("bridgeinstall", "locked");
        let sessions = d.join("sessions");
        fs::create_dir_all(&sessions).unwrap();
        let path = sessions.join("locked.json");
        fs::write(
            &path,
            r#"{"session_id":"locked","provider":"dsh"}"#,
        )
        .unwrap();
        // 用一个**不带删除共享**的句柄占住文件：`remove_file` 必然失败（Windows 共享冲突）。
        // 只读属性在本机实测挡不住 `DeleteFileW`，不算可靠夹具。
        use std::os::windows::fs::OpenOptionsExt;
        let held = fs::OpenOptions::new()
            .read(true)
            .share_mode(1) // FILE_SHARE_READ only
            .open(&path)
            .unwrap();

        let removed = delete_provider_state_files(&sessions, "dsh").unwrap();
        assert_eq!(removed, 0, "删除失败不许计入");
        assert!(path.exists());

        drop(held);
    }

    #[test]
    fn shell_quote_escapes_single_quotes() {
        assert_eq!(shell_quote("a'b"), r"'a'\''b'");
    }

}
