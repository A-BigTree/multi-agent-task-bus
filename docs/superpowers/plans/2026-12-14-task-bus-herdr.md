# herdr-core 插件 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 交付 herdr-core 插件 `bus-plugin-herdr`，连同假 `hc`、假执行 Agent、默认集成测试、用真实 hc 的测试和协议纸面检验；并补掉第一份留下的四处核心缺口。

**Architecture:** 新 crate `task_bus_herdr` 不依赖核心 crate，自己声明插件协议（第二个实现），把每条请求换成一两条 `hc` 命令。实例编号靠终端上的 `task-bus=<编号>` label 对回去；生死靠每个实例一个 `hc events --json --terminal <终端>` 进程。假 `hc` 和假 Agent 是同一个 crate 里的 `[[bin]]`，经 PATH 上的软链冒充 `hc`，默认套件走通「真 `bus` → 真插件 → 假 `hc` → 假 Agent」整条链。用真实 hc 的测试只在检测到本机 `hc` 且当前会话的 core 正在运行时跑（CI 无 `hc` 自动跳过）。核心这边补四处：`start` 带上调用方变量并可报 `extra`、停「拉起中」的语义、在配置里声明检测变量、不可用插件名下拉起中记录的自愈。

**Tech Stack:** Rust edition 2024；插件只用 serde、serde_json、tokio；假 `hc` 和假 Agent 只用 std 和 serde_json。

**Spec:** `docs/superpowers/specs/2026-12-10-task-bus-design.md`（下文「设计」指它，节号都指它的节号）。本份落实第 11 节（插件）、10.4/10.5（对账与送达）、16 节（测试）和第 13 节的配置约定。

这是两份计划里的第二份。第一份 `2026-12-11-task-bus-core.md` 已合并进 master，125 条测试全绿。

## 需要你先过目的决定

下面每一条都是写计划时替你做的取舍。不同意的直接改，对应的任务跟着变。

1. **假 `hc` 和假 Agent 用 Rust 写成 `[[bin]]`，不是脚本。** 设计第 16 节写的是「PATH 上的一个脚本」。假 `hc` 要管子进程、FIFO、并发状态和 OSC 7501 解析，shell 和 python 都写不稳，CI 也不必装解释器。做法照第一份的 `fake_plugin`：`[[bin]]` 走编译期路径 `CARGO_BIN_EXE_*`，夹具再把它软链成 PATH 上的 `hc`。对被测的插件没有区别。
2. **「停拉起中」的语义：可以停，算放弃拉起。** 账本记成 `gone`，原因「拉起中断，手动停止」。协议里 `stop` 的 `runtime_id` 是空串时表示总线只有实例编号，插件凭编号（label）尽力找回并停掉，找不到也回 `ok`。拉起的回复回来时，记录已经不是 `starting` 就不动账，`bus agent create` 报 `gone`。插件这边，`start` 进行到一半被停，之后冒出来的终端要被收拾掉。
3. **插件没活到 `hello` 就崩：用配置声明检测变量。** `[plugin.<名字>]` 多一个总线读的键 `detect = "HC_TERMINAL_ID"`。握手之前总线就知道该看哪个变量，带着它的调用方不再被静默当成操作者，而是报 `unavailable`；不写就退回只靠握手。没有选「启动重试」：第一份已裁定握手失败不重启（提交 f140e45），不在这里推翻它、引入重启循环。
4. **不可用插件名下停在 `starting` 的记录：对账时收口。** `reconcile` 末尾把插件 `unavailable` 的拉起中记录标成 `gone`，原因「插件不可用，拉起没有完成」；插件转成 `unavailable` 时补跑一次 `reconcile`。代价是这种实例如果其实起来了，重启后不会重新认领，终端会留在 hc 里，要人手清。
5. **`StartOk` 加一个可选的 `extra`。** 设计 10.3 节说 `start` 的回答可以带扩展信息，第一份的 `StartOk` 只有 `runtime_id`，所以设计第 11 节要求的「工具、创建命令、带上的原生参数」没处放。核心把它原样记进 `extra_info`。
6. **`AgentView` 加 `gone_reason`。** 现在视图里没有不在的原因，「为什么没了」只在日志里。任务 2、4 的语义要靠它才看得见。
7. **herdr crate 的测试完全不依赖 `task_bus`（连 `[dev-dependencies]` 都不引）。** 插件、假 `hc`、假 Agent 都在本 crate 里，直接走 `CARGO_BIN_EXE_*`；`bus` 是同一 workspace 的产物，就在 `CARGO_BIN_EXE_bus-plugin-herdr` 同目录（`<target>/<profile>/bus`），`cargo test --workspace` 会先把它编好。不扫描测试二进制自己的目录，避开 CI 的 `build/…/out/` 坑。
8. **不上报状态的 Agent（脚本、普通程序）：立刻送。** 设计第 11 节说「等真遇到再加配置」，但真实 hc 的测试用的就是脚本扮演的 Agent。规则定为：上报了状态的就等它不在 `working`；没上报的马上 `hc send`，启动期的保护交给 hc 自己的 settle；`started` 是 `null` 算送到，`false` 才算送不过去。
9. **经 `identify` 认领的 joined 终端不盯梢。** 认领之后总线没把实例编号告诉插件，插件没法对它发 `gone`；它的死活靠对账（`probe` 用 `hc get`）。这条记进纸面检验。
10. **`params` 有六个键。** 设计第 13 节的示例列了五个，表里的「生死」一行没有对应项；这里补上 `events`。其余照旧：插件原样带上。
11. **终端名的处理。** `--name` 只允许 1–32 个 `a-z0-9-_.`、不能长得像终端号。中文、大写、空格一律不行；同一种类建第二个还会撞名。规则：消毒后合规才带 `--name`；hc 回 `name_taken` 就去掉名字重试一次。账本里的名字不受影响。
12. **插件并发处理请求，回复走单个写任务。** 设计 10.1 节初值写的是「v1 里插件按顺序处理请求，一次一个」，但 `deliver` 等就绪最多等 30 秒、`start` 也可能卡住，顺序处理会让 `stop`（停拉起中）和别的调用干等。核心的 `ConnHandle` 本身支持按 `id` 乱序收发，插件侧改成每条请求起一个 tokio 任务，标准输出走单个写任务保证不交错。
13. **真实 `hc` 测试的触发方式。** 照设计第 16 节：直接按只读 Unix socket 探活判断当前会话的 hc core 是否在运行，在运行就跑，没装 `hc` 或 core 没跑就自动跳过（CI 自动跳过）；另提供 `TASK_BUS_SKIP_REAL_HC=1` 应急跳过。为绝不读不改别人的终端，测试自己建一个带 `task-bus=` label 的隔离主控终端来跑，测完由 RAII 守卫只清理本测试建的终端。

另有一件事要请你补：**第一份的「Rulings I made」清单我拿不到。** `.superpowers/sdd/` 已删，提交信息只有标题，PR #1 的正文只有概述（说有 45 条裁决，没有逐条列出）。我从代码注释、测试和提交标题重建了 15 条，附在文末；缺的 30 条如果你手边还有原文，贴给我，我在任务 18 里把它存成 `docs/references/rulings.md`。

## Global Constraints

- 分支 `feature/bus_herdr`（已从最新 master 切出），原地工作，不用 worktree。
- edition 2024，resolver 3。依赖钉在 `[workspace.dependencies]`，crate 里写 `workspace = true`。
- `crates/task_bus_herdr` 的 `[dependencies]` 只有 serde、serde_json、tokio，完全不依赖 `task_bus`（`[dev-dependencies]` 只用 `tempfile`）。
- 模块写法 `foo.rs` 加 `foo/` 目录，不用 `mod.rs`。错误用 `thiserror` 的约定（核心）或一个 `Failure { kind, message, hint }`（插件）。插件不引 tracing，日志用 `eprintln!`，一行一条。
- 测试先写，测试名描述行为。测试找二进制一律用 `CARGO_BIN_EXE_*`（跨包找 `bus` 取 `CARGO_BIN_EXE_bus-plugin-herdr` 的父目录再拼 `bus`），不扫测试二进制自己的目录。
- 集成测试一律用 `cargo test --workspace` 跑（herdr crate 的测试要靠它把 `bus` 编出来）。每个任务收尾跑 `cargo fmt --all -- --check` 和 `cargo clippy --workspace --all-targets -- -D warnings`。
- 默认套件（`plugin` 和 `e2e`）不碰真实的 `hc`：PATH 上的 `hc` 一律是夹具软链的假 `hc`。任务 16 的 `real_hc` 通过只读 Unix socket 探活检测本机当前会话 hc core 是否在跑，没装 `hc`、core 没跑或设了 `TASK_BUS_SKIP_REAL_HC=1` 自动跳过。
- 真实 hc 的红线（任务 16 的测试代码和跑它的子代理都受它约束）：只动自己建的、带 `task-bus=` label 的终端，测完停掉删掉；不停也不重启 core；不读不改别人的终端，`hc ls` 必须带 `--label`，`hc get`/`kill`/`rm` 只对自己建的终端；core 没在运行就跳过，不去启动它。
- 真 Agent 的冒烟测试（任务 18）花钱：写成 `#[ignore]`，实现者不跑，由用户决定。
- 照架构新写，不拷贝 herdr-core 的代码（Apache-2.0，本仓库是 MIT）。hc 各命令的输出形状是从它的源码和手册核对出来的，写在各任务的测试夹具里。
- 提交写成 `feat(范围): 中文描述`，也用 `test`、`docs`、`build` 前缀。不加 AI 署名行。
- 协议文档 `docs/references/plugin-protocol.md` 有一条测试盯着：顶格以 `{` 开头的行都要能被解析成协议消息。往里加内容时，假想的、协议表达不了的例子放进表格或缩进的代码块，不顶格。

## Review Focus

设计意味着、但容易在真实使用中咬人的五种情况。括号里是钉住它的任务。

1. 同一种类建第二个 Agent，或者 `--name` 给了中文、大写：hc 会拒收或回 `name_taken`。应当照样拉起，账本里的名字不变。（任务 9）
2. Agent 从不上报状态（脚本、普通程序）：`deliver` 不能干等。应当马上送，`started: null` 算送到。（任务 10）
3. `hc events` 进程死了（core 重启、被杀）：要重新订阅；这段时间里死掉的终端从快照里认出来，照常报 `gone`。（任务 12）
4. 插件重启之后实例还活着：`probe` 要凭 label 把它们找回来并重新盯梢，之后 `kill` 仍然能报 `gone`。（任务 13）
5. 拉起进行到一半被打断（总线崩、调用超时、中途被停）：重启后凭 label 对上；被停之后才冒出来的终端要被收拾掉，不能成了没人管的孤儿。（任务 10、15）

## 任务总览

| # | 任务 | 动哪里 |
|---|---|---|
| 1 | `start` 带调用方变量，可报 `extra` | 核心 |
| 2 | 停「拉起中」的语义 | 核心 |
| 3 | 配置里声明检测变量 | 核心 |
| 4 | 不可用插件名下拉起中记录的自愈 | 核心 |
| 5 | crate 骨架、协议第二实现、设置解析、主循环 | herdr |
| 6 | 跑 hc 的那一层、记录解析、名字消毒、就绪判定 | herdr |
| 7 | 假执行 Agent `fake_agent` | herdr |
| 8 | 假 `hc` 第一部分，夹具 `Fixture` | herdr |
| 9 | `identify` 和 `start` | herdr |
| 10 | `deliver` 和 `stop` | herdr |
| 11 | 假 `hc` 的 `events` | herdr |
| 12 | 盯梢生死，报 `gone` | herdr |
| 13 | `probe` 对账 | herdr |
| 14 | 端到端：主线、送达、停止、实例没了 | herdr |
| 15 | 端到端：重启对账、插件崩溃、第一份的裁定 | herdr |
| 16 | 用真实 hc 的测试（core 存活性自动判定） | herdr |
| 17 | 协议纸面检验 | 文档 |
| 18 | README、手册、真 Agent 冒烟、全套验证 | 收尾 |

## 附：第一份的裁定（从代码重建，待你确认）

设计散文和 master 上的实现有出入的地方，权威版本是代码。下面是从 `crates/task_bus` 的注释、测试和提交标题重建出来的；任务 15 的端到端测试按它们写预期。

1. 范围第 5 条的前半只看「持有」，不看「创建了」：创建者只看得到自己建的那一条，看执行者靠持有那半边（`runtime/rules.rs`）。
2. 经手人和上级链上的「被持有」放宽：重派的（排队中且 `attempt > 1`）在派发时就把子树交出去，首派等领取（`rules.rs` 的 `chain_held`）。
3. `bus wait` 的默认范围按「上级是我」算，不是按经手人；点名和子树范围都做可见性兜底（提交 f233a53）。
4. 协议版本不对的插件标成 `unavailable` 后不重启，进程退出也不发 `Exited`（提交 f140e45）。
5. `bus task next` 只许总线拉起的（`created`）执行者领；操作者和 joined 终端报 `usage`（`runtime.rs`）。
6. 认领时「名下有东西」指活着的 created Agent，或派给它还没结束的任务。让位时 joined 的空记录删掉，created 的留壳、只让出映射（`Core::agent_claim`）。
7. 停止权限在设计的表之外还认挂靠：建在哪个任务之下、或正干着哪个任务，那个任务的经手人能停（`can_stop`）。
8. 派给已经不在的 Agent 报 `gone`（退出码 9）；地址从未存在过报 `not_found`（退出码 3）。
9. 容器被推导复活时清掉结束和取走的时间（提交 230e4ff）。
10. 失败的结果上级也取得到（`runtime/flow.rs` 的测试）。
11. `delivery_error` 存插件给的 `message`；送达失败不改任务状态，总线自己不重试。
12. `gone` 通知里的实例编号读不懂、账上没有、是别的插件报的、本来就没了，都记一条日志丢掉（`Core::on_gone`）。
13. 插件的 `detect` 在校验协议版本之前就记下，握手失败也认得出它声明的变量。
14. 实例没了的原因文案：`手动停止`、`实例不在了`、`插件已移除`。
15. 送达节奏：实例空闲，而且队头没送过、也没有送不过去的记录，才送（`flow::next_delivery`）。

---

### Task 1: `start` 带调用方变量，可报 `extra`

**Files:**
- Modify: `crates/task_bus/src/plugin_proto.rs`（`StartOk`）、`src/runtime.rs`（`agent_create`）
- Modify: `crates/task_bus/tests/fake_plugin.rs`（`start` 的回答）、`tests/common/mod.rs`（`starts`）、`tests/e2e.rs`
- Modify: `docs/references/plugin-protocol.md`（`start` 一节）

**Interfaces:**
- `pub struct StartOk { pub runtime_id: String, #[serde(default)] pub extra: Value }`
- `Core::agent_create` 发出去的 `StartParams.env` 是调用方随请求带来的运行时变量（`AgentCreateParams.caller.caller`）；插件报的 `extra` 不是 `null` 就原样存进 `extra_info`

- [ ] **Step 1: 给假插件记账，写失败的测试**

`fake_plugin.rs` 的 `start`：先把 `{"instance": …, "env": <params.env>}` 追加进 `starts.jsonl`，再回答 `{"runtime_id": "t<n>", "extra": {"tool": "echo", "from": "fake"}}`。`common/mod.rs` 加 `pub fn starts(s: &Session) -> Vec<Value>`，逐行解析 `starts.jsonl`。

