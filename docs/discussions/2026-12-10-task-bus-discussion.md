# 多 Agent 任务总线：需求讨论纪要

- 日期：2026-12-10
- 分支：`feature/bus_core`（从 `master` 切出，原地工作，不用 worktree）
- 状态：需求讨论的阶段结论。技术方案尚未开始，下一步在新会话里基于本文档继续。

本文档供不了解上下文的后续会话接手。每条结论都标了来源：

- **已确认**：用户在讨论中明确决定或选择的。
- **未反对**：助手提出，用户有机会否定但没有。后续可以复核。
- **暂定**：讨论末尾才提出，用户还没有回应。

## 1. 要解决的问题

用户的原始表述：

> 以需求任务为中心串联起多 Agent 的协作，主要三个模块：任务建模、Agent 注册、运行时扩展（不同运行时和工具上的 Agent 提供注册和 A2A 的能力来让我们的工具做调度）。工具的目标定位：已完成任务（todo）为唯一目标，Agent 之间不需要感知对方的存在，调度完全交给我们做。技术栈使用 Rust，架构可以先参考父级目录的 herdr-core 的架构。

现状（以 herdr-core 为例）：主控 Agent 用 `hc run` 派活时，把自己的终端地址写进执行 Agent 的任务里，例如 `Report findings with hc send $HC_TERMINAL_ID when done or stuck`。执行 Agent 因此知道怎么找到主控。

用户的场景是一个主控 Agent 下发 4 个任务给 4 个执行 Agent。由此带来两个问题：

- **不可控**：执行 Agent 可以随时触达主控，发送与任务无关的信息。
- **任务丢失**。

用户要的结果：Agent 不需要关注怎么 A2A，只需要关注下发任务和感知任务完成。

「任务丢失」被读成三种情况【未反对】，设计上用同一个办法解决：总线是唯一且持久的账本。

1. 主控压缩上下文或重启后，不记得派了什么。随时对账即可。
2. 任务派给正忙的 Agent，被吞掉。总线排队，就绪才交付。
3. 执行方做完了，主控没收到。结果落在总线上，主控来取。

## 2. 定位

- **已完成任务（todo）是唯一目标。** 以需求任务为中心，把多个 Agent 的协作串起来。
- **Agent 之间不需要感知对方的存在。** 调度完全交给本工具。
- **这是信息存储，不是运行时注册表。** herdr-core 只统计当前运行中的 Agent 的信息；本工具要长期保存任务，任务描述可能是文本量很大的 md，后续可能基于核心搭建界面。这一条决定了存储的选型。
- 技术栈是 Rust。
- 命名不要像 app 应用。

三个模块：

| 模块 | 职责 |
|---|---|
| 任务建模 | 任务的记录与状态：先后、主子、结果 |
| Agent 注册 | 哪些 Agent 可以派，由哪个插件提供 |
| 运行时扩展 | 让不同运行时和工具上的 Agent 能被注册、能被调度 |

## 3. 核心原则

**总线上没有「给某个 Agent 发消息」这个动作，Agent 之间唯一的通道是任务的状态。**【未反对】

- 执行 Agent 只能做两件事：领取任务；更新自己那个任务的状态（进行中、阻塞、完成、失败，附结果）。
- 主控只能做两件事：建任务；查看或等待任务状态。
- 执行 Agent 想说什么，只能写在自己任务的附注里。无关信息是发不出去的，不是被禁止的。

```
主控                         总线                         执行 Agent
 |-- 建任务 ----------------->|
 |<-- t1 ---------------------|
 |                           |-- 挑实例、交付 ------------->|  领到 t1
 |                           |<-- t1 完成，结果… ----------|
 |-- 等 t1..t4 -------------->|
 |<-- t1 完成 / t2 失败 … ----|
```

```
主控 Agent ──┐                                       ┌─ stdio，JSON 一行一条 ─> herdr 插件 ─> herdr-core
             └─> 总线常驻进程 ───────────────────────┤
执行 Agent ──────^（只报自己任务的状态）               └─ stdio ────────────────> 插件 B ────> 运行时 B
```

## 4. 决定

