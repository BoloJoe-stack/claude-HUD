//! 运行中会话的**实时名字**：Claude Code 自带的会话注册表 `~/.claude/sessions/<pid>.json`。
//!
//! ## 为什么需要它（用户 2026-12-03 报）
//!
//! 「我现在在 VS Code 里改了会话名字，但是对应的 HUD 却没有改动。」
//!
//! 挂件此前的名字只来自**转录**里的 `custom-title` / `ai-title` / `firstPrompt`
//! （`poller::apply_title`）。但转录里的标题块**只在会话有活动时重写** —— 一个空闲
//! 会话被改名之后，转录可能一个字节都不动，挂件就永远看不见新名字。
//!
//! 而 Claude Code 的会话注册表是**实时**的：`~/.claude/sessions/<pid>.json` 里
//! `name` / `nameSource` / `nameSince` 在改名那一刻就更新（`nameSource == "user"`
//! 表示这是用户亲手起的名字，`"derived"` 是机器给的 `claude-xx` 之类）。
//!
//! ## 优先级
//!
//! **HUD 覆盖（`names.json`）> 注册表 user 名 > 转录标题 > 文件夹名。**
//! 用户 2026-12-03 明确裁定「HUD 上面改 ＞ 改会话名」：挂件里改过的名字，此后在
//! VS Code 里再改也不应该把它盖掉 —— 要恢复默认名，把 HUD 里的名字清空即可。
//!
//! ## 口径
//!
//! - **只认 `nameSource == "user"`**：`derived` 是 `claude-1f` 这类内部短名，画出来
//!   比文件夹名还难认；转录标题那边有更好的兜底。
//! - **同一个 `sessionId` 可能有多份文件**（重启 / 续接会换 pid）：取 `nameSince`
//!   （缺失时退回 `updatedAt`）**最新**的那份。
//! - 文件缺失 / 坏 JSON / 字段缺失一律**跳过**，不编名字 —— 与 `names::load_from`
//!   同一条规矩：读不到不等于有一个默认值。
//! - 名字本身复用 [`crate::names::normalize`]（trim + 上限），与 HUD 覆盖表同一把尺子。

use std::collections::HashMap;
use std::path::Path;

use crate::names;
use crate::view::Row;

/// `session_id → 名字`。只有 `nameSource == "user"` 的条目会进来。
pub type Registry = HashMap<String, String>;

/// 读一遍注册表目录。目录不存在 / 无权限时返回空表（不报错）。
pub fn load_from(dir: &Path) -> Registry {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Registry::new();
    };
    // 同 id 多份文件时留最新的：值里带上比较用的时间戳。
    let mut best: HashMap<String, (u64, String)> = HashMap::new();
    for entry in entries.filter_map(Result::ok) {
        let path = entry.path();
        if path.extension().and_then(|x| x.to_str()) != Some("json") {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        let Ok(v) = serde_json::from_str::<serde_json::Value>(&text) else {
            continue;
        };
        let Some(session_id) = v.get("sessionId").and_then(|x| x.as_str()) else {
            continue;
        };
        let session_id = session_id.trim();
        if session_id.is_empty() {
            continue;
        }
        // 机器起的名（`claude-1f`）不许盖掉转录标题：只收用户亲手起的。
        if v.get("nameSource").and_then(|x| x.as_str()) != Some("user") {
            continue;
        }
        let Some(name) = v
            .get("name")
            .and_then(|x| x.as_str())
            .and_then(names::normalize)
        else {
            continue;
        };
        let stamp = v
            .get("nameSince")
            .and_then(|x| x.as_u64())
            .or_else(|| v.get("updatedAt").and_then(|x| x.as_u64()))
            .unwrap_or(0);
        match best.get(session_id) {
            Some((prev, _)) if *prev >= stamp => {}
            _ => {
                best.insert(session_id.to_string(), (stamp, name));
            }
        }
    }
    best.into_iter()
        .map(|(k, (_, name))| (k, name))
        .collect()
}