```rust
#[test]
fn start_carries_the_caller_vars_and_the_plugin_may_report_extra() {
    let mut s = Session::new();
    let (r2, _) = master_and_worker(&mut s, "ok");
    assert_eq!(starts(&s), vec![json!({"instance": "r2", "env": {"HC_TERMINAL_ID": "t1"}})]);
    assert_eq!(s.json(&["agent", "ls", "--json"])[1]["extra"], json!({"tool": "echo", "from": "fake"}));
    s.as_terminal(None);
    s.json(&["agent", "create", "echo", "--cwd", "/repo"]);
    assert_eq!(starts(&s)[1]["env"], json!({}), "操作者没有运行时变量");
}
```

- [ ] **Step 2: 运行，确认失败**

Run: `cargo test --workspace --test e2e start_carries`
Expected: FAIL，`extra` 是空对象，`starts.jsonl` 不存在。

- [ ] **Step 3: 实现**

`agent_create` 里 `StartParams.env` 用 `p.caller.caller.clone()`。`start` 成功后 `extra_info` 取 `ok.extra`，是 `null` 就存 `None`。

- [ ] **Step 4: 改协议文档**

`start` 一节：说明 `params.env` 是调用方环境里各插件声明的变量，插件用哪个自己挑；回答可以带 `extra`，总线原样记进 Agent 记录。示例的回答改成 `{"id":2,"ok":{"runtime_id":"t8q","extra":{"tool":"mf","command":"mf -m glm-5.4","params":{"start":["--no-notify"]}}}}`。

- [ ] **Step 5: 运行，确认通过并提交**

Run: `cargo test --workspace`
Expected: PASS。

```bash
git add crates/task_bus docs/references/plugin-protocol.md
git commit -m "feat(runtime): start 带上调用方的运行时变量，插件可报 extra"
```

---

### Task 2: 停「拉起中」的语义

**Files:**
- Modify: `crates/task_bus/src/runtime.rs`（`agent_create`、`agent_stop`）、`src/view.rs`（`AgentView`）、`src/api.rs`（`agent.create` 的错误表）、`src/SKILL.md`、`schema/bus.openrpc.json`
- Modify: `crates/task_bus/tests/fake_plugin.rs`（`slow-start` 模式）、`tests/e2e.rs`
- Modify: `docs/references/plugin-protocol.md`（`stop` 一节）

**Interfaces:**
- `AgentView` 多一个字段 `pub gone_reason: Option<String>`，活着的时候是 `None`
- `Core::agent_stop`：记录是 `starting` 时也照常调插件，原因记「拉起中断，手动停止」，其余仍是「手动停止」；插件回了之后在写锁里重新读快照再记账；插件不就绪时报 `Unavailable`，消息说明稍后再试或重启后对账
- `Core::agent_create`：`start` 的回复回来时，记录已经不是 `starting` 就不动账，回 `Conflict { kind: "gone", … }`

- [ ] **Step 1: 给假插件加 `slow-start`，写失败的测试**

`fake_plugin.rs` 的 `slow-start`：收到 `start` 先睡 `FAKE_PLUGIN_SLOW_MS` 毫秒（缺省 600）再照 `ok` 回答。

```rust
#[test]
fn a_launch_in_progress_can_be_abandoned_by_stopping() {
    let mut s = Session::new();
    s.set_env("FAKE_PLUGIN_SLOW_MS", "800");
    let (_r2, _) = master_and_worker(&mut s, "slow-start");
    let (created, stopped) = std::thread::scope(|scope| {
        let creating = scope.spawn(|| s.bus(&["agent", "create", "echo", "--cwd", "/repo", "--json"]));
        wait_until("r3 拉起中", || {
            s.json(&["agent", "ls", "--json"]).as_array().unwrap().iter().any(|a| a["id"] == "r3" && a["state"] == "starting")
        });
        let stopped = s.json(&["agent", "stop", "r3"]);
        (creating.join().unwrap(), stopped)
    });
    assert_eq!((stopped["state"].as_str().unwrap(), stopped["gone_reason"].as_str().unwrap()), ("gone", "拉起中断，手动停止"));
    // 两种次序都对：拉起先回来，create 成功；停先落地，create 报 gone。
    if !created.status.success() {
        assert_eq!(parse_error(&created.stderr)["kind"], "gone");
    }
    let r3 = &s.json(&["agent", "ls", "--json"])[2];
    assert_eq!((r3["state"].as_str().unwrap(), r3["gone_reason"].as_str().unwrap()), ("gone", "拉起中断，手动停止"));
    assert!(s.read("stopped").contains("r3"));
}
```

已有的 `a_terminal_the_plugin_claims_is_recorded_once_as_a_joined_agent` 整体比对 r1 的 JSON，给它补上 `"gone_reason": null`。`common/mod.rs` 的 `parse_error` 改成 `pub`。

- [ ] **Step 2: 运行，确认失败**

Run: `cargo test --workspace --test e2e a_launch_in_progress`
Expected: FAIL，视图里没有 `gone_reason`。

- [ ] **Step 3: 实现**

- `agent_create`：`start` 成功和失败两条路都在写锁里重读快照，记录不再是 `starting` 就只回错误、不落账。成功的路回 `gone`（「拉起中途被停掉了」），失败的路不再把它标成 `gone`（已经是了）。
- `agent_stop`：原因按调用插件之前看到的状态定；插件回来之后拿写锁、读新快照、`flow::instance_gone`、`apply`。记录是 `starting` 而插件不是 `ready` 时，回 `Unavailable`，消息是「r2 还在拉起中，插件 X 现在不可用，停不了；稍后再试，或者 `bus server stop` 之后重启，对账会把它对上或标成不在」。

- [ ] **Step 4: 改文档和签出的 schema**

协议文档 `stop` 一节：`runtime_id` 可以是空串，表示总线只有实例编号（实例停在拉起中）；插件凭实例编号尽力找回并停掉，找不到就回 `ok`。`api.rs` 里 `agent.create` 的错误表加 `"gone"`。`SKILL.md` 的 `bus agent stop` 补一句「拉起中的也能停」，`agent create`、`agent ls`、`agent stop` 三处的字段表加 `gone_reason`。

- [ ] **Step 5: 运行，确认通过并提交**

Run: `BUS_UPDATE_SCHEMA=1 cargo test --workspace`，再跑一遍 `cargo test --workspace`
Expected: PASS。

```bash
git add crates/task_bus docs/references/plugin-protocol.md
git commit -m "feat(runtime): 拉起中的 Agent 可以停掉，拉起回来不再复活"
```

---

### Task 3: 在配置里声明检测变量

**Files:**
- Modify: `crates/task_bus/src/config.rs`、`src/plugin.rs`（`identity_vars`）
- Modify: `crates/task_bus/tests/fake_plugin.rs`（`die-before-hello` 模式）、`tests/common/mod.rs`（`config_detect`）、`tests/e2e.rs`
- Modify: `docs/references/plugin-protocol.md`（`hello` 一节）

**Interfaces:**
- `PluginConfig` 多一个字段：`#[serde(default)] pub detect: Option<String>`。它是总线自己读的，不交给插件（`settings_json` 里没有它）。
- `Host::identity_vars()`：还没握手的插件用配置里的 `detect` 顶上，当成 `Detect { id_env, env: [] }`；握过手的以 `hello` 报的为准。

- [ ] **Step 1: 写失败的测试**

`config.rs` 里：

```rust
#[test]
fn detect_is_read_by_the_bus_and_not_handed_to_the_plugin() {
    let c = Config::load_text("[plugin.fake]\ncommand = [\"x\"]\ndetect = \"HC_TERMINAL_ID\"\nkeep = 1\n").unwrap();
    assert_eq!(c.plugin["fake"].detect.as_deref(), Some("HC_TERMINAL_ID"));
    assert_eq!(c.plugin["fake"].settings_json(), json!({"keep": 1}));
}
```

`tests/e2e.rs` 里。假插件加 `die-before-hello`：一启动就退出，不读输入。`Session` 加 `config_detect(mode, detect)`，写带 `detect` 的配置。

```rust
#[test]
fn a_config_declared_variable_is_checked_before_the_handshake() {
    let mut s = Session::new();
    s.config_detect("die-before-hello", "HC_TERMINAL_ID");
    s.as_terminal(Some("t1"));
    let (code, err) = s.err(&["agent", "ls"]);
    assert_eq!((code, err["kind"].as_str().unwrap()), (5, "unavailable"), "带着它的调用方不能被当成操作者");
    assert_eq!(task_bus::client::hello(&s.paths()).unwrap().identity_env, ["HC_TERMINAL_ID"]);
    s.as_terminal(None);
    assert!(s.bus(&["agent", "ls"]).status.success(), "没有这个变量的调用方照常是操作者");
}
```

- [ ] **Step 2: 运行，确认失败**

Run: `cargo test --workspace --test e2e a_config_declared`
Expected: FAIL，`bus agent ls` 成功了，调用方被当成了操作者。

- [ ] **Step 3: 实现**

`config.rs` 加字段；`plugin.rs` 的 `identity_vars()` 遍历配置里的插件，条目上的 `detect` 是 `None` 就用配置的。`api::hello` 不用改，它已经从 `identity_vars` 取。

- [ ] **Step 4: 改协议文档**

`hello` 一节：`params.config` 是配置里它那一段去掉 `command` 和 `detect` 之后的内容；`detect` 是总线在握手之前就知道要看的 ID 变量，可选，握过手以插件报的为准。

- [ ] **Step 5: 运行，确认通过并提交**

Run: `cargo test --workspace`
Expected: PASS。

```bash
git add crates/task_bus docs/references/plugin-protocol.md
git commit -m "feat(config): 插件可以在配置里声明检测变量"
```

---

### Task 4: 不可用插件名下拉起中记录的自愈

**Files:**
- Modify: `crates/task_bus/src/plugin.rs`（`Incoming::Unavailable`、`give_up`）、`src/server.rs`（消费循环）、`src/runtime.rs`（`on_unavailable`、`reconcile`）、`src/SKILL.md`
- Modify: `crates/task_bus/tests/fake_plugin.rs`（`crash-and-stay-down` 模式）、`tests/e2e.rs`

**Interfaces:**
- `Incoming` 多一个变体 `Unavailable { plugin: String }`：`give_up` 真把条目从 `starting` 改成 `unavailable` 时发。
- `pub async fn Core::on_unavailable(&self, plugin: &str) -> Result<(), Error>`：记一条日志，调 `reconcile`。
- `reconcile` 的末尾（写锁里）：插件是 `Unavailable` 的 `starting` 记录走 `flow::instance_gone`，原因「插件不可用，拉起没有完成」。

- [ ] **Step 1: 给假插件加模式，写失败的测试**

`crash-and-stay-down`：第一次启动时收到 `start` 就退出（同 `crash-after-start`，留下记号）；被重新拉起后握手回协议 99。

```rust
#[test]
fn a_launch_stuck_under_an_unavailable_plugin_is_closed_out() {
    let mut s = Session::new();
    s.set_env("BUS_PLUGIN_TIMEOUT_MS", "500");
    s.set_env("BUS_RESTART_MS", "100");
    s.config("crash-and-stay-down");
    std::fs::write(s.fake_dir().join("agents"), "t1\n").unwrap();
    s.as_terminal(Some("t1"));
    assert_eq!(s.err(&["agent", "create", "echo", "--cwd", "/repo"]).1["kind"], "unavailable");
    assert_eq!(s.json(&["agent", "ls", "--json"])[1]["state"], "starting");
    wait_until("插件不可用之后拉起中的记录收口", || s.json(&["agent", "ls", "--json"])[1]["state"] == "gone");
    let a = s.json(&["agent", "ls", "--json"]);
    assert_eq!(a[1]["gone_reason"], "插件不可用，拉起没有完成");
    assert_eq!(s.json(&["server", "status"])["plugins"][0]["state"], "unavailable");
}
```

- [ ] **Step 2: 运行，确认失败**

Run: `cargo test --workspace --test e2e a_launch_stuck`
Expected: FAIL，等不到 `gone`。

- [ ] **Step 3: 实现**

照上面的接口。已有的 `a_launch_cut_off_by_a_crash_is_resolved_by_probing`（插件重启后握手成功）必须照样过：插件回到 `ready` 的走 `probe`，不清扫。

- [ ] **Step 4: 手册补一句，运行，确认通过并提交**

`SKILL.md` 的 `bus agent ls`：插件起不来时，它名下拉起中的记录会在对账时标成 `gone`，`gone_reason` 是「插件不可用，拉起没有完成」；实例若其实起来了，用 `hc ls --all --label task-bus=<编号>` 找到后手停。

Run: `cargo test --workspace`
Expected: PASS。

```bash
git add crates/task_bus
git commit -m "feat(runtime): 不可用插件名下拉起中的记录在对账时收口"
```

---

### Task 5: herdr crate 骨架、协议第二实现、设置解析、主循环

**Files:**
- Create: `crates/task_bus_herdr/Cargo.toml`、`src/lib.rs`、`src/main.rs`、`src/proto.rs`、`src/settings.rs`
- Create: `crates/task_bus_herdr/tests/common/mod.rs`（本任务只有 `Plugin` 和 `wait_until`）、`tests/plugin.rs`
- Modify: `Cargo.toml`（workspace 的 `members`）、`Cargo.lock`

**Interfaces:**
- `Cargo.toml`：`[package] name = "task_bus_herdr"`、`edition.workspace = true`、`license = "MIT"`、`publish = false`、`autotests = false`；`[lib]` 和 `[[bin]] name = "bus-plugin-herdr" path = "src/main.rs"`；每个测试文件一个 `[[test]]`（本任务 `name = "plugin"`）；`[dependencies]` 只有 serde、serde_json、tokio，`[dev-dependencies]` 只有 tempfile。
- `proto`（形状和核心的 `plugin_proto` 一致，这边自己声明）：
  - `pub const PROTOCOL: u32 = 1;`、`pub const RUNTIME: &str = "herdr-core";`、`pub const ID_ENV: &str = "HC_TERMINAL_ID";`
  - `pub struct Failure { pub kind: String, pub message: String, pub hint: String }`，`Failure::new(kind: &str, message: impl Into<String>, hint: impl Into<String>) -> Failure`
  - `pub struct Request { pub id: u64, pub method: String, pub params: Value }`
  - `pub struct Reply { pub id: u64, pub ok: Option<Value>, pub error: Option<Failure> }`，是 `None` 的那个不序列化
  - `pub struct Notification { pub method: String, pub params: Value }`
  - `pub fn decode(line: &str) -> Result<Request, Failure>`、`pub fn encode<T: Serialize>(value: &T) -> String`
  - `HelloParams { protocol, bus, plugin, root, config }`、`HelloOk { protocol, plugin, version, detect: Detect }`、`Detect { id_env, env }`
  - `IdentifyParams { env }`、`IdentifyOk { runtime_id, name, cwd, extra }`
  - `StartParams { instance, kind, name, cwd, env }`、`StartOk { runtime_id, extra }`
  - `DeliverParams { instance, runtime_id, text }`、`StopParams { instance, runtime_id }`
  - `ProbeParams { instances: Vec<ProbeItem> }`、`ProbeItem { instance, runtime_id: Option<String> }`、`ProbeOk { alive: Vec<Alive>, gone: Vec<String> }`、`Alive { instance, runtime_id }`
  - `Kind { name, summary, command }`、`RegisterParams { kinds }`、`GoneParams { instance, reason }`