### D1 运行时扩展用插件实现，入口统一【已确认】

- 本工具的核心不创建 Agent，也不负责把任务送进运行时。每种运行时一个扩展插件，由插件实现这两件事。用户给的原因：Agent 在不同的运行时里，启动命令不一样。
- 本工具结合插件提供统一的入口。主控创建 Agent 时只写 Agent 的名字，不需要感知不同的运行时。
- 机制【未反对】：插件登记一种 Agent 时，总线记下它归哪个插件管。主控用到这个名字时，总线找到对应的插件去拉起实例、交付任务。运行时只是登记信息里的一个属性，给人看。

### D2 完成感知：申报为主，插件兜底【已确认】

用户在三个选项里选了第三种。

- 完成、失败、阻塞，只认执行 Agent 自己的申报，并附上结果。
- 插件只多报一件事：这个实例没了（退出、被杀、崩溃）。
- 总线据此把没有申报的任务标成「丢失」，交回主控决定重派还是取消。
- 助手给出的理由：结果必须由干活的那位交回来；兜底只需要插件报实例的生死，不需要它理解任务。

### D3 四个动作【已确认】

创建实例、建任务、派发、建任务并派发。

- 用户先否决了「建任务和拉起 Agent 是同一个动作」，之后明确：建任务和派发可以合成一个动作。
- 命令形态是助手草拟的示意，名字未定【暂定】：

```
bus agent create reviewer              → r1    创建实例
bus task add "写接口" --under x        → t1    建任务
bus task dispatch t1 --to r1                   派发
bus task add "写测试" --after t1 --to r1       建任务并派发
```

- 派发时主控点名的是实例，不是种类。总线不替它挑人。【未反对】
- 实例同一时间只做一件事。它忙的时候，任务排在它身上，空闲了才交付。【未反对】
- 一个实例可以先后接多个任务。复用还是用完就停，由主控决定。【未反对】

### D4 任务先后：总线记，主控派【已确认】

用户在三个选项里选了第二种。

- 主控一开始把任务全建好，注明谁排在谁后面。
- 前置完成后，任务变成「可派」。`bus wait` 把这件事带回给主控，主控再显式派出去。
- 不做自动派发。
- 助手给出的理由：账本是完整的，主控随时能看到还剩什么；派不派仍然是主控的决定。自动派以后加一个开关就能叠上去，任务模型不用改。

### D5 任务主子：两种都要【已确认】

- 父任务可以是纯容器：不派给任何 Agent，子任务全部结束，父任务才算完成。
- 父任务也可以派给一个 Agent。拿到父任务的 Agent 可以在它下面继续建子任务、建 Agent、派发、等结果，最后申报父任务完成。最上层的主控只看得到自己那一层。
- 配套规则【未反对】：谁拿着任务，谁就能在它下面拆；子任务没结束，父任务不算完成；谁建的子树归谁等。

### D6 插件形态：进程加行协议【已确认】

用户在三种形态里选了这一种。

- 插件是一个独立的程序，由总线常驻进程拉起。双方通过标准输入输出说话，一行一条 JSON。
- 总线调插件三件事：拉起实例、交付、停止。
- 插件回报两件事：登记它能提供的 Agent；实例没了。
- 协议带版本号，照 herdr-core 的 `hello` 加 generation 的做法。【未反对】
- 助手给出的理由：任何语言都能写插件。这一点关键，因为运行时的生态多半不在 Rust 里。插件崩了，总线也不受影响。
- 范围【未反对】：v1 只实现 herdr-core 这一个插件；协议对照一个「本地命令」插件和一个 Herdr Desktop 插件做纸面检验。

### D7 存储：SQLite，依赖参考 app-core【已确认】

- 存储用 SQLite。
- SQLite 的依赖和写法参考 `file-uploader-x-app` 的 `crates/app-core`：`sqlx 0.9`，只开 `runtime-tokio`、`sqlite`、`macros`、`migrate` 四个 feature。`sqlite` 会把 SQLite 源码编进二进制，构建需要 C 编译器。
- 选型经过：助手先按 herdr-core 的做法提了 JSON 快照。用户指出第 2 节的定位差别后，改选 SQLite。
- 落盘规矩【未反对】：
  - 对外动作之前先记账。派发前先把任务记成「派发中」并提交，再去调插件。总线崩在中间，重启后看到的是实话，去跟插件对账，而不是猜。
  - 账本坏了就拒绝启动，原文件留着。任务没有别的地方能重建，宁可不起，也不能让主控以为任务都没了。
