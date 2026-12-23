mod common;

use common::*;
use serde_json::{Value, json};
use std::io::{BufRead, Write};
use std::thread::sleep;
use std::time::Duration;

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
    assert!(s.root().join("home/logs/tbus.log").exists());
    s.json(&["server", "stop"]);
    assert!(!s.root().join("home/run/tbus.sock").exists());
}

#[test]
fn a_restart_reloads_the_config_under_a_new_daemon() {
    let s = Session::new();
    s.config("ok");
    let before = s.json(&["server", "status"]);
    assert_eq!(before["plugins"][0]["state"], "ready");
    // 改配置：插件换成握手不过的模式，重启之后才生效。
    s.config("bad-version");
    let after = s.json(&["server", "restart"]);
    assert_ne!(after["pid"], before["pid"], "换了新的常驻进程");
    assert_eq!(after["plugins"][0]["state"], "unavailable", "新配置生效了");
    assert_eq!(s.json(&["server", "status"])["pid"], after["pid"]);
}

#[test]
fn a_restart_without_a_running_daemon_starts_one() {
    let s = Session::new();
    s.config("ok");
    let started = s.json(&["server", "restart"]);
    assert_eq!(started["plugins"][0]["state"], "ready");
    assert!(s.paths().socket.exists());
    s.json(&["server", "stop"]);
}

#[test]
fn a_second_daemon_on_the_same_root_leaves_at_once() {
    let s = Session::new();
    s.config("ok");
    let pid = s.json(&["server", "status"])["pid"].as_u64().unwrap();
    assert!(s.tbus(&["serve"]).status.success());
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
    let out = s.tbus(&["server", "bogus"]);
    assert_eq!(out.status.code(), Some(2));
    let err: Value = serde_json::from_slice(out.stderr.as_bytes()).unwrap();
    assert_eq!(err["error"]["kind"], "usage");
}

#[test]
fn schema_matches_the_committed_file() {
    let s = Session::new();
    s.config("ok");
    let live = s.json(&["schema"]);
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/schema/tbus.openrpc.json");
    if std::env::var_os("TBUS_UPDATE_SCHEMA").is_some() {
        std::fs::write(path, serde_json::to_string_pretty(&live).unwrap()).unwrap();
    }
    assert_eq!(
        live,
        serde_json::from_slice::<Value>(&std::fs::read(path).unwrap()).unwrap(),
        "接口变了：跑 TBUS_UPDATE_SCHEMA=1 cargo test --workspace 更新签出来的文件"
    );
}

