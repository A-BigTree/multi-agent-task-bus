//! 盯梢器 [`Watcher`]：我们拉起的每个实例跟一个 `hc events` 子进程，
//! 终端没了（退出、被杀、被删）就往写任务发一条 `gone` 通知。`hc events`
//! 进程意外退出就按退避重连，重连后的首行快照自动兜住断联期间死掉的
//! 终端。
//!
//! 「unwatch 之后绝不发、一个实例最多发一次」靠 tasks 表认领：表里的
//! 槽位带一任 token，任务发 gone 前先把「还是自己这任」的槽位原子地
//! （同一把锁）摘掉才算赢——被 `unwatch` 或换防摘过的任务领不到资格，
//! 闭嘴收摊。认领和发送之间没有 await，abort 插不进来。

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::Value;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio::time::sleep;

use crate::hc::Hc;
use crate::proto::{GoneParams, Notification};

/// 重连退避起点的环境变量：第一次重试睡多少毫秒。
const RETRY_ENV: &str = "BUS_HERDR_EVENTS_RETRY_MS";
/// 没设 [`RETRY_ENV`]（或设得不合法）时的退避起点。
const RETRY_BASE_MS: u64 = 200;
/// 退避的天花板：每次翻倍，到这就不长了。
const RETRY_MAX_MS: u64 = 5000;

/// 盯梢器：可克隆（内部 `Arc`），插件状态里存一份就够——每个克隆的
/// drop 都会收摊全部盯梢任务，插件只在状态里放一份，drop 恰好发生一次。
#[derive(Clone)]
pub struct Watcher {
    inner: Arc<Inner>,
}

/// tasks 表里一个实例的槽位。token 圈住「现在是哪一任盯梢」：被换下的
/// 旧任务醒来时按 token 对不上号，既摘不掉新任务的槽位，也冒领不了
/// 发 gone 的资格。句柄给 `unwatch` 和收摊 abort 用。
struct Slot {
    token: u64,
    task: Option<JoinHandle<()>>,
}

/// 盯梢器的内部共享态。盯梢任务自己拿着 `Arc<Inner>`（发通知、认领、
/// 摘表都要用），所以任务收尾必须把自己从表里摘掉，不然「任务 ↔ 表」
/// 互相拉住，通知出口也跟着放不掉。
struct Inner {
    /// 实例编号 → 盯梢任务。
    tasks: Mutex<HashMap<String, Slot>>,
    /// 通知出口：编好的 JSON 行直接交给 lib.rs 的写任务（回复、register
    /// 走的同一根管）。
    notify: mpsc::UnboundedSender<String>,
    /// 发 token 的计数器，`watch` 每换一任加一。
    next_token: AtomicU64,
}

impl Watcher {
    /// 拿写通道的发送端造一个盯梢器。
    pub fn new(notify: mpsc::UnboundedSender<String>) -> Watcher {
        Watcher {
            inner: Arc::new(Inner {
                tasks: Mutex::new(HashMap::new()),
                notify,
                next_token: AtomicU64::new(0),
            }),
        }
    }

    /// 盯住一个实例的终端：先摘掉同实例的旧盯梢任务（abort），再起一个
    /// 新任务跟 `hc events`。认领（identify）来的终端不盯，调用方把关。
    pub fn watch(&self, hc: Hc, instance: String, address: String) {
        let token = self.inner.next_token.fetch_add(1, Ordering::Relaxed);
        let inner = Arc::clone(&self.inner);
        // 任务收尾要摘表，认领时按 token 认自己；spawn 完立刻把句柄补进
        // 表里——任务要读到 hc events 的快照才谈得上认领，而那至少是一
        // 次进程拉起的功夫，插表一定赶在前面。
        let task = tokio::spawn(watch_one(inner, hc, instance.clone(), address, token));
        let old = self.inner.tasks.lock().expect("盯梢任务表锁不上").insert(
            instance,
            Slot {
                token,
                task: Some(task),
            },
        );
        // 旧任务随 abort 收掉：任务在下一个 await 点被丢掉，手里的
        // `hc events` 子进程（kill_on_drop）一起被杀。
        if let Some(slot) = old
            && let Some(task) = slot.task
        {
            task.abort();
        }
    }