- 拟偏离参考的一处【暂定】：同步级别用 `Full`，不用参考里的 `Normal`。sqlx 的文档说默认是 `Full`，只有不关心持久性时才用 `Normal`。账本是任务的唯一记录，写入又很稀疏，代价可以忽略。留到技术方案里定。

### D8 目录与配置【已确认】

```
~/.task-bus/
  config/   config.toml    插件清单和设置，人手写
  db/       ledger.db      账本
  logs/                   日志
  run/                    socket、守护进程的锁
```

- 所有文件放 `~/.task-bus/` 下，按用途分子目录。
- 配置不进数据库，所以只有一个库、一套迁移。
- 数据库不叫 `app_data`。用户的原因：感觉像 app 应用。参考仓库里连接池叫 `AppDatabase`，这类名字也不照搬。
- 以下是助手补的细节【暂定】：
  - 配置用 TOML：能写注释，和 herdr-core 的 `config.toml` 是同一种用途。
  - 库名 `ledger.db`，以及 `logs/`、`run/` 两个目录名。
  - 根目录可以由环境变量指到别处，测试靠它隔离。
  - 账本里有四类记录：Agent 种类、实例、任务、流转事件。插件登记的 Agent 种类放进账本而不是配置文件，因为它不是人手写的配置，而是工具自己记下的登记信息；旧任务也要能查到当时派给的是哪种 Agent。

### D9 架构骨架与模块分层：参考 herdr-core【已确认】

从 herdr-core 沿用的骨架【未反对】：

- 一个二进制。常驻进程在第一次使用时自动拉起，之后每条命令是一次 API 调用。
- 客户端走 Unix socket 上的 JSON-RPC，一行一条。人看表格，管道里出 JSON。
- 一张 method 表同时生成 dispatch、握手时的方法列表和 OpenRPC schema。
- 决策代码与 IO 分离；OS 差异收在 `platform/`。
- 在隔离的环境里对真实二进制做端到端测试。

herdr-core 的模块分层，是助手按模块引用归纳的：

- 叶子，没有内部依赖：`rpc`、`wire`、进程间协议。
- 记录与位置：记录类型、`paths`、`config`。
- 决策：`runtime`，加上 `events`、`wait`。
- 接口：`api` 由 `server` 调用；`client` 负责连接和自动拉起。
- 入口：`cli`、`main`。

依赖只朝下，决策在 `runtime`，IO 在 `client`、`server`、`holder`。总线照这个分，改动三处：

- `holder_proto`、`holder` 换成 `plugin_proto`、`plugin`。后者是插件宿主。
- 新增 `store` 管 SQLite，由 `runtime` 调用。
- 终端相关的模块都不需要；记录类型换成任务和 Agent。

模块写法：`foo.rs` 加 `foo/` 目录，不用 `mod.rs`。两个参考仓库都是这个约定。

代码照着架构新写，不整段拷贝 herdr-core。它是 Apache-2.0，本仓库是 MIT。

### D10 包分层与组件依赖：参考 file-uploader-x【已确认】

- 不需要 SDK，也不需要示例插件。用户的原因：没有谁要从外面链接本工具的 crate。插件是独立进程，会说 JSON 行就够了。
- 要借鉴的是写法里的两点：组件依赖、包分层。
  - 依赖只朝一个方向。
  - 最底层是模型和错误，不依赖内部任何东西。
  - 引擎按领域拆成组件，只依赖底层。
  - 入口只做组装，只用引擎公开的接口。
- 助手据此画的总线分层示意【未反对】，只是概念上的；具体模块按 D9 照 herdr-core 列：

```
入口      守护进程 / CLI          只组装，只输出
 │
引擎      建实例 · 建任务 · 派发 · 申报
 ├───────────┬───────────┐
store       plugin      model
SQLite      行协议       模型 + 错误，不做 IO
```

