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
        s.bus(&["agent", "ls"]).status.success(),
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
            scope.spawn(|| s.bus(&["agent", "create", "echo", "--cwd", "/repo", "--json"]));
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
            scope.spawn(|| s.bus(&["agent", "create", "echo", "--cwd", "/repo", "--json"]));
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
    let out = s.bus_as(Some("t2"), &["task", "next"]);
    let text = String::from_utf8_lossy(out.stdout.as_bytes());
    for want in [
        "j1  写接口",
        "简要描述：给订单模块补齐增删改查的 REST 接口",
        "状态：进行中",
        "--- 全文 ---",
        "--- 怎么申报 ---",
        "bus task report j1 done --result-file <文件>",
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
    let none = s.bus_as(Some("t2"), &["task", "next"]);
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
    wait_until("第二条通知", || deliver_count(&s) == 2);
    assert!(delivered(&s)[1]["text"].as_str().unwrap().contains("j2"));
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
        "[bus] j1 有新附注。运行 bus task notes j1 查看。"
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
        let out = s.bus_as(Some("t3"), &["task", "report", "j1", "done", "--json"]);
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

fn wait_in<'a>(
    scope: &'a std::thread::Scope<'a, '_>,
    s: &'a Session,
    who: Option<&'a str>,
    args: &'a [&'a str],
) -> std::thread::ScopedJoinHandle<'a, Output> {
    scope.spawn(move || s.bus_as(who, args))
}

#[test]
fn wait_settles_at_once_when_nothing_is_open() {
    let mut s = Session::new();
    master_and_worker(&mut s, "ok");
    assert_eq!(s.json(&["wait"])["reason"], "settled");
}

#[test]
fn wait_returns_when_a_task_ends_and_does_not_repeat_a_taken_result() {
    let mut s = Session::new();
    let (r2, _) = master_and_worker(&mut s, "ok");
    s.json(&["task", "add", "一", "--summary", "s1", "--to", &r2]);
    let out = std::thread::scope(|scope| {
        let waiting = wait_in(scope, &s, Some("t1"), &["wait", "--json"]);
        std::thread::sleep(std::time::Duration::from_millis(300));
        s.json_as(Some("t2"), &["task", "next"]);
        s.json_as(Some("t2"), &["task", "report", "j1", "done"]);
        waiting.join().unwrap()
    });
    let r: Value = serde_json::from_slice(out.stdout.as_bytes()).unwrap();
    assert_eq!(r["reason"], "news");
    assert_eq!(
        (
            r["tasks"][0]["id"].as_str().unwrap(),
            r["actions"]["j1"].as_str().unwrap()
        ),
        ("j1", "ended")
    );
    assert_eq!(s.json(&["wait"])["reason"], "settled", "取走之后就不再提醒");
    assert_eq!(s.json(&["task", "get", "j1"])["collected"], true);
}

#[test]
fn a_task_that_finished_between_waits_is_still_reported() {
    let mut s = Session::new();
    let (r2, _) = master_and_worker(&mut s, "ok");
    s.json(&["task", "add", "一", "--summary", "s1", "--to", &r2]);
    s.json_as(Some("t2"), &["task", "next"]);
    s.json_as(Some("t2"), &["task", "report", "j1", "done"]);
    assert_eq!(
        s.json(&["wait"])["actions"]["j1"],
        "ended",
        "主控没在等的时候做完的，也不能漏"
    );
    assert_eq!(s.json(&["wait"])["reason"], "settled");
}

#[test]
fn wait_reports_a_task_that_became_ready() {
    let mut s = Session::new();
    master_and_worker(&mut s, "ok");
    assert_eq!(s.json(&["wait"])["reason"], "settled");
    s.json(&["task", "add", "一", "--summary", "s1"]);
    let r = s.json(&["wait"]);
    assert_eq!(
        (
            r["reason"].as_str().unwrap(),
            r["actions"]["j1"].as_str().unwrap()
        ),
        ("news", "ready")
    );
    s.json(&["task", "cancel", "j1"]);
    assert_eq!(s.json(&["wait"])["reason"], "settled", "处理掉了就不再提醒");
}

#[test]
fn wait_reports_an_unanswered_block_until_the_superior_answers() {
    let mut s = Session::new();
    let (r2, _) = master_and_worker(&mut s, "ok");
    s.json(&["task", "add", "一", "--summary", "s1", "--to", &r2]);
    s.json_as(Some("t2"), &["task", "next"]);
    s.json_as(
        Some("t2"),
        &["task", "report", "j1", "blocked", "--note", "缺文档"],
    );
    assert_eq!(s.json(&["wait"])["actions"]["j1"], "blocked");
    s.json(&["task", "note", "j1", "在这里"]);
    assert_eq!(
        s.json(&["wait", "--timeout", "1"])["reason"],
        "timeout",
        "答复之后不再算事"
    );
}

