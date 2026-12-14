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

#[test]
fn fake_agent_emits_osc_7501_and_exits_when_asked() {
    let dir = tempfile::tempdir().unwrap();
    let mut child = std::process::Command::new(env!("CARGO_BIN_EXE_fake_agent"))
        .args(["worker", dir.path().to_str().unwrap()])
        .env("HC_TERMINAL_ID", "t9")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    drop(child.stdin.take());
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success());
    assert!(
        String::from_utf8_lossy(&out.stdout).contains("\x1b]7501;state=idle:app=fake_agent\x1b\\")
    );
    let fast = std::process::Command::new(env!("CARGO_BIN_EXE_fake_agent"))
        .args(["exit-soon", dir.path().to_str().unwrap()])
        .env("FAKE_AGENT_EXIT_MS", "50")
        .env("HC_TERMINAL_ID", "t9")
        .output()
        .unwrap();
    assert!(fast.status.success());
}

#[test]
fn fake_hc_runs_an_agent_trims_ls_and_enforces_name_and_blocked() {
    let f = Fixture::new();
    let run = f.hc_json(&[
        "run",
        "--bg",
        "--json",
        "--label",
        "task-bus=r2",
        "--cwd",
        "/tmp",
        "--name",
        "w1",
        "--no-notify",
        "--",
        env!("CARGO_BIN_EXE_fake_agent"),
        "blocked",
        f.agent_dir().to_str().unwrap(),
    ]);
    let addr = run["address"].as_str().unwrap().to_owned();
    assert_eq!(
        (
            run["state"].as_str().unwrap(),
            run["notify"].as_bool().unwrap()
        ),
        ("live", false)
    );
    // 撞名拒绝
    assert_eq!(
        f.hc_err(&["run", "--bg", "--json", "--name", "w1", "--", "true"])["kind"],
        "name_taken"
    );
    // ls 按 label 过滤，且不带 labels 和 argv
    let listed = f.hc_json(&["ls", "--all", "--json", "--label", "task-bus=r2"]);
    assert_eq!(listed["terminals"][0]["address"], addr);
    assert!(listed["terminals"][0].get("labels").is_none());
    assert!(listed["terminals"][0].get("argv").is_none());
    // 等 fake_agent 报出 blocked，再测 send 拒绝
    wait_until("报出 blocked", || {
        f.hc_json(&["get", "--json", &addr])["status"]["state"] == "blocked"
    });
    assert_eq!(
        f.hc_err(&["send", "--json", &addr, "hi"])["kind"],
        "blocked"
    );
    // kill 再 rm
    assert_eq!(f.hc_json(&["kill", "--json", &addr])["state"], "finished");
    assert_eq!(f.hc_json(&["rm", "--json", &addr])["removed"], addr);
    assert_eq!(f.hc_err(&["get", "--json", &addr])["kind"], "not_found");
}

#[test]
fn fake_agent_silent_mode_never_emits_status() {
    let dir = tempfile::tempdir().unwrap();
    let mut child = std::process::Command::new(env!("CARGO_BIN_EXE_fake_agent"))
        .args(["silent", dir.path().to_str().unwrap()])
        .env("HC_TERMINAL_ID", "t9")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    drop(child.stdin.take());
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success());
    assert!(!String::from_utf8_lossy(&out.stdout).contains("7501"));
}