`store` 和 `plugin` 都做 IO，各自只依赖 `model`，互不依赖。

### D11 Rust 写法

从两个参考仓库归纳。用户指定写法参考 `file-uploader-x`，SQLite 的写法参考 `file-uploader-x-app` 的 `app-core`。

通用：

- edition 2024，resolver 3。依赖钉在 `[workspace.dependencies]`，各 crate 用 `workspace = true`。
- 错误用 `thiserror` 枚举；日志用 `tracing`；用 `serde` 加 `serde_json`、`chrono`；tokio 异步。
- 测试先写，放在 `#[cfg(test)]` 里，测试名描述行为。
- 文档：`docs/references/` 放长期规范，`docs/superpowers/specs/` 和 `plans/` 放设计与计划。
- 提交写成 `feat(scope): 中文描述`；分支用 `feature/<snake_case>`；CI 在 master 的 push 和 PR 上跑 `cargo build` 和 `cargo test`。

SQLite 的用法：

- 一个库一个连接池：WAL 模式，`busy_timeout` 5 秒，最多 5 个连接。
- `sqlx::migrate!` 指向 `migrations/` 目录。
- 分层：`models/` 一张表一个结构体（`FromRow`）；`database/repos/` 一张表一个 `*_repo.rs`，函数式；`services/` 放领域逻辑。`database` 对外不可见。
- 表约定：`INTEGER PRIMARY KEY AUTOINCREMENT`；`create_time`、`update_time` 存毫秒；软删除用 `deleted`；不用 SQL 外键；枚举一般存整数。
- 动态 SQL 走 `QueryBuilder` 或绑定参数，不拼接字符串。
- 错误：`sqlx::Error` 的 `RowNotFound` 映射成 `NotFound`。
- 测试用 `sqlite::memory:` 连接池，跑完迁移再测。

## 5. 否决过的做法

| 做法 | 不采用的原因 | 谁定的 |
|---|---|---|
| 执行 Agent 常驻待命，自己注册后等活，由总线挑人 | 创建和交付交给插件，核心不做 | 用户 |
| 建任务和拉起 Agent 合成一个动作 | 两者是两个动作 | 用户 |
| 插件代为观察任务是否完成 | 选了申报为主、插件兜底 | 用户 |
| 任务的先后只记在主控脑子里 | 会重现「主控忘记」的那种丢失 | 用户选了第二种 |
| 总线自动派发 | 派不派应由主控决定 | 用户选了第二种 |
| 插件做成动态库 | Rust 没有稳定 ABI，只有 Rust 能写，一崩全崩 | 用户选了进程加行协议 |
| 插件做成声明式清单 | 只覆盖预料得到的情况；可以作将来的简单特例，不做地基 | 用户选了进程加行协议 |
| JSON 快照存储 | 每次重写整份账本，整份还得待在内存里，不符合信息存储的定位 | 用户指出定位差别后放弃 |
| 追加日志、纯 Rust 的 KV 库、一任务一个 md 文件 | 界面要查当前状态；KV 的索引要手写；文件给不了原子性 | 助手放弃，用户未反对 |
| rusqlite | 用户指定的参考仓库用的是 sqlx | 用户指定参考 |
| 路径里的 `session` 段 | 照搬 herdr-core；本工具一个用户一份账本 | 用户质疑后撤回 |
| `~/.local/state`、`~/.local/share`、`~/.config/task-bus` | 用户要求放 `~/.task-bus/` | 用户 |
| 配置库 `config.db` | 配置不需要 DB 存 | 用户 |
| `app_data` 这类命名 | 像 app 应用 | 用户 |
| SDK crate、示例插件 crate | 没有外部依赖，也没有示例插件 | 用户 |
| worktree | 直接建分支 | 用户 |

## 6. 留给技术方案的问题

