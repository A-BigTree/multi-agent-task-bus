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

#[test]
fn a_terminal_the_plugin_claims_is_recorded_once_as_a_joined_agent() {
    let mut s = Session::new();
    s.config("ok");
    std::fs::write(s.fake_dir().join("agents"), "t1\n").unwrap();
    s.as_terminal(Some("t1"));
    assert_eq!(
        s.json(&["agent", "ls", "--json"]),
        json!([{"id":"r1","name":"","runtime":"fake","runtime_id":"t1",
        "state":"idle","origin":"joined","owner":null,"under_task":null,"cwd":"/repo","extra":{},"busy":false}])
    );
    std::fs::write(s.fake_dir().join("agents"), "t1\nt9\n").unwrap();
    s.as_terminal(Some("t9"));
    assert_eq!(
        s.json(&["agent", "ls", "--json"])[0]["id"],
        "r2",
        "换一个终端是另一条记录"
    );
}

#[test]
fn a_caller_no_plugin_claims_is_the_operator() {
    let mut s = Session::new();
    master_and_worker(&mut s, "ok");
    s.as_terminal(None);
    assert_eq!(
        s.json(&["agent", "ls", "--json"]).as_array().unwrap().len(),
        2,
        "没有变量的调用方看得到整本账"
    );
    s.as_terminal(Some("t7"));
    assert_eq!(
        s.json(&["agent", "ls", "--json"]).as_array().unwrap().len(),
        2,
        "不在名单里的终端是操作者"
    );
    s.as_terminal(Some("t2"));
    assert_eq!(
        s.json(&["agent", "ls", "--json"]).as_array().unwrap().len(),
        1,
        "执行者只看得到自己"
    );
}

#[test]
fn a_declared_variable_whose_plugin_is_down_is_an_error_not_the_operator() {
    let mut s = Session::new();
    s.config("bad-version");
    s.as_terminal(Some("t1"));
    let (code, err) = s.err(&["agent", "ls"]);
    assert_eq!((code, err["kind"].as_str().unwrap()), (5, "unavailable"));
}

#[test]
fn creating_an_agent_records_the_mapping_the_plugin_reports() {
    let mut s = Session::new();
    let (r2, t2) = master_and_worker(&mut s, "ok");
    assert_eq!((r2.as_str(), t2.as_str()), ("r2", "t2"));
    let a = &s.json(&["agent", "ls", "--json"])[1];
    assert_eq!(
        (
            a["runtime_id"].as_str().unwrap(),
            a["origin"].as_str().unwrap(),
            a["owner"].as_str().unwrap()
        ),
        ("t2", "created", "r1")
    );
    assert_eq!(s.read("started"), "t2\n");
}

#[test]
fn cwd_is_required_and_an_unknown_kind_is_not_found() {
    let mut s = Session::new();
    s.config("ok");
    std::fs::write(s.fake_dir().join("agents"), "t1\n").unwrap();
    s.as_terminal(Some("t1"));
    assert_eq!(s.err(&["agent", "create", "echo", "--name", "x"]).0, 2);
    assert_eq!(
        s.err(&["agent", "create", "nope", "--cwd", "/repo"]).1["kind"],
        "not_found"
    );
    assert_eq!(
        s.json(&["agent", "kinds"]),
        json!([{"name":"echo","runtime":"fake","summary":"假 Agent","command":[]}])
    );
}

#[test]
fn a_failed_launch_leaves_a_gone_record_and_returns_the_plugin_error() {
    let mut s = Session::new();
    s.config("fail-start");
    std::fs::write(s.fake_dir().join("agents"), "t1\n").unwrap();
    s.as_terminal(Some("t1"));
    assert_eq!(
        s.err(&["agent", "create", "echo", "--cwd", "/repo"]).1["kind"],
        "spawn_failed"
    );
    let all = s.json(&["agent", "ls", "--json"]);
    assert_eq!(all.as_array().unwrap().last().unwrap()["state"], "gone");
}

#[test]
fn stopping_an_agent_tells_the_plugin() {
    let mut s = Session::new();
    let (r2, _) = master_and_worker(&mut s, "ok");
    assert_eq!(s.json(&["agent", "stop", &r2])["state"], "gone");
    assert!(s.read("stopped").contains(&r2));
    assert_eq!(
        s.err(&["agent", "stop", &r2]).1["kind"],
        "gone",
        "不在的不能再停"
    );
}

