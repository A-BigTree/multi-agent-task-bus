mod common;
use common::*;
// 任务书的导入行整行照抄；`Value` 目前还没人直接用到，压住未使用告警，
// 后续往本文件追加测试时若用上即可删。
#[allow(unused_imports)]
use serde_json::{Value, json};

#[test]
fn the_six_step_story_runs_through_bus_herdr_plugin_fake_hc_and_fake_agent() {
    let f = Fixture::new();
    f.write_herdr_config("");
    f.seed_terminal(
        "t1",
        Some("lead"),
        &[
            env!("CARGO_BIN_EXE_fake_agent"),
            "master",
            &f.agent_dir_str(),
        ],
        &f.root_str(),
        Some("idle"),
        true,
    );
    // 1-2. 主控调 bus，经 herdr-core 插件自动登记成 r1
    assert_eq!(f.bus_json(Some("t1"), &["agent", "ls"])[0]["id"], "r1");
    // 3. 主控建 Agent 得 r2，验证 extra 和假 hc 收到的参数
    let r2 = f.bus_json(
        Some("t1"),
        &[
            "agent",
            "create",
            "worker",
            "--cwd",
            &f.root_str(),
            "--name",
            "reviewer",
        ],
    );
    assert_eq!(
        (r2["id"].as_str().unwrap(), r2["runtime"].as_str().unwrap()),
        ("r2", "herdr-core")
    );
    assert_eq!(r2["extra"]["params"], json!(["--no-notify"]));
    let t2 = r2["runtime_id"].as_str().unwrap().to_owned();
    assert_eq!(
        f.hc_json(&["get", "--json", &t2])["parent"],
        "t1",
        "原样继承挂在主控下"
    );
    // 4-5. 建任务并派发 → 假 Agent 收通知自动领取并申报完成
    let j = f.bus_json(
        Some("t1"),
        &[
            "task",
            "add",
            "写接口",
            "--summary",
            "带\"引号和🚀",
            "--to",
            "r2",
        ],
    );
    assert_eq!(j["id"], "j1");
    // 6. 主控 wait 等到结果，get 取回正文
    let w = f.bus_json(Some("t1"), &["wait", "--timeout", "10"]);
    assert_eq!(
        (
            w["reason"].as_str().unwrap(),
            w["actions"]["j1"].as_str().unwrap()
        ),
        ("news", "ended")
    );
    assert_eq!(
        f.bus_json(Some("t1"), &["task", "get", "j1"])["result"],
        "完成:j1"
    );
    assert!(
        f.sent()
            .iter()
            .any(|m| m["text"].as_str().unwrap().contains("带\"引号和🚀"))
    );
}

#[test]
fn blocked_worker_receives_note_and_resumes_to_done() {
    let f = Fixture::new();
    f.write_herdr_config("");
    f.seed_terminal(
        "t1",
        Some("lead"),
        &[
            env!("CARGO_BIN_EXE_fake_agent"),
            "master",
            &f.agent_dir_str(),
        ],
        &f.root_str(),
        Some("idle"),
        true,
    );
    let r2 = f.bus_json(
        Some("t1"),
        &["agent", "create", "worker", "--cwd", &f.root_str()],
    )["id"]
        .as_str()
        .unwrap()
        .to_owned();
    f.bus_json(
        Some("t1"),
        &[
            "task",
            "add",
            "BLOCK:缺接口文档",
            "--summary",
            "会阻塞的任务",
            "--to",
            &r2,
        ],
    );
    let w1 = f.bus_json(Some("t1"), &["wait", "--timeout", "10"]);
    assert_eq!(w1["actions"]["j1"], "blocked");
    f.bus_json(Some("t1"), &["task", "note", "j1", "文档在 docs/api.md"]);
    let w2 = f.bus_json(Some("t1"), &["wait", "--timeout", "10"]);
    assert_eq!(w2["actions"]["j1"], "ended");
    assert_eq!(
        f.bus_json(Some("t1"), &["task", "get", "j1"])["result"],
        "附注已处理"
    );
}