#[test]
fn wait_reports_a_task_stuck_behind_a_failed_prerequisite() {
    let mut s = Session::new();
    let (r2, _) = master_and_worker(&mut s, "ok");
    s.json(&["task", "add", "一", "--summary", "s1", "--to", &r2]);
    s.json(&["task", "add", "二", "--summary", "s2", "--after", "j1"]);
    s.json_as(Some("t2"), &["task", "next"]);
    s.json_as(
        Some("t2"),
        &["task", "report", "j1", "failed", "--note", "做不成"],
    );
    let r = s.json(&["wait"]);
    assert_eq!(r["actions"]["j2"], "stuck");
    assert_eq!(r["actions"]["j1"], "ended");
}

#[test]
fn wait_reports_a_notice_nobody_claimed_in_time() {
    let mut s = Session::new();
    s.set_env("BUS_UNCLAIMED_MS", "300");
    let (r2, _) = master_and_worker(&mut s, "swallow");
    s.json(&["task", "add", "一", "--summary", "s1", "--to", &r2]);
    wait_until("算作没人领", || {
        s.json(&["wait", "--timeout", "5"])["actions"]["j1"] == "unclaimed"
    });
}

#[test]
fn wait_times_out_as_a_check_in_with_exit_code_0() {
    let mut s = Session::new();
    let (r2, _) = master_and_worker(&mut s, "ok");
    s.json(&["task", "add", "一", "--summary", "s1", "--to", &r2]);
    s.json_as(Some("t2"), &["task", "next"]);
    let out = s.bus(&["wait", "--timeout", "1"]);
    assert!(out.status.success());
    assert!(
        String::from_utf8_lossy(out.stdout.as_bytes()).contains("j1")
            && String::from_utf8_lossy(out.stdout.as_bytes()).contains("进行中")
    );
}

#[test]
fn wait_on_a_task_out_of_scope_reports_not_found() {
    let mut s = Session::new();
    let (_r2, _) = master_and_worker(&mut s, "ok");
    s.json(&["task", "add", "一", "--summary", "s1"]);
    // 执行者点名等主控自己留着、没派给它的任务：范围之外，当不存在。
    let (code, err) = s.err_as(Some("t2"), &["wait", "j1"]);
    assert_eq!((err["kind"].as_str().unwrap(), code), ("not_found", 3));
    // 默认范围里也没有这条：签到不带出范围外的详情。
    let r = s.json_as(Some("t2"), &["wait"]);
    assert_eq!(r["reason"], "settled");
    assert!(
        r["tasks"].as_array().unwrap().is_empty(),
        "范围外的任务不进等待结果"
    );
}

#[test]
fn a_wait_timeout_past_the_limit_is_invalid_params_not_a_panic() {
    let mut s = Session::new();
    master_and_worker(&mut s, "ok");
    let (code, err) = s.err(&["wait", "--timeout", "1e20"]);
    assert_eq!((err["kind"].as_str().unwrap(), code), ("invalid_params", 6));
}

#[test]
fn wait_cut_by_a_stopping_daemon_reports_unavailable() {
    let mut s = Session::new();
    let (r2, _) = master_and_worker(&mut s, "ok");
    s.json(&["task", "add", "一", "--summary", "s1", "--to", &r2]);
    s.json_as(Some("t2"), &["task", "next"]);
    let out = std::thread::scope(|scope| {
        let waiting = wait_in(scope, &s, Some("t1"), &["wait"]);
        std::thread::sleep(std::time::Duration::from_millis(300));
        s.json(&["server", "stop"]);
        waiting.join().unwrap()
    });
    assert_eq!(out.status.code(), Some(5));
    assert!(String::from_utf8_lossy(out.stderr.as_bytes()).contains("unavailable"));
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
    s.set_env("BUS_PLUGIN_TIMEOUT_MS", "500");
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
    s.set_env("BUS_PLUGIN_TIMEOUT_MS", "500");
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
    s.set_env("BUS_PLUGIN_TIMEOUT_MS", "500");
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
    assert!(s.root().join("home/logs/bus.log").exists());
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
    let r = s.json(&["wait"]); // 6. 主控等到结果
    assert_eq!(
        (
            r["reason"].as_str().unwrap(),
            r["tasks"][0]["id"].as_str().unwrap()
        ),
        ("news", "j1")
    );
    assert_eq!(s.json(&["task", "get", "j1"])["result"], "接口写好了");
}
