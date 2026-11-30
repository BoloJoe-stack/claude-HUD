//! 会话名的本地覆盖（用户 2026-11-30："增加可以在 HUD 上面改会话名的功能"）。
//!
//! 只改**挂件自己的显示**：Claude Code 的 `/rename` 写的是转录里的 `custom-title`，
//! dsh / Hermes 的名字来自各自状态文件；挂件不写回任何上游，而是把覆盖名存在
//! `%APPDATA%\claude-hud\names.json`（`session_id → 名字`），渲染前应用。
//!
//! 为什么不写回状态文件：Ruling #6 —— 挂件不是状态文件的写者。一旦它写，就会和
//! hook / 桥接的原子写互相覆盖（状态文件每轮从磁盘重读，半新半旧会让状态判错）。
//!
//! 覆盖名为空串 = 删除该条覆盖，名字回到默认来源（转录标题 / 文件夹名）。

use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};

use crate::view::Row;

/// 名字上限（字符数，不是字节）。挂件按宽度截断显示，这里只防病态长串把 JSON 撑大。
pub const MAX_NAME_CHARS: usize = 60;

pub type Names = BTreeMap<String, String>;

/// 用户输入 → 可存的名字。空/全空白 = `None`（调用方删除覆盖）。
pub fn normalize(input: &str) -> Option<String> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return None;
    }
    Some(trimmed.chars().take(MAX_NAME_CHARS).collect())
}

/// 设置或删除一条覆盖（空输入 = 删除）。返回是否有变化。
pub fn set(names: &mut Names, session_id: &str, input: &str) -> bool {
    match normalize(input) {
        Some(name) => {
            let changed = names.get(session_id).map(String::as_str) != Some(name.as_str());
            names.insert(session_id.to_string(), name);
            changed
        }
        None => names.remove(session_id).is_some(),
    }
}

/// 把覆盖名应用到行上。只覆盖非空项；没有覆盖的行保持默认名字。
pub fn apply(rows: &mut [Row], names: &Names) {
    for row in rows {
        if let Some(name) = names.get(&row.session_id) {
            if !name.is_empty() {
                row.name = name.clone();
            }
        }
    }
}

fn file_for(dir: &Path) -> PathBuf {
    dir.join("names.json")
}

/// 读覆盖表。文件缺失 / 坏 JSON / 值不是字符串一律当空表 —— 这只是显示偏好，
/// 不许让它把挂件拖垮。
pub fn load_from(dir: &Path) -> Names {
    let Ok(text) = std::fs::read_to_string(file_for(dir)) else {
        return Names::new();
    };
    let Ok(value) = serde_json::from_str::<serde_json::Value>(&text) else {
        return Names::new();
    };
    let Some(map) = value.as_object() else {
        return Names::new();
    };
    map.iter()
        .filter_map(|(k, v)| {
            let v = v.as_str()?;
            let name = normalize(v)?;
            Some((k.clone(), name))
        })
        .collect()
}

/// 原子写（唯一临时名 + rename），与状态文件同一约定。
pub fn save_to(dir: &Path, names: &Names) -> io::Result<()> {
    std::fs::create_dir_all(dir)?;
    let target = file_for(dir);
    let mut tmp_name = target.file_name().unwrap_or_default().to_os_string();
    tmp_name.push(format!(
        ".{}.{:?}.tmp",
        std::process::id(),
        std::thread::current().id()
    ));
    let tmp = target.with_file_name(tmp_name);
    let json = serde_json::to_string_pretty(names).unwrap_or_else(|_| "{}".into());
    std::fs::write(&tmp, json)?;
    if let Err(e) = std::fs::rename(&tmp, &target) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::config::Config;
    use crate::state::SessionState;
    use crate::testtmp::TempDir;

    fn row(id: &str, name: &str) -> Row {
        let s = SessionState {
            session_id: id.into(),
            cwd: "D:\\work".into(),
            provider: None,
            context_tokens: None,
            context_limit: None,
            transcript_path: None,
            display_name: Some(name.into()),
            claude_pid: None,
            claude_start: None,
            nested: None,
            state: "working".into(),
            state_since: 1,
            last_event: "X".into(),
            last_event_at: 1,
            last_assistant_message: None,
            notification_message: None,
            transcript_offset: 0,
        };
        crate::view::build_rows(&[s], &Config::default(), 2)
            .pop()
            .unwrap()
    }

    #[test]
    fn blank_input_clears_the_override_and_plain_input_sets_it() {
        let mut names = Names::new();
        assert!(set(&mut names, "s1", "  新名字  "));
        assert_eq!(names.get("s1").map(String::as_str), Some("新名字"));
        assert!(set(&mut names, "s1", "   "));
        assert!(!names.contains_key("s1"));
    }

    #[test]
    fn names_are_capped_by_characters_not_bytes() {
        let long = "会".repeat(MAX_NAME_CHARS + 10);
        let n = normalize(&long).unwrap();
        assert_eq!(n.chars().count(), MAX_NAME_CHARS);
    }

    #[test]
    fn apply_overrides_only_the_sessions_with_an_entry() {
        let mut rows = vec![row("s1", "默认名"), row("s2", "另一个")];
        let mut names = Names::new();
        names.insert("s1".into(), "用户改的名".into());
        apply(&mut rows, &names);
        assert_eq!(rows[0].name, "用户改的名");
        assert_eq!(rows[1].name, "另一个", "没有覆盖的行不许动");
    }

    #[test]
    fn round_trips_and_ignores_bad_files() {
        let d = TempDir::new("names", "roundtrip");
        let mut names = Names::new();
        names.insert("s1".into(), "名字".into());
        save_to(&d, &names).unwrap();
        assert_eq!(load_from(&d), names);
        assert!(
            std::fs::read_dir(&d)
                .unwrap()
                .flatten()
                .all(|e| e.path().extension().and_then(|x| x.to_str()) != Some("tmp")),
            "不许留下 .tmp"
        );

        std::fs::write(d.join("names.json"), "{").unwrap();
        assert!(load_from(&d).is_empty(), "坏 JSON 当空表");
        std::fs::write(d.join("names.json"), r#"{"s1": 5, "s2": "ok"}"#).unwrap();
        let loaded = load_from(&d);
        assert_eq!(loaded.len(), 1, "非字符串值被丢弃：{loaded:?}");
        assert_eq!(loaded.get("s2").map(String::as_str), Some("ok"));
    }

    #[test]
    fn missing_file_yields_an_empty_map() {
        let d = TempDir::new("names", "missing");
        assert!(load_from(&d).is_empty());
    }

    #[test]
    fn a_row_without_a_name_gets_the_override_too() {
        // 默认名来自 cwd 末段时同样可以被覆盖（Hermes 的行就是这样）。
        let mut r = row("local-1", "x");
        r.name = "m".into();
        let mut names = Names::new();
        names.insert("local-1".into(), "章鱼哥".into());
        apply(std::slice::from_mut(&mut r), &names);
        assert_eq!(r.name, "章鱼哥");
    }
}