#[test]
fn blocked_not_started_and_unclaimed_deliveries_surface_in_wait() {
    let mut f = Fixture::new();
    f.set_env("BUS_UNCLAIMED_MS", "300");
    f.write_herdr_config("");
    f.seed_terminal(
        "t1",
        Some("lead"),
        &[
            env!("CARGO_BIN_EXE_fake_agent"),
            "master",
            &f.agent_dir_str(),
        ],
        &f.root_str(),
        Some("idle"),
        true,
    );
    let r_blk = f.bus_json(
        Some("t1"),
        &["agent", "create", "blocked", "--cwd", &f.root_str()],
    )["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let r_deaf = f.bus_json(
        Some("t1"),
        &["agent", "create", "deaf", "--cwd", &f.root_str()],
    )["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let r_idle = f.bus_json(
        Some("t1"),
        &["agent", "create", "lurk", "--cwd", &f.root_str()],
    )["id"]
        .as_str()
        .unwrap()
        .to_owned();
    // 1. blocked 拒送
    f.bus_json(
        Some("t1"),
        &["task", "add", "一", "--summary", "s1", "--to", &r_blk],
    );
    wait_until("j1 送不过去", || {
        f.bus_json(Some("t1"), &["task", "get", "j1"])["delivery_error"].is_string()
    });
    // 2. deaf 回 started: false，算送不过去
    f.bus_json(
        Some("t1"),
        &["task", "add", "二", "--summary", "s2", "--to", &r_deaf],
    );
    wait_until("j2 未启动", || {
        f.bus_json(Some("t1"), &["task", "get", "j2"])["delivery_error"].is_string()
    });
    // 3. lurk 不报状态（started: null 算送到）且不领（模拟送达后没人领）
    f.bus_json(
        Some("t1"),
        &["task", "add", "三", "--summary", "s3", "--to", &r_idle],
    );
    wait_until("wait 报出三种异常", || {
        let a = &f.bus_json(Some("t1"), &["wait", "--timeout", "1"])["actions"];
        a["j1"] == "undelivered" && a["j2"] == "undelivered" && a["j3"] == "unclaimed"
    });
}

#[test]
fn exiting_worker_emits_gone_and_claim_switches_master_terminal() {
    let f = Fixture::new();
    f.write_herdr_config("");
    f.seed_terminal(
        "t1",
        Some("lead"),
        &[
            env!("CARGO_BIN_EXE_fake_agent"),
            "master",
            &f.agent_dir_str(),
        ],
        &f.root_str(),
        Some("idle"),
        true,
    );
    f.seed_terminal(
        "t9",
        Some("lead2"),
        &[
            env!("CARGO_BIN_EXE_fake_agent"),
            "master",
            &f.agent_dir_str(),
        ],
        &f.root_str(),
        Some("idle"),
        true,
    );
    let r2 = f.bus_json(
        Some("t1"),
        &["agent", "create", "exit_soon", "--cwd", &f.root_str()],
    );
    let t2 = r2["runtime_id"].as_str().unwrap().to_owned();
    f.bus_json(
        Some("t1"),
        &["task", "add", "一", "--summary", "s1", "--to", "r2"],
    );
    wait_until("送达", || {
        f.bus_json(Some("t1"), &["task", "get", "j1"])["delivered"] == true
    });
    std::fs::write(f.agent_dir().join(format!("exit-{t2}")), "").unwrap();
    wait_until("任务丢失", || {
        f.bus_json(Some("t1"), &["task", "get", "j1"])["state"] == "lost"
    });
    assert_eq!(f.bus_json(Some("t1"), &["agent", "ls"])[1]["state"], "gone");
    // 认领换终端
    assert_eq!(
        f.bus_json(Some("t9"), &["agent", "claim", "r1"])["runtime_id"],
        "t9"
    );
    assert_eq!(
        f.bus_json(Some("t9"), &["task", "get", "j1"])["state"],
        "lost"
    );
}