- `settings`：`pub struct Settings { pub hc: String, pub agent: BTreeMap<String, Kind>, pub params: BTreeMap<String, Vec<String>>, pub ready_timeout: u64 }`、`Kind { summary: String, command: Vec<String> }`、`Settings::parse(config: &Value) -> Result<Settings, Failure>`。`hc` 缺省 `"hc"`，`ready_timeout` 缺省 30（秒）；`hc` 是空的、或者有种类没有 `command`，回 `invalid_config`
- `pub fn run() -> i32`（`lib.rs`，`main.rs` 只调它）：读标准输入一行一条，每条请求起一个 tokio 任务处理，回复交给一个单独的写任务；读不懂的行记一条日志跳过；输入结束就退出。本任务只实现 `hello`（回答之后紧跟一条 `register`），别的方法回 `unknown_method`
- 夹具 `Plugin`（`tests/common/mod.rs`）：

```rust
pub struct Plugin { /* 写入端、读线程送来的通道、下一个 id、等通知时顺手收到的回答 */ }
impl Plugin {
    pub fn spawn(env: &BTreeMap<String, String>) -> Plugin       // 运行 env!("CARGO_BIN_EXE_bus-plugin-herdr")，环境只有 PATH、HOME 加上给的
    pub fn hello(&mut self, config: &str) -> Result<Value, Value>  // 发 hello（id 0），读它的回答
    pub fn call(&mut self, method: &str, params: Value) -> Result<Value, Value>   // 发请求，等到它 id 的回答，最多 5 秒
    pub fn request(&mut self, method: &str, params: Value) -> u64   // 只发不等
    pub fn reply(&mut self, id: u64, timeout: Duration) -> Option<Result<Value, Value>>
    pub fn notification(&mut self, timeout: Duration) -> Option<Value>
    pub fn send_line(&mut self, line: &str)
}
impl Drop for Plugin { /* 先关标准输入等 2 秒，没退再杀 */ }

/// 最多等 10 秒，条件一直不成立就带上 `what` 失败。
pub fn wait_until(what: &str, ok: impl FnMut() -> bool)
```

- [ ] **Step 1: 建 crate，写失败的测试**

`tests/plugin.rs`：

```rust
mod common;
use common::*;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::time::Duration;

const CONFIG: &str = r#"{"hc":"hc","agent":{"echo":{"summary":"假 Agent","command":["/bin/fake_agent","/tmp/x"]}},"params":{"start":["--no-notify"]}}"#;

#[test]
fn hello_declares_the_id_variable_and_registers_the_kinds() {
    let mut p = Plugin::spawn(&BTreeMap::new());
    assert_eq!(p.hello(CONFIG).unwrap(), json!({"protocol": 1, "plugin": "herdr-core",
        "version": env!("CARGO_PKG_VERSION"), "detect": {"id_env": "HC_TERMINAL_ID", "env": []}}));
    assert_eq!(p.notification(Duration::from_secs(5)), Some(json!({"method": "register",
        "params": {"kinds": [{"name": "echo", "summary": "假 Agent", "command": ["/bin/fake_agent", "/tmp/x"]}]}})));
}

#[test]
fn a_broken_config_fails_the_handshake_and_rubbish_is_ignored() {
    let mut p = Plugin::spawn(&BTreeMap::new());
    assert_eq!(p.hello(r#"{"hc":"hc","agent":{"echo":{"summary":"没有命令"}}}"#).unwrap_err()["kind"], "invalid_config");
    p.send_line("not json");
    assert_eq!(p.call("bogus", json!({})).unwrap_err()["kind"], "unknown_method");
    assert_eq!(p.call("identify", json!({})).unwrap_err()["kind"], "unknown_method", "后面的任务才实现");
}

#[test]
fn the_plugin_exits_when_its_input_ends() { /* 关掉它的标准输入，5 秒内退出 */ }
```

- [ ] **Step 2: 运行，确认失败**

Run: `cargo test --workspace`
Expected: FAIL，`bus-plugin-herdr` 还不存在。

- [ ] **Step 3: 实现 `proto.rs`、`settings.rs`、`lib.rs`，带单元测试**

`proto.rs` 的单元测试证明它是协议的第二实现：

```rust
#[test]
fn every_example_in_the_protocol_document_parses_with_this_implementation() {
    let doc = include_str!("../../../docs/references/plugin-protocol.md");
    let mut seen = BTreeSet::new();
    for line in doc.lines().filter(|l| l.starts_with('{')) {
        let value: Value = serde_json::from_str(line).unwrap_or_else(|e| panic!("{line}: {e}"));
        match decode(line) {
            Ok(req) => {
                match req.method.as_str() {
                    "hello" => { serde_json::from_value::<HelloParams>(req.params).unwrap(); }
                    "identify" => { serde_json::from_value::<IdentifyParams>(req.params).unwrap(); }
                    "start" => { serde_json::from_value::<StartParams>(req.params).unwrap(); }
                    "deliver" => { serde_json::from_value::<DeliverParams>(req.params).unwrap(); }
                    "stop" => { serde_json::from_value::<StopParams>(req.params).unwrap(); }
                    "probe" => { serde_json::from_value::<ProbeParams>(req.params).unwrap(); }
                    other => panic!("文档里出现了这个插件不认识的请求 {other}"),
                }
                seen.insert(req.method);
            }
            // 回复和通知是这边发出去的：文档里的示例要能读回这边的类型。
            Err(_) if value.get("method").is_some() => {
                let n: Notification = serde_json::from_value(value).unwrap();
                assert!(matches!(n.method.as_str(), "register" | "gone"), "{line}");
            }
            Err(_) => {
                let reply: Reply = serde_json::from_value(value).unwrap();
                assert!(reply.ok.is_some() != reply.error.is_some(), "{line}");
                match reply.id {
                    1 => { serde_json::from_value::<HelloOk>(reply.ok.unwrap()).unwrap(); }
                    5 => { serde_json::from_value::<IdentifyOk>(reply.ok.unwrap()).unwrap(); }
                    6 => { serde_json::from_value::<ProbeOk>(reply.ok.unwrap()).unwrap(); }
                    _ => {}
                }
            }
        }
    }
    assert_eq!(seen, ["hello", "identify", "start", "deliver", "stop", "probe"].map(String::from).into());
}
```

`settings.rs` 的单元测试：

```rust
#[test]
fn settings_have_defaults_and_refuse_a_kind_without_a_command() {
    let s = Settings::parse(&json!({})).unwrap();
    assert_eq!((s.hc.as_str(), s.ready_timeout), ("hc", 30));
    assert_eq!(Settings::parse(&json!({"hc":"hc","agent":{"echo":{"summary":"x"}}})).unwrap_err().kind, "invalid_config");
    assert_eq!(Settings::parse(&json!({"hc":""})).unwrap_err().kind, "invalid_config");
}
```

文档里 id 是 1、5、6 的三行分别是 `hello`、`identify`、`probe` 的回答，所以按 id 分别读回 `HelloOk`、`IdentifyOk`、`ProbeOk`。

- [ ] **Step 4: 运行，确认通过并提交**

Run: `cargo test --workspace`
Expected: PASS。

```bash
git add Cargo.toml Cargo.lock crates/task_bus_herdr
git commit -m "build(herdr): task_bus_herdr crate、协议第二实现和设置解析"
```

---

### Task 6: 跑 hc 的那一层、记录解析、名字消毒、就绪判定

**Files:**
- Create: `crates/task_bus_herdr/src/hc.rs`、`src/record.rs`、`src/name.rs`、`src/ready.rs`
- Modify: `crates/task_bus_herdr/src/lib.rs`
- Test: 各文件自己的 `#[cfg(test)]`

**Interfaces:**
- `hc`：
  - `#[derive(Clone, Copy, PartialEq, Eq, Debug)] pub enum Feature { Identify, Start, Deliver, Stop, Probe, Events }`
  - `pub struct Hc { pub program: String, pub params: BTreeMap<String, Vec<String>> }`
  - `pub fn params_of(&self, feature: Feature) -> &[String]`：取这个功能在配置里的原生参数（缺省空切片）
  - `pub fn argv(&self, feature: Feature, args: &[&str]) -> Vec<String>`：程序、子命令、固定开关、`params_of(feature)` 的原生参数，最后接 `args`（对 `Start` 而言 `args` 里放 `--label`/`--cwd`/`--name` 以及 `-- <命令…>`，对 `Deliver` 而言 `args` 里放 `-- <终端号> <正文>`，原生参数一律落在 `--` 之前）
  - `pub fn command(&self, feature: Feature, args: &[&str]) -> tokio::process::Command`：用 `argv`，环境原样继承
  - `pub async fn run_json(&self, feature: Option<Feature>, args: &[&str]) -> Result<Value, Failure>`：`None` 给没有原生参数的命令（`rm`）
  - `pub async fn events(&self, address: &str) -> Result<(tokio::process::Child, tokio::process::ChildStdout), Failure>`：起 `events`，`kill_on_drop(true)`（调用方保留 `Child` 句柄以便 drop 时立刻杀掉进程）
  - `pub fn interpret(status: ExitStatus, stdout: &[u8], stderr: &[u8]) -> Result<Value, Failure>`
- `record`：`pub struct Record { pub address: String, pub name: Option<String>, pub labels: BTreeMap<String, String>, pub argv: Vec<String>, pub cwd: String, pub state: String, pub reason: Option<String>, pub status: Option<Status>, pub parent: Option<String>, pub foreground: Option<Foreground> }`，`Status { state: String, kind: Option<String> }`（反序列化同时接受 `hc get` 的对象 `{"state":"working","kind":…}` 和 `hc ls` 裁剪后的字符串 `"working"`），`Foreground { cwd: Option<String> }`（除了 `address` 和 `state` 都有 `#[serde(default)]`，不认识的字段不管）；`Record::live() -> bool`、`word() -> Option<&str>`、`workdir() -> &str`、`kind_of<'a>(&self, kinds: &'a BTreeMap<String, settings::Kind>) -> Option<&'a str>`；`pub fn parse_record(value: &Value) -> Result<Record, Failure>`、`parse_list(value: &Value) -> Result<Vec<Record>, Failure>`、`label(instance: &str) -> String`
- `name`：`pub fn terminal_name(name: &str) -> Option<String>`
- `ready`：`pub enum Decision { Send, Wait, Stop(Failure) }`、`pub fn decide(record: &Record) -> Decision`、`pub fn poll() -> Duration`（读 `BUS_HERDR_POLL_MS`，缺省 250 毫秒）

各功能的命令：

| 功能 | 子命令和固定开关 | 原生参数之后接 |
|---|---|---|
| `Identify` | `get --json` | 终端号 |
| `Start` | `run --bg --json` | `--label`、`--cwd`、`--name`，然后 `--` 和命令 |
| `Deliver` | `send --json` | `--`、终端号、正文 |
| `Stop` | `kill --json` | 终端号 |
| `Probe` | `ls --all --json` | `--label task-bus=<编号>` |
| `Events` | `events --json` | `--terminal <终端>` |

- [ ] **Step 1: 写失败的测试**

`hc.rs`：

```rust
#[test]
fn argv_puts_the_native_flags_before_our_trailing_args() {
    let params = json!({"start": ["--no-notify"], "identify": ["--fake-i"], "probe": ["--fake-p"], "deliver": ["--fake-d"], "events": ["--fake-e"]});
    let hc = Hc { program: "hc".into(), params: serde_json::from_value(params).unwrap() };
    let own = |args: &[&str]| args.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
    assert_eq!(hc.argv(Feature::Start, &["--label", "task-bus=r2", "--cwd", "/repo", "--name", "worker", "--", "mf"]),
        own(&["hc", "run", "--bg", "--json", "--no-notify", "--label", "task-bus=r2", "--cwd", "/repo", "--name", "worker", "--", "mf"]));
    assert_eq!(hc.argv(Feature::Identify, &["t7"]), own(&["hc", "get", "--json", "--fake-i", "t7"]));
    assert_eq!(hc.argv(Feature::Deliver, &["--", "t7", "正文"]), own(&["hc", "send", "--json", "--fake-d", "--", "t7", "正文"]));
    assert_eq!(hc.argv(Feature::Probe, &["--label", "task-bus=r2"]), own(&["hc", "ls", "--all", "--json", "--fake-p", "--label", "task-bus=r2"]));
    assert_eq!(hc.argv(Feature::Stop, &["t7"]), own(&["hc", "kill", "--json", "t7"]));
    assert_eq!(hc.argv(Feature::Events, &["--terminal", "t7"]), own(&["hc", "events", "--json", "--fake-e", "--terminal", "t7"]));
}

fn sh(script: &str) -> (std::process::ExitStatus, Vec<u8>, Vec<u8>) {
    let out = std::process::Command::new("/bin/sh").args(["-c", script]).output().unwrap();
    (out.status, out.stdout, out.stderr)
}

#[test]
fn hc_errors_keep_their_kind_and_garbage_is_hc_failed() {
    let (status, stdout, stderr) = sh("echo '{\"error\":{\"kind\":\"not_found\",\"message\":\"no terminal t7\",\"hint\":\"see hc ls --all\"}}' >&2; exit 3");
    assert_eq!(interpret(status, &stdout, &stderr).unwrap_err().kind, "not_found");
    let (status, stdout, stderr) = sh("echo oops >&2; exit 1");
    assert_eq!(interpret(status, &stdout, &stderr).unwrap_err().kind, "hc_failed");
    let (status, stdout, stderr) = sh("echo not json");
    assert_eq!(interpret(status, &stdout, &stderr).unwrap_err().kind, "hc_failed");
    let (status, stdout, stderr) = sh("echo '{\"address\":\"t7\"}'");
    assert_eq!(interpret(status, &stdout, &stderr).unwrap()["address"], "t7");
}

#[tokio::test]
async fn a_missing_hc_is_named() {
    let hc = Hc { program: "/nonexistent/hc".into(), params: BTreeMap::new() };
    let err = hc.run_json(Some(Feature::Identify), &["t7"]).await.unwrap_err();
    assert_eq!(err.kind, "hc_missing");
    assert!(err.hint.contains("hc"));
}
```

`record.rs`（夹具是照 herdr-core 的记录类型抄的形状）：

