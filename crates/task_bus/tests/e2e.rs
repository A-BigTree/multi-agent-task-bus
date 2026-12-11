mod common;

use common::*;
use serde_json::{Value, json};

#[test]
fn the_first_command_starts_the_daemon_and_stop_ends_it() {
    let s = Session::new();
    s.config("ok");
    let first = s.json(&["server", "status"]);
    let second = s.json(&["server", "status"]);
    assert_eq!(first["pid"], second["pid"]);
    assert_eq!(
        first["plugins"],
        json!([{"name": "fake", "state": "ready"}])
    );
    assert!(s.root().join("home/logs/bus.log").exists());
    s.json(&["server", "stop"]);
    assert!(!s.root().join("home/run/bus.sock").exists());
}

#[test]
fn a_second_daemon_on_the_same_root_leaves_at_once() {
    let s = Session::new();
    s.config("ok");
    let pid = s.json(&["server", "status"])["pid"].as_u64().unwrap();
    assert!(s.bus(&["serve"]).status.success());
    assert_eq!(s.json(&["server", "status"])["pid"].as_u64().unwrap(), pid);
}

#[test]
fn the_handshake_lists_the_identity_variables_the_plugins_declare() {
    let s = Session::new();
    s.config("ok");
    let hello = task_bus::client::hello(&s.paths()).unwrap();
    assert_eq!(hello.identity_env, ["HC_TERMINAL_ID"]);
    assert!(hello.methods.contains(&"server.status".to_string()));
}

#[test]
fn a_broken_config_is_reported_by_the_first_command() {
    let s = Session::new();
    std::fs::write(s.root().join("home/config/config.toml"), "[plugin.fake\n").unwrap();
    let (code, err) = s.err(&["server", "status"]);
    assert_eq!((code, err["kind"].as_str().unwrap()), (6, "invalid_params"));
    assert!(err["message"].as_str().unwrap().contains("config.toml"));
}

#[test]
fn usage_errors_are_json_on_stderr_with_exit_code_2() {
    let s = Session::new();
    s.config("ok");
    let out = s.bus(&["server", "bogus"]);
    assert_eq!(out.status.code(), Some(2));
    let err: Value = serde_json::from_slice(out.stderr.as_bytes()).unwrap();
    assert_eq!(err["error"]["kind"], "usage");
}

#[test]
fn schema_matches_the_committed_file() {
    let s = Session::new();
    s.config("ok");
    let live = s.json(&["schema"]);
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/schema/bus.openrpc.json");
    if std::env::var_os("BUS_UPDATE_SCHEMA").is_some() {
        std::fs::write(path, serde_json::to_string_pretty(&live).unwrap()).unwrap();
    }
    assert_eq!(
        live,
        serde_json::from_slice::<Value>(&std::fs::read(path).unwrap()).unwrap(),
        "接口变了：跑 BUS_UPDATE_SCHEMA=1 cargo test --workspace 更新签出来的文件"
    );
}

#[test]
fn the_skill_flag_prints_the_manual_without_starting_anything() {
    let s = Session::new();
    let out = s.bus(&["--skill"]);
    assert!(String::from_utf8_lossy(out.stdout.as_bytes()).starts_with("# bus"));
    assert!(!s.root().join("home/run/bus.sock").exists());
}