#[test]
fn restart_reconciles_interrupted_launch_and_redelivers_pending_notice() {
    let mut f = Fixture::new();
    f.set_env("BUS_PLUGIN_TIMEOUT_MS", "250");
    f.write_herdr_config("");
    f.seed_terminal(
        "t1",
        Some("lead"),
        &[
            env!("CARGO_BIN_EXE_fake_agent"),
            "master",
            &f.agent_dir_str(),
        ],
        &f.root_str(),
        Some("idle"),
        true,
    );
    assert_eq!(f.bus_json(Some("t1"), &["agent", "ls"])[0]["id"], "r1");
    // 1. 拉起超时：账上停在 starting，没有 runtime_id，但假 hc 最终还是把终端拉起来了
    std::fs::write(f.hc_dir().join("delay-run-ms"), "600").unwrap();
    assert_eq!(
        f.bus_err(
            Some("t1"),
            &["agent", "create", "worker", "--cwd", &f.root_str()]
        )
        .1["kind"],
        "unavailable"
    );
    assert_eq!(
        f.bus_json(Some("t1"), &["agent", "ls"])[1]["state"],
        "starting"
    );
    wait_until("假 hc 后台拉起完成", || {
        !f.hc_json(&["ls", "--all", "--json", "--label", "task-bus=r2"])["terminals"]
            .as_array()
            .unwrap()
            .is_empty()
    });
    // 重启总线：对账按 label 找回 r2，joined 的 r1 也活着
    f.bus_json(Some("t1"), &["server", "stop"]);
    let _ = std::fs::remove_file(f.hc_dir().join("delay-run-ms"));
    f.set_env("BUS_PLUGIN_TIMEOUT_MS", "10000");
    let agents = f.bus_json(Some("t1"), &["agent", "ls"]);
    assert_eq!(
        (
            agents[0]["state"].as_str().unwrap(),
            agents[1]["state"].as_str().unwrap()
        ),
        ("idle", "idle")
    );
    assert!(
        agents[1]["runtime_id"].as_str().is_some(),
        "对账补上了 runtime_id"
    );
    // 2. 派发在途总线停了：挂起 send 后立刻停服，重启后补送，假 Agent 领完申报
    std::fs::write(f.hc_dir().join("delay-send-ms"), "2000").unwrap();
    f.bus_json(
        Some("t1"),
        &["task", "add", "重启补送", "--summary", "s", "--to", "r2"],
    );
    std::thread::sleep(std::time::Duration::from_millis(100));
    f.bus_json(Some("t1"), &["server", "stop"]);
    let _ = std::fs::remove_file(f.hc_dir().join("delay-send-ms"));
    let w = f.bus_json(Some("t1"), &["wait", "--timeout", "10"]);
    assert_eq!(w["actions"]["j1"], "ended");
}

#[test]
fn plugin_crash_restarts_reconciles_and_reattaches_watch() {
    let mut f = Fixture::new();
    f.set_env("BUS_RESTART_MS", "100");
    f.write_herdr_config_recording_pid();
    f.seed_terminal(
        "t1",
        Some("lead"),
        &[
            env!("CARGO_BIN_EXE_fake_agent"),
            "master",
            &f.agent_dir_str(),
        ],
        &f.root_str(),
        Some("idle"),
        true,
    );
    let r2 = f.bus_json(
        Some("t1"),
        &["agent", "create", "master", "--cwd", &f.root_str()],
    );
    let t2 = r2["runtime_id"].as_str().unwrap().to_owned();
    let pid1 = f.read_plugin_pid();
    f.kill_pid(pid1);
    wait_until("插件重启并就绪", || {
        f.read_plugin_pid() != pid1
            && f.bus_json(Some("t1"), &["server", "status"])["plugins"][0]["state"] == "ready"
    });
    assert_eq!(f.bus_json(Some("t1"), &["agent", "ls"])[1]["state"], "idle");
    // 重启后盯梢已补挂：kill 掉终端，总线应收到 gone
    f.hc_json(&["kill", "--json", &t2]);
    wait_until("重启后仍能收到 gone", || {
        f.bus_json(Some("t1"), &["agent", "ls"])[1]["state"] == "gone"
    });
}

