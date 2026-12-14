mod common;
use common::*;
// 后面的任务会往这个文件加用到 `Value` 的测试；这一版先压住未使用告警。
#[allow(unused_imports)]
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::time::Duration;

const CONFIG: &str = r#"{"hc":"hc","agent":{"echo":{"summary":"假 Agent","command":["/bin/fake_agent","/tmp/x"]}},"params":{"start":["--no-notify"]}}"#;

#[test]
fn hello_declares_the_id_variable_and_registers_the_kinds() {
    let mut p = Plugin::spawn(&BTreeMap::new());
    assert_eq!(
        p.hello(CONFIG).unwrap(),
        json!({"protocol": 1, "plugin": "herdr-core",
        "version": env!("CARGO_PKG_VERSION"), "detect": {"id_env": "HC_TERMINAL_ID", "env": []}})
    );
    assert_eq!(
        p.notification(Duration::from_secs(5)),
        Some(json!({"method": "register",
        "params": {"kinds": [{"name": "echo", "summary": "假 Agent", "command": ["/bin/fake_agent", "/tmp/x"]}]}}))
    );
}

#[test]
fn a_broken_config_fails_the_handshake_and_rubbish_is_ignored() {
    let mut p = Plugin::spawn(&BTreeMap::new());
    assert_eq!(
        p.hello(r#"{"hc":"hc","agent":{"echo":{"summary":"没有命令"}}}"#)
            .unwrap_err()["kind"],
        "invalid_config"
    );
    p.send_line("not json");
    assert_eq!(
        p.call("bogus", json!({})).unwrap_err()["kind"],
        "unknown_method"
    );
    assert_eq!(
        p.call("identify", json!({})).unwrap_err()["kind"],
        "unknown_method",
        "后面的任务才实现"
    );
}

#[test]
fn the_plugin_exits_when_its_input_ends() {
    // 关掉它的标准输入，5 秒内退出
    let mut p = Plugin::spawn(&BTreeMap::new());
    p.close_stdin();
    let start = std::time::Instant::now();
    wait_until("插件在标准输入关闭后 5 秒内自己退出", || p.exited());
    assert!(
        start.elapsed() < Duration::from_secs(5),
        "实际花了 {:?}",
        start.elapsed()
    );
}