```rust
const GET: &str = r#"{"address":"t7","name":"review","labels":{"task-bus":"r2"},"argv":["mf","-m","glm-5.4"],"cwd":"/repo","keep":false,"state":"live","pid":4242,"exit_code":null,"signal":null,"reason":null,"created_ms":1765900000000,"finished_ms":null,"screen":"exact","cols":200,"rows":120,"identity":"ghostty","status":{"state":"working","app":"mf"},"status_ms":1765900000123,"turn":0,"reported":true,"title":"","parent":"t3","notify":false,"die_with_parent":true,"rm":false,"foreground":{"cwd":"/repo/src"}}"#;
const LIST: &str = r#"{"terminals":[{"address":"t7","name":"review","parent":"t3","state":"live","turn":0,"cwd":"/repo","status":"working","agent":"mf"},{"address":"t8","state":"finished","turn":1,"exit_code":0,"reason":"exited","cwd":"/repo"}],"hidden_finished":0}"#;

#[test]
fn get_gives_the_full_record_and_ls_a_trimmed_one() {
    let full = parse_record(&serde_json::from_str(GET).unwrap()).unwrap();
    assert!(full.live() && full.word() == Some("working"));
    assert_eq!((full.workdir(), full.parent.as_deref()), ("/repo/src", Some("t3")));
    let rows = parse_list(&serde_json::from_str(LIST).unwrap()).unwrap();
    assert_eq!((rows.len(), rows[1].reason.as_deref(), rows[1].live()), (2, Some("exited"), false));
    assert!(rows[0].argv.is_empty() && rows[0].labels.is_empty(), "hc ls 的记录不带 argv 和 labels");
    assert_eq!(parse_record(&json!({"address": "t7"})).unwrap_err().kind, "hc_failed");
}

#[test]
fn a_terminal_belongs_to_the_kind_whose_command_it_runs() {
    let kinds: BTreeMap<String, Kind> = serde_json::from_value(json!({"mf-glm": {"summary": "", "command": ["mf", "-m", "glm-5.4"]}})).unwrap();
    let runs = |argv: &[&str]| parse_record(&json!({"address": "t7", "state": "live", "argv": argv})).unwrap().kind_of(&kinds);
    assert_eq!(runs(&["mf", "-m", "glm-5.4"]), Some("mf-glm"));
    assert_eq!(runs(&["mf", "-m", "glm-5.4", "--yolo"]), Some("mf-glm"), "种类命令后面还带参数也算");
    assert_eq!(runs(&["/bin/zsh"]), None);
    assert_eq!(label("r2"), "task-bus=r2");
}
```

`name.rs` 和 `ready.rs`：

```rust
#[test]
fn terminal_names_are_lowercased_trimmed_and_never_shaped_like_an_address() {
    assert_eq!(terminal_name("reviewer").as_deref(), Some("reviewer"));
    assert_eq!(terminal_name("MF GLM").as_deref(), Some("mf-glm"));
    assert_eq!(terminal_name(&format!("{}x", "a".repeat(40))).unwrap().len(), 32);
    for bad in ["审阅者", "t8q", "--", ""] {
        assert_eq!(terminal_name(bad), None, "{bad}");
    }
}

#[test]
fn readiness_waits_for_work_and_refuses_the_blocked_and_the_dead() {
    let at = |state: &str, word: Option<&str>, kind: Option<&str>| {
        decide(&parse_record(&json!({"address": "t7", "state": state, "reason": if state == "live" { Value::Null } else { json!("exited") },
            "status": word.map(|w| json!({"state": w, "kind": kind}))})).unwrap())
    };
    assert!(matches!(at("live", None, None), Decision::Send));
    assert!(matches!(at("live", Some("idle"), None), Decision::Send));
    assert!(matches!(at("live", Some("working"), None), Decision::Wait));
    assert!(matches!(at("finished", Some("idle"), None), Decision::Stop(Failure { kind, .. }) if kind == "gone"));
    match at("live", Some("blocked"), Some("permission")) {
        Decision::Stop(f) => assert!(f.kind == "blocked" && f.message.contains("等人") && f.hint == "hc read t7"),
        other => panic!("{other:?}"),
    }
}
```

- [ ] **Step 2: 运行，确认失败**

Run: `cargo test -p task_bus_herdr`
Expected: FAIL，找不到这些模块。

- [ ] **Step 3: 实现**

- `interpret`：退出码 0 时标准输出得是 JSON 对象，不是就 `hc_failed`；非 0 时把标准错误的 `{"error":{"kind","message","hint"}}` 原样变成 `Failure`，解不出来就 `hc_failed`（消息带上标准错误的第一行）。程序跑不起来是 `hc_missing`，hint 是「把插件配置里的 hc 指到 hc 的可执行文件」。`run_json` 每跑一条往标准错误记一行：调了什么、回来什么。
- `kind_of`：终端的 `argv` 和某个种类的 `command` 逐项相等，或者以它开头，就是那个种类；按名字升序找，取第一个。
- `terminal_name`：转小写；`a-z`、`0-9`、`-`、`_`、`.` 留着，别的（连续的算一个）换成 `-`；去掉开头不是字母数字的字符；截到 32 个字符；空了、或者长得像终端号（`t` 加 1–9 再跟 `0-9bcdfghjkmnpqrstvwxyz`），就是 `None`。
- `decide`：不在了是 `Stop(gone)`，消息「<终端> 已经不在了（<原因>）」；`working` 是 `Wait`；`blocked` 是 `Stop(blocked)`，消息「<终端> 正在等人处理（<kind>），送不进去」，hint「hc read <终端>」；其余是 `Send`。

- [ ] **Step 4: 运行，确认通过并提交**

Run: `cargo test --workspace`
Expected: PASS。

```bash
git add crates/task_bus_herdr
git commit -m "feat(herdr): 跑 hc 的那一层、记录解析、名字消毒和就绪判定"
```

---

### Task 7: 假执行 Agent `fake_agent`

**Files:**
- Create: `crates/task_bus_herdr/tests/fake_agent.rs`
- Modify: `crates/task_bus_herdr/Cargo.toml`（加 `[[bin]] name = "fake_agent" path = "tests/fake_agent.rs"`）
- Test: `crates/task_bus_herdr/tests/plugin.rs`（加两条冒烟单测验证它能独立跑并按模式吐 OSC 7501）

**Interfaces:**
- 独立 `[[bin]]`，只用 `std` 和 `serde_json`，供假 `hc` 和真 `hc` 两组测试共用。
- 用法：`fake_agent <模式> <控制目录>`（缺参数立刻退出 0）。
- 怎么找到 `bus`：`BUS_BIN`（`bus` 可执行文件绝对路径，缺省 `"bus"`）和 `TASK_BUS_HOME` 先读环境变量，没有就读 `<控制目录>/bus.env`（每行 `KEY=VALUE`）。真 `hc` 拉起的进程拿不到测试的环境变量，靠这个文件。
- 环境变量（只在假 `hc` 下用得到）：`FAKE_AGENT_BOOT_MS`（延迟报就绪毫秒，缺省 0）、`FAKE_AGENT_BUSY_MS`（`busy-then-idle` 模式持续工作毫秒，缺省 500）、`FAKE_AGENT_EXIT_MS`（`exit-soon` 模式退出前等待毫秒，缺省 0）。
- 模式：
  - `worker`：启动后（可选等 `FAKE_AGENT_BOOT_MS`）写 OSC 7501 `idle`（`\x1b]7501;state=idle:app=fake_agent\x1b\\`）；逐行读 stdin，每行追加进 `<控制目录>/inbox-<HC_TERMINAL_ID>.log`；读到含 `[bus] 新任务 ` 的行时打印 `working`、调 `$BUS_BIN task next --json`，把领到的任务记进 `<控制目录>/claimed.jsonl`；标题含 `BLOCK:` 就调 `bus task report <id> blocked --note "<冒号后的文字>"` 并切回 `idle`，含 `FAIL:` 就报 `failed --result "<冒号后的文字>"`，否则报 `done --result "完成:<id>"` 再切回 `idle`；读到含 `[bus] j<n> 有新附注` 时打印 `working`、调 `$BUS_BIN task notes j<n> --json` 记进 `<控制目录>/notes.jsonl`，再报 `running` 然后 `done --result "附注已处理"` 并切回 `idle`。
  - `silent`：不打印任何 OSC 7501，其余同 `worker`（验证不上报状态的脚本 Agent）。
  - `blocked`：启动后打印 `\x1b]7501;state=blocked:kind=permission:app=fake_agent\x1b\\`，然后阻塞等退出。
  - `deaf`：启动后打印 `idle`，读到输入也记进 inbox 但故意不切 `working`（测 `started: false`）。
  - `busy-then-idle`：启动后打印 `working`，睡 `FAKE_AGENT_BUSY_MS` 后打印 `idle`，之后同 `worker`。
  - `exit-soon`：不打印 OSC 7501（因此收到通知回 `started: null` 算送达成功），等 `<控制目录>/exit-<HC_TERMINAL_ID>` 文件出现（或 `FAKE_AGENT_EXIT_MS > 0` 到点）立刻退出 0。
  - `lurk`：不打印 OSC 7501、收到输入什么都不做（用于测送达后一直没人领的 `unclaimed`）。
  - `master`：启动后打印 `idle`，静等信号退出（给真 hc 测试当测试自建的隔离主控终端）。

- [ ] **Step 1: 写失败的测试**

`tests/plugin.rs`：

```rust
#[test]
fn fake_agent_emits_osc_7501_and_exits_when_asked() {
    let dir = tempfile::tempdir().unwrap();
    let mut child = std::process::Command::new(env!("CARGO_BIN_EXE_fake_agent"))
        .args(["worker", dir.path().to_str().unwrap()])
        .env("HC_TERMINAL_ID", "t9")
        .stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::piped())
        .spawn().unwrap();
    drop(child.stdin.take());
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success());
    assert!(String::from_utf8_lossy(&out.stdout).contains("\x1b]7501;state=idle:app=fake_agent\x1b\\"));
    let fast = std::process::Command::new(env!("CARGO_BIN_EXE_fake_agent"))
        .args(["exit-soon", dir.path().to_str().unwrap()])
        .env("FAKE_AGENT_EXIT_MS", "50").env("HC_TERMINAL_ID", "t9")
        .output().unwrap();
    assert!(fast.status.success());
}

#[test]
fn fake_agent_silent_mode_never_emits_status() {
    let dir = tempfile::tempdir().unwrap();
    let mut child = std::process::Command::new(env!("CARGO_BIN_EXE_fake_agent"))
        .args(["silent", dir.path().to_str().unwrap()])
        .env("HC_TERMINAL_ID", "t9")
        .stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::piped())
        .spawn().unwrap();
    drop(child.stdin.take());
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success());
    assert!(!String::from_utf8_lossy(&out.stdout).contains("7501"));
}
```

- [ ] **Step 2: 运行，确认失败**

Run: `cargo test -p task_bus_herdr fake_agent_`
Expected: FAIL，`fake_agent` 目标不存在。

- [ ] **Step 3: 实现 `tests/fake_agent.rs`**

注意解析 `[bus] j<n> 有新附注` 和 `[bus] 新任务 ` 时不要假设它一定在行首：真实 `hc send` 可能会在外层包上 `<hc from="t3 master">…</hc>`，用 `contains` / 抽取任务号 `j<数字>` 就能两头通吃。stdin 写进 inbox 用 JSON 行（`{"text": line}`），保留换行和特殊字符。

- [ ] **Step 4: 运行，确认通过并提交**

Run: `cargo test --workspace`
Expected: PASS。

```bash
git add crates/task_bus_herdr
git commit -m "test(herdr): 假执行 Agent（供假 hc 和真实 hc 共用）"
```

---

### Task 8: 假 `hc` 第一部分（get/run/send/kill/rm/ls）和夹具 `Fixture`

**Files:**
- Create: `crates/task_bus_herdr/tests/fake_hc.rs`
- Modify: `crates/task_bus_herdr/Cargo.toml`（加 `[[bin]] name = "fake_hc" path = "tests/fake_hc.rs"`）
- Modify: `crates/task_bus_herdr/tests/common/mod.rs`（加 `bus_exe()`、`Fixture`）
- Modify: `crates/task_bus_herdr/tests/plugin.rs`（加 `fake_hc` 自测）

**Interfaces:**
- `fake_hc`：只用 `std` 和 `serde_json`；状态放 `FAKE_HC_DIR`（`state.json` 受 `state.lock` 上的 `File::lock` 保护，`invocations.jsonl` 记每次调用的 `{"argv", "caller"}`，`sent.jsonl` 记每次送达的 `{"terminal", "text"}`，`events.jsonl` 记事件供任务 11 用）。
- 内部隐藏模式 `fake_hc --hold <addr>`：由 `hc run --bg` 脱离拉起，真正 `spawn` 目标命令（`HC_TERMINAL_ID=<addr>`、`cwd` 设好）；一个线程读子进程 stdout 解析 `\x1b]7501;…\x1b\\` 实时更新 `state.json` 的 `status`/`reported`/`turn` 并追加 `status` 事件；一个线程每 30ms 扫 `<FAKE_HC_DIR>/in-<addr>/` 的消息文件写入子进程 stdin；主线程等子进程退出后写 `state = "finished"` 并追加 `finished` 事件。
- 支持的子命令（均与真 `hc 0.1.22` 输出形状一致）：
  - `get [--json] <addr>`：回完整终端 JSON（含 `labels`、`argv`、`cwd`、`state`、`status`、`parent`、`notify`、`foreground`）；不存在退出码 3、`{"error":{"kind":"not_found",…}}`
  - `run --bg [--json] [--label k=v]… [--cwd d] [--name n] [--no-notify] [--no-parent] [--] <cmd…>`：按 hc 规则校验 `--name` 合法性和唯一性（重名回 `name_taken`）；`parent` 取环境里的 `HC_TERMINAL_ID`（除非 `--no-parent`）；`notify` 缺省 true（`--no-notify` 为 false）；若存在控制文件 `FAKE_HC_DIR/delay-run-ms` 先睡对应毫秒、睡完才建终端再返回；若存在 `FAKE_HC_DIR/fail-run` 回里面的 JSON 错误
  - `send [--json] [--force] [--] <addr> <text>`：`blocked` 且无 `--force` 回 `blocked`（退出码 9）；已结束回 `finished`（退出码 11）；若存在控制文件 `FAKE_HC_DIR/delay-send-ms` 先睡对应毫秒再投递；写消息文件、记 `sent.jsonl`；若 `reported == true` 最多等 `FAKE_HC_STARTED_MS`（缺省 1200ms）看是否进入 `working` 或 `turn` 推进，回 `{"status", "turn", "started": true|false}`，否则 `started: null`
  - `kill [--json] <addr>`：用 `kill -TERM`（兜底 `-KILL`）结束子进程，标 `finished` + `reason: "killed"`，回终端 JSON；不存在回 `not_found`
  - `rm [--json] <addr>`：`live` 回 `live`（退出码 9）；否则删记录、追加 `removed` 事件、回 `{"removed": addr}`
  - `ls [--all] [--json] [--label k=v]…`：按全部 label 过滤，输出**裁剪后**的记录（**不含 `labels` 和 `argv`**，对齐真 `hc ls`）
  - 所有常驻的假 `hc` 进程（`--hold`、`events`）发现 `FAKE_HC_DIR/state.json` 没了就退出，免得测试结束后留孤儿