    /// 不再盯一个实例：先摘表再 abort。摘了表，任务从此领不到发 gone
    /// 的资格（主动停的不重复报）；abort 让它停下，`hc events` 子进程
    /// 随 kill_on_drop 一起被杀。
    pub fn unwatch(&self, instance: &str) {
        let slot = self
            .inner
            .tasks
            .lock()
            .expect("盯梢任务表锁不上")
            .remove(instance);
        if let Some(task) = slot.and_then(|slot| slot.task) {
            task.abort();
        }
    }
}

impl Drop for Watcher {
    fn drop(&mut self) {
        // 插件收摊：清表 + abort 全部盯梢任务。任务在下一个 await 点被
        // 丢掉，`hc events` 子进程随 kill_on_drop 收掉，不丢给 runtime。
        let mut tasks = self.inner.tasks.lock().expect("盯梢任务表锁不上");
        for (_, slot) in tasks.drain() {
            if let Some(task) = slot.task {
                task.abort();
            }
        }
    }
}

impl Inner {
    /// 认领「给这个实例发 gone」的资格：表里还是自己这一任（token 对上）
    /// 才摘表算赢；被 `unwatch` 或换防摘过就输了。认领和发送之间没有
    /// await，abort 插不进来——所以「赢了就发」绝不会被喊停打断，
    /// 「输了就闭嘴」绝不多说。
    fn claim(&self, instance: &str, token: u64) -> bool {
        let mut tasks = self.tasks.lock().expect("盯梢任务表锁不上");
        match tasks.get(instance) {
            Some(slot) if slot.token == token => {
                tasks.remove(instance);
                true
            }
            _ => false,
        }
    }

    /// 发一条 `gone` 通知：编成一行 JSON 交给写任务。写任务不在了就当
    /// 通知丢了，盯梢任务照常收摊。
    fn notify_gone(&self, instance: &str, reason: &str) {
        let notice = Notification {
            method: "gone".to_owned(),
            params: serde_json::to_value(GoneParams {
                instance: instance.to_owned(),
                reason: reason.to_owned(),
            })
            .expect("GoneParams 总能变成 JSON"),
        };
        let _ = self.notify.send(crate::proto::encode(&notice));
    }
}

/// 一个实例的盯梢任务：跟 `hc events` 的流，认出终端没了就认领、发
/// gone、收摊；流断了（进程意外退出）按退避重连。重连拿到首行快照就
/// 把退避复位——快照读到了，说明连接是好的；断联期间死掉的终端由新
/// 快照兜住补报。
async fn watch_one(inner: Arc<Inner>, hc: Hc, instance: String, address: String, token: u64) {
    let mut backoff = base_backoff_ms();
    loop {
        // 起 `hc events`：起不来（hc 不在之类）不算致命，按退避再来。
        let (child, stdout) = match hc.events(&address).await {
            Ok(pair) => pair,
            Err(failure) => {
                eprintln!(
                    "herdr：盯不住 {}（{}）：{}，{} 毫秒后再试",
                    address, failure.kind, failure.message, backoff
                );
                sleep(Duration::from_millis(backoff)).await;
                backoff = next_backoff_ms(backoff);
                continue;
            }
        };
        let mut lines = BufReader::new(stdout).lines();
        // 首行快照：目标不在里头、或不是 live，就是盯上之前就没了——
        // 补一条 gone（这一下也兜住断联期间死掉的终端）。
        match lines.next_line().await {
            Ok(Some(line)) => match read_snapshot(&line, &address) {
                Snapshot::Live => {
                    // 快照拿到了，连接是好的：退避复位。
                    backoff = base_backoff_ms();
                }
                Snapshot::Gone(reason) => {
                    finish_gone(&inner, &instance, token, &reason);
                    return;
                }
                // 首行不像快照：流形状不对，当断联按退避重连。
                Snapshot::Unreadable => {
                    drop(lines);
                    drop(child);
                    sleep(Duration::from_millis(backoff)).await;
                    backoff = next_backoff_ms(backoff);
                    continue;
                }
            },
            // 连快照都没打出来就断了：同样按退避重连。
            Ok(None) | Err(_) => {
                drop(lines);
                drop(child);
                sleep(Duration::from_millis(backoff)).await;
                backoff = next_backoff_ms(backoff);
                continue;
            }
        }
        // 流式阶段：只认目标终端的 finished / lost / removed 事实；
        // 流断了（hc events 进程退出）就从 while 里出来，按退避重连。
        while let Ok(Some(line)) = lines.next_line().await {
            if let Some(reason) = gone_in_event(&line, &address) {
                finish_gone(&inner, &instance, token, &reason);
                return;
            }
        }
        // 先收掉这一任的子进程再睡：abort 就算落在睡眠里也不留孤儿。
        drop(lines);
        drop(child);
        sleep(Duration::from_millis(backoff)).await;
        backoff = next_backoff_ms(backoff);
    }
}