#[test]
fn claiming_repoints_an_agent_to_the_calling_terminal() {
    let mut s = Session::new();
    s.config("ok");
    std::fs::write(s.fake_dir().join("agents"), "t1\nt2\n").unwrap();
    s.as_terminal(Some("t1"));
    s.json(&["agent", "create", "echo", "--cwd", "/repo"]);
    s.as_terminal(Some("t2"));
    assert_eq!(s.json(&["agent", "claim", "r1"])["runtime_id"], "t2");
    assert_eq!(
        s.err(&["agent", "claim", "r2"]).1["kind"],
        "not_claimable",
        "名下有东西的不能认领别的"
    );
    s.as_terminal(Some("t1"));
    assert_eq!(
        s.json(&["agent", "ls", "--json"])[0]["origin"],
        "joined",
        "旧终端成了新来的"
    );
}

#[test]
fn a_task_is_created_ready_and_named_by_its_address() {
    let mut s = Session::new();
    master_and_worker(&mut s, "ok");
    let j = s.json(&[
        "task",
        "add",
        "写接口",
        "--summary",
        "补增删改查的 REST 接口",
    ]);
    assert_eq!(
        j,
        json!({"id":"j1","title":"写接口","summary":"补增删改查的 REST 接口","state":"ready","parent":null,
        "after":[],"owner":"r1","assignee":null,"attempt":1,"delivered":false,"delivery_error":null,"ended":false,"collected":false})
    );
    let out = s.bus(&["task", "add", "写测试", "--summary", "给接口补测试"]);
    assert_eq!(
        String::from_utf8_lossy(out.stdout.as_bytes()),
        "j2 可派：写测试\n"
    );
}

#[test]
fn text_limits_and_required_arguments_hold_at_the_command() {
    let mut s = Session::new();
    master_and_worker(&mut s, "ok");
    let fifty = "需".repeat(50);
    assert_eq!(
        s.json(&["task", "add", "标题", "--summary", &fifty])["id"],
        "j1"
    );
    assert_eq!(
        s.err(&["task", "add", "标题", "--summary", &"需".repeat(51)])
            .0,
        6
    );
    assert_eq!(s.err(&["task", "add", "只有标题"]).0, 2);
    assert_eq!(s.err(&["task", "add", "", "--summary", "s"]).0, 6);
}

#[test]
fn the_full_text_comes_from_a_file_or_stdin() {
    let mut s = Session::new();
    master_and_worker(&mut s, "ok");
    let path = s.root().join("task.md");
    std::fs::write(&path, "# 全文\n第一行\n").unwrap();
    let out = s.bus_in(
        &[
            "task",
            "add",
            "一",
            "--summary",
            "s",
            "--description-file",
            path.to_str().unwrap(),
        ],
        b"",
    );
    assert!(out.status.success());
    s.bus_in(
        &[
            "task",
            "add",
            "二",
            "--summary",
            "s",
            "--description-file",
            "-",
        ],
        "# 从管道来\n".as_bytes(),
    );
    let one = s.json(&["task", "get", "j1", "--description"]);
    let two = s.json(&["task", "get", "j2", "--description"]);
    assert_eq!(
        (
            one["description"].as_str().unwrap(),
            two["description"].as_str().unwrap()
        ),
        ("# 全文\n第一行\n", "# 从管道来\n")
    );
    assert!(
        s.json(&["task", "get", "j1"]).get("description").is_none(),
        "不带选项不返回全文"
    );
}

#[test]
fn a_task_with_unfinished_prerequisites_waits() {
    let mut s = Session::new();
    master_and_worker(&mut s, "ok");
    s.json(&["task", "add", "一", "--summary", "s1"]);
    let j2 = s.json(&["task", "add", "二", "--summary", "s2", "--after", "j1"]);
    assert_eq!(j2["state"], "waiting");
    assert_eq!(j2["after"], json!(["j1"]));
    assert_eq!(
        s.json(&["task", "get", "j2"])["blocked_by"],
        json!([{"id":"j1","state":"ready"}])
    );
    assert_eq!(
        s.err(&["task", "add", "三", "--summary", "s", "--after", "j9"])
            .1["kind"],
        "not_found"
    );
    assert_eq!(
        s.err(&["task", "add", "三", "--summary", "s", "--under", "j9"])
            .1["kind"],
        "not_found"
    );
}

