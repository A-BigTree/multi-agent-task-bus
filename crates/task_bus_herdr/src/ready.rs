//! 就绪判定：一条终端记录摆在这，决定这一轮能不能送正文——送、再等等、
//! 还是放弃。

use std::time::Duration;

use crate::proto::Failure;
use crate::record::Record;

/// 一轮判定的结果。
#[derive(Debug)]
pub enum Decision {
    /// 终端闲着，正文可以送进去。
    Send,
    /// 前台还在干活，这一轮不送，下一轮再看。
    Wait,
    /// 别等了：终端没了，或者卡在要人处理的状态。带原因。
    Stop(Failure),
}

/// 轮询间隔的环境变量。
const POLL_ENV: &str = "BUS_HERDR_POLL_MS";

/// 缺省的轮询间隔：250 毫秒。
const DEFAULT_POLL_MS: u64 = 250;

/// 就绪上限的环境变量。
const TIMEOUT_ENV: &str = "BUS_HERDR_READY_TIMEOUT_MS";

/// 判一条记录：不在了是 `Stop(gone)`；前台 `working` 是 `Wait`；
/// `blocked` 是 `Stop(blocked)`；其余（闲着、没报状态）都是 `Send`。
pub fn decide(record: &Record) -> Decision {
    if !record.live() {
        return Decision::Stop(Failure::new(
            "gone",
            format!(
                "{} 已经不在了（{}）",
                record.address,
                record.reason.as_deref().unwrap_or("没有说明原因")
            ),
            "",
        ));
    }
    match record.word() {
        // 前台还在干活：这一轮先不送。
        Some("working") => Decision::Wait,
        Some("blocked") => {
            let kind = record
                .status
                .as_ref()
                .and_then(|status| status.kind.as_deref())
                .unwrap_or("未知");
            Decision::Stop(Failure::new(
                "blocked",
                format!("{} 正在等人处理（{}），送不进去", record.address, kind),
                format!("hc read {}", record.address),
            ))
        }
        // 没报状态、闲着，都当能送。
        _ => Decision::Send,
    }
}

/// 轮询间隔：环境变量 `BUS_HERDR_POLL_MS`（毫秒），解析失败或者小于 1
/// 都当缺省 250 毫秒。
pub fn poll() -> Duration {
    Duration::from_millis(
        std::env::var(POLL_ENV)
            .ok()
            .and_then(|text| text.parse::<u64>().ok())
            .filter(|ms| *ms >= 1)
            .unwrap_or(DEFAULT_POLL_MS),
    )
}

/// 就绪上限：环境变量 `BUS_HERDR_READY_TIMEOUT_MS`（毫秒），解析失败或
/// 者小于 1 都当 `default_ms`——调用方传设置里 `ready_timeout` 秒数换算
/// 的毫秒数。
pub fn timeout(default_ms: u64) -> Duration {
    Duration::from_millis(
        std::env::var(TIMEOUT_ENV)
            .ok()
            .and_then(|text| text.parse::<u64>().ok())
            .filter(|ms| *ms >= 1)
            .unwrap_or(default_ms),
    )
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use crate::proto::Failure;
    use crate::record::parse_record;

    use super::*;

    #[test]
    fn readiness_waits_for_work_and_refuses_the_blocked_and_the_dead() {
        let at = |state: &str, word: Option<&str>, kind: Option<&str>| {
            decide(&parse_record(&json!({"address": "t7", "state": state, "reason": if state == "live" { Value::Null } else { json!("exited") },
                "status": word.map(|w| json!({"state": w, "kind": kind}))})).unwrap())
        };
        assert!(matches!(at("live", None, None), Decision::Send));
        assert!(matches!(at("live", Some("idle"), None), Decision::Send));
        assert!(matches!(at("live", Some("working"), None), Decision::Wait));
        assert!(
            matches!(at("finished", Some("idle"), None), Decision::Stop(Failure { kind, .. }) if kind == "gone")
        );
        match at("live", Some("blocked"), Some("permission")) {
            Decision::Stop(f) => {
                assert!(f.kind == "blocked" && f.message.contains("等人") && f.hint == "hc read t7")
            }
            other => panic!("{other:?}"),
        }
    }
}