/// 认领资格、发 gone、摘表，一次做完。领不到（被 unwatch 或换防）就
/// 什么都不发，任务自己收摊。
fn finish_gone(inner: &Inner, instance: &str, token: u64, reason: &str) {
    if inner.claim(instance, token) {
        inner.notify_gone(instance, reason);
    }
}

/// 退避起点（毫秒）：环境变量说了算，缺省、不合法、非正数都回到缺省。
fn base_backoff_ms() -> u64 {
    std::env::var(RETRY_ENV)
        .ok()
        .and_then(|raw| raw.trim().parse::<u64>().ok())
        .filter(|ms| *ms > 0)
        .unwrap_or(RETRY_BASE_MS)
}

/// 退避翻倍，封顶。
fn next_backoff_ms(current: u64) -> u64 {
    (current.saturating_mul(2)).min(RETRY_MAX_MS)
}

/// 首行快照的判读。
#[derive(Debug, Clone, PartialEq, Eq)]
enum Snapshot {
    /// 目标活着，接着流式。
    Live,
    /// 目标没了，带上要报的理由。
    Gone(String),
    /// 这行不像快照（解不出 terminals 数组）：流形状不对，当断联。
    Unreadable,
}

/// 判读首行快照：目标不在 `terminals` 里，或记录的 `state` 不是 `live`，
/// 都算没了——理由取记录里的 `reason`，没有就 `removed`。
fn read_snapshot(line: &str, address: &str) -> Snapshot {
    let Ok(value) = serde_json::from_str::<Value>(line) else {
        return Snapshot::Unreadable;
    };
    let Some(terminals) = value.get("terminals").and_then(Value::as_array) else {
        return Snapshot::Unreadable;
    };
    let Some(record) = terminals
        .iter()
        .find(|record| record.get("address").and_then(Value::as_str) == Some(address))
    else {
        return Snapshot::Gone("removed".to_owned());
    };
    if record.get("state").and_then(Value::as_str) == Some("live") {
        return Snapshot::Live;
    }
    Snapshot::Gone(
        record
            .get("reason")
            .and_then(Value::as_str)
            .filter(|reason| !reason.is_empty())
            .unwrap_or("removed")
            .to_owned(),
    )
}

