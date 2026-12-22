# AGENTS.md — 给在本仓库工作的 AI 代理的须知

多 Agent 任务总线（命令 `bus`）：以需求任务为中心串联多个 Agent 的协作。主控只管建任务和等结果，执行 Agent 只管领任务和申报，SQLite 账本是唯一记录；运行时差异全部收在插件里。需求纪要在 `docs/discussions/`，技术设计（权威）在 `docs/superpowers/specs/2026-12-10-task-bus-design.md`，2026-12-15 的修订（改名 `tbus`、`--arg`、查询接口、需求与调度模式、推送通知取代 `wait`）在 `docs/superpowers/specs/2026-12-15-tbus-req-design.md`，2026-12-21 对需求与调度 Agent 定位的修订在 `docs/superpowers/specs/2026-12-21-req-scheduler-design.md`，插件协议长期文档在 `docs/references/plugin-protocol.md`。

## 硬性约定

- Rust edition 2024，resolver 3。依赖钉在根 `Cargo.toml` 的 `[workspace.dependencies]`，crate 里写 `workspace = true`。
- 模块写法：`foo.rs` + `foo/` 目录，不用 `mod.rs`。
- 提交：`feat(范围): 中文描述`（也用 `test`/`docs`/`build`/`fix`/`chore`/`refactor`），**不加 AI 署名行**。分支 `feature/<snake_case>`，原地工作，不用 worktree。
- 每次收尾必须过：`cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace`。
- 测试先写（TDD），放在 `#[cfg(test)]`，测试名描述行为。集成测试一律 `cargo test --workspace`（跨包的二进制靠它编出来）。
- 实现计划（`docs/superpowers/plans/`）是过程产物，已加入 `.gitignore`，不进仓库；设计与协议文档进仓库。

## 依赖纪律

- `crates/task_bus`（核心，bin `tbus`）：决策不碰 IO；`store`（SQLite）与 `plugin`（宿主）各自只依赖 `model`，互不依赖。
- `crates/task_bus_herdr`（herdr-core 插件，bin `tbus-plugin-herdr`）：**独立 crate，`[dependencies]` 只有 serde、serde_json、tokio**（`io-std` 是唯一例外 feature），绝不依赖 `task_bus`——它是插件协议的第二个实现，独立性是它的意义。测试替身 `fake_hc`/`fake_agent` 也在这个 crate（`[[bin]]`，只用 std + serde_json）。
- 测试找二进制一律用编译期路径 `CARGO_BIN_EXE_*`（CI 会把测试二进制摆进 `target/debug/build/…/out/`，扫目录的方式在那里不成立）。
- SQLite 用法照约定：WAL、`busy_timeout` 5 秒、最多 5 个连接、同步级别 `Full`；`INTEGER PRIMARY KEY AUTOINCREMENT`；时间存毫秒；枚举存文字；无 `deleted` 列；不用 SQL 外键。账本打不开（迁移不符/完整性检查不过/文件损坏）就拒绝启动、原文件留着。
- 参考仓库 `../herdr-core`（Apache-2.0）只看架构，**不拷代码**（本仓库是 MIT）；`../file-uploader-x*` 同理只参考写法。

## 架构铁律（不许破坏的不变量）

1. **对外动作之前先记账**：先在账本提交意图（如 `starting`、`queued`），再调插件；回复到了才记结果。崩在中间由对账（`probe`）收拾，不靠猜。
2. **决策与 IO 分离**：`runtime/rules.rs`（范围）与 `runtime/flow.rs`（流转）是纯函数——吃 `Snapshot`、吐 `Change` 列表；`runtime.rs` 的 `Core` 拿写锁串起「读快照 → 算变更 → 写回 → 对外动作」。
3. **核心没有任何运行时知识**：认人、拉起、送达、生死全部经插件协议（stdio 上一行一条 JSON，握手带协议版本）。多一种运行时 = 多一个插件，核心不改。
4. **错误有稳定 `kind`**：`usage` 2、`not_found` 3、`unavailable` 5、`invalid_params` 6、状态冲突类 9（`not_dispatchable`、`children_pending`、`prereqs_pending` 等）、其余 1；stderr 恒为 `{"error":{"kind","message","hint"}}`。新增错误种类先想调用方怎么按它分支。
5. **范围规则**：任务派出去、有人领了，子树归领的人管；创建者只看得到那一条。范围外的任务和 Agent 一律回「不存在」。重派（`queued` 且 `attempt > 1`）在派发时即交子树，首派等领取。
6. **只认申报**：完成/失败/阻塞以执行 Agent 的 `tbus task report` 为准；插件只兜底报「实例没了」（`gone`）。
7. **通知由总线推送**：主控不轮询、不 `wait`（命令已删除）。总线只在三类事上通知上级——任务结束（上级 `task get` 是回执，`collected_time`）、静默到期**又探不出实例死活**（按任务的 `silent_timeout`；探到实例还在就只记一笔，不通知）、调度模式下执行方的附注；判定在 `notify.rs`，是纯函数，常驻进程里的通知循环负责探活、送和重试。

## 领域速查

- 地址：任务 `j<十进制>`，Agent `r<十进制>`；运行时里的 ID 是插件给的（hc 是 `HC_TERMINAL_ID`，如 `t8q`）。
- 任务状态：`waiting → ready → queued → running/blocked → done/failed/lost/cancelled`；容器父任务无持有者，状态从子任务推导。`queued` 只表示「已经派给某人、还没送到」——派了但前置没齐也停在这里，送达条件是「前置全齐 + 实例不忙」，由总线自己推。
- Agent 状态：`starting / idle / gone`；来源 `joined`（自己来登记）/ `created`（总线拉起）。
- 插件协议七条消息：`hello`（握手，`detect` 声明认领变量）、`identify`、`start`、`deliver`、`stop`、`probe`（对账）、通知 `register`/`gone`。字段与示例以 `docs/references/plugin-protocol.md` 为准——改协议先改它，两条「文档示例必须可解析」的测试盯着核心与插件两侧。

## 测试与真实 `hc` 红线

- 默认套件不碰真实 `hc`：PATH 上的 `hc` 一律是测试夹具软链的假 `hc`（`crates/task_bus_herdr/tests/fake_hc.rs`），执行 Agent 由 `fake_agent` 扮演。
- 真实 `hc` 测试（`tests/real_hc.rs`）只在探活确认当前会话 core 在跑时执行（只读 `UnixStream::connect` 候选 socket，**绝不借 `hc` 命令探活——连不上它会自动启动 core**；CI 无 `hc` 自动跳过）。红线：只动自建的、带 `task-bus=` label 的终端，测完 kill+rm；不停也不重启 core；不读不改别人的终端（`hc ls` 必带 `--label`）；零 LLM 费用（Agent 全部由 `fake_agent` 扮演，走真 OSC 7501）。
- 真 Agent 的冒烟测试是 `#[ignore]` 的且花钱：跑之前必须先问人。

## 文档地图

- `docs/discussions/`：需求讨论纪要（D1–D11 的来源）。
- `docs/superpowers/specs/`：技术设计（已审批；与实现有出入处以代码注释里的裁定为准）。
- `docs/references/plugin-protocol.md`：插件协议 + 纸面检验（两个假想插件过七条消息的已知缺口）。
- `docs/releases/README.md`：发版流程与版本说明模板（`release/vX.Y.Z` PR 合并即自动发布）。
- `README.md`：使用说明与最小配置示例（改配置解析或 CLI 时同步）。
- `crates/task_bus/src/SKILL.md`：给 Agent 看的手册——改了面向 Agent 的行为就要改它，有测试核对手册与命令表一致。