#[test]
fn add_with_to_dispatches_and_delivers_the_notice() {
    let mut s = Session::new();
    let (r2, _) = master_and_worker(&mut s, "ok");
    let j = s.json(&[
        "task",
        "add",
        "写接口",
        "--summary",
        "给订单模块补齐增删改查的 REST 接口",
        "--to",
        &r2,
    ]);
    assert_eq!(
        (
            j["state"].as_str().unwrap(),
            j["assignee"].as_str().unwrap()
        ),
        ("queued", "r2")
    );
    wait_until("通知送达", || deliver_count(&s) == 1);
    assert_eq!(
        delivered(&s)[0],
        json!({"instance":"r2","text":
        "[bus] 新任务 j1「写接口」：给订单模块补齐增删改查的 REST 接口。\n运行 bus task next 领取全文。"})
    );
    assert_eq!(s.json(&["task", "get", "j1"])["delivered"], true);
}

#[test]
fn a_notice_with_quotes_newlines_and_emoji_survives_the_round_trip() {
    let mut s = Session::new();
    let (r2, _) = master_and_worker(&mut s, "ok");
    let summary = "引号\" 换行\n 和 🚀";
    s.json(&["task", "add", "标题", "--summary", summary, "--to", &r2]);
    wait_until("通知送达", || deliver_count(&s) == 1);
    assert_eq!(
        delivered(&s)[0]["text"],
        format!("[bus] 新任务 j1「标题」：{summary}。\n运行 bus task next 领取全文。")
    );
}

#[test]
fn a_delivery_error_is_recorded_on_the_task() {
    let mut s = Session::new();
    let (r2, _) = master_and_worker(&mut s, "blocked");
    s.json(&["task", "add", "标题", "--summary", "s", "--to", &r2]);
    wait_until("记下送不过去", || {
        s.json(&["task", "get", "j1"])["delivery_error"].is_string()
    });
    let t = s.json(&["task", "get", "j1"]);
    assert_eq!(
        (
            t["state"].as_str().unwrap(),
            t["delivered"].as_bool().unwrap(),
            t["delivery_error"].as_str().unwrap()
        ),
        ("queued", false, "Agent 在等人点权限")
    );
}

#[test]
fn a_swallowed_notice_still_counts_as_delivered() {
    let mut s = Session::new();
    let (r2, _) = master_and_worker(&mut s, "swallow");
    s.json(&["task", "add", "标题", "--summary", "s", "--to", &r2]);
    wait_until("送达", || {
        s.json(&["task", "get", "j1"])["delivered"] == true
    });
    assert_eq!(
        s.json(&["task", "get", "j1"])["state"],
        "queued",
        "接手以领取为准，这里只是送到了"
    );
}

#[test]
fn dispatch_follows_the_rules() {
    let mut s = Session::new();
    let (r2, _) = master_and_worker(&mut s, "ok");
    s.json(&["task", "add", "一", "--summary", "s1"]);
    s.json(&["task", "dispatch", "j1", "--to", &r2]);
    assert_eq!(
        s.err(&["task", "dispatch", "j1", "--to", &r2]).1["kind"],
        "not_dispatchable"
    );
    assert_eq!(
        s.err(&["task", "dispatch", "j1", "--to", "r9"]).1["kind"],
        "not_found"
    );
    assert_eq!(
        s.err(&["task", "dispatch", "j9", "--to", &r2]).1["kind"],
        "not_found"
    );
}

#[test]
fn cancel_lists_and_get_speak_in_addresses() {
    let mut s = Session::new();
    master_and_worker(&mut s, "ok");
    s.json(&["task", "add", "一", "--summary", "s1"]);
    s.json(&["task", "add", "二", "--summary", "s2"]);
    assert_eq!(s.json(&["task", "cancel", "j2"])["state"], "cancelled");
    let open = s.json(&["task", "ls", "--json"]);
    assert_eq!(
        open.as_array()
            .unwrap()
            .iter()
            .map(|t| t["id"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["j1"]
    );
    assert_eq!(
        s.json(&["task", "ls", "--all", "--json"])
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert_eq!(
        s.err(&["task", "cancel", "j2"]).1["kind"],
        "not_dispatchable",
        "结束了的不能再取消"
    );
    assert!(
        s.bus(&["task", "ls"]).stdout.starts_with("j1"),
        "给人看的输出从编号开始"
    );
}