1. 任务模型：状态的集合与流转；先后和主子在命令与接口里的写法；前置任务失败时后继任务怎么办；父任务何时算完成。
2. 任务上的附注：主控回答执行 Agent 的阻塞问题、追加指示，是否经插件送达实例。
3. `bus wait`：等什么、超时怎么算、返回什么。herdr-core 的做法是超时算一次签到。
4. 执行 Agent 的身份：插件拉起实例时注入什么，`bus` 怎么知道「我是哪个实例」；申报要不要校验调用者。
5. 插件协议：具体的消息、版本握手、插件崩溃后的重启与重新登记、总线重启后与插件对账。
6. herdr-core 插件放在哪里，以及它用到的 hc 接口。
7. 表结构：各类记录的表、索引、软删除；账本长期增长的清理办法。
8. 配置文件的字段；插件登记的 Agent 种类如何更新。
9. 同步级别用 `Full` 还是 `Normal`。
10. 平台范围：是否 macOS 和 Linux 先行，Windows 的命名管道是否后做。
11. 暂定的名称：命令名 `bus`、库名、`logs/` 和 `run/`、根目录环境变量的名字。
12. 大描述的输入方式（文件或标准输入）和大小上限。
13. 是否需要流转事件表和事件订阅，为将来的界面做准备。

## 7. 参考资料

三个参考仓库都在本仓库的父目录下，用途各不相同。

**`../herdr-core`：架构骨架、模块分层**

- `crates/herdr-core/src/rpc.rs`：JSON-RPC 信封、带稳定 kind 的错误、`methods!` 宏。一张表生成 dispatch、方法列表、schema。
- `crates/herdr-core/src/api.rs` 和 `api/types.rs`：method 表。参数和返回类型兼作 CLI 参数与 schema。
- `crates/herdr-core/src/server.rs`、`client.rs`：常驻进程、连接与自动拉起。
- `crates/herdr-core/src/runtime.rs`、`events.rs`、`wait.rs`：决策、事件订阅、等待。
- `crates/herdr-core/src/paths.rs`、`config.rs`、`platform/mod.rs`：目录、配置、OS 差异。
- `crates/herdr-core/src/SKILL.md`：现在「Agent 派活给 Agent」的做法，也就是要解决的现状。
- `schema/README.md`、`docs/security.md`、`AGENTS.md`、`justfile`、`.github/workflows/ci.yml`、`tests/common/mod.rs`。

**`../file-uploader-x`：组件依赖、包分层、Rust 写法**

- `AGENTS.md`、`Cargo.toml`。
- `file_uploader_sdk/src/` 和 `file_uploader_core/src/pipeline/`：底层的模型与错误，其上的引擎组件，依赖只朝一个方向。
- `.agents/skills/rust-patterns/SKILL.md`、`rust-testing/SKILL.md`：Rust 惯用法与测试做法。这两份不在 git 里。
- `.github/workflows/rust.yml`。

**`../file-uploader-x-app`：SQLite 的依赖与写法，看 `crates/app-core`**

- `Cargo.toml`、`src/lib.rs`、`src/error.rs`。
- `src/database/pool.rs`、`migrations.rs`、`repos/task_repo.rs`。
- `src/models/enums.rs`、`task.rs`；`src/services/task.rs`。
- `migrations/data/0001_init.sql`。
- `docs/references/database-design.md`：表约定。
- `AGENTS.md` 的「Rust 后端分包规范」：`foo.rs` 加 `foo/`，禁用 `mod.rs`。

## 8. 仓库与环境现状

- 仓库只有初始提交：README、LICENSE（MIT）、.gitignore，没有任何代码。
- 工作分支是 `feature/bus_core`。
- 开发机是 macOS，rustc 1.96.1，只装了 aarch64-apple-darwin 目标。
- 装了 rustfmt 和 clippy。没装 `just` 和 `cargo-deny`，所以 herdr-core 的 `justfile` 不能直接用，检查用 `cargo` 命令跑。

## 9. 讨论中形成的约定

- 先建 feature 分支，再往仓库里写东西。原地工作，不用 worktree。
- 技术方案不急着写。下一步在新会话里基于本文档继续。
- 带有 herdr-core 痕迹的决定，先说明它为什么适用于本工具，再往下走。讨论中有两处照搬被纠正：路径里的 `session`，以及把账本放在 `~/.local/state`。
- 命名不要像 app 应用。