- `common/mod.rs`：
  - `pub fn bus_exe() -> PathBuf`：取 `env!("CARGO_BIN_EXE_bus-plugin-herdr")` 的父目录拼 `bus`（不存在直接 panic 提示用 `cargo test --workspace`）
  - `pub struct Fixture`：临时目录含 `bin/hc`（软链向 `CARGO_BIN_EXE_fake_hc`）、`hc_dir`（`FAKE_HC_DIR`）、`agent_dir`（控制目录，里面写 `bus.env`：`BUS_BIN=<bus_exe()>`、`TASK_BUS_HOME=<home>`）、`home`（`TASK_BUS_HOME`）；环境是 `PATH`（把 `bin` 插最前）、`HOME`、`TASK_BUS_HOME`、`FAKE_HC_DIR`、`BUS_BIN`、`BUS_HERDR_POLL_MS=50`、`FAKE_HC_STARTED_MS=400`；提供 `hc_bin()`、`hc_dir()`、`hc_env()`、`agent_dir()`、`agent_dir_str()`、`root_str()`、`set_env(k, v)`、`hc(&self, args)`、`hc_json(&self, args)`、`hc_err(&self, args) -> Value`、`plugin(&self) -> Plugin`、`plugin_with_env(&self, extra: &[(&str, &str)]) -> Plugin`、`herdr_config_with(&self, kinds: &[(&str, &[&str])]) -> String`、`herdr_config_worker(&self) -> String`（只有 `worker`）、`herdr_config_all_modes(&self) -> String`（`master`、`worker`、`silent`、`blocked`、`deaf`、`busy`（跑 `busy-then-idle`）、`exit_soon`（跑 `exit-soon`）、`lurk`；种类的 `command` 是 `[<fake_agent>, <模式>, <agent_dir>]`，`params.start = ["--no-notify"]`）、`seed_terminal(&self, addr: &str, name: Option<&str>, argv: &[&str], cwd: &str, status: Option<&str>, live: bool)`（直接往 `state.json` 塞一条外部终端，测 `identify` 和 `probe`）、`invocations(&self) -> Vec<Value>`、`sent(&self) -> Vec<Value>`、`bus(&self, terminal: Option<&str>, args) -> Output`、`bus_json(&self, terminal, args) -> Value`、`bus_err(&self, terminal, args) -> (i32, Value)`；`impl Drop for Fixture` 停 `bus` 并杀掉 `state.json` 里残留的活终端 pid。

- [ ] **Step 1: 写失败的测试**

`tests/plugin.rs`：

```rust
#[test]
fn fake_hc_runs_an_agent_trims_ls_and_enforces_name_and_blocked() {
    let f = Fixture::new();
    let run = f.hc_json(&["run", "--bg", "--json", "--label", "task-bus=r2", "--cwd", "/tmp", "--name", "w1", "--no-notify",
        "--", env!("CARGO_BIN_EXE_fake_agent"), "blocked", f.agent_dir().to_str().unwrap()]);
    let addr = run["address"].as_str().unwrap().to_owned();
    assert_eq!((run["state"].as_str().unwrap(), run["notify"].as_bool().unwrap()), ("live", false));
    // 撞名拒绝
    assert_eq!(f.hc_err(&["run", "--bg", "--json", "--name", "w1", "--", "true"])["kind"], "name_taken");
    // ls 按 label 过滤，且不带 labels 和 argv
    let listed = f.hc_json(&["ls", "--all", "--json", "--label", "task-bus=r2"]);
    assert_eq!(listed["terminals"][0]["address"], addr);
    assert!(listed["terminals"][0].get("labels").is_none());
    assert!(listed["terminals"][0].get("argv").is_none());
    // 等 fake_agent 报出 blocked，再测 send 拒绝
    wait_until("报出 blocked", || f.hc_json(&["get", "--json", &addr])["status"]["state"] == "blocked");
    assert_eq!(f.hc_err(&["send", "--json", &addr, "hi"])["kind"], "blocked");
    // kill 再 rm
    assert_eq!(f.hc_json(&["kill", "--json", &addr])["state"], "finished");
    assert_eq!(f.hc_json(&["rm", "--json", &addr])["removed"], addr);
    assert_eq!(f.hc_err(&["get", "--json", &addr])["kind"], "not_found");
}
```

- [ ] **Step 2: 运行，确认失败**

Run: `cargo test -p task_bus_herdr fake_hc_`
Expected: FAIL，`fake_hc` 不存在。

- [ ] **Step 3: 实现 `tests/fake_hc.rs` 和 `tests/common/mod.rs`**

细节：`bin/hc` 用 `std::os::unix::fs::symlink(env!("CARGO_BIN_EXE_fake_hc"), bin.join("hc"))`。`fake_hc` 读参数时忽略不认识的透传选项（或只把 `--` 后的当命令），方便测试验证 `params.*` 原样传给了 `hc`。清理子进程时记录 `child_pid` 和 `holder_pid`，`kill` 和 `Drop` 一起收掉。

- [ ] **Step 4: 运行，确认通过并提交**

Run: `cargo test --workspace`
Expected: PASS。

```bash
git add crates/task_bus_herdr
git commit -m "test(herdr): 假 hc（get/run/send/kill/rm/ls）和测试夹具"
```

---

### Task 9: `identify` 和 `start`

**Files:**
- Create: `crates/task_bus_herdr/src/ops.rs`（插件状态 + 各请求处理）
- Modify: `crates/task_bus_herdr/src/lib.rs`（接入 `ops`）
- Modify: `crates/task_bus_herdr/tests/plugin.rs`

**Interfaces:**
- `ops::State`：持有 `Settings`、`Hc`、已放弃拉起的实例集合 `abandoned: Mutex<BTreeSet<String>>`（供任务 10 协调停「拉起中」）、盯梢器（任务 12 挂上）。
- `ops::identify(&State, IdentifyParams) -> Result<Value, Failure>`：
  - `env` 里没有 `HC_TERMINAL_ID` 或为空 → `Ok(json!({"none": true}))`。
  - 跑 `hc get --json <id>`；`not_found` → `Ok(json!({"none": true}))`，其余错误原样回。
  - 不是 `live` 或 `record.kind_of(&settings.agent)` 为 `None` → `Ok(json!({"none": true}))`。
  - 认领 → `IdentifyOk { runtime_id: record.address, name: 记录里的 name，没有就用种类名, cwd: record.workdir(), extra: json!({"tool": tool, "command": record.argv.join(" ")}) }`，其中 `tool` 取 `record.argv[0]` 的文件名。
- `ops::start(&State, StartParams) -> Result<StartOk, Failure>`：
  - 查种类，找不到回 `not_found`。
  - 消毒 `name`（`name::terminal_name`），有值才带 `--name`。
  - 跑 `hc run --bg --json --label task-bus=<instance> --cwd <cwd> [--name <n>] <params.start…> -- <kind.command…>`；若带了 `--name` 且回 `name_taken`，去掉 `--name` 重试一次。
  - 若期间 `abandoned` 已被 `stop` 标上：立刻 `kill + rm` 刚建出的终端，回 `Failure::new("gone", "拉起中途被停掉了", "")`。
  - 否则回 `StartOk { runtime_id: record.address, extra: json!({"tool": tool, "command": kind.command.join(" "), "params": hc.params_of(Start)}) }`，`tool` 取 `kind.command[0]` 的文件名。

- [ ] **Step 1: 写失败的测试**

`tests/plugin.rs`：

```rust
#[test]
fn identify_claims_configured_agents_and_ignores_shells_and_finished() {
    let f = Fixture::new();
    f.seed_terminal("t1", Some("lead"), &["mf", "-m", "glm-5.4"], "/repo", Some("idle"), true);
    f.seed_terminal("t2", None, &["/bin/zsh"], "/repo", None, true);
    f.seed_terminal("t3", None, &["mf", "-m", "glm-5.4"], "/repo", None, false);
    let mut p = f.plugin();
    p.hello(&f.herdr_config_with(&[("mf-glm", &["mf", "-m", "glm-5.4"])])).unwrap();
    let ok = p.call("identify", json!({"env": {"HC_TERMINAL_ID": "t1"}})).unwrap();
    assert_eq!((ok["runtime_id"].as_str().unwrap(), ok["name"].as_str().unwrap(), ok["cwd"].as_str().unwrap()), ("t1", "lead", "/repo"));
    assert_eq!((ok["extra"]["tool"].as_str().unwrap(), ok["extra"]["command"].as_str().unwrap()), ("mf", "mf -m glm-5.4"));
    assert_eq!(p.call("identify", json!({"env": {"HC_TERMINAL_ID": "t2"}})).unwrap()["none"], true, "zsh 不是 Agent");
    assert_eq!(p.call("identify", json!({"env": {"HC_TERMINAL_ID": "t3"}})).unwrap()["none"], true, "已结束的不认领");
    assert_eq!(p.call("identify", json!({"env": {"HC_TERMINAL_ID": "t99"}})).unwrap()["none"], true, "不存在的不认领");
    assert_eq!(p.call("identify", json!({"env": {}})).unwrap()["none"], true);
}

#[test]
fn start_passes_label_cwd_native_params_and_survives_name_collisions_and_cjk_names() {
    let f = Fixture::new();
    let mut p = f.plugin_with_env(&[("HC_TERMINAL_ID", "t1")]);
    p.hello(&f.herdr_config_worker()).unwrap();
    // 第一次用正常名字
    let r2 = p.call("start", json!({"instance": "r2", "kind": "worker", "name": "worker", "cwd": f.root_str(), "env": {}})).unwrap();
    let t2 = r2["runtime_id"].as_str().unwrap().to_owned();
    assert_eq!(r2["extra"]["params"], json!(["--no-notify"]));
    let rec = f.hc_json(&["get", "--json", &t2]);
    assert_eq!((rec["labels"]["task-bus"].as_str().unwrap(), rec["parent"].as_str().unwrap(), rec["notify"].as_bool().unwrap()),
        ("r2", "t1", false), "原样继承环境挂在 t1 下，且带上了 --no-notify");
    // 同名第二个（Review Focus #1）：遇到 name_taken 去掉名字重试
    let r3 = p.call("start", json!({"instance": "r3", "kind": "worker", "name": "worker", "cwd": f.root_str(), "env": {}})).unwrap();
    assert_ne!(r3["runtime_id"], t2);
    // 中文名字（Review Focus #1）：消毒为空，不带 --name 也能拉起
    let r4 = p.call("start", json!({"instance": "r4", "kind": "worker", "name": "审阅者", "cwd": f.root_str(), "env": {}})).unwrap();
    assert!(r4["runtime_id"].is_string());
    // 未知种类
    assert_eq!(p.call("start", json!({"instance": "r5", "kind": "nope", "name": "x", "cwd": f.root_str(), "env": {}})).unwrap_err()["kind"], "not_found");
}
```

- [ ] **Step 2: 运行，确认失败**

Run: `cargo test -p task_bus_herdr identify_claims start_passes`
Expected: FAIL，`unknown_method`。

- [ ] **Step 3: 实现 `ops.rs` 并接入 `lib.rs`**

注意 `hc run` 经 `hc.argv(Feature::Start, &args)` 统一组装：`params.start` 在 `--label`/`--cwd`/`--name` 之前，最后以 `--` 隔开种类命令，确保配置里的原生参数绝不会被吞进程序参数。

- [ ] **Step 4: 运行，确认通过并提交**

Run: `cargo test --workspace`
Expected: PASS。

```bash
git add crates/task_bus_herdr
git commit -m "feat(herdr): identify 检测和 start 拉起"
```

---

### Task 10: `deliver` 和 `stop`

**Files:**
- Modify: `crates/task_bus_herdr/src/ops.rs`、`src/lib.rs`、`src/hc.rs`（`build_send_args` 带 `--` 防正文以 `-` 开头）
- Modify: `crates/task_bus_herdr/tests/plugin.rs`

**Interfaces:**
- `ops::deliver(&State, DeliverParams) -> Result<Value, Failure>`：
  - 轮询 `hc get --json <runtime_id>` + `ready::decide`（间隔 `BUS_HERDR_POLL_MS` 缺省 250ms；上限 `BUS_HERDR_READY_TIMEOUT_MS` 缺省 `settings.ready_timeout * 1000`）：
    - `Send` → 退出等待，执行 `hc send --json <params.deliver…> -- <runtime_id> <text>`（绝不带 `--force`）；hc 回 `unavailable`（它还在启动、画面没稳定）当 `Wait` 再试；
    - `Wait` → 睡一轮再查，超时回 `Failure::new("timeout", …)`；
    - `Stop(err)` → 立刻回 `err`；`hc get` 回 `not_found` 也按 `gone` 报。
  - `hc send` 成功但回 `started == false` → 回 `Failure::new("not_started", format!("{runtime_id} 未开始工作"), format!("hc read {runtime_id}"))`；`started` 是 `true` 或 `null` → 回 `{}`。
- `ops::stop(&State, StopParams) -> Result<Value, Failure>`：
  - 把 `instance` 放进 `abandoned`。
  - `runtime_id` 非空就用它；空串（停「拉起中」）则跑 `hc ls --all --json --label task-bus=<instance>` 找终端，找不到直接回 `{}`。
  - 跑 `hc kill --json <params.stop…> <target>`（`not_found` 当已停），再跑 `hc rm --json <target>`（`not_found` 当已删；短暂 `live` 最多每 50ms 重试 20 次），回 `{}`。

- [ ] **Step 1: 写失败的测试**

`tests/plugin.rs`（钉住 Review Focus #2 和 #5 的插件侧）：

```rust
#[test]
fn deliver_waits_for_working_sends_to_silent_and_refuses_blocked_and_not_started() {
    let f = Fixture::new();
    let mut p = f.plugin_with_env(&[("BUS_HERDR_POLL_MS", "50"), ("FAKE_AGENT_BUSY_MS", "400"), ("FAKE_HC_STARTED_MS", "400")]);
    p.hello(&f.herdr_config_all_modes()).unwrap();
    // 1. 先 working 后 idle：等到 idle 才送
    let t_busy = p.call("start", json!({"instance": "r2", "kind": "busy", "name": "b", "cwd": f.root_str(), "env": {}})).unwrap()["runtime_id"].as_str().unwrap().to_owned();
    assert!(p.call("deliver", json!({"instance": "r2", "runtime_id": t_busy, "text": "hello"})).is_ok());
    // 2. 不上报状态的 silent（Review Focus #2）：立刻送，started: null 算送到
    let t_silent = p.call("start", json!({"instance": "r3", "kind": "silent", "name": "s", "cwd": f.root_str(), "env": {}})).unwrap()["runtime_id"].as_str().unwrap().to_owned();
    assert!(p.call("deliver", json!({"instance": "r3", "runtime_id": t_silent, "text": "带\"引号\n和🚀"})).is_ok());
    assert_eq!(f.sent().last().unwrap()["text"], "带\"引号\n和🚀");
    // 3. blocked：不带 --force，直接报 blocked
    let t_blk = p.call("start", json!({"instance": "r4", "kind": "blocked", "name": "k", "cwd": f.root_str(), "env": {}})).unwrap()["runtime_id"].as_str().unwrap().to_owned();
    wait_until("报出 blocked", || f.hc_json(&["get", "--json", &t_blk])["status"]["state"] == "blocked");
    assert_eq!(p.call("deliver", json!({"instance": "r4", "runtime_id": t_blk, "text": "hi"})).unwrap_err()["kind"], "blocked");
    assert!(!f.invocations().iter().any(|i| i["argv"].as_array().unwrap().iter().any(|a| a == "--force")));
    // 4. deaf（started: false）：算送不过去
    let t_deaf = p.call("start", json!({"instance": "r5", "kind": "deaf", "name": "d", "cwd": f.root_str(), "env": {}})).unwrap()["runtime_id"].as_str().unwrap().to_owned();
    wait_until("报出 idle", || f.hc_json(&["get", "--json", &t_deaf])["status"]["state"] == "idle");
    assert_eq!(p.call("deliver", json!({"instance": "r5", "runtime_id": t_deaf, "text": "hi"})).unwrap_err()["kind"], "not_started");
}

#[test]
fn stop_kills_and_removes_and_cleans_up_an_abandoned_start() {
    let f = Fixture::new();
    let mut p = f.plugin();
    p.hello(&f.herdr_config_worker()).unwrap();
    let t2 = p.call("start", json!({"instance": "r2", "kind": "worker", "name": "w", "cwd": f.root_str(), "env": {}})).unwrap()["runtime_id"].as_str().unwrap().to_owned();
    assert!(p.call("stop", json!({"instance": "r2", "runtime_id": t2})).is_ok());
    assert_eq!(f.hc_err(&["get", "--json", &t2])["kind"], "not_found");
    // 停拉起中，且没拉起过：空 runtime_id 找不到也回 ok
    assert!(p.call("stop", json!({"instance": "r9", "runtime_id": ""})).is_ok());
    // 拉起进行到一半被停（Review Focus #5）：之后冒出来的终端要被收拾掉
    std::fs::write(f.hc_dir().join("delay-run-ms"), "500").unwrap();
    let start_id = p.request("start", json!({"instance": "r3", "kind": "worker", "name": "w3", "cwd": f.root_str(), "env": {}}));
    std::thread::sleep(Duration::from_millis(100));
    assert!(p.call("stop", json!({"instance": "r3", "runtime_id": ""})).is_ok());
    assert_eq!(p.reply(start_id, Duration::from_secs(5)).unwrap().unwrap_err()["kind"], "gone");
    assert!(f.hc_json(&["ls", "--all", "--json", "--label", "task-bus=r3"])["terminals"].as_array().unwrap().is_empty(), "不能留孤儿终端");
}
```