/// 把注册表里的名字盖到行上。没有条目的行一个字都不动。
///
/// ⚠️ **必须在 `names::apply` 之前调用**：HUD 覆盖表优先级最高（用户 2026-12-03 裁定）。
pub fn apply(rows: &mut [Row], registry: &Registry) {
    for row in rows {
        if let Some(name) = registry.get(&row.session_id)
            && !name.is_empty()
        {
            row.name = name.clone();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    use crate::config::Config;
    use crate::state::SessionState;
    use crate::testtmp::TempDir;

    fn tempdir(tag: &str) -> TempDir {
        TempDir::new("registry", tag)
    }

    fn entry(session_id: &str, name: &str, source: &str, since: u64) -> String {
        format!(
            r#"{{"pid":1,"sessionId":"{session_id}","name":"{name}",
                 "nameSource":"{source}","nameSince":{since},"updatedAt":{since}}}"#
        )
    }

    #[test]
    fn user_named_sessions_are_read_and_derived_ones_are_ignored() {
        // 真机形态（2026-12-03）：改名过的会话 nameSource=user，没改名的是 derived。
        let d = tempdir("basic");
        fs::write(d.join("34916.json"), entry("s-user", "演示", "user", 100)).unwrap();
        fs::write(d.join("23768.json"), entry("s-derived", "claude-fc", "derived", 100)).unwrap();

        let reg = load_from(&d);
        assert_eq!(reg.get("s-user").map(String::as_str), Some("演示"));
        assert!(
            !reg.contains_key("s-derived"),
            "derived 是机器短名，不许盖掉转录标题：{reg:?}"
        );
    }

    #[test]
    fn the_newest_entry_wins_when_one_session_has_several_pids() {
        // 重启 / 续接会留下多份文件、同一个 sessionId。取 nameSince 最新那份。
        let d = tempdir("newest");
        fs::write(d.join("111.json"), entry("s1", "旧名字", "user", 100)).unwrap();
        fs::write(d.join("222.json"), entry("s1", "新名字", "user", 200)).unwrap();
        assert_eq!(load_from(&d).get("s1").map(String::as_str), Some("新名字"));
    }

    #[test]
    fn missing_or_broken_files_are_skipped_not_fatal() {
        let d = tempdir("broken");
        fs::write(d.join("bad.json"), b"{ not json").unwrap();
        fs::write(d.join("note.txt"), entry("s1", "不该读", "user", 1)).unwrap();
        fs::write(d.join("nosid.json"), r#"{"name":"没有 id","nameSource":"user"}"#).unwrap();
        fs::write(d.join("noname.json"), r#"{"sessionId":"s2","nameSource":"user"}"#).unwrap();
        fs::write(d.join("blank.json"), entry("s3", "   ", "user", 1)).unwrap();
        fs::write(d.join("ok.json"), entry("s4", "可用", "user", 1)).unwrap();

        let reg = load_from(&d);
        assert_eq!(reg.len(), 1, "只有 ok.json 该被收下：{reg:?}");
        assert_eq!(reg.get("s4").map(String::as_str), Some("可用"));
    }

    #[test]
    fn a_missing_directory_yields_an_empty_registry() {
        let d = tempdir("missing");
        assert!(load_from(&d.join("does-not-exist")).is_empty());
    }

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
    fn apply_overrides_only_the_sessions_present_in_the_registry() {
        let mut rows = vec![row("s1", "转录里的名字"), row("s2", "另一个")];
        let reg = Registry::from([("s1".to_string(), "注册表里的名字".to_string())]);
        apply(&mut rows, &reg);
        assert_eq!(rows[0].name, "注册表里的名字");
        assert_eq!(rows[1].name, "另一个", "没有条目的行不许动");
    }

    /// 用户 2026-12-03 的裁定：**HUD 上面改 ＞ 改会话名**。
    /// 注册表**先**应用、`names.json` 覆盖**后**应用，最终以 HUD 的为准。
    #[test]
    fn the_hud_override_still_wins_over_the_registry() {
        let mut rows = vec![row("s1", "转录里的名字")];
        let reg = Registry::from([("s1".to_string(), "会话名".to_string())]);
        apply(&mut rows, &reg);
        let mut hud = names::Names::new();
        hud.insert("s1".into(), "HUD 里改的".into());
        names::apply(&mut rows, &hud);
        assert_eq!(rows[0].name, "HUD 里改的");
    }
}
