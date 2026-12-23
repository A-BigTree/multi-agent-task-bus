mod common;
use common::*;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::io::BufRead;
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
    // hello 失败了，插件没有状态：identify 不干活，回 not_ready。
    assert_eq!(
        p.call("identify", json!({})).unwrap_err()["kind"],
        "not_ready",
        "没握上手的插件不认领"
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
fn fake_hc_events_prints_a_snapshot_then_streams_finish_and_remove() {
    let f = Fixture::new();
    let t = f.hc_json(&[
        "run",
        "--bg",
        "--json",
        "--label",
        "task-bus=r2",
        "--cwd",
        "/tmp",
        "--",
        env!("CARGO_BIN_EXE_fake_agent"),
        "master",
        f.agent_dir().to_str().unwrap(),
    ])["address"]
        .as_str()
        .unwrap()
        .to_owned();
    let mut ev = std::process::Command::new(f.hc_bin())
        .args(["events", "--json", "--terminal", &t])
        .envs(f.hc_env())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut lines = std::io::BufReader::new(ev.stdout.take().unwrap()).lines();
    let snap: Value = serde_json::from_str(&lines.next().unwrap().unwrap()).unwrap();
    assert_eq!(snap["terminals"][0]["address"], t);
    f.hc_json(&["kill", "--json", &t]);
    let mut got_finished = false;
    for line in lines.by_ref().take(10) {
        let v: Value = serde_json::from_str(&line.unwrap()).unwrap();
        if v["method"] == "event"
            && v["params"]["type"] == "finished"
            && v["params"]["terminal"] == t
        {
            got_finished = true;
            break;
        }
    }
    let _ = ev.kill();
    let _ = ev.wait();
    assert!(got_finished);
}

#[test]
fn identify_claims_terminals_that_report_status_and_ignores_shells_and_finished() {
    let f = Fixture::new();
    // t1：没在配置里出现过的程序，只要自己上报了状态就认领；argv 不参与识别。
    f.seed_terminal(
        "t1",
        Some("lead"),
        &["/bin/zsh", "-l"],
        "/repo",
        Some("idle"),
        true,
    );
    // t2：活着但从没上报状态（普通 shell），不认领。
    f.seed_terminal("t2", None, &["/bin/zsh"], "/repo", None, true);
    // t3：已结束的不认领，哪怕它上报过状态。
    f.seed_terminal(
        "t3",
        None,
        &["mf", "-m", "glm-5.4"],
        "/repo",
        Some("idle"),
        false,
    );
    // t4：没起名、上报了状态，名字退到程序自报的 app。
    f.seed_terminal(
        "t4",
        None,
        &["/bin/zsh", "-l"],
        "/repo",
        Some("working"),
        true,
    );
    // t5：命令正好是配置里的种类，但从没上报状态，也不认领（配置只管拉起）。
    f.seed_terminal("t5", None, &["mf", "-m", "glm-5.4"], "/repo", None, true);
    let mut p = f.plugin();
    p.hello(&f.herdr_config_with(&[("mf-glm", &["mf", "-m", "glm-5.4"])]))
        .unwrap();
    let ok = p
        .call("identify", json!({"env": {"HC_TERMINAL_ID": "t1"}}))
        .unwrap();
    assert_eq!(
        (
            ok["runtime_id"].as_str().unwrap(),
            ok["name"].as_str().unwrap(),
            ok["cwd"].as_str().unwrap()
        ),
        ("t1", "lead", "/repo")
    );
    assert_eq!(
        (
            ok["extra"]["tool"].as_str().unwrap(),
            ok["extra"]["command"].as_str().unwrap()
        ),
        ("agent", "/bin/zsh -l")
    );
    let unnamed = p
        .call("identify", json!({"env": {"HC_TERMINAL_ID": "t4"}}))
        .unwrap();
    assert_eq!(unnamed["name"].as_str().unwrap(), "agent");
    assert_eq!(
        p.call("identify", json!({"env": {"HC_TERMINAL_ID": "t2"}}))
            .unwrap()["none"],
        true,
        "没上报状态的 shell 不是 Agent"
    );
    assert_eq!(
        p.call("identify", json!({"env": {"HC_TERMINAL_ID": "t3"}}))
            .unwrap()["none"],
        true,
        "已结束的不认领"
    );
    assert_eq!(
        p.call("identify", json!({"env": {"HC_TERMINAL_ID": "t5"}}))
            .unwrap()["none"],
        true,
        "命令命中配置种类但没上报状态，也不认领"
    );
    assert_eq!(
        p.call("identify", json!({"env": {"HC_TERMINAL_ID": "t99"}}))
            .unwrap()["none"],
        true,
        "不存在的不认领"
    );
    assert_eq!(
        p.call("identify", json!({"env": {}})).unwrap()["none"],
        true
    );
}

#[test]
fn start_passes_label_cwd_native_params_and_survives_name_collisions_and_cjk_names() {
    let f = Fixture::new();
    let mut p = f.plugin_with_env(&[("HC_TERMINAL_ID", "t1")]);
    p.hello(&f.herdr_config_worker()).unwrap();
    // 第一次用正常名字
    let r2 = p.call("start", json!({"instance": "r2", "kind": "worker", "name": "worker", "cwd": f.root_str(), "env": {"HC_TERMINAL_ID": "t1"}})).unwrap();
    let t2 = r2["runtime_id"].as_str().unwrap().to_owned();
    assert_eq!(r2["extra"]["params"], json!(["--no-notify"]));
    let rec = f.hc_json(&["get", "--json", &t2]);
    assert_eq!(
        (
            rec["labels"]["task-bus"].as_str().unwrap(),
            rec["parent"].as_str().unwrap(),
            rec["notify"].as_bool().unwrap()
        ),
        ("r2", "t1", false),
        "挂在调用方终端 t1 下，且带上了 --no-notify"
    );
    // 同名第二个（Review Focus #1）：遇到 name_taken 去掉名字重试
    let r3 = p.call("start", json!({"instance": "r3", "kind": "worker", "name": "worker", "cwd": f.root_str(), "env": {}})).unwrap();
    assert_ne!(r3["runtime_id"], t2);
    // 中文名字（Review Focus #1）：消毒为空，不带 --name 也能拉起
    let r4 = p.call("start", json!({"instance": "r4", "kind": "worker", "name": "审阅者", "cwd": f.root_str(), "env": {}})).unwrap();
    assert!(r4["runtime_id"].is_string());
    // 未知种类
    assert_eq!(
        p.call(
            "start",
            json!({"instance": "r5", "kind": "nope", "name": "x", "cwd": f.root_str(), "env": {}})
        )
        .unwrap_err()["kind"],
        "not_found"
    );
}

#[test]
fn start_attaches_the_new_terminal_to_the_caller_not_the_terminal_that_started_the_plugin() {
    let f = Fixture::new();
    // 插件进程继承了 t19k 的环境，但眼下派活的是 t1f5 里的调用方。
    let mut p = f.plugin_with_env(&[("HC_TERMINAL_ID", "t19k")]);
    p.hello(&f.herdr_config_worker()).unwrap();
    let attached = p
        .call(
            "start",
            json!({"instance": "r2", "kind": "worker", "name": "w2", "cwd": f.root_str(), "env": {"HC_TERMINAL_ID": "t1f5"}}),
        )
        .unwrap()["runtime_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let rec = f.hc_json(&["get", "--json", &attached]);
    assert_eq!(
        rec["parent"].as_str().unwrap(),
        "t1f5",
        "新终端挂在调用方终端下，而不是插件进程继承的 t19k"
    );
    // 调用方没有终端（操作者）：不挂到任何终端，更不挂到插件进程继承的那个。
    let detached = p
        .call(
            "start",
            json!({"instance": "r3", "kind": "worker", "name": "w3", "cwd": f.root_str(), "env": {}}),
        )
        .unwrap()["runtime_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let rec = f.hc_json(&["get", "--json", &detached]);
    assert!(rec["parent"].is_null(), "操作者建的终端不挂父终端");
}

#[test]
fn start_appends_args_after_the_kind_command_and_reports_the_full_command() {
    let f = Fixture::new();
    let mut p = f.plugin_with_env(&[("HC_TERMINAL_ID", "t1")]);
    p.hello(&f.herdr_config_worker()).unwrap();
    let ok = p
        .call(
            "start",
            json!({"instance": "r2", "kind": "worker", "name": "w", "cwd": f.root_str(), "env": {}, "args": ["--model", "x"]}),
        )
        .unwrap();
    let run = f
        .invocations()
        .into_iter()
        .find(|i| i["argv"][1] == "run")
        .expect("有一次 run 调用");
    let argv: Vec<&str> = run["argv"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    let cut = argv.iter().position(|a| *a == "--").unwrap();
    let exe = env!("CARGO_BIN_EXE_fake_agent");
    let dir = f.agent_dir_str();
    assert_eq!(
        &argv[cut + 1..],
        &[exe, "worker", &dir, "--model", "x"],
        "args 接在种类命令后面"
    );
    let command: Vec<&str> = ok["extra"]["command"]
        .as_str()
        .unwrap()
        .split(' ')
        .collect();
    assert_eq!(&command[command.len() - 2..], ["--model", "x"]);
    assert_eq!(command[0], exe, "extra.command 是实际拉起的完整命令");
}

#[test]
fn deliver_waits_for_working_sends_to_silent_and_refuses_blocked_and_not_started() {
    let f = Fixture::new();
    let mut p = f.plugin_with_env(&[
        ("BUS_HERDR_POLL_MS", "50"),
        ("FAKE_AGENT_BUSY_MS", "400"),
        ("FAKE_HC_STARTED_MS", "400"),
    ]);
    p.hello(&f.herdr_config_all_modes()).unwrap();
    // 1. 先 working 后 idle：等到 idle 才送
    let t_busy = p
        .call(
            "start",
            json!({"instance": "r2", "kind": "busy", "name": "b", "cwd": f.root_str(), "env": {}}),
        )
        .unwrap()["runtime_id"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(
        p.call(
            "deliver",
            json!({"instance": "r2", "runtime_id": t_busy, "text": "hello"})
        )
        .is_ok()
    );
    // 2. 不上报状态的 silent（Review Focus #2）：立刻送，started: null 算送到
    let t_silent = p.call("start", json!({"instance": "r3", "kind": "silent", "name": "s", "cwd": f.root_str(), "env": {}})).unwrap()["runtime_id"].as_str().unwrap().to_owned();
    assert!(
        p.call(
            "deliver",
            json!({"instance": "r3", "runtime_id": t_silent, "text": "带\"引号\n和🚀"})
        )
        .is_ok()
    );
    assert_eq!(f.sent().last().unwrap()["text"], "带\"引号\n和🚀");
    // 3. blocked：不带 --force，直接报 blocked
    let t_blk = p.call("start", json!({"instance": "r4", "kind": "blocked", "name": "k", "cwd": f.root_str(), "env": {}})).unwrap()["runtime_id"].as_str().unwrap().to_owned();
    wait_until("报出 blocked", || {
        f.hc_json(&["get", "--json", &t_blk])["status"]["state"] == "blocked"
    });
    assert_eq!(
        p.call(
            "deliver",
            json!({"instance": "r4", "runtime_id": t_blk, "text": "hi"})
        )
        .unwrap_err()["kind"],
        "blocked"
    );
    assert!(
        !f.invocations().iter().any(|i| i["argv"]
            .as_array()
            .unwrap()
            .iter()
            .any(|a| a == "--force"))
    );
    // 4. deaf（started: false）：算送不过去
    let t_deaf = p
        .call(
            "start",
            json!({"instance": "r5", "kind": "deaf", "name": "d", "cwd": f.root_str(), "env": {}}),
        )
        .unwrap()["runtime_id"]
        .as_str()
        .unwrap()
        .to_owned();
    wait_until("报出 idle", || {
        f.hc_json(&["get", "--json", &t_deaf])["status"]["state"] == "idle"
    });
    assert_eq!(
        p.call(
            "deliver",
            json!({"instance": "r5", "runtime_id": t_deaf, "text": "hi"})
        )
        .unwrap_err()["kind"],
        "not_started"
    );
}

#[test]
fn stop_kills_and_removes_and_cleans_up_an_abandoned_start() {
    let f = Fixture::new();
    let mut p = f.plugin();
    p.hello(&f.herdr_config_worker()).unwrap();
    let t2 = p.call("start", json!({"instance": "r2", "kind": "worker", "name": "w", "cwd": f.root_str(), "env": {}})).unwrap()["runtime_id"].as_str().unwrap().to_owned();
    assert!(
        p.call("stop", json!({"instance": "r2", "runtime_id": t2}))
            .is_ok()
    );
    assert_eq!(f.hc_err(&["get", "--json", &t2])["kind"], "not_found");
    // 停拉起中，且没拉起过：空 runtime_id 找不到也回 ok
    assert!(
        p.call("stop", json!({"instance": "r9", "runtime_id": ""}))
            .is_ok()
    );
    // 拉起进行到一半被停（Review Focus #5）：之后冒出来的终端要被收拾掉
    std::fs::write(f.hc_dir().join("delay-run-ms"), "500").unwrap();
    let start_id = p.request(
        "start",
        json!({"instance": "r3", "kind": "worker", "name": "w3", "cwd": f.root_str(), "env": {}}),
    );
    std::thread::sleep(Duration::from_millis(100));
    assert!(
        p.call("stop", json!({"instance": "r3", "runtime_id": ""}))
            .is_ok()
    );
    assert_eq!(
        p.reply(start_id, Duration::from_secs(5))
            .unwrap()
            .unwrap_err()["kind"],
        "gone"
    );
    assert!(
        f.hc_json(&["ls", "--all", "--json", "--label", "task-bus=r3"])["terminals"]
            .as_array()
            .unwrap()
            .is_empty(),
        "不能留孤儿终端"
    );
}

#[test]
fn probe_finds_created_by_label_reattaches_watch_and_keeps_live_joined_terminals() {
    let f = Fixture::new();
    // 先起一个插件拉起 r2，然后关掉这个插件（模拟插件崩溃重启）
    let t2 = {
        let mut p1 = f.plugin();
        p1.hello(&f.herdr_config_all_modes()).unwrap();
        p1.call("start", json!({"instance": "r2", "kind": "master", "name": "m2", "cwd": f.root_str(), "env": {}})).unwrap()["runtime_id"].as_str().unwrap().to_owned()
    };
    // 再塞一个没有 label 的外部 joined 主控终端 t1，和一个已结束的终端 t8
    f.seed_terminal("t1", Some("lead"), &["mf"], "/repo", Some("idle"), true);
    f.seed_terminal("t8", None, &["mf"], "/repo", None, false);
    // 新插件进程：用 probe 对账（r2 故意不传 runtime_id，测按 label 找回）
    let mut p2 = f.plugin();
    p2.hello(&f.herdr_config_all_modes()).unwrap();
    let res = p2
        .call(
            "probe",
            json!({"instances": [
                {"instance": "r1", "runtime_id": "t1"},
                {"instance": "r2", "runtime_id": null},
                {"instance": "r3", "runtime_id": null},
                {"instance": "r8", "runtime_id": "t8"},
            ]}),
        )
        .unwrap();
    assert_eq!(
        res["alive"],
        json!([{"instance": "r1", "runtime_id": "t1"}, {"instance": "r2", "runtime_id": t2}])
    );
    assert_eq!(res["gone"], json!(["r3", "r8"]));
    // 确认 r2 已经重新挂上盯梢（Review Focus #4）：这时 kill 它仍会发 gone
    f.hc_json(&["kill", "--json", &t2]);
    let n = p2
        .notification(Duration::from_secs(5))
        .expect("probe 补挂盯梢后 kill 仍要发 gone");
    assert_eq!(
        (
            n["method"].as_str().unwrap(),
            n["params"]["instance"].as_str().unwrap()
        ),
        ("gone", "r2")
    );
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

#[test]
fn a_dying_terminal_emits_gone_and_a_dropped_events_stream_recovers() {
    let f = Fixture::new();
    let mut p = f.plugin_with_env(&[("BUS_HERDR_EVENTS_RETRY_MS", "100")]);
    p.hello(&f.herdr_config_all_modes()).unwrap();
    // 1. 终端自己退出 → 发 gone
    let t2 = p.call("start", json!({"instance": "r2", "kind": "exit_soon", "name": "e", "cwd": f.root_str(), "env": {}})).unwrap()["runtime_id"].as_str().unwrap().to_owned();
    std::fs::write(f.agent_dir().join(format!("exit-{t2}")), "").unwrap();
    let n = p
        .notification(Duration::from_secs(5))
        .expect("应该收到 gone");
    assert_eq!(
        (
            n["method"].as_str().unwrap(),
            n["params"]["instance"].as_str().unwrap(),
            n["params"]["reason"].as_str().unwrap()
        ),
        ("gone", "r2", "exited")
    );
    // 2. hc events 进程断联，期间终端也死了（Review Focus #3）→ 恢复重连后从快照认出来报 gone
    let t3 = p.call("start", json!({"instance": "r3", "kind": "master", "name": "m", "cwd": f.root_str(), "env": {}})).unwrap()["runtime_id"].as_str().unwrap().to_owned();
    std::thread::sleep(Duration::from_millis(150));
    std::fs::write(f.hc_dir().join("drop-events"), "").unwrap();
    std::thread::sleep(Duration::from_millis(120));
    f.hc_json(&["kill", "--json", &t3]);
    std::fs::remove_file(f.hc_dir().join("drop-events")).unwrap();
    let n = p
        .notification(Duration::from_secs(5))
        .expect("重连后快照应补发 gone");
    assert_eq!(
        (
            n["method"].as_str().unwrap(),
            n["params"]["instance"].as_str().unwrap()
        ),
        ("gone", "r3")
    );
    // 3. 主动 stop 的终端不重复发 gone
    let t4 = p.call("start", json!({"instance": "r4", "kind": "master", "name": "m4", "cwd": f.root_str(), "env": {}})).unwrap()["runtime_id"].as_str().unwrap().to_owned();
    assert!(
        p.call("stop", json!({"instance": "r4", "runtime_id": t4}))
            .is_ok()
    );
    assert!(
        p.notification(Duration::from_millis(400)).is_none(),
        "主动停的不该再发 gone"
    );
}