- [ ] **Step 2: 运行，确认失败**

Run: `cargo test -p task_bus_herdr deliver_waits stop_kills`
Expected: FAIL，`unknown_method`。

- [ ] **Step 3: 实现 `deliver` 和 `stop`**

照上面的接口。`lib.rs` 里把 `abandoned` 做成按 `instance` 标记，这样 `start` 和 `stop` 并发运行（因为每个请求一个 tokio 任务）时，后回来的 `start` 一定能看到 `abandoned` 并立刻 `kill + rm`。

- [ ] **Step 4: 运行，确认通过并提交**

Run: `cargo test --workspace`
Expected: PASS。

```bash
git add crates/task_bus_herdr
git commit -m "feat(herdr): deliver 送达等待和 stop 停止清理"
```

---

### Task 11: 假 `hc` 的 `events`

**Files:**
- Modify: `crates/task_bus_herdr/tests/fake_hc.rs`（加 `events` 子命令）
- Modify: `crates/task_bus_herdr/tests/plugin.rs`

**Interfaces:**
- `fake_hc events [--json] [--terminal <t>] [--label k=v]…`：
  - 先读取当前 `state.json`，按过滤器筛出匹配终端，打印首行快照 `{"seq": N, "terminals": [...]}`（完整终端，带 `labels`）并 flush；
  - 之后每 40ms 读 `events.jsonl`，把 `seq > N` 且命中过滤器的事件逐行原样打印并 flush；写 stdout 失败（对端关了）就退出 0；
  - 控制文件 `FAKE_HC_DIR/drop-events` 存在期间，正在跑的 `events` 进程立刻退出 1，新起的也在打完快照后退出 1（模拟 `hc events` 进程崩掉或 core 断开）；文件删掉后恢复正常。供任务 12 确定性地测自动重连。

- [ ] **Step 1: 写失败的测试**

`tests/plugin.rs`：

```rust
#[test]
fn fake_hc_events_prints_a_snapshot_then_streams_finish_and_remove() {
    let f = Fixture::new();
    let t = f.hc_json(&["run", "--bg", "--json", "--label", "task-bus=r2", "--cwd", "/tmp",
        "--", env!("CARGO_BIN_EXE_fake_agent"), "master", f.agent_dir().to_str().unwrap()])["address"].as_str().unwrap().to_owned();
    let mut ev = std::process::Command::new(f.hc_bin())
        .args(["events", "--json", "--terminal", &t])
        .envs(f.hc_env()).stdout(std::process::Stdio::piped()).spawn().unwrap();
    let mut lines = std::io::BufReader::new(ev.stdout.take().unwrap()).lines();
    let snap: Value = serde_json::from_str(&lines.next().unwrap().unwrap()).unwrap();
    assert_eq!(snap["terminals"][0]["address"], t);
    f.hc_json(&["kill", "--json", &t]);
    let mut got_finished = false;
    for line in lines.by_ref().take(10) {
        let v: Value = serde_json::from_str(&line.unwrap()).unwrap();
        if v["method"] == "event" && v["params"]["type"] == "finished" && v["params"]["terminal"] == t {
            got_finished = true;
            break;
        }
    }
    let _ = ev.kill();
    assert!(got_finished);
}
```

- [ ] **Step 2: 运行，确认失败**

Run: `cargo test -p task_bus_herdr fake_hc_events`
Expected: FAIL，`events` 子命令还没实现。

- [ ] **Step 3: 实现 `events` 子命令**

注意检查 `finished` / `removed` 事件里的 `terminal` 匹配 `--terminal`；按 `--label` 过滤时检查事件里或快照里的 `labels`。

- [ ] **Step 4: 运行，确认通过并提交**

Run: `cargo test --workspace`
Expected: PASS。

```bash
git add crates/task_bus_herdr
git commit -m "test(herdr): 假 hc 支持 events 快照和流式推送"
```

---

### Task 12: 盯梢生死，报 `gone`

**Files:**
- Create: `crates/task_bus_herdr/src/watch.rs`
- Modify: `crates/task_bus_herdr/src/ops.rs`、`src/lib.rs`
- Modify: `crates/task_bus_herdr/tests/plugin.rs`

**Interfaces:**
- `pub struct Watcher`（cloneable，`Arc` 内部持有 `tasks: Mutex<HashMap<String, JoinHandle<()>>>` 和通知出口 `notify: mpsc::UnboundedSender<Notification>`）：
  - `pub fn watch(&self, hc: Hc, instance: String, address: String)`：停掉同 `instance` 的旧盯梢任务，新起一个 tokio 任务跑 `hc events --json --terminal <address>`。
  - `pub fn unwatch(&self, instance: &str)`：abort 对应盯梢任务（`Child` 设 `kill_on_drop(true)`，自动杀掉对应的 `hc events` 子进程）。
  - 读到首行快照（或 `missed`）：目标不在里头，或者 `state != "live"` → 发 `gone`（reason 取记录里的 `reason` 缺省 `"removed"`）并结束。
  - 读到 `method == "event"` 且 `params.terminal == address` 且 `params.type` 是 `"finished"` / `"lost"` / `"removed"` → 发 `gone`（reason 取 `params.data.reason` 缺省 `params.type`）并结束。
  - `hc events` 进程意外退出（未被 `unwatch`）→ 按退避重连（`BUS_HERDR_EVENTS_RETRY_MS` 缺省 200ms 起翻倍到 5000ms）；新快照自动兜住断联期间死掉的终端！
- `ops::start` 成功后调 `watcher.watch(...)`；`ops::stop` 一开头调 `watcher.unwatch(&instance)`（主动停不重复发 `gone`）。

- [ ] **Step 1: 写失败的测试**

`tests/plugin.rs`（钉住 Review Focus #3）：

```rust
#[test]
fn a_dying_terminal_emits_gone_and_a_dropped_events_stream_recovers() {
    let f = Fixture::new();
    let mut p = f.plugin_with_env(&[("BUS_HERDR_EVENTS_RETRY_MS", "100")]);
    p.hello(&f.herdr_config_all_modes()).unwrap();
    // 1. 终端自己退出 → 发 gone
    let t2 = p.call("start", json!({"instance": "r2", "kind": "exit_soon", "name": "e", "cwd": f.root_str(), "env": {}})).unwrap()["runtime_id"].as_str().unwrap().to_owned();
    std::fs::write(f.agent_dir().join(format!("exit-{t2}")), "").unwrap();
    let n = p.notification(Duration::from_secs(5)).expect("应该收到 gone");
    assert_eq!((n["method"].as_str().unwrap(), n["params"]["instance"].as_str().unwrap(), n["params"]["reason"].as_str().unwrap()), ("gone", "r2", "exited"));
    // 2. hc events 进程断联，期间终端也死了（Review Focus #3）→ 恢复重连后从快照认出来报 gone
    let t3 = p.call("start", json!({"instance": "r3", "kind": "master", "name": "m", "cwd": f.root_str(), "env": {}})).unwrap()["runtime_id"].as_str().unwrap().to_owned();
    std::thread::sleep(Duration::from_millis(150));
    std::fs::write(f.hc_dir().join("drop-events"), "").unwrap();
    std::thread::sleep(Duration::from_millis(120));
    f.hc_json(&["kill", "--json", &t3]);
    std::fs::remove_file(f.hc_dir().join("drop-events")).unwrap();
    let n = p.notification(Duration::from_secs(5)).expect("重连后快照应补发 gone");
    assert_eq!((n["method"].as_str().unwrap(), n["params"]["instance"].as_str().unwrap()), ("gone", "r3"));
    // 3. 主动 stop 的终端不重复发 gone
    let t4 = p.call("start", json!({"instance": "r4", "kind": "master", "name": "m4", "cwd": f.root_str(), "env": {}})).unwrap()["runtime_id"].as_str().unwrap().to_owned();
    assert!(p.call("stop", json!({"instance": "r4", "runtime_id": t4})).is_ok());
    assert!(p.notification(Duration::from_millis(400)).is_none(), "主动停的不该再发 gone");
}
```

- [ ] **Step 2: 运行，确认失败**

Run: `cargo test -p task_bus_herdr a_dying_terminal`
Expected: FAIL，等不到 `gone` 通知。

- [ ] **Step 3: 实现 `watch.rs` 并接入 `ops.rs` 和 `lib.rs`**

注意：如果发了 `gone`，立刻把 `tasks` 表里的自己摘掉，保证同一实例最多发一次 `gone`。退出插件时 drop `Watcher`，清掉所有后台盯梢任务和 `hc events` 子进程。

- [ ] **Step 4: 运行，确认通过并提交**

Run: `cargo test --workspace`
Expected: PASS。

```bash
git add crates/task_bus_herdr
git commit -m "feat(herdr): 经 hc events 盯梢实例生死，断联自动重连"
```

---

### Task 13: `probe` 对账

**Files:**
- Modify: `crates/task_bus_herdr/src/ops.rs`、`src/lib.rs`
- Modify: `crates/task_bus_herdr/tests/plugin.rs`

**Interfaces:**
- `ops::probe(&State, ProbeParams) -> Result<ProbeOk, Failure>`：
  - 对每个 `ProbeItem { instance, runtime_id }`：
    1. 跑 `hc ls --all --json --label task-bus=<instance> <params.probe…>`（命令本身失败直接返回该 `Failure`，不把活实例误标 `gone`）。
    2. 命中 `state == "live"` 的终端 → 记进 `alive`（`runtime_id` 取它的 `address`），并调 `watcher.watch(hc, instance, address)` 重新挂上盯梢（覆盖插件重启后的恢复，钉死 Review Focus #4）。
    3. 结果非空但全是 `finished` → 记进 `gone`。
    4. 结果为空：若请求带了非空 `runtime_id`（外部 `joined` 终端没有 `task-bus=` label），调 `hc get --json <runtime_id>`——`live` 进 `alive`（按决定 9 不盯梢），`not_found` 或非 `live` 进 `gone`，其他错误中断返回；请求没给 `runtime_id` 则进 `gone`。

- [ ] **Step 1: 写失败的测试**

`tests/plugin.rs`（钉住 Review Focus #4 和假插件对齐的 joined 约定）：

```rust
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
    let res = p2.call("probe", json!({"instances": [
        {"instance": "r1", "runtime_id": "t1"},
        {"instance": "r2", "runtime_id": null},
        {"instance": "r3", "runtime_id": null},
        {"instance": "r8", "runtime_id": "t8"},
    ]})).unwrap();
    assert_eq!(res["alive"], json!([{"instance": "r1", "runtime_id": "t1"}, {"instance": "r2", "runtime_id": t2}]));
    assert_eq!(res["gone"], json!(["r3", "r8"]));
    // 确认 r2 已经重新挂上盯梢（Review Focus #4）：这时 kill 它仍会发 gone
    f.hc_json(&["kill", "--json", &t2]);
    let n = p2.notification(Duration::from_secs(5)).expect("probe 补挂盯梢后 kill 仍要发 gone");
    assert_eq!((n["method"].as_str().unwrap(), n["params"]["instance"].as_str().unwrap()), ("gone", "r2"));
}
```

- [ ] **Step 2: 运行，确认失败**

Run: `cargo test -p task_bus_herdr probe_finds`
Expected: FAIL，`unknown_method`。

- [ ] **Step 3: 实现 `ops::probe` 并接入 `lib.rs`**

- [ ] **Step 4: 运行，确认通过并提交**

Run: `cargo test --workspace`
Expected: PASS。

```bash
git add crates/task_bus_herdr
git commit -m "feat(herdr): probe 按 label 和 joined 终端对账并重挂盯梢"
```

---

### Task 14: 端到端测试（一）：主线、送达、阻塞、退出、认领

**Files:**
- Create: `crates/task_bus_herdr/tests/e2e.rs`
- Modify: `crates/task_bus_herdr/Cargo.toml`（加 `[[test]] name = "e2e" path = "tests/e2e.rs"`）
- Modify: `crates/task_bus_herdr/tests/common/mod.rs`（加 `write_herdr_config`、读取 `claimed.jsonl`/`notes.jsonl` 的辅助）

**Interfaces:**
- 跑真实 `bus` 二进制 + 真实 `bus-plugin-herdr` 二进制 + PATH 软链的假 `hc` + 真实 `fake_agent` 子进程；隔离在临时 `TASK_BUS_HOME` 里，绝不碰真 `hc`。
- `Fixture::write_herdr_config(&self, extra_bus_toml: &str)`：写 `config.toml`，`[plugin.herdr-core]` 配 `command = ["<CARGO_BIN_EXE_bus-plugin-herdr>"]`、`detect = "HC_TERMINAL_ID"`、`hc = "hc"`，`agent` 配齐 `master`/`worker`/`silent`/`blocked`/`deaf`/`busy`/`exit_soon`/`lurk`，`params.start = ["--no-notify"]`。

- [ ] **Step 1: 写失败的测试**

`tests/e2e.rs`：