/// 判读一条事件行：`method == "event"`、`params.terminal` 是目标、
/// `params.type` 是 finished / lost / removed 之一才算没了——理由取
/// `params.data.reason`，没有就用事件类型本身。其余事件（status、别家
/// 终端的）一律忽略，回 `None`。
fn gone_in_event(line: &str, address: &str) -> Option<String> {
    let value: Value = serde_json::from_str(line).ok()?;
    if value.get("method").and_then(Value::as_str) != Some("event") {
        return None;
    }
    let params = value.get("params")?;
    if params.get("terminal").and_then(Value::as_str) != Some(address) {
        return None;
    }
    let kind = params.get("type").and_then(Value::as_str)?;
    matches!(kind, "finished" | "lost" | "removed").then(|| {
        params
            .pointer("/data/reason")
            .and_then(Value::as_str)
            .filter(|reason| !reason.is_empty())
            .unwrap_or(kind)
            .to_owned()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshot_reports_missing_or_dead_targets_and_passes_live_ones() {
        let live =
            r#"{"seq": 3, "terminals": [{"address": "t2", "state": "live", "reason": null}]}"#;
        assert!(matches!(read_snapshot(live, "t2"), Snapshot::Live));
        // 目标不在里头：盯上之前就没了。
        assert_eq!(
            read_snapshot(r#"{"seq": 3, "terminals": []}"#, "t2"),
            Snapshot::Gone("removed".to_owned())
        );
        // 在里头但已结束：带上记录里的理由。
        let finished = r#"{"seq": 4, "terminals": [{"address": "t3", "state": "finished", "reason": "killed"}]}"#;
        assert_eq!(
            read_snapshot(finished, "t3"),
            Snapshot::Gone("killed".to_owned())
        );
        // 理由是 null 或空串：回到缺省。
        let bare =
            r#"{"seq": 5, "terminals": [{"address": "t4", "state": "finished", "reason": null}]}"#;
        assert_eq!(
            read_snapshot(bare, "t4"),
            Snapshot::Gone("removed".to_owned())
        );
        // 解不出 terminals 数组：形状不对。
        assert!(matches!(
            read_snapshot("not json", "t2"),
            Snapshot::Unreadable
        ));
        assert!(matches!(
            read_snapshot(r#"{"seq": 6}"#, "t2"),
            Snapshot::Unreadable
        ));
    }

    #[test]
    fn fatal_events_take_their_reason_and_other_lines_are_ignored() {
        let event =
            |body: &str| format!(r#"{{"jsonrpc": "2.0", "method": "event", "params": {body}}}"#);
        // finished 带 data.reason：原样上报。
        assert_eq!(
            gone_in_event(
                &event(r#"{"seq": 7, "type": "finished", "terminal": "t2", "data": {"reason": "exited"}}"#),
                "t2",
            )
            .as_deref(),
            Some("exited")
        );
        // removed 不带理由：用事件类型本身。
        assert_eq!(
            gone_in_event(
                &event(r#"{"seq": 8, "type": "removed", "terminal": "t2", "data": {}}"#),
                "t2",
            )
            .as_deref(),
            Some("removed")
        );
        // lost 也算致命（真实 hc 的形状，假 hc 不发）。
        assert!(
            gone_in_event(
                &event(r#"{"type": "lost", "terminal": "t2", "data": {}}"#),
                "t2"
            )
            .is_some()
        );
        // status、别家终端、别的方法、读不懂的行：一律忽略。
        assert!(
            gone_in_event(
                &event(r#"{"type": "status", "terminal": "t2", "data": {"state": "idle"}}"#),
                "t2"
            )
            .is_none()
        );
        assert!(
            gone_in_event(
                &event(r#"{"type": "finished", "terminal": "t9", "data": {"reason": "exited"}}"#),
                "t2"
            )
            .is_none()
        );
        assert!(gone_in_event(r#"{"method": "hello", "params": {}}"#, "t2").is_none());
        assert!(gone_in_event("garbage", "t2").is_none());
    }

    #[test]
    fn backoff_starts_doubles_and_caps_from_the_env() {
        // 环境变量的读取留给端到端测试（同进程改 env 有竞态），这里只
        // 验证翻倍和封顶的算术。
        assert_eq!(next_backoff_ms(100), 200);
        assert_eq!(next_backoff_ms(4000), RETRY_MAX_MS);
        assert_eq!(next_backoff_ms(RETRY_MAX_MS), RETRY_MAX_MS);
    }
}