#[test]
fn stopping_a_starting_agent_cleans_up_the_late_terminal() {
    let f = Fixture::new();
    f.write_herdr_config("");
    f.seed_terminal(
        "t1",
        Some("lead"),
        &[
            env!("CARGO_BIN_EXE_fake_agent"),
            "master",
            &f.agent_dir_str(),
        ],
        &f.root_str(),
        Some("idle"),
        true,
    );
    assert_eq!(f.bus_json(Some("t1"), &["agent", "ls"])[0]["id"], "r1");
    std::fs::write(f.hc_dir().join("delay-run-ms"), "600").unwrap();
    let stopped = std::thread::scope(|scope| {
        let creating = scope.spawn(|| {
            f.bus(
                Some("t1"),
                &[
                    "agent",
                    "create",
                    "master",
                    "--cwd",
                    &f.root_str(),
                    "--json",
                ],
            )
        });
        wait_until("r2 进 starting", || {
            f.bus_json(Some("t1"), &["agent", "ls"])
                .as_array()
                .unwrap()
                .len()
                == 2
        });
        let s = f.bus_json(Some("t1"), &["agent", "stop", "r2"]);
        let _ = creating.join().unwrap();
        s
    });
    assert_eq!(
        (
            stopped["state"].as_str().unwrap(),
            stopped["gone_reason"].as_str().unwrap()
        ),
        ("gone", "拉起中断，手动停止")
    );
    std::thread::sleep(std::time::Duration::from_millis(200));
    assert!(
        f.hc_json(&["ls", "--all", "--json", "--label", "task-bus=r2"])["terminals"]
            .as_array()
            .unwrap()
            .is_empty()
    );
}

#[test]
fn core_rulings_hold_through_the_herdr_plugin() {
    let f = Fixture::new();
    f.write_herdr_config("");
    f.seed_terminal(
        "t1",
        Some("lead"),
        &[
            env!("CARGO_BIN_EXE_fake_agent"),
            "master",
            &f.agent_dir_str(),
        ],
        &f.root_str(),
        Some("idle"),
        true,
    );
    // 1. identify 先查账本再问插件：第二次调用不再触发 hc get t1
    f.bus_json(Some("t1"), &["agent", "ls"]);
    let before = f.invocations().len();
    f.bus_json(Some("t1"), &["agent", "ls"]);
    assert_eq!(f.invocations().len(), before, "账本已认出 r1，不再问插件");
    // 2. task_next 只许 created 领取；操作者和 joined 报 usage
    assert_eq!(f.bus_err(None, &["task", "next"]).1["kind"], "usage");
    assert_eq!(f.bus_err(Some("t1"), &["task", "next"]).1["kind"], "usage");
    // 3. 范围第 5 条不看创建者；重派 attempt > 1 派发即交子树
    let r2 = f.bus_json(
        Some("t1"),
        &["agent", "create", "master", "--cwd", &f.root_str()],
    );
    let t2 = r2["runtime_id"].as_str().unwrap().to_owned();
    f.bus_json(
        Some("t1"),
        &["task", "add", "父任务", "--summary", "s", "--to", "r2"],
    );
    f.bus_json(Some(&t2), &["task", "next"]);
    assert!(
        f.bus_json(Some(&t2), &["agent", "ls"])
            .as_array()
            .unwrap()
            .iter()
            .all(|a| a["id"] != "r1"),
        "范围第 5 条不看创建者"
    );
    f.bus_json(
        Some(&t2),
        &["task", "add", "子任务", "--summary", "s", "--under", "j1"],
    );
    let r3 = f.bus_json(
        Some(&t2),
        &["agent", "create", "master", "--cwd", &f.root_str()],
    )["id"]
        .as_str()
        .unwrap()
        .to_owned();
    f.bus_json(Some(&t2), &["task", "dispatch", "j2", "--to", &r3]);
    f.bus_json(Some("t1"), &["agent", "stop", "r2"]);
    let r4 = f.bus_json(
        Some("t1"),
        &["agent", "create", "master", "--cwd", &f.root_str()],
    );
    let t4 = r4["runtime_id"].as_str().unwrap().to_owned();
    assert_eq!(
        f.bus_json(Some("t1"), &["task", "dispatch", "j1", "--to", "r4"])["attempt"],
        2
    );
    // r4 还没领 j1，已经看得到 j2 和 r3 并能写附注
    let ids: Vec<_> = f
        .bus_json(Some(&t4), &["task", "ls"])
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["id"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(ids, ["j1", "j2"]);
    assert!(
        f.bus_json(Some(&t4), &["agent", "ls"])
            .as_array()
            .unwrap()
            .iter()
            .any(|a| a["id"] == r3)
    );
    assert!(
        f.bus_json(Some(&t4), &["task", "note", "j2", "接着干"])
            .is_object()
    );
}