#[test]
fn the_skill_flag_prints_the_manual_without_starting_anything() {
    let s = Session::new();
    let out = s.tbus(&["--skill"]);
    assert!(String::from_utf8_lossy(out.stdout.as_bytes()).starts_with("# tbus"));
    assert!(!s.root().join("home/run/tbus.sock").exists());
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
        "state":"idle","gone_reason":null,"origin":"joined","owner":null,"under_task":null,"cwd":"/repo","extra":{},"busy":false}])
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
fn a_config_declared_variable_is_checked_before_the_handshake() {
    let mut s = Session::new();
    s.config_detect("die-before-hello", "HC_TERMINAL_ID");
    s.as_terminal(Some("t1"));
    let (code, err) = s.err(&["agent", "ls"]);
    assert_eq!(
        (code, err["kind"].as_str().unwrap()),
        (5, "unavailable"),
        "带着它的调用方不能被当成操作者"
    );
    assert_eq!(
        task_bus::client::hello(&s.paths()).unwrap().identity_env,
        ["HC_TERMINAL_ID"]
    );
    s.as_terminal(None);
    assert!(
        s.tbus(&["agent", "ls"]).status.success(),
        "没有这个变量的调用方照常是操作者"
    );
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
fn start_carries_the_caller_vars_and_the_plugin_may_report_extra() {
    let mut s = Session::new();
    let (_r2, _) = master_and_worker(&mut s, "ok");
    assert_eq!(
        starts(&s),
        vec![json!({"instance": "r2", "env": {"HC_TERMINAL_ID": "t1"}})]
    );
    assert_eq!(
        s.json(&["agent", "ls", "--json"])[1]["extra"],
        json!({"tool": "echo", "from": "fake"})
    );
    s.as_terminal(None);
    s.json(&["agent", "create", "echo", "--cwd", "/repo"]);
    assert_eq!(starts(&s)[1]["env"], json!({}), "操作者没有运行时变量");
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
fn a_requirement_names_its_scheduler_and_subtasks_belong_to_it() {
    let mut s = Session::new();
    let (r2, _) = master_and_worker(&mut s, "ok");
    // 操作者不能自己当调度 Agent。
    s.as_terminal(None);
    assert_eq!(
        s.err(&[
            "req",
            "init",
            "需求甲",
            "--summary",
            "s",
            "--scheduler",
            "self"
        ])
        .1["kind"],
        "usage"
    );
    // 调用方自己当调度 Agent：需求建出来就是进行中。
    s.as_terminal(Some("t1"));
    let opened = s.json(&[
        "req",
        "init",
        "需求甲",
        "--summary",
        "做甲",
        "--scheduler",
        "self",
    ]);
    assert_eq!(
        (
            opened["task"]["id"].as_str().unwrap(),
            opened["task"]["state"].as_str().unwrap(),
            opened["task"]["type"].as_str().unwrap(),
            opened["scheduler"]["id"].as_str().unwrap(),
        ),
        ("j1", "running", "req", "r1")
    );
    // 挂在需求下的任务能查到所属需求和调度 Agent。
    let child = s.json(&[
        "task",
        "add",
        "子任务",
        "--summary",
        "s",
        "--under",
        "j1",
        "--to",
        &r2,
    ]);
    assert_eq!(
        (child["requirement"].as_str(), child["scheduler"].as_str()),
        (Some("j1"), Some("r1"))
    );
    assert_eq!(child["type"], "task");
    // 派给已有 Agent 的需求：排队中，领取之前没有调度 Agent。
    let queued = s.json(&[
        "req",
        "init",
        "需求乙",
        "--summary",
        "s",
        "--scheduler",
        &r2,
    ]);
    assert_eq!(queued["task"]["state"], "queued");
    assert_eq!(s.json(&["task", "get", "j3"])["scheduler"], Value::Null);
    assert_eq!(
        s.json(&["task", "get", "j3"])["requirement"],
        "j3",
        "需求属于它自己"
    );
    // 新拉一个当调度 Agent：--cwd 必须给；给了就先建 Agent 再派，--arg 原样带过去。
    assert_eq!(
        s.err(&[
            "req",
            "init",
            "需求丙",
            "--summary",
            "s",
            "--scheduler",
            "echo"
        ])
        .1["kind"],
        "usage"
    );
    let made = s.json(&[
        "req",
        "init",
        "需求丙",
        "--summary",
        "s",
        "--scheduler",
        "echo",
        "--cwd",
        "/repo",
        "--arg",
        "x",
    ]);
    assert_eq!(made["scheduler"]["origin"], "created");
    assert_eq!(made["task"]["assignee"], made["scheduler"]["id"]);
    assert_eq!(starts(&s).last().unwrap()["args"], json!(["x"]));
    // 列需求：每条带后代的计数。
    let listed = s.json(&["req", "ls", "--json"]);
    let ids: Vec<&str> = listed
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, ["j1", "j3", "j4"]);
    assert_eq!(
        listed[0]["counts"],
        json!({"total": 1, "open": 1, "done": 0, "failed": 0, "lost": 0, "cancelled": 0})
    );
    assert_eq!(listed[0]["scheduler"], "r1");
    assert_eq!(listed[1]["scheduler"], Value::Null);
}

#[test]
fn a_dashboard_can_query_the_ledger_over_the_socket_without_a_hello() {
    let mut s = Session::new();
    let (r2, _) = master_and_worker(&mut s, "ok");
    s.json(&[
        "task",
        "add",
        "一",
        "--summary",
        "s",
        "--to",
        &r2,
        "--silent-timeout",
        "20",
    ]);
    s.json_as(Some("t2"), &["task", "next"]);
    s.json_as(Some("t2"), &["task", "note", "j1", "进度"]);
    s.json(&["task", "add", "二", "--summary", "s"]);
    let run = |request: &str| -> Value {
        let mut stream = std::os::unix::net::UnixStream::connect(s.paths().socket).unwrap();
        stream.write_all(format!("{request}\n").as_bytes()).unwrap();
        stream
            .set_read_timeout(Some(std::time::Duration::from_secs(10)))
            .unwrap();
        let mut line = String::new();
        std::io::BufReader::new(stream)
            .read_line(&mut line)
            .unwrap();
        serde_json::from_str(&line).unwrap()
    };
    let listed = run(r#"{"jsonrpc":"2.0","id":1,"method":"task.list","params":{"all":true}}"#);
    let tasks = listed["result"].as_array().unwrap();
    assert_eq!(tasks.len(), 2, "看板是操作者，看得到整本账");
    assert_eq!(
        (
            tasks[0]["type"].as_str().unwrap(),
            tasks[0]["assignee"].as_str().unwrap(),
            tasks[0]["state"].as_str().unwrap(),
            tasks[0]["notes"].as_u64().unwrap(),
            tasks[0]["silent_timeout"].as_u64().unwrap(),
            tasks[1]["silent_timeout"].clone(),
            tasks[1]["notes"].as_u64().unwrap()
        ),
        ("task", "r2", "running", 1, 20, Value::Null, 0)
    );
    assert!(tasks[0]["create_time"].as_i64().unwrap() > 0);
    assert!(tasks[0]["ended_time"].is_null());
    let filtered = run(
        r#"{"jsonrpc":"2.0","id":2,"method":"task.list","params":{"states":["running"],"assignee":"r2"}}"#,
    );
    assert_eq!(
        filtered["result"].as_array().map(|a| a.len()),
        Some(1),
        "按状态和执行方筛选：{filtered}"
    );
    let filtered =
        run(r#"{"jsonrpc":"2.0","id":3,"method":"task.list","params":{"states":["ready"]}}"#);
    assert_eq!(filtered["result"][0]["title"], "二");
    let filtered = run(r#"{"jsonrpc":"2.0","id":4,"method":"task.list","params":{"req":"j9"}}"#);
    assert_eq!(filtered["error"]["data"]["kind"], "not_found", "{filtered}");
    let filtered =
        run(r#"{"jsonrpc":"2.0","id":5,"method":"task.list","params":{"states":["bogus"]}}"#);
    assert_eq!(
        filtered["error"]["data"]["kind"], "invalid_params",
        "{filtered}"
    );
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
fn a_launch_in_progress_can_be_abandoned_by_stopping() {
    let mut s = Session::new();
    s.set_env("FAKE_PLUGIN_SLOW_MS", "800");
    let (_r2, _) = master_and_worker(&mut s, "slow-start");
    let (created, stopped) = std::thread::scope(|scope| {
        let creating =
            scope.spawn(|| s.tbus(&["agent", "create", "echo", "--cwd", "/repo", "--json"]));
        wait_until("r3 拉起中", || {
            s.json(&["agent", "ls", "--json"])
                .as_array()
                .unwrap()
                .iter()
                .any(|a| a["id"] == "r3" && a["state"] == "starting")
        });
        let stopped = s.json(&["agent", "stop", "r3"]);
        (creating.join().unwrap(), stopped)
    });
    assert_eq!(
        (
            stopped["state"].as_str().unwrap(),
            stopped["gone_reason"].as_str().unwrap()
        ),
        ("gone", "拉起中断，手动停止")
    );
    // 两种次序都对：拉起先回来，create 成功；停先落地，create 报 gone。
    if !created.status.success() {
        assert_eq!(parse_error(&created.stderr)["kind"], "gone");
    }
    let r3 = &s.json(&["agent", "ls", "--json"])[2];
    assert_eq!(
        (
            r3["state"].as_str().unwrap(),
            r3["gone_reason"].as_str().unwrap()
        ),
        ("gone", "拉起中断，手动停止")
    );
    assert!(s.read("stopped").contains("r3"));
}

#[test]
fn a_launch_abandoned_before_its_start_replies_reports_gone() {
    let mut s = Session::new();
    s.set_env("FAKE_PLUGIN_LATE_START", "1");
    s.set_env("FAKE_PLUGIN_SLOW_MS", "800");
    let (_r2, _) = master_and_worker(&mut s, "slow-start-late");
    let created = std::thread::scope(|scope| {
        let creating =
            scope.spawn(|| s.tbus(&["agent", "create", "echo", "--cwd", "/repo", "--json"]));
        wait_until("r3 拉起中", || {
            s.json(&["agent", "ls", "--json"])
                .as_array()
                .unwrap()
                .iter()
                .any(|a| a["id"] == "r3" && a["state"] == "starting")
        });
        let stopped = s.json(&["agent", "stop", "r3"]);
        let created = creating.join().unwrap();
        (created, stopped)
    });
    let (created, stopped) = created;
    // 停先落地：这一次 create 是确定性地报 gone——「拉起回来不再复活」的核心分支被真实执行。
    assert_eq!(created.status.code(), Some(9));
    assert_eq!(parse_error(&created.stderr)["kind"], "gone");
    assert_eq!(
        (
            stopped["state"].as_str().unwrap(),
            stopped["gone_reason"].as_str().unwrap()
        ),
        ("gone", "拉起中断，手动停止")
    );
    let r3 = &s.json(&["agent", "ls", "--json"])[2];
    assert_eq!(r3["state"], "gone");
    assert!(s.read("stopped").contains("r3"));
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
        "after":[],"owner":"r1","assignee":null,"attempt":1,"delivered":false,"delivery_error":null,"ended":false,"collected":false,
        "type":"task","requirement":null,"scheduler":null,
        "create_time":j["create_time"],"update_time":j["update_time"],"ended_time":null,"notes":0,"silent_timeout":null})
    );
    let out = s.tbus(&["task", "add", "写测试", "--summary", "给接口补测试"]);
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
    let out = s.tbus_in(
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
    s.tbus_in(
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
        "[tbus] 新任务 j1「写接口」：给订单模块补齐增删改查的 REST 接口。\n运行 tbus task next 领取全文。"})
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
        format!("[tbus] 新任务 j1「标题」：{summary}。\n运行 tbus task next 领取全文。")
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
        s.tbus(&["task", "ls"]).stdout.starts_with("j1"),
        "给人看的输出从编号开始"
    );
}

#[test]
fn next_claims_the_lowest_queued_task_and_says_how_to_report() {
    let mut s = Session::new();
    let (r2, _) = master_and_worker(&mut s, "ok");
    s.json(&[
        "task",
        "add",
        "写接口",
        "--summary",
        "给订单模块补齐增删改查的 REST 接口",
        "--to",
        &r2,
    ]);
    let out = s.tbus_as(Some("t2"), &["task", "next"]);
    let text = String::from_utf8_lossy(out.stdout.as_bytes());
    for want in [
        "j1  写接口",
        "简要描述：给订单模块补齐增删改查的 REST 接口",
        "状态：进行中",
        "--- 全文 ---",
        "--- 怎么申报 ---",
        "tbus task report j1 done --result-file <文件>",
    ] {
        assert!(text.contains(want), "输出里缺 {want}：\n{text}");
    }
    assert_eq!(s.json(&["task", "get", "j1"])["state"], "running");
}

#[test]
fn next_takes_tasks_in_order_and_then_says_none() {
    let mut s = Session::new();
    let (r2, _) = master_and_worker(&mut s, "ok");
    s.json(&["task", "add", "一", "--summary", "s1", "--to", &r2]);
    s.json(&["task", "add", "二", "--summary", "s2", "--to", &r2]);
    assert_eq!(
        s.json_as(Some("t2"), &["task", "next", "--json"])["id"],
        "j1"
    );
    assert_eq!(
        s.json_as(Some("t2"), &["task", "next", "--json"])["id"],
        "j2"
    );
    let none = s.tbus_as(Some("t2"), &["task", "next"]);
    assert!(none.status.success() && none.stdout.contains("没有"));
    assert!(s.json_as(Some("t2"), &["task", "next", "--json"]).is_null());
    assert_eq!(
        s.err(&["task", "next"]).1["kind"],
        "usage",
        "操作者不能领取"
    );
}

#[test]
fn a_busy_instance_gets_one_notice_at_a_time() {
    let mut s = Session::new();
    let (r2, _) = master_and_worker(&mut s, "ok");
    s.json(&["task", "add", "一", "--summary", "s1", "--to", &r2]);
    wait_until("第一条通知", || deliver_count(&s) == 1);
    s.json(&["task", "add", "二", "--summary", "s2", "--to", &r2]);
    assert_eq!(
        s.json_as(Some("t2"), &["task", "next", "--json"])["id"],
        "j1",
        "先领队头"
    );
    assert_eq!(
        s.json_as(
            Some("t2"),
            &["task", "report", "j1", "done", "--result", "好"]
        )["state"],
        "done"
    );
    wait_until("第二条通知", || delivered_to(&s, "r2").len() == 2);
    assert!(
        delivered_to(&s, "r2")[1]["text"]
            .as_str()
            .unwrap()
            .contains("j2")
    );
}

#[test]
fn a_report_ends_the_task_and_keeps_the_result() {
    let mut s = Session::new();
    let (r2, _) = master_and_worker(&mut s, "ok");
    s.json(&["task", "add", "一", "--summary", "s1", "--to", &r2]);
    s.json_as(Some("t2"), &["task", "next"]);
    assert_eq!(
        s.json_as(
            Some("t2"),
            &["task", "report", "j1", "done", "--result", "做完了\n"]
        )["result"],
        "做完了\n"
    );
    let t = s.json(&["task", "get", "j1"]);
    assert_eq!(
        (t["state"].as_str().unwrap(), t["ended"].as_bool().unwrap()),
        ("done", true)
    );
    assert_eq!(
        s.err_as(Some("t2"), &["task", "report", "j1", "done"]).1["kind"],
        "not_open",
        "结束了就不能再申报"
    );
    assert_eq!(
        s.err(&["task", "report", "j1", "failed"]).1["kind"],
        "not_found",
        "主控不是持有者"
    );
}

#[test]
fn blocked_then_answered_then_resumed() {
    let mut s = Session::new();
    let (r2, _) = master_and_worker(&mut s, "ok");
    s.json(&["task", "add", "一", "--summary", "s1", "--to", &r2]);
    s.json_as(Some("t2"), &["task", "next"]);
    assert_eq!(
        s.json_as(
            Some("t2"),
            &["task", "report", "j1", "blocked", "--note", "缺接口文档"]
        )["state"],
        "blocked"
    );
    let t = s.json(&["task", "get", "j1"]);
    assert_eq!(
        (
            t["state"].as_str().unwrap(),
            t["notes"][0]["text"].as_str().unwrap(),
            t["notes"][0]["author"].as_str().unwrap()
        ),
        ("blocked", "缺接口文档", "r2")
    );
    s.json(&["task", "note", "j1", "路径是 docs/api.md"]);
    wait_until("附注通知", || deliver_count(&s) == 2);
    assert_eq!(
        delivered(&s)[1]["text"],
        "[tbus] j1 有新附注。运行 tbus task notes j1 查看。"
    );
    assert_eq!(
        s.json_as(Some("t2"), &["task", "notes", "j1"])[1]["text"],
        "路径是 docs/api.md"
    );
    assert_eq!(
        s.json_as(Some("t2"), &["task", "report", "j1", "running"])["state"],
        "running"
    );
    assert!(
        s.json_as(Some("t2"), &["task", "note", "j1", "我也不确定"])
            .is_object(),
        "持有者自己能写"
    );
}

#[test]
fn an_outsider_can_neither_write_a_note_nor_see_the_task() {
    let mut s = Session::new();
    let (r2, _) = master_and_worker(&mut s, "ok");
    std::fs::write(s.fake_dir().join("agents"), "t1\nt2\nt3\n").unwrap();
    s.json(&["agent", "create", "echo", "--cwd", "/repo"]); // 它在 t3
    s.json(&["task", "add", "一", "--summary", "s1", "--to", &r2]);
    s.json_as(Some("t2"), &["task", "next"]);
    assert_eq!(
        s.err_as(Some("t3"), &["task", "note", "j1", "多嘴"]).1["kind"],
        "not_found",
        "外人不能写"
    );
    assert_eq!(
        s.err_as(Some("t3"), &["task", "get", "j1"]).1["kind"],
        "not_found",
        "也看不到"
    );
}

#[test]
fn a_parent_cannot_finish_over_unfinished_children() {
    let mut s = Session::new();
    master_and_worker(&mut s, "ok");
    std::fs::write(s.fake_dir().join("agents"), "t1\nt2\nt3\n").unwrap();
    let r3 = s.json(&["agent", "create", "echo", "--cwd", "/repo"])["id"]
        .as_str()
        .unwrap()
        .to_string();
    s.json(&[
        "task",
        "add",
        "需求",
        "--summary",
        "做一个东西",
        "--to",
        &r3,
    ]);
    s.json(&[
        "task",
        "add",
        "子任务",
        "--summary",
        "s",
        "--under",
        "j1",
        "--to",
        "r2",
    ]);
    s.json_as(Some("t3"), &["task", "next"]);
    let (_code, err) = {
        let out = s.tbus_as(Some("t3"), &["task", "report", "j1", "done", "--json"]);
        assert_eq!(out.status.code(), Some(9));
        (
            9,
            serde_json::from_slice::<Value>(out.stderr.as_bytes()).unwrap()["error"].clone(),
        )
    };
    assert_eq!(err["kind"], "children_pending");
    assert!(err["message"].as_str().unwrap().contains("j2"));
    s.json_as(Some("t2"), &["task", "next"]);
    s.json_as(Some("t2"), &["task", "report", "j2", "done"]);
    assert_eq!(
        s.json_as(Some("t3"), &["task", "report", "j1", "done"])["state"],
        "done"
    );
}

#[test]
fn an_unheld_container_derives_its_state_from_its_children() {
    let mut s = Session::new();
    let (r2, _) = master_and_worker(&mut s, "ok");
    s.json(&["task", "add", "需求", "--summary", "做一个东西"]);
    s.json(&[
        "task",
        "add",
        "子一",
        "--summary",
        "s",
        "--under",
        "j1",
        "--to",
        &r2,
    ]);
    assert_eq!(s.json(&["task", "get", "j1"])["state"], "running");
    s.json(&[
        "task",
        "add",
        "子二",
        "--summary",
        "s",
        "--under",
        "j1",
        "--to",
        &r2,
    ]);
    s.json_as(Some("t2"), &["task", "next"]);
    s.json_as(Some("t2"), &["task", "report", "j2", "done"]);
    assert_eq!(
        s.json(&["task", "get", "j1"])["state"],
        "running",
        "还有一个没结束"
    );
    s.json_as(Some("t2"), &["task", "next"]);
    s.json_as(
        Some("t2"),
        &["task", "report", "j3", "failed", "--note", "做不成"],
    );
    assert_eq!(s.json(&["task", "get", "j1"])["state"], "failed");
    s.json(&["task", "add", "需求二", "--summary", "s"]);
    s.json(&[
        "task",
        "add",
        "子三",
        "--summary",
        "s",
        "--under",
        "j4",
        "--to",
        &r2,
    ]);
    s.json_as(Some("t2"), &["task", "next"]);
    s.json_as(Some("t2"), &["task", "report", "j5", "done"]);
    assert_eq!(s.json(&["task", "get", "j4"])["state"], "done");
}

#[test]
fn a_task_becomes_ready_when_its_prerequisite_is_done() {
    let mut s = Session::new();
    let (r2, _) = master_and_worker(&mut s, "ok");
    s.json(&["task", "add", "一", "--summary", "s1", "--to", &r2]);
    s.json(&["task", "add", "二", "--summary", "s2", "--after", "j1"]);
    s.json_as(Some("t2"), &["task", "next"]);
    s.json_as(Some("t2"), &["task", "report", "j1", "done"]);
    assert_eq!(s.json(&["task", "get", "j2"])["state"], "ready");
}

#[test]
fn a_task_dispatched_ahead_of_its_prerequisite_is_delivered_once_it_is_done() {
    let mut s = Session::new();
    let (r2, _) = master_and_worker(&mut s, "ok");
    s.json(&["task", "add", "一", "--summary", "s1"]);
    let j2 = s.json(&[
        "task",
        "add",
        "二",
        "--summary",
        "s2",
        "--after",
        "j1",
        "--to",
        &r2,
    ]);
    assert_eq!(
        (
            j2["state"].as_str().unwrap(),
            j2["assignee"].as_str().unwrap()
        ),
        ("queued", "r2"),
        "派出去就记成排队中，只有送达等前置"
    );
    assert_eq!(j2["after"], json!(["j1"]));
    sleep(Duration::from_millis(600));
    assert_eq!(deliver_count(&s), 0, "前置没做完，不送");
    s.json(&["task", "dispatch", "j1", "--to", &r2]);
    wait_until("j1 送达", || deliver_count(&s) == 1);
    s.json_as(Some("t2"), &["task", "next"]);
    s.json_as(Some("t2"), &["task", "report", "j1", "done"]);
    wait_until("前置齐了，j2 自动送来", || {
        delivered_to(&s, "r2")
            .iter()
            .any(|d| d["text"].as_str().is_some_and(|t| t.contains("j2")))
    });
    assert_eq!(s.json(&["task", "get", "j2"])["delivered"], true);
}

#[test]
fn a_worker_cannot_start_a_task_that_still_waits_for_its_prerequisite() {
    let mut s = Session::new();
    let (r2, _) = master_and_worker(&mut s, "ok");
    s.json(&["task", "add", "一", "--summary", "s1"]);
    s.json(&[
        "task",
        "add",
        "二",
        "--summary",
        "s2",
        "--after",
        "j1",
        "--to",
        &r2,
    ]);
    let (code, error) = s.err_as(Some("t2"), &["task", "report", "j2", "running"]);
    assert_eq!(
        (code, error["kind"].as_str().unwrap()),
        (9, "prereqs_pending"),
        "提前派出去的任务不能越过前置开始干"
    );
    assert_eq!(s.json(&["task", "get", "j2"])["state"], "queued");
}

#[test]
fn a_quiet_worker_whose_instance_is_still_alive_is_not_reported() {
    let mut s = Session::new();
    let (r2, _) = master_and_worker(&mut s, "ok");
    s.json(&["task", "add", "一", "--summary", "s1", "--to", &r2]);
    wait_until("第一条通知", || deliver_count(&s) == 1);
    s.json_as(Some("t2"), &["task", "next"]);
    backdate_reports(&s, "j1", 90);
    sleep(Duration::from_millis(800));
    assert!(
        delivered_to(&s, "r1").is_empty(),
        "探活说实例还在，就算 90 分钟没上报也不惊动上级"
    );
    assert_eq!(s.json(&["task", "get", "j1"])["state"], "running");
}

#[test]
fn a_quiet_worker_whose_instance_is_gone_is_marked_lost() {
    let mut s = Session::new();
    let (r2, _) = master_and_worker(&mut s, "ok");
    s.json(&["task", "add", "一", "--summary", "s1", "--to", &r2]);
    wait_until("第一条通知", || deliver_count(&s) == 1);
    s.json_as(Some("t2"), &["task", "next"]);
    // 插件不知道实例没了（没发 gone），只有探活能看出来。
    std::fs::write(s.fake_dir().join("stopped"), "r2\n").unwrap();
    backdate_reports(&s, "j1", 90);
    wait_until("探活发现实例不在了", || {
        s.json(&["task", "get", "j1"])["state"] == "lost"
    });
    wait_until("上级收到结束通知", || got(&s, "r1", "j1「一」丢失"));
}

#[test]
fn a_quiet_worker_that_cannot_be_probed_is_reported_to_its_superior() {
    let mut s = Session::new();
    let (r2, _) = master_and_worker(&mut s, "bad-probe");
    s.json(&["task", "add", "一", "--summary", "s1", "--to", &r2]);
    wait_until("第一条通知", || deliver_count(&s) == 1);
    s.json_as(Some("t2"), &["task", "next"]);
    assert_eq!(
        s.json(&["task", "get", "j1"])["state"],
        "running",
        "先领到手"
    );
    backdate_reports(&s, "j1", 90);
    wait_until("探不出死活才提醒上级", || {
        got(&s, "r1", "查不到执行者 r2 的实例状态")
    });
}

#[test]
fn a_quiet_worker_with_nobody_to_tell_still_records_the_check() {
    let mut s = Session::new();
    let (r2, _) = master_and_worker(&mut s, "bad-probe");
    // 操作者直接建的任务：上级就是操作者，探不出死活也没处说。
    s.json_as(None, &["task", "add", "一", "--summary", "s1", "--to", &r2]);
    wait_until("第一条通知", || deliver_count(&s) == 1);
    s.json_as(Some("t2"), &["task", "next"]);
    backdate_reports(&s, "j1", 90);
    wait_until("这一期照样记一笔检查", || {
        silent_checked_at(&s, "j1").is_some()
    });
    assert!(delivered_to(&s, "r1").is_empty(), "没有上级可通知");
    assert_eq!(s.json_as(None, &["task", "get", "j1"])["state"], "running");
}

#[test]
fn an_instance_that_is_gone_loses_its_task() {
    let mut s = Session::new();
    let (r2, _) = master_and_worker(&mut s, "gone-on-file");
    s.json(&["task", "add", "一", "--summary", "s1", "--to", &r2]);
    s.json_as(Some("t2"), &["task", "next"]);
    std::fs::write(s.fake_dir().join("gone-t2"), "").unwrap();
    wait_until("任务丢失", || {
        s.json(&["task", "get", "j1"])["state"] == "lost"
    });
    assert_eq!(s.json(&["agent", "ls", "--json"])[1]["state"], "gone");
    assert_eq!(
        s.err(&["task", "dispatch", "j1", "--to", &r2]).1["kind"],
        "gone",
        "可以重派，但不能派给已经不在的"
    );
    let fresh = s.json(&["agent", "create", "echo", "--cwd", "/repo"])["id"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(
        s.json(&["task", "dispatch", "j1", "--to", &fresh])["attempt"],
        2,
        "重派是新的一次尝试"
    );
}

#[test]
fn a_holder_splits_its_task_and_each_agent_sees_only_its_own_layer() {
    let mut s = Session::new();
    split_family(&mut s);
    assert_eq!(
        s.json(&["agent", "ls", "--json"]).as_array().unwrap().len(),
        2,
        "r2 看得到自己建的 r3"
    );
    assert_eq!(
        s.json(&["task", "ls", "--json"]).as_array().unwrap().len(),
        2,
        "r2 看得到整棵子树：j1 和 j2"
    );
    s.as_terminal(Some("t1"));
    let mine = s.json(&["task", "ls", "--json"]);
    assert_eq!(
        mine.as_array()
            .unwrap()
            .iter()
            .map(|t| t["id"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["j1"],
        "主控只看得到自己那一层"
    );
    assert_eq!(s.err(&["task", "get", "j2"]).1["kind"], "not_found");
    assert_eq!(
        s.json(&["agent", "ls", "--json"]).as_array().unwrap().len(),
        2,
        "主控看不到 r3"
    );
}

#[test]
fn rehanding_a_parent_hands_over_its_whole_subtree() {
    let mut s = Session::new();
    let (r2, r3) = split_family(&mut s);
    s.as_terminal(Some("t1"));
    s.json(&["agent", "stop", &r2]);
    assert_eq!(s.json(&["task", "get", "j1"])["state"], "lost");
    assert_eq!(
        s.json_as(None, &["task", "get", "j2"])["state"],
        "queued",
        "下级的任务不动"
    );
    std::fs::write(s.fake_dir().join("agents"), "t1\nt2\nt3\nt4\n").unwrap();
    let r4 = s.json(&["agent", "create", "echo", "--cwd", "/repo"])["id"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(
        s.json(&["task", "dispatch", "j1", "--to", &r4])["attempt"],
        2
    );
    assert_eq!(
        s.json(&["task", "ls", "--json"]).as_array().unwrap().len(),
        1,
        "主控还是只看得到 j1"
    );
    let mine = s.json_as(Some("t4"), &["task", "ls", "--json"]);
    assert_eq!(
        mine.as_array()
            .unwrap()
            .iter()
            .map(|t| t["id"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["j1", "j2"]
    );
    assert!(
        s.json_as(Some("t4"), &["agent", "ls", "--json"])
            .as_array()
            .unwrap()
            .iter()
            .any(|a| a["id"] == r3),
        "接手的人看得到子树里的 Agent"
    );
    assert!(
        s.json_as(Some("t4"), &["task", "note", "j2", "接着做"])
            .is_object(),
        "也管得了"
    );
    assert_eq!(
        s.err_as(Some("t4"), &["task", "get", "j9"]).1["kind"],
        "not_found"
    );
}

#[test]
fn a_task_assigned_to_itself_is_not_reported_back_to_the_assignee() {
    let mut s = Session::new();
    let (r2, _) = master_and_worker(&mut s, "ok");
    // 执行 Agent r2 建任务派给自己，领了干完申报。
    s.as_terminal(Some("t2"));
    s.json(&["task", "add", "写接口", "--summary", "s", "--to", &r2]);
    s.json(&["task", "next"]);
    s.json(&["task", "report", "j1", "done", "--result", "写好了"]);
    // 通知循环节拍 100ms，等几个节拍确认不会冒出给自己的完成通知。
    std::thread::sleep(std::time::Duration::from_millis(500));
    assert!(
        !got(&s, "r2", "完成，运行 tbus task get j1"),
        "派给自己的任务结束了不用再通知自己：{:?}",
        delivered_to(&s, "r2")
    );
    assert_eq!(s.json(&["task", "get", "j1"])["result"], "写好了");
}

#[test]
fn a_bare_plugin_name_is_launched_from_the_root_plugins_dir() {
    let mut s = Session::new();
    let nested = s.paths().root.join("plugins/fake");
    std::fs::create_dir_all(&nested).unwrap();
    let target = nested.join("fake");
    std::fs::copy(fake_plugin_exe(), &target).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    std::fs::write(
        s.paths().config,
        "[plugin.fake]\ncommand = ['fake', '--fake-plugin', 'ok']\n",
    )
    .unwrap();
    std::fs::write(s.fake_dir().join("agents"), "t1\n").unwrap();
    s.as_terminal(Some("t1"));
    let agent = s.json(&["agent", "create", "echo", "--cwd", "/repo"]);
    assert_eq!(
        agent["runtime_id"], "t2",
        "裸名插件从根目录 plugins/ 拉起并完成握手"
    );
}

#[test]
fn an_ended_task_is_pushed_to_the_superior_until_it_is_taken() {
    let mut s = Session::new();
    let (r2, _) = master_and_worker(&mut s, "ok");
    s.json(&["task", "add", "写接口", "--summary", "s", "--to", &r2]);
    s.json_as(Some("t2"), &["task", "next"]);
    s.json_as(
        Some("t2"),
        &["task", "report", "j1", "done", "--result", "接口写好了"],
    );
    wait_until("上级收到完成通知", || {
        got(&s, "r1", "j1「写接口」完成，运行 tbus task get j1 取结果")
    });
    assert_eq!(
        s.json_as(None, &["task", "get", "j1"])["collected"],
        false,
        "通知送达不等于取走（以操作者身份看，不算取走）"
    );
    assert_eq!(
        s.json(&["task", "get", "j1"])["result"],
        "接口写好了",
        "上级按通知来取结果"
    );
    assert_eq!(s.json(&["task", "get", "j1"])["collected"], true);
}

#[test]
fn a_workers_note_reaches_the_scheduler_of_its_requirement() {
    let mut s = Session::new();
    let (r2, _) = master_and_worker(&mut s, "ok");
    s.json(&[
        "req",
        "init",
        "需求甲",
        "--summary",
        "s",
        "--scheduler",
        "self",
    ]);
    s.json(&[
        "task",
        "add",
        "子任务",
        "--summary",
        "s",
        "--under",
        "j1",
        "--to",
        &r2,
    ]);
    s.json_as(Some("t2"), &["task", "next"]);
    // 刚领取、还没写附注：通知循环跑几个节拍也不该冒出「有新的上报」。
    sleep(Duration::from_millis(500));
    assert!(
        !got(&s, "r1", "有新的上报"),
        "领取任务本身不是上报：{:?}",
        delivered_to(&s, "r1")
    );
    s.json_as(Some("t2"), &["task", "note", "j2", "做到一半了"]);
    wait_until("调度 Agent 收到上报", || {
        got(&s, "r1", "j2 有新的上报，运行 tbus task notes j2 查看")
    });
    sleep(Duration::from_millis(500));
    assert_eq!(
        delivered_to(&s, "r1")
            .iter()
            .filter(|d| d["text"].as_str().unwrap().contains("有新的上报"))
            .count(),
        1,
        "一条附注只通知一次"
    );
    assert!(
        !delivered_to(&s, "r2")
            .iter()
            .any(|d| d["text"].as_str().unwrap().contains("有新附注")),
        "执行方自己写的附注不会再通知它自己"
    );
}

#[test]
fn the_last_subtask_still_reports_to_its_scheduler_when_the_requirement_closes() {
    let mut s = Session::new();
    s.config("ok");
    std::fs::write(s.fake_dir().join("agents"), "t1\nt2\nt3\nt4\n").unwrap();
    s.as_terminal(Some("t1"));
    let r2 = s.json(&["agent", "create", "echo", "--cwd", "/repo"]);
    let r3 = s.json(&["agent", "create", "echo", "--cwd", "/repo"]);
    let r4 = s.json(&["agent", "create", "echo", "--cwd", "/repo"]);
    let t2 = r2["runtime_id"].as_str().unwrap().to_owned();
    let t3 = r3["runtime_id"].as_str().unwrap().to_owned();
    let t4 = r4["runtime_id"].as_str().unwrap().to_owned();
    // r1 建需求 j1 派给 r4 当调度 Agent；r4 领取后建两个子任务 j2、j3 派给 r2、r3。
    s.json(&[
        "req",
        "init",
        "需求甲",
        "--summary",
        "s",
        "--scheduler",
        r4["id"].as_str().unwrap(),
    ]);
    s.json_as(Some(&t4), &["task", "next"]);
    for (title, to) in [
        ("子任务一", r2["id"].as_str().unwrap()),
        ("子任务二", r3["id"].as_str().unwrap()),
    ] {
        s.json(&[
            "task",
            "add",
            title,
            "--summary",
            "s",
            "--under",
            "j1",
            "--to",
            to,
        ]);
    }
    s.json_as(Some(&t2), &["task", "next"]);
    s.json_as(Some(&t3), &["task", "next"]);
    // 调度 Agent 判定两个子任务都完成：最后一个子任务结束时需求同时关闭。
    s.json_as(
        Some(&t4),
        &["task", "report", "j2", "done", "--result", "过了"],
    );
    s.json_as(
        Some(&t4),
        &["task", "report", "j3", "done", "--result", "好了"],
    );
    wait_until(
        "调度 Agent 收到最后一个子任务的结束通知",
        || got(&s, "r4", "j3「子任务二」完成，运行 tbus task get j3 取结果"),
    );
    wait_until("创建者收到需求完成通知", || {
        got(&s, "r1", "j1「需求甲」完成，运行 tbus task get j1 取结果")
    });
    assert!(
        !got(&s, "r1", "j3「子任务二」完成"),
        "子任务的结束通知不回落给创建者：{:?}",
        delivered_to(&s, "r1")
    );
    // 取走：j1 是需求的回执（创建者），j3 是子任务的回执（调度 Agent）。
    assert_eq!(s.json(&["task", "get", "j1"])["collected"], true);
    let j3_as_scheduler = s.json_as(Some(&t4), &["task", "get", "j3"]);
    assert_eq!(
        j3_as_scheduler["collected"], true,
        "需求关闭后调度 Agent 仍然取得到子任务的结果：{j3_as_scheduler}"
    );
    sleep(Duration::from_millis(300));
    assert_eq!(
        delivered_to(&s, "r4")
            .iter()
            .filter(|d| d["text"].as_str().unwrap().contains("j3「子任务二」完成"))
            .count(),
        1,
        "调度 Agent 取走之后不再重复通知"
    );
}

#[test]
fn a_requirement_scheduler_monitors_and_the_creator_keeps_splitting_tasks() {
    let mut s = Session::new();
    s.config("ok");
    std::fs::write(s.fake_dir().join("agents"), "t1\nt2\nt3\nt4\n").unwrap();
    s.as_terminal(Some("t1"));
    let r2 = s.json(&["agent", "create", "echo", "--cwd", "/repo"]);
    let r3 = s.json(&["agent", "create", "echo", "--cwd", "/repo"]);
    // r1 建需求，新拉一个调度 Agent r4；它领取 j1 后成为调度 Agent。
    let opened = s.json(&[
        "req",
        "init",
        "需求甲",
        "--summary",
        "s",
        "--scheduler",
        "echo",
        "--cwd",
        "/repo",
    ]);
    let t4 = opened["scheduler"]["runtime_id"]
        .as_str()
        .unwrap()
        .to_owned();
    s.json_as(Some(&t4), &["task", "next"]);
    // r4 持有需求后，r1 仍能在需求下拆分、派发任务。
    let j1 = s.json(&[
        "task",
        "add",
        "子任务一",
        "--summary",
        "s",
        "--under",
        "j1",
        "--to",
        r2["id"].as_str().unwrap(),
    ])["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let j2 = s.json(&[
        "task",
        "add",
        "子任务二",
        "--summary",
        "s",
        "--under",
        "j1",
        "--to",
        r3["id"].as_str().unwrap(),
    ])["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let t2 = r2["runtime_id"].as_str().unwrap();
    let t3 = r3["runtime_id"].as_str().unwrap();
    s.json_as(Some(t2), &["task", "next"]);
    s.json_as(Some(t3), &["task", "next"]);
    // 执行方写附注：调度 Agent 收到上报。
    s.json_as(Some(t2), &["task", "note", &j1, "做完了"]);
    wait_until("调度 Agent 收到上报", || {
        got(&s, "r4", "有新的上报，运行 tbus task notes")
    });

    // 调度 Agent 判定子任务完成（它不持有子任务）。
    s.json_as(
        Some(&t4),
        &["task", "report", &j1, "done", "--result", "过了"],
    );
    wait_until("调度 Agent 收到子任务结束通知", || {
        got(&s, "r4", &format!("{j1}「子任务一」完成"))
    });
    assert!(
        !got(&s, "r1", &format!("{j1}「子任务一」完成")),
        "创建者不收子任务的完成通知"
    );
    // 最后一个子任务结束，需求自动完成并通知创建者。
    s.json_as(
        Some(t3),
        &["task", "report", &j2, "done", "--result", "好了"],
    );
    wait_until("创建者收到需求完成通知", || {
        got(&s, "r1", "j1「需求甲」完成，运行 tbus task get j1 取结果")
    });
    assert_eq!(s.json(&["task", "get", "j1"])["state"], "done");
    assert_eq!(s.json(&["task", "get", "j1"])["collected"], true);
    // 调度 Agent 不能手工结束需求。
    assert_eq!(
        s.err_as(Some(&t4), &["task", "report", "j1", "done"]).1["kind"],
        "not_dispatchable"
    );
}

#[test]
fn a_silent_limit_must_be_a_positive_number_of_minutes() {
    let mut s = Session::new();
    let (r2, _) = master_and_worker(&mut s, "ok");
    assert_eq!(
        s.err(&[
            "task",
            "add",
            "一",
            "--summary",
            "s",
            "--to",
            &r2,
            "--silent-timeout",
            "0"
        ])
        .1["kind"],
        "invalid_params"
    );
    assert_eq!(
        s.json(&["task", "ls", "--json"]).as_array().unwrap().len(),
        0
    );
    assert_eq!(
        s.err(&["task", "dispatch", "j9", "--to", &r2, "--silent-timeout=-3"])
            .1["kind"],
        "invalid_params"
    );
}

#[test]
fn a_crashed_plugin_is_restarted_and_its_agents_are_probed() {
    let mut s = Session::new();
    s.set_env("BUS_RESTART_MS", "200");
    let (r2, _) = master_and_worker(&mut s, "crash-once");
    wait_until("插件重启并登记", || {
        s.json(&["server", "status"])["plugins"][0]["state"] == "ready"
    });
    assert_eq!(
        s.json(&["agent", "ls", "--json"])[1]["state"],
        "idle",
        "对账之后实例还在"
    );
    s.json(&["task", "add", "一", "--summary", "s1", "--to", &r2]);
    wait_until("送达", || deliver_count(&s) == 1);
}

#[test]
fn a_launch_cut_off_by_a_crash_is_resolved_by_probing() {
    let mut s = Session::new();
    s.set_env("TBUS_PLUGIN_TIMEOUT_MS", "500");
    s.config("crash-after-start");
    std::fs::write(s.fake_dir().join("agents"), "t1\n").unwrap();
    s.as_terminal(Some("t1"));
    assert_eq!(
        s.err(&["agent", "create", "echo", "--cwd", "/repo"]).1["kind"],
        "unavailable"
    );
    assert_eq!(s.json(&["agent", "ls", "--json"])[1]["state"], "starting");
    s.json(&["server", "stop"]);
    s.config("ok");
    assert_eq!(
        s.json(&["agent", "ls", "--json"])[1]["state"],
        "idle",
        "重启后按实例编号找到了它"
    );
    assert_eq!(s.json(&["agent", "ls", "--json"])[1]["runtime_id"], "t2");
}

#[test]
fn a_launch_stuck_under_an_unavailable_plugin_is_closed_out() {
    let mut s = Session::new();
    s.set_env("TBUS_PLUGIN_TIMEOUT_MS", "500");
    s.set_env("BUS_RESTART_MS", "100");
    s.config("crash-and-stay-down");
    std::fs::write(s.fake_dir().join("agents"), "t1\n").unwrap();
    s.as_terminal(Some("t1"));
    assert_eq!(
        s.err(&["agent", "create", "echo", "--cwd", "/repo"]).1["kind"],
        "unavailable"
    );
    assert_eq!(s.json(&["agent", "ls", "--json"])[1]["state"], "starting");
    wait_until("插件不可用之后拉起中的记录收口", || {
        s.json(&["agent", "ls", "--json"])[1]["state"] == "gone"
    });
    let a = s.json(&["agent", "ls", "--json"]);
    assert_eq!(a[1]["gone_reason"], "插件不可用，拉起没有完成");
    assert_eq!(
        s.json(&["server", "status"])["plugins"][0]["state"],
        "unavailable"
    );
}

#[test]
fn a_launch_that_never_happened_leaves_a_gone_record() {
    let mut s = Session::new();
    s.set_env("TBUS_PLUGIN_TIMEOUT_MS", "500");
    s.config("hang-start");
    std::fs::write(s.fake_dir().join("agents"), "t1\n").unwrap();
    s.as_terminal(Some("t1"));
    s.err(&["agent", "create", "echo", "--cwd", "/repo"]);
    s.json(&["server", "stop"]);
    s.config("ok");
    assert_eq!(s.json(&["agent", "ls", "--json"])[1]["state"], "gone");
}

#[test]
fn an_undelivered_task_is_delivered_again_after_a_restart() {
    let mut s = Session::new();
    let (r2, _) = master_and_worker(&mut s, "hang-deliver");
    s.json(&["task", "add", "一", "--summary", "s1", "--to", &r2]);
    std::thread::sleep(std::time::Duration::from_millis(300));
    assert_eq!(deliver_count(&s), 0);
    s.json(&["server", "stop"]);
    s.config("ok");
    s.json(&["server", "status"]);
    wait_until("重启后补送", || deliver_count(&s) == 1);
    assert_eq!(deliver_count(&s), 1, "只补送一次");
}

#[test]
fn a_plugin_removed_from_the_config_makes_its_agents_gone() {
    let mut s = Session::new();
    master_and_worker(&mut s, "ok");
    s.json(&["server", "stop"]);
    std::fs::write(s.root().join("home/config/config.toml"), "").unwrap();
    let a = s.json(&["agent", "ls", "--json"]);
    assert_eq!(a.as_array().unwrap().last().unwrap()["state"], "gone");
    assert_eq!(s.json(&["server", "status"])["plugins"], json!([]));
}

#[test]
fn late_and_duplicate_messages_are_ignored() {
    let mut s = Session::new();
    let (r2, _) = master_and_worker(&mut s, "noisy");
    // 噪声模式对每次送达都谎报收件人没了，主控也会被报成不在：后面的检查
    // 都以操作者的身份看整本账。
    s.as_terminal(None);
    assert_eq!(
        s.json(&["agent", "ls", "--json"]).as_array().unwrap().len(),
        2,
        "不认识的实例编号不产生记录"
    );
    s.json(&["task", "add", "一", "--summary", "s1", "--to", &r2]);
    wait_until("任务丢失", || {
        s.json(&["task", "get", "j1"])["state"] == "lost"
    });
    assert_eq!(
        s.json(&["task", "add", "二", "--summary", "s2"])["id"],
        "j2",
        "之后的命令照常"
    );
    assert!(s.root().join("home/logs/tbus.log").exists());
}

#[test]
fn a_handshake_that_failed_is_not_restarted_when_its_process_exits() {
    let mut s = Session::new();
    s.set_env("BUS_RESTART_MS", "200");
    s.config("bad-version-exit");
    let first = s.json(&["server", "status"]);
    assert_eq!(first["plugins"][0]["state"], "unavailable");
    std::thread::sleep(std::time::Duration::from_millis(1500));
    let second = s.json(&["server", "status"]);
    assert_eq!(second["pid"], first["pid"], "常驻进程自己没重启");
    assert_eq!(
        second["plugins"][0]["state"], "unavailable",
        "握手失败的插件不重启"
    );
    assert_eq!(
        s.read("launched").lines().count(),
        1,
        "插件进程没有被重新拉起"
    );
}

#[test]
fn the_whole_scenario_from_the_design_runs_end_to_end() {
    let mut s = Session::new();
    let (r2, _) = master_and_worker(&mut s, "ok"); // 1 到 3：主控被登记成 r1，建 Agent 得到 r2
    assert_eq!(s.json(&["agent", "ls", "--json"])[0]["id"], "r1");
    let j = s.json(&[
        "task",
        "add",
        "写接口",
        "--summary",
        "给订单模块补齐增删改查的 REST 接口",
        "--to",
        &r2,
    ]);
    assert_eq!(j["id"], "j1"); // 4. 建任务并派发
    wait_until("通知送达", || deliver_count(&s) == 1); // 5. 插件送达通知，执行者领取并申报
    s.json_as(Some("t2"), &["task", "next"]);
    s.json_as(
        Some("t2"),
        &["task", "report", "j1", "done", "--result", "接口写好了"],
    );
    wait_until("6. 主控收到完成通知", || {
        got(&s, "r1", "j1「写接口」完成，运行 tbus task get j1 取结果")
    });
    assert_eq!(s.json(&["task", "get", "j1"])["result"], "接口写好了");
}