```rust
mod common;
use common::*;
use serde_json::{json, Value};

#[test]
fn the_six_step_story_runs_through_bus_herdr_plugin_fake_hc_and_fake_agent() {
    let f = Fixture::new();
    f.write_herdr_config("");
    f.seed_terminal("t1", Some("lead"), &[env!("CARGO_BIN_EXE_fake_agent"), "master", f.agent_dir_str()], f.root_str(), Some("idle"), true);
    // 1-2. 主控调 bus，经 herdr-core 插件自动登记成 r1
    assert_eq!(f.bus_json(Some("t1"), &["agent", "ls"])[0]["id"], "r1");
    // 3. 主控建 Agent 得 r2，验证 extra 和假 hc 收到的参数
    let r2 = f.bus_json(Some("t1"), &["agent", "create", "worker", "--cwd", f.root_str(), "--name", "reviewer"]);
    assert_eq!((r2["id"].as_str().unwrap(), r2["runtime"].as_str().unwrap()), ("r2", "herdr-core"));
    assert_eq!(r2["extra"]["params"], json!(["--no-notify"]));
    let t2 = r2["runtime_id"].as_str().unwrap().to_owned();
    assert_eq!(f.hc_json(&["get", "--json", &t2])["parent"], "t1", "原样继承挂在主控下");
    // 4-5. 建任务并派发 → 假 Agent 收通知自动领取并申报完成
    let j = f.bus_json(Some("t1"), &["task", "add", "写接口", "--summary", "带\"引号和🚀", "--to", "r2"]);
    assert_eq!(j["id"], "j1");
    // 6. 主控 wait 等到结果，get 取回正文
    let w = f.bus_json(Some("t1"), &["wait", "--timeout", "10"]);
    assert_eq!((w["reason"].as_str().unwrap(), w["actions"]["j1"].as_str().unwrap()), ("news", "ended"));
    assert_eq!(f.bus_json(Some("t1"), &["task", "get", "j1"])["result"], "完成:j1");
    assert!(f.sent().iter().any(|m| m["text"].as_str().unwrap().contains("带\"引号和🚀")));
}

#[test]
fn blocked_worker_receives_note_and_resumes_to_done() {
    let f = Fixture::new();
    f.write_herdr_config("");
    f.seed_terminal("t1", Some("lead"), &[env!("CARGO_BIN_EXE_fake_agent"), "master", f.agent_dir_str()], f.root_str(), Some("idle"), true);
    let r2 = f.bus_json(Some("t1"), &["agent", "create", "worker", "--cwd", f.root_str()])["id"].as_str().unwrap().to_owned();
    f.bus_json(Some("t1"), &["task", "add", "BLOCK:缺接口文档", "--summary", "会阻塞的任务", "--to", &r2]);
    let w1 = f.bus_json(Some("t1"), &["wait", "--timeout", "10"]);
    assert_eq!(w1["actions"]["j1"], "blocked");
    f.bus_json(Some("t1"), &["task", "note", "j1", "文档在 docs/api.md"]);
    let w2 = f.bus_json(Some("t1"), &["wait", "--timeout", "10"]);
    assert_eq!(w2["actions"]["j1"], "ended");
    assert_eq!(f.bus_json(Some("t1"), &["task", "get", "j1"])["result"], "附注已处理");
}

#[test]
fn blocked_not_started_and_unclaimed_deliveries_surface_in_wait() {
    let mut f = Fixture::new();
    f.set_env("BUS_UNCLAIMED_MS", "300");
    f.write_herdr_config("");
    f.seed_terminal("t1", Some("lead"), &[env!("CARGO_BIN_EXE_fake_agent"), "master", f.agent_dir_str()], f.root_str(), Some("idle"), true);
    let r_blk = f.bus_json(Some("t1"), &["agent", "create", "blocked", "--cwd", f.root_str()])["id"].as_str().unwrap().to_owned();
    let r_deaf = f.bus_json(Some("t1"), &["agent", "create", "deaf", "--cwd", f.root_str()])["id"].as_str().unwrap().to_owned();
    let r_idle = f.bus_json(Some("t1"), &["agent", "create", "lurk", "--cwd", f.root_str()])["id"].as_str().unwrap().to_owned();
    // 1. blocked 拒送
    f.bus_json(Some("t1"), &["task", "add", "一", "--summary", "s1", "--to", &r_blk]);
    wait_until("j1 送不过去", || f.bus_json(Some("t1"), &["task", "get", "j1"])["delivery_error"].is_string());
    // 2. deaf 回 started: false，算送不过去
    f.bus_json(Some("t1"), &["task", "add", "二", "--summary", "s2", "--to", &r_deaf]);
    wait_until("j2 未启动", || f.bus_json(Some("t1"), &["task", "get", "j2"])["delivery_error"].is_string());
    // 3. lurk 不报状态（started: null 算送到）且不领（模拟送达后没人领）
    f.bus_json(Some("t1"), &["task", "add", "三", "--summary", "s3", "--to", &r_idle]);
    wait_until("wait 报出三种异常", || {
        let a = &f.bus_json(Some("t1"), &["wait", "--timeout", "1"])["actions"];
        a["j1"] == "undelivered" && a["j2"] == "undelivered" && a["j3"] == "unclaimed"
    });
}

#[test]
fn exiting_worker_emits_gone_and_claim_switches_master_terminal() {
    let f = Fixture::new();
    f.write_herdr_config("");
    f.seed_terminal("t1", Some("lead"), &[env!("CARGO_BIN_EXE_fake_agent"), "master", f.agent_dir_str()], f.root_str(), Some("idle"), true);
    f.seed_terminal("t9", Some("lead2"), &[env!("CARGO_BIN_EXE_fake_agent"), "master", f.agent_dir_str()], f.root_str(), Some("idle"), true);
    let r2 = f.bus_json(Some("t1"), &["agent", "create", "exit_soon", "--cwd", f.root_str()]);
    let t2 = r2["runtime_id"].as_str().unwrap().to_owned();
    f.bus_json(Some("t1"), &["task", "add", "一", "--summary", "s1", "--to", "r2"]);
    wait_until("送达", || f.bus_json(Some("t1"), &["task", "get", "j1"])["delivered"] == true);
    std::fs::write(f.agent_dir().join(format!("exit-{t2}")), "").unwrap();
    wait_until("任务丢失", || f.bus_json(Some("t1"), &["task", "get", "j1"])["state"] == "lost");
    assert_eq!(f.bus_json(Some("t1"), &["agent", "ls"])[1]["state"], "gone");
    // 认领换终端
    assert_eq!(f.bus_json(Some("t9"), &["agent", "claim", "r1"])["runtime_id"], "t9");
    assert_eq!(f.bus_json(Some("t9"), &["task", "get", "j1"])["state"], "lost");
}
```

- [ ] **Step 2: 运行，确认通过（如暴露集成 bug 就修在对应代码）**

Run: `cargo test --workspace --test e2e`
Expected: PASS，4 个端到端测试全绿。

- [ ] **Step 3: 提交**

```bash
git add crates/task_bus_herdr
git commit -m "test(herdr): 端到端覆盖主线、送达、阻塞、退出和认领"
```

---

### Task 15: 端到端测试（二）：对账、插件崩溃、停拉起中、已裁定行为

**Files:**
- Modify: `crates/task_bus_herdr/tests/e2e.rs`、`tests/common/mod.rs`

**Interfaces:**
- 覆写拉起命令的小包装脚本 `Fixture::write_herdr_config_recording_pid`：把插件进程号写进 `plugin.pid` 再 `exec bus-plugin-herdr`，测试靠它精准杀掉自己那个插件进程，不误伤别的进程。

- [ ] **Step 1: 写测试**

`tests/e2e.rs`：

```rust
#[test]
fn restart_reconciles_interrupted_launch_and_redelivers_pending_notice() {
    let mut f = Fixture::new();
    f.set_env("BUS_PLUGIN_TIMEOUT_MS", "250");
    f.write_herdr_config("");
    f.seed_terminal("t1", Some("lead"), &[env!("CARGO_BIN_EXE_fake_agent"), "master", f.agent_dir_str()], f.root_str(), Some("idle"), true);
    assert_eq!(f.bus_json(Some("t1"), &["agent", "ls"])[0]["id"], "r1");
    // 1. 拉起超时：账上停在 starting，没有 runtime_id，但假 hc 最终还是把终端拉起来了
    std::fs::write(f.hc_dir().join("delay-run-ms"), "600").unwrap();
    assert_eq!(f.bus_err(Some("t1"), &["agent", "create", "worker", "--cwd", f.root_str()]).1["kind"], "unavailable");
    assert_eq!(f.bus_json(Some("t1"), &["agent", "ls"])[1]["state"], "starting");
    wait_until("假 hc 后台拉起完成", || !f.hc_json(&["ls", "--all", "--json", "--label", "task-bus=r2"])["terminals"].as_array().unwrap().is_empty());
    // 重启总线：对账按 label 找回 r2，joined 的 r1 也活着
    f.bus_json(Some("t1"), &["server", "stop"]);
    let _ = std::fs::remove_file(f.hc_dir().join("delay-run-ms"));
    f.set_env("BUS_PLUGIN_TIMEOUT_MS", "10000");
    let agents = f.bus_json(Some("t1"), &["agent", "ls"]);
    assert_eq!((agents[0]["state"].as_str().unwrap(), agents[1]["state"].as_str().unwrap()), ("idle", "idle"));
    assert!(agents[1]["runtime_id"].as_str().is_some(), "对账补上了 runtime_id");
    // 2. 派发在途总线停了：挂起 send 后立刻停服，重启后补送，假 Agent 领完申报
    std::fs::write(f.hc_dir().join("delay-send-ms"), "2000").unwrap();
    f.bus_json(Some("t1"), &["task", "add", "重启补送", "--summary", "s", "--to", "r2"]);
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
    f.seed_terminal("t1", Some("lead"), &[env!("CARGO_BIN_EXE_fake_agent"), "master", f.agent_dir_str()], f.root_str(), Some("idle"), true);
    let r2 = f.bus_json(Some("t1"), &["agent", "create", "master", "--cwd", f.root_str()]);
    let t2 = r2["runtime_id"].as_str().unwrap().to_owned();
    let pid1 = f.read_plugin_pid();
    f.kill_pid(pid1);
    wait_until("插件重启并就绪", || {
        f.read_plugin_pid() != pid1 && f.bus_json(Some("t1"), &["server", "status"])["plugins"][0]["state"] == "ready"
    });
    assert_eq!(f.bus_json(Some("t1"), &["agent", "ls"])[1]["state"], "idle");
    // 重启后盯梢已补挂：kill 掉终端，总线应收到 gone
    f.hc_json(&["kill", "--json", &t2]);
    wait_until("重启后仍能收到 gone", || f.bus_json(Some("t1"), &["agent", "ls"])[1]["state"] == "gone");
}

#[test]
fn stopping_a_starting_agent_cleans_up_the_late_terminal() {
    let f = Fixture::new();
    f.write_herdr_config("");
    f.seed_terminal("t1", Some("lead"), &[env!("CARGO_BIN_EXE_fake_agent"), "master", f.agent_dir_str()], f.root_str(), Some("idle"), true);
    assert_eq!(f.bus_json(Some("t1"), &["agent", "ls"])[0]["id"], "r1");
    std::fs::write(f.hc_dir().join("delay-run-ms"), "600").unwrap();
    let stopped = std::thread::scope(|scope| {
        let creating = scope.spawn(|| f.bus(Some("t1"), &["agent", "create", "master", "--cwd", f.root_str(), "--json"]));
        wait_until("r2 进 starting", || f.bus_json(Some("t1"), &["agent", "ls"]).as_array().unwrap().len() == 2);
        let s = f.bus_json(Some("t1"), &["agent", "stop", "r2"]);
        let _ = creating.join().unwrap();
        s
    });
    assert_eq!((stopped["state"].as_str().unwrap(), stopped["gone_reason"].as_str().unwrap()), ("gone", "拉起中断，手动停止"));
    std::thread::sleep(std::time::Duration::from_millis(200));
    assert!(f.hc_json(&["ls", "--all", "--json", "--label", "task-bus=r2"])["terminals"].as_array().unwrap().is_empty());
}

#[test]
fn core_rulings_hold_through_the_herdr_plugin() {
    let f = Fixture::new();
    f.write_herdr_config("");
    f.seed_terminal("t1", Some("lead"), &[env!("CARGO_BIN_EXE_fake_agent"), "master", f.agent_dir_str()], f.root_str(), Some("idle"), true);
    // 1. identify 先查账本再问插件：第二次调用不再触发 hc get t1
    f.bus_json(Some("t1"), &["agent", "ls"]);
    let before = f.invocations().len();
    f.bus_json(Some("t1"), &["agent", "ls"]);
    assert_eq!(f.invocations().len(), before, "账本已认出 r1，不再问插件");
    // 2. task_next 只许 created 领取；操作者和 joined 报 usage
    assert_eq!(f.bus_err(None, &["task", "next"]).1["kind"], "usage");
    assert_eq!(f.bus_err(Some("t1"), &["task", "next"]).1["kind"], "usage");
    // 3. 范围第 5 条不看创建者；重派 attempt > 1 派发即交子树
    let r2 = f.bus_json(Some("t1"), &["agent", "create", "master", "--cwd", f.root_str()]);
    let t2 = r2["runtime_id"].as_str().unwrap().to_owned();
    f.bus_json(Some("t1"), &["task", "add", "父任务", "--summary", "s", "--to", "r2"]);
    f.bus_json(Some(&t2), &["task", "next"]);
    assert!(f.bus_json(Some(&t2), &["agent", "ls"]).as_array().unwrap().iter().all(|a| a["id"] != "r1"), "范围第 5 条不看创建者");
    f.bus_json(Some(&t2), &["task", "add", "子任务", "--summary", "s", "--under", "j1"]);
    let r3 = f.bus_json(Some(&t2), &["agent", "create", "master", "--cwd", f.root_str()])["id"].as_str().unwrap().to_owned();
    f.bus_json(Some(&t2), &["task", "dispatch", "j2", "--to", &r3]);
    f.bus_json(Some("t1"), &["agent", "stop", "r2"]);
    let r4 = f.bus_json(Some("t1"), &["agent", "create", "master", "--cwd", f.root_str()]);
    let t4 = r4["runtime_id"].as_str().unwrap().to_owned();
    assert_eq!(f.bus_json(Some("t1"), &["task", "dispatch", "j1", "--to", "r4"])["attempt"], 2);
    // r4 还没领 j1，已经看得到 j2 和 r3 并能写附注
    let ids: Vec<_> = f.bus_json(Some(&t4), &["task", "ls"]).as_array().unwrap().iter().map(|t| t["id"].as_str().unwrap().to_owned()).collect();
    assert_eq!(ids, ["j1", "j2"]);
    assert!(f.bus_json(Some(&t4), &["agent", "ls"]).as_array().unwrap().iter().any(|a| a["id"] == r3));
    assert!(f.bus_json(Some(&t4), &["task", "note", "j2", "接着干"]).is_object());
}
```

- [ ] **Step 2: 补夹具辅助 `write_herdr_config_recording_pid`/`read_plugin_pid`/`kill_pid`，跑通全部测试**

Run: `cargo test --workspace`
Expected: PASS。

- [ ] **Step 3: 提交**

```bash
git add crates/task_bus_herdr
git commit -m "test(herdr): 端到端覆盖重启对账、插件崩溃、停拉起中和已裁定行为"
```

---

### Task 16: 用真实 `hc` 的测试

**Files:**
- Create: `crates/task_bus_herdr/tests/real_hc.rs`
- Modify: `crates/task_bus_herdr/Cargo.toml`（加 `[[test]] name = "real_hc" path = "tests/real_hc.rs"`）

