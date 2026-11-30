//! 桥接心跳文件的判读：界面（`ui::bridge_alive`）与 `--doctor` 共用同一口径。
//!
//! 心跳由 dsh / Hermes 的桥接插件写，内容是
//! `{contract, version, pid, heartbeat_at, sessions}`（各自方案第 4.2 节）。
//! 挂件只认 `contract` 与 `heartbeat_at`：前者不对就整份不认，后者过旧就判「已退出」。
//!
//! **未来时间戳也是坏的**：`now - at` 为负时，`<= 90` 永远成立，一份被拨快的时钟写出的
//! 心跳会让桥接「永远活着」，界面再也不标已退出。两侧在同一台机器上（Windows 与 WSL
//! 共享时钟），正常只差写入与取时之间的几秒；超过 [`FUTURE_TOLERANCE_SECS`] 就按读不懂处理。

use serde_json::Value;
use std::path::Path;

/// 桥接心跳的契约版本（dsh / Hermes 相同）。
pub const CONTRACT: i64 = 1;

/// 心跳超过这么久没更新即判桥接不可用。
pub const STALE_SECS: i64 = 90;

/// 允许心跳时间戳比本机时钟快多少秒。取 5 分钟：既盖住取时与写盘的先后差，也不至于让
/// 一次时钟跳变把「已退出」推迟到看不出来。
pub const FUTURE_TOLERANCE_SECS: i64 = 300;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Heartbeat {
    /// 文件不存在。
    Missing,
    /// 文件在，但不是能读懂的 JSON 对象。
    Unreadable,
    /// `contract` 与挂件不一致；值原样带回，便于自检报出来。
    ContractMismatch(i64),
    /// 时间戳比本机时钟快出容差（秒）。
    FromTheFuture(i64),
    /// 距上次心跳的秒数（非负）。
    Age(i64),
}

/// 读一份心跳并按契约解释。`now` 由调用方给，测试用固定时钟。
pub fn inspect(path: &Path, now: i64) -> Heartbeat {
    let Ok(text) = std::fs::read_to_string(path) else {
        return Heartbeat::Missing;
    };
    let Ok(value) = serde_json::from_str::<Value>(&text) else {
        return Heartbeat::Unreadable;
    };
    if !value.is_object() {
        return Heartbeat::Unreadable;
    }
    match value.get("contract").and_then(|x| x.as_i64()) {
        Some(c) if c == CONTRACT => {}
        Some(c) => return Heartbeat::ContractMismatch(c),
        None => return Heartbeat::Unreadable,
    }
    let Some(at) = value.get("heartbeat_at").and_then(|x| x.as_i64()) else {
        return Heartbeat::Unreadable;
    };
    let age = now - at;
    if age < -FUTURE_TOLERANCE_SECS {
        return Heartbeat::FromTheFuture(-age);
    }
    // 容差内的"未来"按 0 秒处理：它只是取时先后，不是事实上的过期。
    Heartbeat::Age(age.max(0))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testtmp::TempDir;

    fn write(dir: &TempDir, body: &str) -> std::path::PathBuf {
        let path = dir.join("hermes-bridge.json");
        std::fs::write(&path, body).unwrap();
        path
    }

    fn heartbeat(at: i64) -> String {
        format!(r#"{{"contract":1,"version":"1.0.3","pid":1,"heartbeat_at":{at},"sessions":2}}"#)
    }

    #[test]
    fn a_fresh_heartbeat_has_an_age_inside_the_stale_window() {
        let dir = TempDir::new("hb", "fresh");
        let path = write(&dir, &heartbeat(1_000));
        assert_eq!(inspect(&path, 1_000), Heartbeat::Age(0));
        assert_eq!(inspect(&path, 1_090), Heartbeat::Age(90));
        assert_eq!(inspect(&path, 1_091), Heartbeat::Age(91), "91 秒即过期");
    }

    #[test]
    fn a_timestamp_in_the_future_is_rejected_instead_of_counting_as_alive() {
        let dir = TempDir::new("hb", "future");
        // 快 10 分钟：落在容差外，必须判坏 —— 否则 `now - at` 为负，永远"新鲜"。
        let path = write(&dir, &heartbeat(1_000 + 600));
        assert_eq!(inspect(&path, 1_000), Heartbeat::FromTheFuture(600));
        // 快 30 秒（取时/写盘的先后差）：按 0 秒处理，仍然算活。
        let path = write(&dir, &heartbeat(1_030));
        assert_eq!(inspect(&path, 1_000), Heartbeat::Age(0));
    }

    #[test]
    fn missing_broken_and_wrong_contract_are_all_unusable() {
        let dir = TempDir::new("hb", "bad");
        assert_eq!(
            inspect(&dir.join("absent.json"), 1_000),
            Heartbeat::Missing
        );
        let path = write(&dir, "not json");
        assert_eq!(inspect(&path, 1_000), Heartbeat::Unreadable);
        let path = write(&dir, "[1,2,3]");
        assert_eq!(inspect(&path, 1_000), Heartbeat::Unreadable, "非对象也读不懂");
        let path = write(&dir, r#"{"contract":1}"#);
        assert_eq!(inspect(&path, 1_000), Heartbeat::Unreadable, "缺 heartbeat_at");
        let path = write(&dir, r#"{"contract":2,"heartbeat_at":1000}"#);
        assert_eq!(inspect(&path, 1_000), Heartbeat::ContractMismatch(2));
    }
}