**Interfaces:**
- `RealHc`（定义在 `tests/real_hc.rs` 里，和默认套件的 `Fixture` 分开，因为它要碰真的 `hc`）：`pub fn try_enter() -> Option<RealHc>`、`bus_json(&self, args) -> Value`、`bus_err(&self, args) -> (i32, Value)`、`hc_json(&self, args) -> Value`、`hc_err(&self, args) -> Value`、`track(&mut self, addr: &str) -> String`（登记一个本测试建的终端，清理时用）、`master(&self) -> &str`、`root_str(&self) -> String`、`agent_dir(&self) -> &Path`、`wait_until` 用 `common` 里同一个（真 `hc` 慢，这里给 20 秒上限）。
- 配置复用 `common` 里生成种类表的那个函数，`command` 指向真的 `bus-plugin-herdr`，`hc = "hc"` 走真 `hc`，`detect = "HC_TERMINAL_ID"`，`params.start = ["--no-notify"]`。
- 严守全部真实 `hc` 红线：
  1. **只读探活，绝不自动启动 core**（`hc` 的每条命令连不上都会顺手把 core 拉起来，所以不能借它问）：`hc --version` 跑不起来、或设了 `TASK_BUS_SKIP_REAL_HC=1` 就跳过。否则按 hc 自己的路径规则凑出候选 socket，逐个 `UnixStream::connect`，一个都连不上就跳过：`$HC_SOCKET`；`<state>/core.lock` 文件里记的那一行（hc 把实际监听的 socket 路径写在这里）；`$XDG_RUNTIME_DIR/herdr-core/<session>.sock`；`<state>/<session>.sock`。其中 `<state>` 是 `${XDG_STATE_HOME:-$HOME/.local/state}/herdr-core/<session>`，`<session>` 取 `$HC_SESSION`，缺省 `"default"`。CI 没装 `hc`，自动跳过。
  2. **绝不读不改别人的终端**：不继承开发机 shell 的 `HC_TERMINAL_ID`；用 `hc run --bg --json --no-parent --no-notify --label task-bus=test-master-<pid>-<seq> --cwd <tmp> -- <fake_agent> master <dir>` 拉起一个**测试自建、带 `task-bus=` label 的隔离主控终端**，`bus` 和插件都只认它；插件建出来的终端因此也都挂在这个隔离主控之下，不碰用户正在干活的终端。
  3. **RAII 守卫 `RealHc`**：全局互斥锁串行跑；在临时 `<agent_dir>/bus.env` 写下 `BUS_BIN=<bus_exe()>` 和 `TASK_BUS_HOME=<home>`（真 `hc` 拉起的终端继承的是 core 的登录环境，靠这个文件隔离，绝不碰用户默认的 `~/.task-bus`）；`Drop` 时停掉测试隔离的 `bus` 常驻进程，再仅对本测试登记的自建终端地址逐个 `hc kill` + `hc rm`（忽略已不存在的），绝不扫全量终端、绝不停也不重启 core。
  4. **全程零 LLM 费用**：Agent 全部由任务 7 的 `fake_agent` 扮演，走真正的 OSC 7501 协议。

- [ ] **Step 1: 写测试**

`tests/real_hc.rs`（验证设计第 16 节列出的全部真实 hc 行为）：

```rust
#[test]
fn real_hc_six_step_parent_notify_and_label_trimming() {
    let Some(mut g) = RealHc::try_enter() else { return };
    // 1. 自建主控 T_master，bus 认领成 r1（测真 hc get 字段解析）
    assert_eq!(g.bus_json(&["agent", "ls"])[0]["id"], "r1");
    // 2. bus agent create worker（params.start = ["--no-notify"]）
    let r2 = g.bus_json(&["agent", "create", "worker", "--cwd", g.root_str(), "--name", "bus-test-w1"]);
    let t2 = g.track(r2["runtime_id"].as_str().unwrap());
    // 核对真 hc get：挂靠在 T_master 下、notify = false、带 task-bus=r2 label
    let rec = g.hc_json(&["get", "--json", &t2]);
    assert_eq!((rec["parent"].as_str(), rec["notify"].as_bool(), rec["labels"]["task-bus"].as_str()),
        (Some(g.master()), Some(false), Some("r2")));
    // 核对真 hc ls 按 label 过滤且裁剪掉 labels 字段
    let ls = g.hc_json(&["ls", "--all", "--json", "--label", "task-bus=r2"]);
    assert_eq!(ls["terminals"].as_array().unwrap().len(), 1);
    assert_eq!(ls["terminals"][0]["address"], t2);
    assert!(ls["terminals"][0].get("labels").is_none(), "真 hc ls --json 裁剪掉了 labels");
    // 3. 建任务并派发 → 真 hc send 送达（started: true）→ fake_agent 领取并申报 → bus wait 收结果
    g.bus_json(&["task", "add", "真hc主线", "--summary", "跑通六步", "--to", "r2"]);
    let w = g.bus_json(&["wait", "--timeout", "15"]);
    assert_eq!((w["reason"].as_str().unwrap(), w["actions"]["j1"].as_str().unwrap()), ("news", "ended"));
    assert_eq!(g.bus_json(&["task", "get", "j1"])["result"], "完成:j1");
    // 4. bus agent stop 彻底 kill + rm
    assert_eq!(g.bus_json(&["agent", "stop", "r2"])["state"], "gone");
    assert_eq!(g.hc_err(&["get", "--json", &t2])["kind"], "not_found");
}

#[test]
fn real_hc_deliver_waits_for_working_and_detects_blocked_and_not_started() {
    let Some(mut g) = RealHc::try_enter() else { return };
    // 1. busy-then-idle：真 OSC 7501 working → idle 就绪等待
    let r_busy = g.bus_json(&["agent", "create", "busy", "--cwd", g.root_str()]);
    g.track(r_busy["runtime_id"].as_str().unwrap());
    g.bus_json(&["task", "add", "等空闲", "--summary", "s", "--to", r_busy["id"].as_str().unwrap()]);
    assert_eq!(g.bus_json(&["wait", "--timeout", "15"])["actions"]["j1"], "ended");
    // 2. blocked：真 OSC 7501 blocked → 真 hc send 拒送（不带 --force）
    let r_blk = g.bus_json(&["agent", "create", "blocked", "--cwd", g.root_str()]);
    let t_blk = g.track(r_blk["runtime_id"].as_str().unwrap());
    wait_until("真 hc 看到 blocked", || g.hc_json(&["get", "--json", &t_blk])["status"]["state"] == "blocked");
    g.bus_json(&["task", "add", "被挡", "--summary", "s", "--to", r_blk["id"].as_str().unwrap()]);
    wait_until("记下送不过去", || g.bus_json(&["task", "get", "j2"])["delivery_error"].is_string());
    // 3. deaf：真 OSC 7501 idle 后不切 working → 真 hc send 回 started: false
    let r_deaf = g.bus_json(&["agent", "create", "deaf", "--cwd", g.root_str()]);
    let t_deaf = g.track(r_deaf["runtime_id"].as_str().unwrap());
    wait_until("真 hc 看到 idle", || g.hc_json(&["get", "--json", &t_deaf])["status"]["state"] == "idle");
    g.bus_json(&["task", "add", "不工作", "--summary", "s", "--to", r_deaf["id"].as_str().unwrap()]);
    wait_until("记下未启动", || g.bus_json(&["task", "get", "j3"])["delivery_error"].is_string());
}

#[test]
fn real_hc_events_report_gone_and_restart_reconciles_by_label() {
    let Some(mut g) = RealHc::try_enter() else { return };
    // 1. 终端自己退出 → 真 hc events 触发 gone → 任务变 lost
    let r2 = g.bus_json(&["agent", "create", "exit_soon", "--cwd", g.root_str()]);
    let t2 = g.track(r2["runtime_id"].as_str().unwrap());
    g.bus_json(&["task", "add", "退出测生死", "--summary", "s", "--to", "r2"]);
    wait_until("送达", || g.bus_json(&["task", "get", "j1"])["delivered"] == true);
    std::fs::write(g.agent_dir().join(format!("exit-{t2}")), "").unwrap();
    wait_until("真 hc events 报 lost", || g.bus_json(&["task", "get", "j1"])["state"] == "lost");
    // 2. 活终端熬过总线重启 → 真 hc ls --label 对账找回并继续盯梢
    let r3 = g.bus_json(&["agent", "create", "master", "--cwd", g.root_str()]);
    let t3 = g.track(r3["runtime_id"].as_str().unwrap());
    g.bus_json(&["server", "stop"]);
    let agents = g.bus_json(&["agent", "ls"]);
    assert_eq!((agents[0]["state"].as_str().unwrap(), agents[2]["state"].as_str().unwrap()), ("idle", "idle"));
    g.hc_json(&["kill", "--json", &t3]);
    wait_until("对账重挂盯梢后 kill 触发 gone", || g.bus_json(&["agent", "ls"])[2]["state"] == "gone");
}
```

- [ ] **Step 2: 在本机当前会话跑这组测试，确认全部通过且自建终端全部清理干净**

Run: `cargo test --workspace --test real_hc`
Expected: 3 个测试 PASS（当前会话的 hc core 没在跑就打印跳过）。`RealHc::drop` 清理完之后，对自己登记过的每个终端再跑一次 `hc get --json`，都应该是 `not_found`；清理只按登记的地址来，不扫别人的终端。

- [ ] **Step 3: 把设计第 11 节最后一条【待核】的结果记下来，提交**

测试断言了真 `hc get` 里的 `parent`、`notify`、`labels`。「这些终端在 Herdr Desktop 里显示在哪里」测试看不出来：实现者在交付汇报里写明测试建的终端挂在哪个终端之下，留给用户在 Desktop 里看一眼。

```bash
git add crates/task_bus_herdr
git commit -m "test(herdr): 用真实 hc 验证就绪等待、events、label 过滤和挂靠"
```

---

### Task 17: 协议纸面检验

**Files:**
- Modify: `docs/references/plugin-protocol.md`（末尾追加 `## 纸面检验`）
- Modify: `crates/task_bus_herdr/src/proto.rs`（加文档覆盖测试）

**Interfaces:**
- 拿「本地命令」和「Herdr Desktop」两个假想插件，逐条过七条协议消息（`identify`、`start`、`deliver`、`stop`、`probe`、`register`、`gone`，附带 `hello` 和 `params` 约定），明确记下哪里行得通、哪里行不通、以及以后要改协议时该动哪条。
- 必须实事求是记下的已知痛点（不遮掩）：
  1. **本地命令**：
     - 没有运行时自带 ID，必须由插件拉起时自己注入环境变量（呼应设计第 3 节），外部手工跑起的进程无法 `identify`；
     - 一次性命令（如 `claude -p`）没有长驻进程，`deliver` 只能按会话 ID 续跑，实例「活着」变成虚拟概念；交互式 PTY 程序缺少就绪信号；
     - 脱离进程组以扛过插件崩溃后，插件重启既收不到 `SIGCHLD`（`gone` 只能轮询），又面临 OS PID 复用导致 `probe` 误判。
  2. **Herdr Desktop**：
     - 多机器/多会话共用一个窗口时，`identify` 的 `HC_TERMINAL_ID` 不带机器/会话前缀，而核心强制校验 `IdentifyOk.runtime_id == caller_env[detect.id_env]`，插件没法返回带前缀的 `<session>/<tid>` 或 `<machine>/<tid>`；
     - `joined` 终端认领后，协议没把总线分配的 `instance`（`r1`）回给插件，下次 `probe` 之前插件无法为它发 `gone`；
     - 桌面布局参数（窗口、分屏、焦点、大小）在 `start` 里没有通道，无法按任务动态指定；
     - 用户在界面里打字或点权限时 `deliver` 可能等待超过总线 120s 超时，协议没有中间进度/延期回报；
     - `params.<功能>` 是给包 CLI 的插件定的，对走 IPC/RPC 的桌面应用不适用（设计 10.6 节已说明可不听）。
- **注意约束**：新增章节里**不能出现顶格 `{` 开头的非协议 JSON 行**，保持两侧 `every_example_in_the_protocol_document_parses` 全绿！

- [ ] **Step 1: 写失败的测试**

`crates/task_bus_herdr/src/proto.rs`：

```rust
#[test]
fn the_protocol_document_includes_the_paper_check_for_both_hypothetical_plugins() {
    let doc = include_str!("../../../docs/references/plugin-protocol.md");
    let tail = doc.split("## 纸面检验").nth(1).expect("缺少「纸面检验」一节");
    for needle in ["本地命令", "Herdr Desktop", "identify", "start", "deliver", "stop", "probe", "register", "gone"] {
        assert!(tail.contains(needle), "纸面检验缺少 {needle}");
    }
}
```

- [ ] **Step 2: 运行，确认失败**

Run: `cargo test -p task_bus_herdr paper_check`
Expected: FAIL，文档末尾还没有「纸面检验」。

- [ ] **Step 3: 写纸面检验，跑两边协议文档测试并提交**

Run: `cargo test --workspace`
Expected: PASS（`task_bus` 和 `task_bus_herdr` 两边解析测试全绿）。

```bash
git add docs/references/plugin-protocol.md crates/task_bus_herdr/src/proto.rs
git commit -m "docs(protocol): 附「本地命令」与「Herdr Desktop」的纸面检验"
```

---

### Task 18: 收尾（README、手册修正、裁定归档、真 Agent 冒烟骨架、全套检查）

**Files:**
- Modify: `README.md`、`crates/task_bus/src/SKILL.md`
- Create（若用户确认归档）: `docs/references/rulings.md`
- Modify: `crates/task_bus_herdr/tests/real_hc.rs`（加 `#[ignore]` 的真实 Agent 冒烟骨架，**不跑**）

- [ ] **Step 1: 更新 `README.md` 与修正 `SKILL.md`**

- `README.md`：构建产物补上 `target/release/bus-plugin-herdr`；配置示例补上 `detect = "HC_TERMINAL_ID"`、`hc = "hc"`、`[plugin.herdr-core.agent.*]` 和 `params.start = ["--no-notify"]`；注明终端挂靠在首次启动总线的终端下（Herdr Desktop 中显示在其子项）；「状态」一节更新为核心与 herdr-core 插件均已实现。
- `crates/task_bus/src/SKILL.md`：第 181 行「自己这一层：自己建的任务」改为与实现一致的「自己这一层：上级是我的任务」。
- 如用户审计划时提供了第一份完整裁定清单，写入 `docs/references/rulings.md`（并附上本份计划的 11 条新裁定）。

- [ ] **Step 2: 加真实 Agent 冒烟测试骨架（`#[ignore]`，不执行）**

`crates/task_bus_herdr/tests/real_hc.rs` 末尾加 `#[ignore = "真实 Agent 冒烟测试花钱，跑之前须经人同意"] fn real_agent_smoke_test()`：读 `TASK_BUS_SMOKE_AGENT_CMD` 环境变量作为真实 Agent 启动命令，跑一遍「建 Agent → 建任务派发 → `bus wait` → `bus task get` → `bus agent stop`」并走同一个 `RealHc` RAII 清理守卫。实现者不运行它。

- [ ] **Step 3: 全套验证并提交**

Run:
```bash
cargo build --workspace
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```
Expected: 全部通过，零 warning，所有单测、假 hc 集成测试、真 hc 测试（若本机 core 在跑）全绿。

```bash
git add README.md crates/task_bus/src/SKILL.md crates/task_bus_herdr docs/
git commit -m "docs: 补齐 herdr-core 插件文档、手册修正与冒烟测试骨架"
```

