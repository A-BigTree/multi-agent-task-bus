# 任务总线核心 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** 交付 `bus` 命令和它的常驻进程：账本、任务流转、`bus wait`、插件宿主，用一个假插件做端到端验证。

**Architecture:** 一个 Rust workspace，本计划只建核心 crate `task_bus`（库加二进制 `bus`）。常驻进程在第一次使用时自动拉起，每条命令是 Unix socket 上的一次 JSON-RPC。决策是不碰 IO 的纯函数，吃一份从 SQLite 读出的快照、吐出一组变更；`runtime.rs` 负责把它们和账本、插件串起来，规矩是对外动作之前先记账。插件是独立进程，宿主经标准输入输出和它说一行一条 JSON。

**Tech Stack:** Rust edition 2024、tokio、sqlx 0.9（SQLite）、serde、clap 4、schemars、thiserror、tracing。

**Spec:** `docs/superpowers/specs/2026-12-10-task-bus-design.md`（下文「设计」指它，节号都指它的节号）

这是两份计划里的第一份。第二份实现 herdr-core 插件 crate、假 `hc`、用真实 hc 的测试和纸面检验，等这一份审过再写，因为它的接口由这一份定下来。

## Global Constraints

- 分支 `feature/bus_core`，原地工作，不用 worktree。
- edition 2024，resolver 3。依赖钉在 `[workspace.dependencies]`，crate 里写 `workspace = true`。
- sqlx 只开 `runtime-tokio`、`sqlite`、`macros`、`migrate` 四个 feature。连接：WAL、`busy_timeout` 5 秒、最多 5 个连接、同步级别 `Full`。
- 账本：不用 SQL 外键；`INTEGER PRIMARY KEY AUTOINCREMENT`；时间存毫秒；枚举存文字；没有 `deleted` 列；没有 `agent_kinds`、`task_deps` 表。表结构照设计第 12 节的 SQL，列名一字不差。
- 模块写法 `foo.rs` 加 `foo/` 目录，不用 `mod.rs`。
- 错误用 `thiserror` 枚举；日志用 `tracing`；测试先写，放在 `#[cfg(test)]`，测试名描述行为。
- 照架构新写，不拷贝 herdr-core 的代码（它是 Apache-2.0，本仓库是 MIT）。
- 命名：命令 `bus`，crate `task_bus`，任务号 `j1`、Agent 号 `r1`（十进制），`ledger.db`、`logs/`、`run/`、`TASK_BUS_HOME`。不出现 `app`、`session` 字样。
- 提交写成 `feat(范围): 中文描述`，也用 `test`、`docs`、`build` 前缀。不加 AI 署名行。
- 本计划的测试不碰任何真实的 hc：只用测试自己的假插件，不运行 `hc` 命令。
- 每个任务结束时 `cargo clippy -p task_bus --all-targets -- -D warnings` 和 `cargo fmt --all -- --check` 都要过。
- 集成测试一律用 `cargo test --workspace` 跑。

## Review Focus

设计意味着、但容易在真实使用中咬人的五种情况。每一行后面括号里是钉住它的任务。

1. 调用方环境里带着某个插件声明的变量，而那个插件没起来或版本不对：必须报 `unavailable`、退出码 5，不能把调用方当成操作者。（任务 10）
2. 简要描述恰好 50 个全角字符要通过，51 个要拒绝；按字符数算，不按字节。（任务 6）
3. 通知正文里有引号、换行、emoji：经插件往返之后逐字节一致。（任务 11）
4. `bus wait` 等到一半常驻进程停了：报 `unavailable`、退出码 5，不能挂死。（任务 14）
5. 插件迟到的回复、重复的 `gone`、不认识的实例编号、对同一个请求回复两次：记日志、忽略，常驻进程不崩，之后的调用照常。（任务 15）

---

### Task 1: 工作区、crate 骨架、RPC 信封

**Files:**
- Create: `Cargo.toml`
- Create: `crates/task_bus/Cargo.toml`
- Create: `crates/task_bus/src/main.rs`
- Create: `crates/task_bus/src/lib.rs`
- Create: `crates/task_bus/src/rpc.rs`
- Create: `crates/task_bus/src/cli.rs`（本任务只有返回 0 的 `main`）
- Create: `.github/workflows/ci.yml`
- Test: `crates/task_bus/src/rpc.rs`（`#[cfg(test)]`）

**Interfaces:**
- Consumes: 无。
- Produces:
  - `pub struct RpcError { pub code: i64, pub kind: String, pub message: String, pub hint: String }`
  - `RpcError::new(kind: &str, message: impl Into<String>, hint: impl Into<String>) -> RpcError`，`code` 固定 `-32000`
  - `RpcError::protocol(code: i64, kind: &str, message: impl Into<String>)`，以及 `parse_error`、`invalid_request`、`unknown_method`、`invalid_params`、`internal`
  - `RpcError::exit_code(&self) -> i32`、`to_json(&self) -> Value`、`from_json(&Value) -> RpcError`
  - `pub fn parse_params<P: DeserializeOwned>(params: Value) -> Result<P, RpcError>`
  - `pub fn response(id: Value, result: Result<Value, RpcError>) -> Value`
  - `pub fn openrpc(methods: Vec<Value>, defs: Map<String, Value>, version: &str) -> Value`
  - 宏 `methods!`，调用语法是 `methods! { Ctx; "名字" => 处理函数, 参数类型 => 结果类型, "描述", errors ["kind"]; … }`，展开出 `METHOD_NAMES: &[&str]`、`discover() -> (Vec<Value>, Map<String, Value>)`、`async fn dispatch(ctx, method, params) -> Result<Value, RpcError>`

- [ ] **Step 1: 建工作区和 crate**

`Cargo.toml` 是 workspace，`members = ["crates/task_bus"]`。`[workspace.dependencies]` 钉下面这些版本，本任务把用到的写进 crate，其余留给后面的任务加：

```toml
clap = { version = "4", features = ["derive"] }
schemars = "1"
serde = { version = "1", features = ["derive"] }
serde_json = "1"
toml = { version = "1", default-features = false, features = ["parse", "serde"] }
tokio = { version = "1", features = ["rt", "rt-multi-thread", "net", "io-util", "process", "sync", "time", "macros"] }
sqlx = { version = "0.9", default-features = false, features = ["runtime-tokio", "sqlite", "macros", "migrate"] }
thiserror = "2"
chrono = { version = "0.4", default-features = false, features = ["clock"] }
tracing = "0.1"
tracing-subscriber = { version = "0.3", features = ["fmt", "env-filter"] }
tracing-appender = "0.2"
tempfile = "3"
```

`crates/task_bus/Cargo.toml`：`[package] name = "task_bus"`、`edition.workspace = true`、`license = "MIT"`、`publish = false`；`[[bin]] name = "bus" path = "src/main.rs"`；`[dev-dependencies] tokio = { workspace = true, features = ["test-util"] }`。

`src/main.rs` 只有 `fn main() { std::process::exit(task_bus::cli::main()); }`。本任务让 `cli::main()` 直接返回 0。`src/lib.rs` 里 `pub mod cli; pub mod rpc;`。

- [ ] **Step 2: 写失败的测试**

```rust
#[test]
fn exit_codes_follow_the_error_kind() {
    for (kind, code) in [("usage", 2), ("not_found", 3), ("unavailable", 5), ("invalid_params", 6),
                         ("state_conflict", 9), ("children_pending", 9), ("held", 9), ("internal", 1), ("other", 1)] {
        assert_eq!(RpcError::new(kind, "m", "").exit_code(), code, "{kind}");
    }
}

#[test]
fn a_reply_carries_the_error_kind_and_hint() {
    let reply = response(json!(7), Err(RpcError::new("not_found", "no task j9", "see `bus task ls`")));
    assert_eq!(reply, json!({"jsonrpc":"2.0","id":7,
        "error":{"code":-32000,"message":"no task j9","data":{"kind":"not_found","hint":"see `bus task ls`"}}}));
    assert_eq!(RpcError::from_json(&reply["error"]).hint, "see `bus task ls`");
}

#[test]
fn null_params_are_an_empty_object() {
    assert_eq!(parse_params::<BTreeMap<String, String>>(Value::Null).unwrap(), BTreeMap::new());
    assert_eq!(parse_params::<BTreeMap<String, String>>(json!("x")).unwrap_err().kind, "invalid_params");
}

#[derive(Deserialize, JsonSchema)] struct Ping { n: u32 }
#[derive(Serialize, JsonSchema)] struct Pong { n: u32 }
async fn ping(_: &(), p: Ping) -> Result<Pong, RpcError> { Ok(Pong { n: p.n }) }
methods! { &();
    "ping" => ping, Ping => Pong, "回声", errors ["invalid_params"];
}

#[tokio::test]
async fn the_method_table_dispatches_and_lists_itself() {
    assert_eq!(METHOD_NAMES, &["ping"]);
    assert_eq!(dispatch(&(), "ping", json!({"n": 3})).await.unwrap(), json!({"n":3}));
    assert_eq!(dispatch(&(), "nope", json!({})).await.unwrap_err().kind, "unknown_method");
    let (methods, defs) = discover();
    assert_eq!(methods[0]["name"], "ping");
    assert_eq!(defs["Ping"]["type"], "object");
}
```

- [ ] **Step 3: 运行，确认编译失败**

Run: `cargo test -p task_bus`
Expected: 编译失败，找不到 `RpcError`、`methods!`。

- [ ] **Step 4: 实现 `rpc.rs`**

信封、错误、方法表宏、`openrpc`。退出码的规则：`usage` 2、`not_found` 3、`unavailable` 5、`invalid_params` 6；这些 `kind` 一律 9：`state_conflict`、`children_pending`、`has_running_children`、`not_dispatchable`、`held`、`gone`、`not_open`、`ambiguous_runtime`、`not_claimable`；其余 1。协议层的错误用 JSON-RPC 规定的码：解析失败 `-32700`、请求不合法 `-32600`、方法未知 `-32601`、参数不合法 `-32602`、内部错误 `-32603`。`openrpc` 把 `#/$defs/` 换成 `#/components/schemas/`，标题写 `task-bus`。

- [ ] **Step 5: 运行，确认通过**

Run: `cargo test -p task_bus`
Expected: PASS，4 个测试。

- [ ] **Step 6: 加 CI**

`.github/workflows/ci.yml`：master 的 push 和 PR 触发；矩阵是 `macos-15` 和 `ubuntu-latest`；步骤依次是 `cargo build --workspace`、`cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace`。

- [ ] **Step 7: 提交**

```bash
git add Cargo.toml Cargo.lock crates/task_bus .github/workflows/ci.yml
git commit -m "build: 工作区、task_bus crate 和 RPC 信封"
```

---

### Task 2: 记录类型、编号和错误

**Files:**
- Create: `crates/task_bus/src/model.rs`
- Modify: `crates/task_bus/src/lib.rs`、`crates/task_bus/Cargo.toml`（加 `sqlx`、`thiserror`、`chrono`）
- Test: `crates/task_bus/src/model.rs`

**Interfaces:**
- Consumes: 任务 1 的 `RpcError`。
- Produces:
  - `pub type Id = i64;`、`pub fn now_ms() -> i64`
  - `pub fn task_addr(id: Id) -> String`、`pub fn agent_addr(id: Id) -> String`、`pub fn parse_task_addr(s: &str) -> Result<Id, Error>`、`pub fn parse_agent_addr(s: &str) -> Result<Id, Error>`
  - `pub enum TaskState { Waiting, Ready, Queued, Running, Blocked, Done, Failed, Lost, Cancelled }`，`label() -> &'static str`（待前置、可派、排队中、进行中、阻塞、完成、失败、丢失、已取消）、`is_end() -> bool`；serde 和 sqlx 都按蛇形单词
  - `pub enum AgentState { Starting, Idle, Gone }`（拉起中、空闲、不在）、`pub enum AgentOrigin { Joined, Created }`
  - `pub struct Agent { id, runtime: String, runtime_id: Option<String>, name: String, origin, owner_id: Option<Id>, under_task_id: Option<Id>, state, gone_reason: Option<String>, cwd: String, extra_info: Option<Value>, create_time: i64, update_time: i64 }`
  - `pub struct Task { id, title: String, summary: String, description: Option<String>, parent_id: Option<Id>, after_ids: Vec<Id>, owner_id: Option<Id>, assignee_id: Option<Id>, state: TaskState, attempt: i64, delivered_time: Option<i64>, delivery_error: Option<String>, result: Option<String>, create_time, update_time, ended_time: Option<i64>, collected_time: Option<i64> }`
  - `pub struct Note { id, task_id, author_id: Option<Id>, text: String, create_time }`、`pub struct Event { id, task_id, from_state: Option<TaskState>, to_state: TaskState, actor_id: Option<Id>, detail: String, create_time }`
  - `pub struct Kind { pub name: String, pub summary: String, pub command: Vec<String> }`
  - `pub struct Caller(pub Option<Id>)`，`None` 是操作者
  - `pub enum Error { NotFound(String), InvalidParams(String), Conflict { kind: &'static str, message: String, hint: String }, Unavailable(String), Plugin { kind: String, message: String, hint: String }, Store(String), Io(String) }`，`pub fn rpc(self) -> RpcError`，`impl From<sqlx::Error>`（`RowNotFound` 映射成 `NotFound`）

- [ ] **Step 1: 写失败的测试**

```rust
#[test]
fn task_states_round_trip_as_snake_case_words() {
    assert_eq!(serde_json::to_string(&TaskState::Running).unwrap(), "\"running\"");
    assert_eq!("running".parse::<TaskState>().unwrap(), TaskState::Running);
    assert_eq!(TaskState::Running.label(), "进行中");
    assert!(TaskState::Lost.is_end() && !TaskState::Blocked.is_end());
}

#[test]
fn addresses_are_j_and_r_with_decimal_numbers() {
    assert_eq!((task_addr(12), agent_addr(3)), ("j12".into(), "r3".into()));
    assert_eq!(parse_task_addr("j12").unwrap(), 12);
    for bad in ["t12", "j0", "jx", "r1", "-1", ""] { assert!(parse_task_addr(bad).is_err(), "{bad}"); }
}

#[test]
fn errors_carry_a_stable_kind() {
    assert_eq!(Error::NotFound("x".into()).rpc().kind, "not_found");
    let c = Error::Conflict { kind: "children_pending", message: "m".into(), hint: String::new() };
    assert_eq!(c.rpc().kind, "children_pending");
    assert!(matches!(sqlx::Error::RowNotFound.into(), Error::NotFound(_)));
}
```

- [ ] **Step 2: 运行，确认失败**

Run: `cargo test -p task_bus`
Expected: 编译失败，找不到 `TaskState`。

- [ ] **Step 3: 实现 `model.rs`**

`TaskState` 派生 `Serialize, Deserialize, sqlx::Type`，带 `#[serde(rename_all = "snake_case")]` 和 `#[sqlx(rename_all = "snake_case")]`，并实现 `FromStr`。`Note`、`Event` 派生 `sqlx::FromRow`。`Agent`、`Task` 不派生 `FromRow`：它们有 JSON 字段，由任务 4 的行结构转换。

- [ ] **Step 4: 运行，确认通过**

Run: `cargo test -p task_bus`
Expected: PASS。

- [ ] **Step 5: 提交**

```bash
git add crates/task_bus Cargo.lock
git commit -m "feat(model): 记录类型、编号和错误"
```

---

### Task 3: 目录、配置、平台层

**Files:**
- Create: `crates/task_bus/src/paths.rs`
- Create: `crates/task_bus/src/config.rs`
- Create: `crates/task_bus/src/platform.rs`
- Create: `crates/task_bus/src/platform/unix.rs`
- Modify: `crates/task_bus/Cargo.toml`（加 `toml`）、`src/lib.rs`
- Test: 各文件自己的 `#[cfg(test)]`

**Interfaces:**
- Consumes: 任务 2 的 `Error`。
- Produces:
  - `pub struct Paths { root, socket, lock, db, config, logs: PathBuf }`，`Paths::from_root(root: PathBuf) -> Paths`、`Paths::from_env() -> Result<Paths, Error>`、`create_dirs(&self) -> io::Result<()>`
  - `pub struct Config { pub bus: BusConfig, pub plugin: BTreeMap<String, PluginConfig> }`，`Config::load(path: &Path) -> Result<Config, Error>`、`Config::load_text(text: &str) -> Result<Config, Error>`、`Config::wait_timeout(&self) -> Duration`（默认 180 秒）
  - `pub struct PluginConfig { pub command: Vec<String>, #[serde(flatten)] pub rest: BTreeMap<String, toml::Value> }`，`PluginConfig::settings_json(&self) -> Value`
  - `pub fn private_dir(path: &Path) -> io::Result<()>`、`pub fn try_lock(file: &File) -> io::Result<bool>`、`pub fn spawn_detached(cmd: &mut Command, log: &Path) -> io::Result<()>`、`pub const MAX_SOCKET_PATH: usize = 100`

- [ ] **Step 1: 写失败的测试**

```rust
#[test]
fn the_root_holds_config_db_logs_and_run() {
    let p = Paths::from_root(PathBuf::from("/x/task-bus"));
    assert_eq!(p.socket, Path::new("/x/task-bus/run/bus.sock"));
    assert_eq!(p.lock, Path::new("/x/task-bus/run/bus.lock"));
    assert_eq!(p.db, Path::new("/x/task-bus/db/ledger.db"));
    assert_eq!(p.config, Path::new("/x/task-bus/config/config.toml"));
    assert_eq!(p.logs, Path::new("/x/task-bus/logs"));
}

#[test]
fn created_dirs_are_private_to_the_user() {
    let dir = std::env::temp_dir().join(format!("bus-paths-{}", std::process::id()));
    let paths = Paths::from_root(dir.clone());
    paths.create_dirs().unwrap();
    for d in ["db", "logs", "run", "config"] {
        let mode = std::fs::metadata(dir.join(d)).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o700, "{d}");
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_second_lock_on_the_same_file_is_refused_until_the_first_is_dropped() {
    let path = std::env::temp_dir().join(format!("bus-lock-{}", std::process::id()));
    let first = File::create(&path).unwrap();
    assert!(try_lock(&first).unwrap());
    let second = File::open(&path).unwrap();
    assert!(!try_lock(&second).unwrap());
    drop(first);
    assert!(try_lock(&second).unwrap());
    std::fs::remove_file(path).unwrap();
}

#[test]
fn a_missing_config_file_means_no_plugins_and_the_default_timeout() {
    let c = Config::load(Path::new("/nonexistent/config.toml")).unwrap();
    assert!(c.plugin.is_empty());
    assert_eq!(c.wait_timeout(), Duration::from_secs(180));
}

#[test]
fn each_plugin_section_keeps_its_own_settings() {
    let text = r#"
[bus]
wait_timeout = 30

[plugin.fake]
command = ["/bin/fake", "--mode", "ok"]
hc = "hc"

[plugin.fake.params]
start = ["--no-notify"]

[plugin.fake.agent.mf-glm]
command = ["mf"]
"#;
    let c = Config::load_text(text).unwrap();
    assert_eq!(c.wait_timeout(), Duration::from_secs(30));
    let p = &c.plugin["fake"];
    assert_eq!(p.command, ["/bin/fake", "--mode", "ok"]);
    assert_eq!(p.settings_json()["params"]["start"], serde_json::json!(["--no-notify"]));
    assert_eq!(p.settings_json()["agent"]["mf-glm"]["command"], serde_json::json!(["mf"]));
    assert!(p.settings_json().get("command").is_none(), "command 是总线自己读的，不交给插件");
}

#[test]
fn a_plugin_without_a_command_is_a_config_error() {
    let e = Config::load_text("[plugin.fake]\nhc = \"hc\"\n").unwrap_err();
    assert!(matches!(e, Error::InvalidParams(_)));
}
```

- [ ] **Step 2: 运行，确认失败**

Run: `cargo test -p task_bus`
Expected: 编译失败，找不到 `Paths`。

- [ ] **Step 3: 实现**

`from_env`：根目录取 `TASK_BUS_HOME`（非空才用），否则 `$HOME/.task-bus`。socket 路径超过 `MAX_SOCKET_PATH` 字节时回 `InvalidParams`，提示把 `TASK_BUS_HOME` 指到更短的地方。

`Config::load` 读文件；文件不存在返回默认值。配置按插件分段：`[plugin.<插件名>]` 是一个表，`command` 必填，其余键留在 `rest` 里。

平台层只有 `unix.rs`。`private_dir` 用 `DirBuilder` 带 `0o700`。`try_lock` 用标准库的 `File::try_lock`，把 `WouldBlock` 变成 `Ok(false)`。`spawn_detached` 设 `process_group(0)`，标准输入接空，标准输出和错误输出都追加到日志文件，然后 `spawn()`，不等待子进程。

- [ ] **Step 4: 运行，确认通过**

Run: `cargo test -p task_bus`
Expected: PASS。

- [ ] **Step 5: 提交**

```bash
git add crates/task_bus Cargo.lock
git commit -m "feat(paths): 目录、配置和平台层"
```

---

### Task 4: 账本

**Files:**
- Create: `crates/task_bus/migrations/0001_init.sql`
- Create: `crates/task_bus/src/store.rs`
- Create: `crates/task_bus/src/store/rows.rs`
- Modify: `crates/task_bus/Cargo.toml`（dev 依赖 `tempfile`）、`src/lib.rs`
- Test: `crates/task_bus/src/store.rs`

**Interfaces:**
- Consumes: 任务 2 的 `Agent`、`Task`、`Note`、`Event`、`Error`、`now_ms`。
- Produces:
  - `pub struct Snapshot { pub agents: BTreeMap<Id, Agent>, pub tasks: BTreeMap<Id, Task> }`，派生 `Default, Clone`
  - `pub enum Change { Agent(Agent), Task(Task, Option<Event>), Note(Note) }`，`Agent` 和 `Task` 是整行覆盖；`Change::task(&self) -> Option<&Task>`、`Change::agent(&self) -> Option<&Agent>`
  - `pub struct Store { pool: SqlitePool }`，`Store::pool(&self) -> &SqlitePool`
  - `Store::open(path: &Path) -> Result<Store, OpenError>`、`Store::open_memory() -> Result<Store, Error>`
  - `pub enum OpenError { Migrate(String), Integrity(String), Other(String) }`，带 `path: PathBuf`
  - `async fn snapshot(&self) -> Result<Snapshot, Error>`
  - `async fn insert_agent(&self, draft: &AgentDraft) -> Result<Agent, Error>`、`async fn insert_task(&self, draft: &TaskDraft) -> Result<Task, Error>`
  - `async fn apply(&self, changes: &[Change]) -> Result<(), Error>`，一个事务；更新不存在的行算 `NotFound` 并整体回滚
  - `async fn notes(&self, task_id: Id) -> Result<Vec<Note>, Error>`、`async fn events(&self, task_id: Id) -> Result<Vec<Event>, Error>`、`async fn last_blocked_ms(&self, task_id: Id) -> Result<Option<i64>, Error>`
  - `AgentDraft`、`TaskDraft`：除 `id`、时间和 `attempt` 之外，字段名和记录类型一致，都派生 `Default`；`attempt` 默认 1

- [ ] **Step 1: 写失败的测试**

```rust
async fn columns(pool: &SqlitePool, table: &str) -> Vec<String> { /* 查 pragma_table_info，按 cid 排序 */ }

#[tokio::test]
async fn the_first_migration_creates_exactly_the_four_tables() {
    let store = Store::open_memory().await.unwrap();
    let c = |t| columns(store.pool(), t);
    assert_eq!(c("tasks").await,
        ["id","title","summary","description","parent_id","after_ids","owner_id","assignee_id","state",
         "attempt","delivered_time","delivery_error","result","create_time","update_time","ended_time","collected_time"].map(String::from));
    assert_eq!(c("agents").await,
        ["id","runtime","runtime_id","name","origin","owner_id","under_task_id","state","gone_reason",
         "cwd","extra_info","create_time","update_time"].map(String::from));
    assert_eq!(c("task_notes").await, ["id","task_id","author_id","text","create_time"].map(String::from));
    assert_eq!(c("task_events").await, ["id","task_id","from_state","to_state","actor_id","detail","create_time"].map(String::from));
    for table in ["agents", "tasks", "task_notes", "task_events"] {
        assert!(!c(table).await.iter().any(|x| x == "deleted"), "{table}");
    }
}

#[tokio::test]
async fn rows_round_trip_including_the_json_fields() {
    let store = Store::open_memory().await.unwrap();
    let j = store.insert_task(&TaskDraft { title: "写接口".into(), summary: "补增删改查".into(),
        after_ids: vec![3, 5], ..TaskDraft::default() }).await.unwrap();
    assert_eq!(store.snapshot().await.unwrap().tasks[&j.id].after_ids, [3, 5]);
    let a = store.insert_agent(&AgentDraft { runtime: "fake".into(), cwd: "/repo".into(),
        extra_info: Some(serde_json::json!({"tool":"mf"})), ..AgentDraft::default() }).await.unwrap();
    assert_eq!(store.snapshot().await.unwrap().agents[&a.id].extra_info.as_ref().unwrap()["tool"], "mf");
}

#[tokio::test]
async fn a_live_mapping_is_unique_but_a_gone_agent_frees_its_runtime_id() {
    let store = Store::open_memory().await.unwrap();
    let live = |r: &str| AgentDraft { runtime: "fake".into(), runtime_id: Some(r.into()), state: AgentState::Idle, ..Default::default() };
    let a = store.insert_agent(&live("t1")).await.unwrap();
    assert!(store.insert_agent(&live("t1")).await.is_err());
    store.apply(&[Change::Agent(Agent { state: AgentState::Gone, ..a })]).await.unwrap();
    assert!(store.insert_agent(&live("t1")).await.is_ok());
}

#[tokio::test]
async fn apply_is_all_or_nothing() {
    let store = Store::open_memory().await.unwrap();
    let j = store.insert_task(&TaskDraft::default()).await.unwrap();
    let moved = Task { state: TaskState::Running, ..j.clone() };
    let ghost = Task { id: 9999, state: TaskState::Running, ..j.clone() };
    assert!(store.apply(&[Change::Task(moved, None), Change::Task(ghost, None)]).await.is_err());
    assert_eq!(store.snapshot().await.unwrap().tasks[&j.id].state, TaskState::Ready);
}

#[tokio::test]
async fn a_migration_the_binary_does_not_know_refuses_to_open_and_keeps_the_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("ledger.db");
    assert!(Store::open(&path).await.is_ok());
    let pool = SqlitePool::connect(&format!("sqlite:{}", path.display())).await.unwrap();
    sqlx::query("INSERT INTO _sqlx_migrations (version, description, installed_on, success, checksum, execution_time) VALUES (999, 'x', '2026-01-01', 1, X'', 0)")
        .execute(&pool).await.unwrap();
    pool.close().await;
    assert!(matches!(Store::open(&path).await, Err(OpenError::Migrate(_))));
    assert!(path.exists(), "原文件留着");
}

#[tokio::test]
async fn a_file_that_is_not_a_database_refuses_to_open() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("ledger.db");
    std::fs::write(&path, b"this is not a database at all, really").unwrap();
    assert!(Store::open(&path).await.is_err());
    assert!(path.exists());
}
```

- [ ] **Step 2: 运行，确认失败**

Run: `cargo test -p task_bus`
Expected: 编译失败，找不到 `Store`。

- [ ] **Step 3: 写迁移**

`0001_init.sql` 照设计第 12 节的四段 `CREATE TABLE`，列名和顺序就是上面第一个测试里那四串。后面加这些索引：

```sql
CREATE UNIQUE INDEX agents_live_mapping ON agents(runtime, runtime_id) WHERE state <> 'gone';
CREATE INDEX tasks_parent ON tasks(parent_id);
CREATE INDEX tasks_owner ON tasks(owner_id);
CREATE INDEX tasks_assignee ON tasks(assignee_id, state);
CREATE INDEX notes_task ON task_notes(task_id);
CREATE INDEX events_task ON task_events(task_id, id);
CREATE INDEX agents_owner ON agents(owner_id);
```

- [ ] **Step 4: 实现 `store.rs` 和 `store/rows.rs`**

连接照设计第 12 节：WAL、`busy_timeout` 5 秒、最多 5 个连接、`SqliteSynchronous::Full`。内存库用最多 1 个连接。打开的顺序是迁移，然后 `PRAGMA integrity_check`，结果不是 `ok` 就拒绝。三种拒绝分别对应 `OpenError` 的 `Migrate`、`Integrity`、`Other`。

`rows.rs` 里 `AgentRow`、`TaskRow` 派生 `FromRow`，和模型类型互相 `From`：`after_ids`、`extra_info` 在这里和 JSON 文字互转。SQL 一律用字面量，动态的值走绑定参数。

- [ ] **Step 5: 运行，确认通过**

Run: `cargo test -p task_bus`
Expected: PASS。

- [ ] **Step 6: 提交**

```bash
git add crates/task_bus Cargo.lock
git commit -m "feat(store): 账本的表、迁移和读写"
```

---

### Task 5: 范围规则（纯函数）

**Files:**
- Create: `crates/task_bus/src/runtime.rs`（本任务只有 `pub mod flow; pub mod rules;`）
- Create: `crates/task_bus/src/runtime/rules.rs`
- Create: `crates/task_bus/src/runtime/flow.rs`（本任务只有模块声明和测试用的两个构造函数）
- Modify: `crates/task_bus/src/lib.rs`
- Test: `crates/task_bus/src/runtime/rules.rs`

**Interfaces:**
- Consumes: 任务 2 的模型，任务 4 的 `Snapshot`。
- Produces:
  - `pub fn live_agent_by_mapping(s: &Snapshot, runtime: &str, runtime_id: &str) -> Option<&Agent>`
  - `pub fn held_task(s: &Snapshot, agent_id: Id) -> Option<&Task>`：派给它、状态是进行中或阻塞的任务
  - `pub fn busy(s: &Snapshot, agent_id: Id) -> bool`：`held_task` 有结果
  - `pub fn manager_of(s: &Snapshot, task_id: Id) -> Caller`：经手人
  - `pub fn superior_of(s: &Snapshot, task_id: Id) -> Caller`：上级
  - `pub enum Target { Task(Id), Agent(Id) }`
  - `pub fn visible(s: &Snapshot, viewer: Caller, target: Target) -> bool`
  - 测试辅助，放在 `runtime/flow.rs` 的 `#[cfg(test)]` 里，任务 5、6 共用：`pub(crate) fn agent(id: Id, origin: AgentOrigin, owner: Option<Id>, under_task: Option<Id>) -> Agent`、`pub(crate) fn task(id: Id, parent: Option<Id>, owner: Option<Id>, assignee: Option<Id>, state: TaskState) -> Task`

- [ ] **Step 1: 写失败的测试**

测试共用一个夹具 `fixture() -> Snapshot`：

- `r1` 自己来登记；`r2`、`r3` 是 `r1` 拉起的。
- `j1`、`j2` 归 `r1` 创建；`j1` 派给 `r2`，进行中；`j2` 可派。
- `j5` 归 `r1` 创建，派给 `r2`，进行中。
- `j6` 归 `r2` 创建，父任务 `j5`，派给 `r3`，进行中。
- `r4` 是 `r2` 建的，建在 `j5` 之下，空闲。

```rust
#[test]
fn the_holder_takes_over_a_dispatched_task_and_the_creator_becomes_its_superior() {
    let s = fixture();
    assert_eq!(manager_of(&s, 5), Caller(Some(2)));
    assert_eq!(superior_of(&s, 5), Caller(Some(1)));
    assert_eq!(superior_of(&s, 6), Caller(Some(2)), "子任务的上级是父任务的持有者");
    assert_eq!(manager_of(&s, 2), Caller(Some(1)), "没人领的任务，经手人是创建者");
}

#[test]
fn a_master_sees_its_own_layer_and_a_holder_sees_the_whole_subtree() {
    let s = fixture();
    let sees = |v, t| visible(&s, Caller(Some(v)), Target::Task(t));
    assert!(sees(1, 1) && sees(1, 5) && sees(2, 5) && sees(2, 6) && sees(3, 6));
    assert!(!sees(1, 6), "主控看不到下级的下级");
    assert!(!sees(3, 5), "下级看不到父任务之外的东西");
    assert!(visible(&s, Caller(Some(2)), Target::Agent(4)), "建在子树里的 Agent 跟着子树走");
    assert!(!visible(&s, Caller(Some(1)), Target::Agent(4)));
    assert!(visible(&s, Caller(None), Target::Task(6)), "操作者看得到整本账");
}

#[test]
fn rehanding_a_parent_moves_its_whole_subtree_to_the_new_holder() {
    let mut s = fixture();
    s.tasks.get_mut(&5).unwrap().assignee_id = Some(9);
    s.agents.insert(9, agent(9, AgentOrigin::Created, Some(1), None));
    assert_eq!(manager_of(&s, 6), Caller(Some(9)));
    assert_eq!(superior_of(&s, 5), Caller(Some(1)));
    assert!(visible(&s, Caller(Some(9)), Target::Agent(4)));
    assert!(!visible(&s, Caller(Some(9)), Target::Task(1)), "接手的人看不到主控的其他任务");
}

#[test]
fn a_gone_creator_leaves_the_task_to_the_operator() {
    let mut s = fixture();
    s.agents.get_mut(&1).unwrap().state = AgentState::Gone;
    assert_eq!(manager_of(&s, 2), Caller(None));
    assert_eq!(superior_of(&s, 5), Caller(None));
}

#[test]
fn busy_means_holding_a_running_or_blocked_task() {
    let mut s = fixture();
    assert!(busy(&s, 2) && busy(&s, 3) && !busy(&s, 1) && !busy(&s, 4));
    s.tasks.get_mut(&1).unwrap().state = TaskState::Queued;
    assert!(busy(&s, 2), "j1 不算持有了，但 j5 还在手上");
}

#[test]
fn a_mapping_finds_only_live_agents() {
    let mut s = Snapshot::default();
    let mut a = agent(1, AgentOrigin::Joined, None, None);
    a.runtime = "fake".into();
    a.runtime_id = Some("t1".into());
    s.agents.insert(1, a.clone());
    assert_eq!(live_agent_by_mapping(&s, "fake", "t1").unwrap().id, 1);
    a.state = AgentState::Gone;
    s.agents.insert(1, a);
    assert!(live_agent_by_mapping(&s, "fake", "t1").is_none());
}
```

- [ ] **Step 2: 运行，确认失败**

Run: `cargo test -p task_bus rules::`
Expected: 编译失败。

- [ ] **Step 3: 实现 `rules.rs`**

定义照设计第 6 节：

- **经手人**：从这个任务本身往上找，第一个被持有的任务，它的持有者；一路没人持有就是创建者；都没有就是操作者。找到的 Agent 已经不在，也当操作者。
- **上级**：从这个任务的父任务往上找，规则同上。
- **范围**五条，照设计第 6 节的清单。第 4 条要沿 `parent_id` 展开整棵子树；走过的编号记下来，遇到了就停。

- [ ] **Step 4: 运行，确认通过**

Run: `cargo test -p task_bus rules::`
Expected: PASS，6 个测试。

- [ ] **Step 5: 提交**

```bash
git add crates/task_bus/src
git commit -m "feat(rules): 经手人、上级和可见范围"
```

---

### Task 6: 流转规则（纯函数）

**Files:**
- Modify: `crates/task_bus/src/runtime/flow.rs`
- Test: `crates/task_bus/src/runtime/flow.rs`

**Interfaces:**
- Consumes: 任务 2、4、5。
- Produces（时间都由调用方传入）:
  - `pub const SUMMARY_MAX: usize = 50;`、`TITLE_MAX = 100`、`TEXT_MAX = 1 << 20`、`NOTE_MAX = 64 << 10`、`EXTRA_MAX = 64 << 10`、`UNCLAIMED_MS: i64 = 60_000;`
  - `pub fn check_len(what: &'static str, text: &str, max: usize) -> Result<(), Error>`：不能为空，按字符数计
  - `pub fn initial_state(s: &Snapshot, after: &[Id]) -> TaskState`
  - `pub fn dispatch(s: &Snapshot, task_id: Id, to: Id, by: Caller, now: i64) -> Result<Vec<Change>, Error>`
  - `pub fn claim(s: &Snapshot, agent_id: Id, now: i64) -> Option<Vec<Change>>`
  - `pub fn report(s: &Snapshot, task_id: Id, holder: Id, to: TaskState, note: Option<String>, result: Option<String>, now: i64) -> Result<Vec<Change>, Error>`
  - `pub fn instance_gone(s: &Snapshot, agent_id: Id, reason: &str, now: i64) -> Vec<Change>`
  - `pub fn cancel(s: &Snapshot, task_id: Id, by: Caller, now: i64) -> Result<Vec<Change>, Error>`
  - `pub fn note(s: &Snapshot, task_id: Id, author: Caller, text: &str, now: i64) -> Result<Change, Error>`
  - `pub fn delivery_result(s: &Snapshot, task_id: Id, error: Option<&str>, now: i64) -> Change`
  - `pub fn collect(s: &Snapshot, task_id: Id, by: Caller, now: i64) -> Option<Change>`
  - `pub fn settle(s: &Snapshot, seeds: &[Id], now: i64) -> Vec<Change>`
  - `pub fn next_delivery(s: &Snapshot, agent_id: Id) -> Option<Id>`
  - 拒绝时用的 `Conflict.kind`：`not_dispatchable`、`children_pending`、`has_running_children`、`held`、`gone`、`not_open`

- [ ] **Step 1: 写失败的测试**

```rust
#[test]
fn text_limits_count_characters_not_bytes() {
    assert!(check_len("summary", &"需".repeat(50), SUMMARY_MAX).is_ok());
    assert!(check_len("summary", &"需".repeat(51), SUMMARY_MAX).is_err());
    assert!(check_len("title", &"t".repeat(100), TITLE_MAX).is_ok());
    assert!(check_len("title", &"t".repeat(101), TITLE_MAX).is_err());
    assert!(check_len("summary", "", SUMMARY_MAX).is_err(), "必填的不能是空的");
}

#[test]
fn a_new_task_waits_for_its_prerequisites() {
    let mut s = Snapshot::default();
    s.tasks.insert(1, task(1, None, None, None, TaskState::Done));
    s.tasks.insert(2, task(2, None, None, None, TaskState::Running));
    assert_eq!(initial_state(&s, &[]), TaskState::Ready);
    assert_eq!(initial_state(&s, &[1]), TaskState::Ready);
    assert_eq!(initial_state(&s, &[1, 2]), TaskState::Waiting);
}

#[test]
fn dispatch_queues_the_task_and_a_retry_is_a_new_attempt() {
    let mut s = Snapshot::default();
    s.agents.insert(1, agent(1, AgentOrigin::Joined, None, None));
    s.agents.insert(2, agent(2, AgentOrigin::Created, Some(1), None));
    let mut j1 = task(1, None, Some(1), None, TaskState::Failed);
    j1.result = Some("上次的结果".into());
    s.tasks.insert(1, j1);
    let changes = dispatch(&s, 1, 2, Caller(Some(1)), 100).unwrap();
    let (t, ev) = changes.iter().find_map(|c| match c { Change::Task(t, Some(e)) => Some((t, e)), _ => None }).unwrap();
    assert_eq!((t.state, t.assignee_id, t.attempt), (TaskState::Queued, Some(2), 2));
    assert_eq!((t.result, t.ended_time, t.collected_time), (None, None, None));
    assert!(ev.detail.contains("上次的结果"), "上一次的结果转存进事件");
    for st in [TaskState::Waiting, TaskState::Queued, TaskState::Running, TaskState::Done] {
        s.tasks.insert(1, task(1, None, Some(1), None, st));
        assert_eq!(dispatch(&s, 1, 2, Caller(Some(1)), 100).unwrap_err().rpc().kind, "not_dispatchable", "{st:?}");
    }
}

#[test]
fn only_the_manager_dispatches_and_only_to_a_live_agent_in_range() {
    let mut s = Snapshot::default();
    s.agents.insert(1, agent(1, AgentOrigin::Joined, None, None));
    s.agents.insert(2, agent(2, AgentOrigin::Created, Some(1), None));
    s.agents.insert(3, agent(3, AgentOrigin::Joined, None, None));
    s.tasks.insert(1, task(1, None, Some(1), None, TaskState::Ready));
    s.tasks.insert(0, task(0, None, Some(1), None, TaskState::Running));
    let by = Caller(Some(1));
    assert_eq!(dispatch(&s, 1, 2, Caller(Some(3)), 1).unwrap_err().rpc().kind, "not_found", "外人看不到 j1");
    assert_eq!(dispatch(&s, 1, 3, by, 1).unwrap_err().rpc().kind, "not_found", "r3 不在 r1 的范围里");
    assert_eq!(dispatch(&s, 0, 2, by, 1).unwrap()[0].task().unwrap().assignee_id, Some(2), "没被持有的容器可以派");
    let mut gone = agent(4, AgentOrigin::Created, Some(1), None);
    gone.state = AgentState::Gone;
    s.agents.insert(4, gone);
    assert_eq!(dispatch(&s, 1, 4, by, 1).unwrap_err().rpc().kind, "gone");
}

#[test]
fn claim_takes_the_lowest_queued_task_once_and_works_while_busy() {
    let mut s = Snapshot::default();
    for (id, st) in [(3, TaskState::Running), (5, TaskState::Queued), (4, TaskState::Queued)] {
        s.tasks.insert(id, task(id, None, Some(1), Some(2), st));
    }
    let first = claim(&s, 2, 10).unwrap();
    assert_eq!((first[0].task().unwrap().id, first[0].task().unwrap().state), (4, TaskState::Running));
    let mut after = s.clone();
    after.tasks.insert(4, first[0].task().unwrap().clone());
    assert_eq!(claim(&after, 2, 10).unwrap()[0].task().unwrap().id, 5, "手上有活也照样能领下一条");
    after.tasks.get_mut(&5).unwrap().state = TaskState::Running;
    assert!(claim(&after, 2, 10).is_none());
    assert!(claim(&s, 1, 10).is_none(), "没有派给它的任务");
}

#[test]
fn a_parent_cannot_finish_over_unfinished_children() {
    let mut s = Snapshot::default();
    s.tasks.insert(5, task(5, None, Some(1), Some(2), TaskState::Running));
    s.tasks.insert(6, task(6, Some(5), Some(2), Some(3), TaskState::Running));
    let e = report(&s, 5, 2, TaskState::Done, None, None, 1).unwrap_err();
    assert_eq!(e.rpc().kind, "children_pending");
    assert!(e.rpc().message.contains("j6"));
    s.tasks.get_mut(&6).unwrap().state = TaskState::Done;
    assert!(report(&s, 5, 2, TaskState::Done, None, Some("做完了".into()), 1).is_ok());
}

#[test]
fn only_the_holder_reports_and_only_sensible_states() {
    let mut s = Snapshot::default();
    s.tasks.insert(1, task(1, None, Some(1), Some(2), TaskState::Running));
    assert_eq!(report(&s, 1, 3, TaskState::Done, None, None, 1).unwrap_err().rpc().kind, "not_found");
    assert!(matches!(report(&s, 1, 2, TaskState::Ready, None, None, 1), Err(Error::InvalidParams(_))));
    let changes = report(&s, 1, 2, TaskState::Blocked, Some("缺文档".into()), None, 2).unwrap();
    assert!(changes.iter().any(|c| matches!(c, Change::Note(n) if n.author_id == Some(2) && n.text == "缺文档")), "阻塞时的问题记成附注");
    s.tasks.get_mut(&1).unwrap().state = TaskState::Done;
    assert_eq!(report(&s, 1, 2, TaskState::Failed, None, None, 1).unwrap_err().rpc().kind, "not_open", "结束了就不能再申报");
}

#[test]
fn finishing_a_task_settles_its_successors_and_its_containers() {
    let mut s = Snapshot::default();
    s.tasks.insert(0, task(0, None, Some(1), None, TaskState::Running));
    s.tasks.insert(1, task(1, Some(0), Some(1), Some(2), TaskState::Running));
    s.tasks.insert(2, task(2, Some(0), Some(1), Some(2), TaskState::Done));
    let mut j3 = task(3, None, Some(1), None, TaskState::Waiting);
    j3.after_ids = vec![1];
    s.tasks.insert(3, j3);
    assert!(!settle(&s, &[1], 20).iter().any(|c| c.task().is_some()), "什么都没变就不产生变更");
    let mut done = s.clone();
    done.tasks.get_mut(&1).unwrap().state = TaskState::Done;
    let changes = settle(&done, &[1], 20);
    let state_of = |id: Id| changes.iter().find_map(|c| c.task().filter(|t| t.id == id).map(|t| t.state));
    assert_eq!(state_of(3), Some(TaskState::Ready), "最后一个前置完成，后继变可派");
    assert_eq!(state_of(0), Some(TaskState::Done), "全部子任务完成，容器完成");
}

#[test]
fn a_container_is_running_while_children_are_open_and_fails_if_one_did_not_succeed() {
    let mut s = Snapshot::default();
    s.tasks.insert(0, task(0, None, Some(1), None, TaskState::Running));
    s.tasks.insert(1, task(1, Some(0), Some(1), Some(2), TaskState::Queued));
    s.tasks.insert(2, task(2, Some(0), Some(1), None, TaskState::Running));
    let container = |cs: &[Change]| cs.iter().find_map(|c| c.task().filter(|t| t.id == 0).map(|t| t.state));
    assert_eq!(container(&settle(&s, &[2], 1)), None, "还有没结束的子任务，容器本来就是进行中");
    s.tasks.get_mut(&1).unwrap().state = TaskState::Done;
    s.tasks.get_mut(&2).unwrap().state = TaskState::Failed;
    assert_eq!(container(&settle(&s, &[1, 2], 2)), Some(TaskState::Failed));
    s.tasks.get_mut(&2).unwrap().state = TaskState::Done;
    assert_eq!(container(&settle(&s, &[2], 3)), Some(TaskState::Done));
    assert_eq!(settle(&s, &[], 4).len(), 0);
}

#[test]
fn a_lost_instance_loses_the_tasks_it_holds_and_nothing_else() {
    let mut s = Snapshot::default();
    s.agents.insert(2, agent(2, AgentOrigin::Created, Some(1), None));
    s.tasks.insert(1, task(1, None, Some(1), Some(2), TaskState::Blocked));
    s.tasks.insert(4, task(4, None, Some(2), None, TaskState::Ready));
    let changes = instance_gone(&s, 2, "exited", 5);
    let lost = changes.iter().find_map(|c| c.task()).unwrap();
    assert_eq!((lost.id, lost.state, lost.ended_time), (1, TaskState::Lost, Some(5)));
    assert!(matches!(changes.iter().find(|c| c.agent().is_some()).unwrap(),
        Change::Agent(a) if a.state == AgentState::Gone && a.gone_reason.as_deref() == Some("exited")));
    assert!(!changes.iter().any(|c| c.task().is_some_and(|t| t.id == 4)), "它创建的任务不动");
}

#[test]
fn cancel_only_reaches_unclaimed_tasks_and_cascades() {
    let mut s = Snapshot::default();
    s.agents.insert(1, agent(1, AgentOrigin::Joined, None, None));
    for (id, parent, st) in [(0, None, TaskState::Running), (1, Some(0), TaskState::Ready), (2, Some(0), TaskState::Queued), (3, Some(0), TaskState::Running)] {
        s.tasks.insert(id, task(id, parent, Some(1), None, st));
    }
    assert_eq!(cancel(&s, 0, Caller(Some(1)), 1).unwrap_err().rpc().kind, "has_running_children");
    s.tasks.get_mut(&3).unwrap().state = TaskState::Done;
    let changes = cancel(&s, 0, Caller(Some(1)), 1).unwrap();
    let cancelled = |id: Id| changes.iter().any(|c| c.task().is_some_and(|t| t.id == id && t.state == TaskState::Cancelled));
    assert!(cancelled(0) && cancelled(1) && cancelled(2));
    assert!(!cancelled(3), "已经结束的不动");
    s.tasks.insert(9, task(9, None, Some(1), Some(2), TaskState::Running));
    assert_eq!(cancel(&s, 9, Caller(Some(1)), 1).unwrap_err().rpc().kind, "held", "进行中的要先停实例");
    assert_eq!(cancel(&s, 9, Caller(Some(3)), 1).unwrap_err().rpc().kind, "not_found", "外人看不到");
    assert!(cancel(&s, 9, Caller(None), 1).is_err(), "操作者也不能取消进行中的");
}

#[test]
fn notes_come_from_the_holder_the_manager_or_the_superior() {
    let mut s = Snapshot::default();
    for id in 1..=3 { s.agents.insert(id, agent(id, AgentOrigin::Joined, None, None)); }
    s.tasks.insert(1, task(1, None, Some(1), Some(2), TaskState::Blocked));
    assert!(note(&s, 1, Caller(Some(2)), "卡在哪", 1).is_ok());
    assert!(note(&s, 1, Caller(Some(1)), "这样办", 1).is_ok(), "被领取之后上级仍能写");
    assert_eq!(note(&s, 1, Caller(Some(3)), "多嘴", 1).unwrap_err().rpc().kind, "not_found");
}

#[test]
fn one_notice_at_a_time_and_results_are_collected_by_the_superior() {
    let mut s = Snapshot::default();
    s.tasks.insert(7, task(7, None, Some(1), Some(2), TaskState::Queued));
    s.tasks.insert(6, task(6, None, Some(1), Some(2), TaskState::Queued));
    assert_eq!(next_delivery(&s, 2), Some(6), "先送编号最小的");
    let delivered = delivery_result(&s, 6, None, 10).task().unwrap().clone();
    assert_eq!(delivered.delivered_time, Some(10));
    s.tasks.insert(6, delivered);
    assert_eq!(next_delivery(&s, 2), None, "队头还没被领，不送下一条");
    s.tasks.get_mut(&6).unwrap().state = TaskState::Running;
    assert_eq!(next_delivery(&s, 2), None, "手上有活");
    s.tasks.get_mut(&6).unwrap().state = TaskState::Done;
    assert_eq!(next_delivery(&s, 2), Some(7));
    let failed = delivery_result(&s, 7, Some("blocked"), 11).task().unwrap().clone();
    assert_eq!((failed.delivery_error.as_deref(), failed.delivered_time), (Some("blocked"), None), "送不过去不算送达");
    s.tasks.insert(7, failed);
    assert_eq!(next_delivery(&s, 2), None, "送不过去的等主控重新派发");

    let mut j5 = task(5, None, Some(1), None, TaskState::Done);
    j5.ended_time = Some(5);
    s.tasks.insert(5, j5.clone());
    assert!(collect(&s, 5, Caller(None), 9).is_none(), "操作者不取走");
    assert!(collect(&s, 5, Caller(Some(2)), 9).is_none(), "不是上级，不取走");
    assert!(collect(&s, 5, Caller(Some(1)), 9).is_some());
    j5.collected_time = Some(8);
    s.tasks.insert(5, j5);
    assert!(collect(&s, 5, Caller(Some(1)), 9).is_none(), "取过就不再取");
}
```

- [ ] **Step 2: 运行，确认失败**

Run: `cargo test -p task_bus flow::`
Expected: 编译失败。

- [ ] **Step 3: 实现 `flow.rs`**

规则照设计第 6、7、9 节。要点：

- 每个改任务的变更都带一条 `Event`：`from_state` 是改之前，`to_state` 是改之后，`actor_id` 是 `by` 的 Agent，操作者为空。
- `dispatch`：经手人才能派；目标要在派的人的范围内，而且活着、不是拉起中。允许的起点是 `ready`、`failed`、`lost`、`cancelled`，以及没有持有者的容器。重派时 `attempt` 加一，上一次的结果写进事件的 `detail`，然后清空 `result`、`ended_time`、`collected_time`、`delivered_time`、`delivery_error`。
- `claim`：领取派给这个 Agent 的、编号最小的排队中任务，转进行中。手上有活不影响。
- `report`：只有持有者；目标状态只有 `running`、`blocked`、`done`、`failed`。任务已经结束，回 `not_open`。`blocked` 时把 `note` 作为它的问题写一条附注。父任务申报 `done` 之前子任务必须全部结束。
- `settle`：对种子任务的后继和祖先反复推导，直到不再有变化。前置全部完成的 `waiting` 变 `ready`。没有持有者的容器照设计第 7 节推导：有子任务没结束是 `running`，全部结束且全部完成是 `done`，否则 `failed`；自己的前置没完成时保持 `waiting`；一条子任务都没有时不动。
- `cancel`：经手人和操作者；只能取消 `waiting`、`ready`、`queued` 和没有持有者的容器；后代里进行中或阻塞的，拒绝。任务被别人持有而调用方不是经手人，回 `held`。
- `note`：经手人、持有者、上级、操作者。
- `next_delivery`：实例不忙时，看派给它的编号最小的排队中任务；它没送达过、也没有送不过去的记录，才送。

- [ ] **Step 4: 运行，确认通过**

Run: `cargo test -p task_bus flow::`
Expected: PASS，13 个测试。

- [ ] **Step 5: 提交**

```bash
git add crates/task_bus/src/runtime
git commit -m "feat(flow): 任务的流转规则"
```

---

### Task 7: 插件协议、宿主、协议文档

**Files:**
- Create: `crates/task_bus/src/plugin_proto.rs`
- Create: `crates/task_bus/src/plugin.rs`
- Create: `docs/references/plugin-protocol.md`
- Modify: `crates/task_bus/src/lib.rs`
- Test: `plugin_proto.rs`、`plugin.rs`

**Interfaces:**
- Consumes: 任务 2 的 `Error`、`Kind`，任务 3 的 `Config`。
- Produces:
  - `plugin_proto`：`pub const PROTOCOL: u32 = 1;`
  - `pub struct Request { id: u64, method: String, params: Value }`、`pub struct Reply { id: u64, ok: Option<Value>, error: Option<PluginError> }`、`pub struct Notification { method: String, params: Value }`、`pub enum Wire { Request(Request), Reply(Reply), Notification(Notification) }`
  - `pub fn encode<T: Serialize>(value: &T) -> Result<String, Error>`、`pub fn decode_line(line: &str) -> Result<Wire, Error>`
  - `pub struct PluginError { kind: String, message: String, hint: String }`
  - 各消息的参数和结果结构：`HelloParams { protocol, bus, plugin, root, config }`、`HelloOk { protocol, plugin, version, detect: Detect }`、`Detect { id_env: String, env: Vec<String> }`、`IdentifyParams { env: BTreeMap<String, String> }`、`IdentifyOk { runtime_id, name, cwd, extra: Value }`、`StartParams { instance, kind, name, cwd, env }`、`StartOk { runtime_id }`、`DeliverParams { instance, runtime_id, text }`、`StopParams { instance, runtime_id }`、`ProbeParams { instances: Vec<ProbeItem { instance, runtime_id: Option<String> }> }`、`ProbeOk { alive: Vec<Alive { instance, runtime_id }>, gone: Vec<String> }`、`RegisterParams { kinds: Vec<Kind> }`、`GoneParams { instance, reason }`
  - `plugin`：`pub enum PluginState { Starting, Ready, Down, Unavailable }`，`label() -> &'static str` 给出 `starting`、`ready`、`down`、`unavailable`
  - `pub enum Incoming { Register { plugin: String, kinds: Vec<Kind> }, Gone { plugin: String, instance: String, reason: String }, Exited { plugin: String } }`
  - `pub struct Host`，`Host::start(config: &Config, root: &Path, log_dir: &Path) -> (Host, UnboundedReceiver<Incoming>)`
  - `Host::identity_vars(&self) -> Vec<(String, Detect)>`、`Host::state(&self, plugin: &str) -> PluginState`、`Host::kinds(&self, plugin: &str) -> Vec<Kind>`、`async fn Host::call(&self, plugin: &str, method: &str, params: Value) -> Result<Value, Error>`
  - 测试辅助，放在 `plugin.rs` 的 `#[cfg(test)]` 里：`pub(crate) async fn pair() -> (ConnHandle, DuplexStream, UnboundedReceiver<Incoming>)`，`ConnHandle::call(&self, method: &str, params: Value) -> Result<Value, Error>`
  - 握手超时 10 秒；调用超时 120 秒，测试里可以用环境变量 `BUS_PLUGIN_TIMEOUT_MS` 改小

- [ ] **Step 1: 写协议文档**

`docs/references/plugin-protocol.md`：总线怎么拉起插件、怎么握手，然后七条消息各一小节，每节有字段说明和一个 ```` ```json ```` 代码块。代码块里每行是一条完整消息，内容照设计第 10.2、10.3 节的示例。

- [ ] **Step 2: 写失败的测试**

`plugin_proto.rs`：

```rust
#[test]
fn every_example_in_the_protocol_document_parses() {
    let doc = include_str!("../../../docs/references/plugin-protocol.md");
    let mut requests = BTreeSet::new();
    for line in doc.lines().filter(|l| l.starts_with('{')) {
        match decode_line(line).unwrap_or_else(|e| panic!("{line}: {e}")) {
            Wire::Request(r) => {
                let p = r.params;
                match r.method.as_str() {
                    "hello" => { serde_json::from_value::<HelloParams>(p).unwrap(); }
                    "identify" => { serde_json::from_value::<IdentifyParams>(p).unwrap(); }
                    "start" => { serde_json::from_value::<StartParams>(p).unwrap(); }
                    "deliver" => { serde_json::from_value::<DeliverParams>(p).unwrap(); }
                    "stop" => { serde_json::from_value::<StopParams>(p).unwrap(); }
                    "probe" => { serde_json::from_value::<ProbeParams>(p).unwrap(); }
                    other => panic!("文档里出现了未定义的请求 {other}"),
                }
                requests.insert(r.method);
            }
            Wire::Reply(r) => assert!(r.ok.is_some() != r.error.is_some(), "回复要么 ok 要么 error：{line}"),
            Wire::Notification(n) => assert!(matches!(n.method.as_str(), "register" | "gone"), "{line}"),
        }
    }
    let want: BTreeSet<String> = ["hello", "identify", "start", "deliver", "stop", "probe"].map(String::from).into();
    assert_eq!(requests, want, "六种请求都要有示例");
}
```

`plugin.rs`：

```rust
async fn echo_plugin(side: DuplexStream) {
    let (read, mut write) = side.into_split();
    let mut lines = tokio::io::BufReader::new(read).lines();
    while let Some(line) = lines.next_line().await.unwrap() {
        let req: Request = serde_json::from_str(&line).unwrap();
        if req.method == "slow" { tokio::time::sleep(Duration::from_millis(30)).await; }
        let reply = Reply { id: req.id, ok: Some(json!({"echo": req.method})), error: None };
        write.write_all(format!("{}\n", serde_json::to_string(&reply).unwrap()).as_bytes()).await.unwrap();
    }
}

#[tokio::test]
async fn a_request_gets_the_reply_with_its_own_id_even_out_of_order() {
    let (bus, side, _incoming) = pair();
    tokio::spawn(echo_plugin(side));
    let (slow, fast) = tokio::join!(bus.call("slow", json!({})), bus.call("fast", json!({})));
    assert_eq!((slow.unwrap(), fast.unwrap()), (json!({"echo":"slow"}), json!({"echo":"fast"})));
}

#[tokio::test(start_paused = true)]
async fn a_plugin_that_never_answers_makes_the_call_unavailable() {
    let (bus, _side, _incoming) = pair();
    assert!(matches!(bus.call("slow", json!({})).await, Err(Error::Unavailable(_))));
}

#[tokio::test]
async fn notifications_reach_the_host_and_a_closed_stream_fails_the_call() {
    let (bus, side, mut incoming) = pair();
    tokio::spawn(async move {
        let (read, mut write) = side.into_split();
        let n = encode(&Notification { method: "gone".into(), params: json!({"instance":"r2","reason":"exited"}) }).unwrap();
        write.write_all(format!("{n}\n").as_bytes()).await.unwrap();
        let _ = tokio::io::BufReader::new(read).lines().next_line().await;  // 读完一条就关掉，相当于插件崩了
    });
    assert!(matches!(incoming.recv().await, Some(Incoming::Gone { instance, reason, .. }) if instance == "r2" && reason == "exited"));
    assert!(matches!(bus.call("hello", json!({})).await, Err(Error::Unavailable(_))));
}

#[test]
fn an_unknown_reply_or_a_broken_line_does_not_panic() {
    assert!(decode_line("not json").is_err());
    assert!(decode_line(r#"{"id":42,"ok":{}}"#).is_ok(), "不认识的 id 只是找不到等待的人");
}
```

- [ ] **Step 3: 运行，确认失败**

Run: `cargo test -p task_bus plugin`
Expected: 编译失败。

- [ ] **Step 4: 实现 `plugin_proto.rs` 和 `plugin.rs`**

`plugin_proto` 只做类型和一行一条 JSON 的编解码。

`plugin.rs` 分两层：

- `Conn`：一条双向字节流上的请求和回复。写由单独的任务做，读由单独的任务做；没完成的请求按 `id` 挂在表上，回复到了就唤醒对应的调用；通知交给一个通道。`Conn` 不知道进程，测试用 `tokio::io::duplex` 接一个假插件。回复的 `id` 找不到等待的人、或者同一 `id` 回了两次，记一条日志就丢掉。
- `Host`：按配置拉起每个插件，握手，收 `register`。握手里的 `config` 是 `PluginConfig::settings_json()`。进程退出时发 `Exited`。拉起或握手超过 10 秒，或者协议版本不是 1，标成 `Unavailable`，不重启。

重启和退避在任务 15 里连同对账一起做，那时才有需要的测试手段。

- [ ] **Step 5: 运行，确认通过**

Run: `cargo test -p task_bus plugin`
Expected: PASS。

- [ ] **Step 6: 提交**

```bash
git add crates/task_bus/src docs/references/plugin-protocol.md
git commit -m "feat(plugin): 插件协议、宿主和协议文档"
```

---

### Task 8: 常驻进程、客户端、握手

**Files:**
- Create: `crates/task_bus/src/api.rs`
- Create: `crates/task_bus/src/api/types.rs`
- Create: `crates/task_bus/src/server.rs`
- Create: `crates/task_bus/src/client.rs`
- Modify: `crates/task_bus/src/cli.rs`、`src/lib.rs`、`Cargo.toml`（加 `tracing`、`tracing-subscriber`、`tracing-appender`）
- Create: `crates/task_bus/tests/common/mod.rs`
- Create: `crates/task_bus/tests/fake_plugin.rs`
- Create: `crates/task_bus/tests/e2e.rs`
- Modify: `crates/task_bus/Cargo.toml`：加 `[[test]] name = "fake_plugin" harness = false`

**Interfaces:**
- Consumes: 任务 1–7。
- Produces:
  - `api::types`：`pub struct CallerEnv { #[serde(default)] pub caller: BTreeMap<String, String> }`，clap 和 schema 里都跳过；每个参数结构用 `#[serde(flatten)]` 和 `#[command(flatten)]` 嵌它
  - `pub struct HelloResult { protocol: u32, version: String, identity_env: Vec<String>, methods: Vec<String> }`
  - `pub struct StatusResult { pid: u32, uptime_ms: u64, version: String, plugins: Vec<PluginStatus { name: String, state: String }> }`
  - `pub struct Call<'a> { pub paths: &'a Paths, pub config: &'a Config, pub plugins: &'a Host }`，`api::dispatch(&call, method, params)`、`pub fn api::openrpc() -> Value`
  - `pub fn server::serve() -> std::io::Result<()>`，`pub fn server::fail_startup(root: &Path, err: &RpcError)`：把启动失败的原因写成 `run/start-error.json`
  - `pub fn client::hello(paths: &Paths) -> Result<HelloResult, RpcError>`（会自动拉起常驻进程）
  - `pub fn client::call(paths: &Paths, method: &str, params: Value) -> Result<Value, RpcError>`：先握手，再带着调用方的环境变量发请求
  - 测试夹具 `tests/common/mod.rs`：
    - `pub struct Session { … }`
    - `Session::new() -> Session`：临时根目录；运行 `bus` 时的环境只有 `PATH`、`HOME`、`TASK_BUS_HOME`、`FAKE_PLUGIN_DIR`
    - `config(&self, mode: &str)`：写 `config.toml`，`[plugin.fake]` 的 `command` 是假插件加 `--fake-plugin <mode>`
    - `bus(&self, args: &[&str]) -> Output`、`bus_in(&self, args: &[&str], stdin: &[u8]) -> Output`
    - `json(&self, args: &[&str]) -> Value`：断言成功，解析标准输出
    - `err(&self, args: &[&str]) -> (i32, Value)`：断言失败，返回退出码和 `error` 对象
    - `as_terminal(&mut self, id: Option<&str>)`：设或清 `HC_TERMINAL_ID`
    - `set_env(&mut self, key: &str, value: &str)`
    - `root(&self) -> &Path`、`paths(&self) -> Paths`、`fake_dir(&self) -> PathBuf`
    - `read(&self, name: &str) -> String`：读 `FAKE_PLUGIN_DIR` 下的文件，不存在当空串
    - `impl Drop for Session`：运行 `bus server stop`（忽略结果），等 socket 消失，最多 5 秒，然后删根目录
    - `pub fn fake_plugin_exe() -> PathBuf`：在 `current_exe()` 的目录里找名字以 `fake_plugin-` 开头的文件
    - `pub fn wait_until(what: &str, ok: impl FnMut() -> bool)`：最多等 10 秒，超时就带 `what` 失败

- [ ] **Step 1: 写假插件**

`tests/fake_plugin.rs` 是 `harness = false` 的测试目标，有自己的 `main`。不带 `--fake-plugin <模式>` 时立刻返回 0。带上时按协议工作，状态都放在环境变量 `FAKE_PLUGIN_DIR` 指的目录里。本任务只需要 `ok` 模式：

- 握手：回 `protocol: 1`，`detect: { "id_env": "HC_TERMINAL_ID", "env": [] }`。
- 登记：`kinds: [{ "name": "echo", "summary": "假 Agent", "command": [] }]`。
- `identify`：`env` 里的 `HC_TERMINAL_ID` 出现在 `$FAKE_PLUGIN_DIR/agents` 文件里才认领，回 `runtime_id`、`name: ""`、`cwd: "/repo"`；否则回 `{"none": true}`。
- `start`：回 `runtime_id: "t<实例编号去掉 r 的数字>"`，并把运行时 ID 追加到 `$FAKE_PLUGIN_DIR/started`。
- `deliver`：把 `{"instance": …, "text": …}` 追加到 `$FAKE_PLUGIN_DIR/delivered.jsonl`，回 `{}`。
- `stop`：把实例编号追加到 `$FAKE_PLUGIN_DIR/stopped`，回 `{}`。
- `probe`：在 `started` 里、不在 `stopped` 里的算活着。

- [ ] **Step 2: 写测试夹具和失败的测试**

`tests/e2e.rs`：

```rust
mod common;
use common::*;
use serde_json::{json, Value};

#[test]
fn the_first_command_starts_the_daemon_and_stop_ends_it() {
    let s = Session::new();
    s.config("ok");
    let first = s.json(&["server", "status"]);
    let second = s.json(&["server", "status"]);
    assert_eq!(first["pid"], second["pid"]);
    assert_eq!(first["plugins"], json!([{"name": "fake", "state": "ready"}]));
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
```

- [ ] **Step 3: 运行，确认失败**

Run: `cargo test --workspace --test e2e`
Expected: FAIL，`bus server status` 不是认识的命令。

- [ ] **Step 4: 实现**

`client::call`：连接 socket；连不上就加锁检查，拉起常驻进程，再等 socket，最多 15 秒。等待的时候如果发现锁已经能拿到，说明常驻进程起来了又退了，这时读 `run/start-error.json`，把里面的错误原样报给用户，不再干等 15 秒。连上之后发 `hello`，读回复，把 `identity_env` 里的变量从自己的环境里读出来（没有的跳过），连同请求的参数一起放进 `params.caller` 发出去，再读回复。连接被对端关掉时回 `unavailable`，提示「常驻进程在这次调用中途停了，重试一次」。

`server::serve`：建目录；打开账本和配置，任何一步失败都调 `fail_startup` 再退出；拿锁，拿不到就直接返回；绑定 socket；初始化日志（`tracing_appender::rolling::never` 加 `non_blocking`，守卫留在 `serve` 里）；起插件宿主；进入接收循环。每个连接的第一条消息必须是 `hello`，之后逐条处理。收到 `server.stop` 后回完答复再退出。

`server status` 会自动拉起常驻进程；`server stop` 不会，没有常驻进程时它直接成功。

方法表本任务只有 `hello`、`server.status`、`server.stop`、`rpc.discover`。

`cli.rs`：`Cli { json: bool, cmd: Option<Cmd> }`，`Cmd::Server { status | stop }`、`Cmd::Schema`、隐藏的 `Cmd::Serve`。管道里或者带 `--json` 输出 JSON，否则输出一行文字。

- [ ] **Step 5: 运行，确认通过**

Run: `cargo test --workspace`
Expected: PASS。

- [ ] **Step 6: 提交**

```bash
git add crates/task_bus Cargo.lock
git commit -m "feat(server): 常驻进程、客户端和握手"
```

---

### Task 9: 命令行外壳、接口文档、手册

**Files:**
- Create: `crates/task_bus/src/cli/output.rs`
- Create: `crates/task_bus/src/SKILL.md`
- Create: `crates/task_bus/schema/bus.openrpc.json`
- Modify: `crates/task_bus/src/cli.rs`、`tests/e2e.rs`

**Interfaces:**
- Consumes: 任务 8。
- Produces:
  - `pub fn cli::COMMANDS: &[(&str, &str)]`：命令到方法，比如 `("server status", "server.status")`
  - `pub fn cli::command_names() -> Vec<String>`：`COMMANDS` 里的命令名
  - `pub struct Out { pub json: Value, pub human: String }`、`pub fn output::print(out: &Out, json: bool)`、`pub fn output::fail(err: &RpcError, json: bool) -> i32`
  - 更新接口文档的开关：环境变量 `BUS_UPDATE_SCHEMA=1`

- [ ] **Step 1: 写失败的测试**

`src/cli.rs`：

```rust
#[test]
fn every_command_calls_a_method_that_exists() {
    for (cmd, method) in COMMANDS { assert!(api::METHOD_NAMES.contains(method), "{cmd} 调用的 {method} 不存在"); }
}

#[test]
fn the_manual_names_every_command() {
    let skill = include_str!("SKILL.md");
    for name in command_names() { assert!(skill.contains(&format!("bus {name}")), "手册里没有 bus {name}"); }
}
```

`tests/e2e.rs`：

```rust
#[test]
fn usage_errors_are_json_on_stderr_with_exit_code_2() {
    let s = Session::new();
    s.config("ok");
    let out = s.bus(&["server", "bogus"]);
    assert_eq!(out.status.code(), Some(2));
    let err: Value = serde_json::from_slice(&out.stderr).unwrap();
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
    assert_eq!(live, serde_json::from_slice::<Value>(&std::fs::read(path).unwrap()).unwrap(),
        "接口变了：跑 BUS_UPDATE_SCHEMA=1 cargo test --workspace 更新签出来的文件");
}

#[test]
fn the_skill_flag_prints_the_manual_without_starting_anything() {
    let s = Session::new();
    let out = s.bus(&["--skill"]);
    assert!(String::from_utf8_lossy(&out.stdout).starts_with("# bus"));
    assert!(!s.root().join("home/run/bus.sock").exists());
}
```

- [ ] **Step 2: 运行，确认失败**

Run: `cargo test --workspace`
Expected: FAIL。

- [ ] **Step 3: 实现**

`cli/output.rs`：表格和一行文字的输出。`fail` 按设计第 8 节输出 `{"error":{"kind","message","hint"}}`，退出码用 `RpcError::exit_code`。clap 的解析错误在管道里也转成这种形状，`kind` 是 `usage`。

`SKILL.md` 是给 Agent 的手册，照设计第 8 节：主控怎么建任务、派发、等结果，执行 Agent 怎么领取和申报，每条命令一段。标题是 `# bus`。本任务先写 `bus server status` 和 `bus server stop` 两段，后面每加一组命令补一段。

`schema/bus.openrpc.json`：跑 `BUS_UPDATE_SCHEMA=1 cargo test --workspace` 生成后提交。

- [ ] **Step 4: 运行，确认通过**

Run: `cargo test --workspace`
Expected: PASS。

- [ ] **Step 5: 提交**

```bash
git add crates/task_bus
git commit -m "feat(cli): 命令行外壳、接口文档和手册"
```

---

### Task 10: 认人，建 Agent

**Files:**
- Modify: `crates/task_bus/src/runtime.rs`（加 `Core` 和 `identify`）
- Create: `crates/task_bus/src/view.rs`
- Modify: `crates/task_bus/src/api.rs`、`api/types.rs`、`cli.rs`、`SKILL.md`、`server.rs`
- Modify: `crates/task_bus/tests/fake_plugin.rs`（其余模式）、`tests/common/mod.rs`、`tests/e2e.rs`

**Interfaces:**
- Consumes: 任务 7 的 `Host`，任务 8 的 `Call`，任务 5 的 `rules`。
- Produces:
  - `pub struct Core { pub store: Store, pub paths: Paths, pub config: Config, pub started: Instant, /* 写锁、唤醒、送达登记 */ }`
  - `pub async fn Core::open(paths: &Paths, config: &Config) -> Result<Arc<Core>, Error>`
  - `pub async fn Core::identify(&self, caller_env: &BTreeMap<String, String>) -> Result<Caller, Error>`
  - `pub async fn Core::agent_create(&self, by: Caller, p: &AgentCreateParams) -> Result<AgentView, Error>`
  - `pub async fn Core::agent_list(&self, by: Caller) -> Result<Vec<AgentView>, Error>`
  - `pub async fn Core::agent_kinds(&self, by: Caller) -> Result<Vec<KindView>, Error>`
  - `pub async fn Core::agent_stop(&self, by: Caller, id: Id) -> Result<AgentView, Error>`
  - `pub async fn Core::agent_claim(&self, by: Caller, id: Id) -> Result<AgentView, Error>`
  - `pub fn view::agent(a: &Agent, s: &Snapshot) -> AgentView`，`pub fn view::task(t: &Task) -> TaskView`（`view.rs`，只有转换，没有逻辑）
  - `AgentCreateParams { kind: String, #[arg(long)] cwd: String, #[arg(long)] name: Option<String>, #[arg(long)] plugin: Option<String> }`
  - `pub struct AgentView { id: String, name: String, runtime: String, runtime_id: Option<String>, state: String, origin: String, owner: Option<String>, under_task: Option<String>, cwd: String, extra: Value, busy: bool }`
  - `pub struct KindView { name: String, runtime: String, summary: String, command: Vec<String> }`
  - API 新增：`agent.create`、`agent.list`、`agent.kinds`、`agent.stop`、`agent.claim`
  - 测试辅助：`pub fn master_and_worker(s: &mut Session, mode: &str) -> (String, String)`：写好配置，把 `t1` 和 `t2` 写进名单，以 `t1` 的身份运行 `bus agent create echo --cwd /repo --name worker`，返回它的编号和运行时 ID（`"r2"`、`"t2"`）；之后 `s` 的身份留在 `t1`

- [ ] **Step 1: 给假插件加模式**

- `bad-version`：握手回 `protocol: 99`。
- `fail-start`：`start` 回 `error { kind: "spawn_failed", message: "起不来", hint: "" }`。

- [ ] **Step 2: 写失败的测试**

```rust
#[test]
fn a_terminal_the_plugin_claims_is_recorded_once_as_a_joined_agent() {
    let mut s = Session::new();
    s.config("ok");
    std::fs::write(s.fake_dir().join("agents"), "t1\n").unwrap();
    s.as_terminal(Some("t1"));
    assert_eq!(s.json(&["agent", "ls", "--json"]), json!([{"id":"r1","name":"","runtime":"fake","runtime_id":"t1",
        "state":"idle","origin":"joined","owner":null,"under_task":null,"cwd":"/repo","extra":{},"busy":false}]));
    std::fs::write(s.fake_dir().join("agents"), "t1\nt9\n").unwrap();
    s.as_terminal(Some("t9"));
    assert_eq!(s.json(&["agent", "ls", "--json"])[0]["id"], "r2", "换一个终端是另一条记录");
}

#[test]
fn a_caller_no_plugin_claims_is_the_operator() {
    let mut s = Session::new();
    master_and_worker(&mut s, "ok");
    s.as_terminal(None);
    assert_eq!(s.json(&["agent", "ls", "--json"]).as_array().unwrap().len(), 2, "没有变量的调用方看得到整本账");
    s.as_terminal(Some("t7"));
    assert_eq!(s.json(&["agent", "ls", "--json"]).as_array().unwrap().len(), 2, "不在名单里的终端是操作者");
    s.as_terminal(Some("t2"));
    assert_eq!(s.json(&["agent", "ls", "--json"]).as_array().unwrap().len(), 1, "执行者只看得到自己");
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
    assert_eq!((a["runtime_id"].as_str().unwrap(), a["origin"].as_str().unwrap(), a["owner"].as_str().unwrap()),
               ("t2", "created", "r1"));
    assert_eq!(s.read("started"), "t2\n");
}

#[test]
fn cwd_is_required_and_an_unknown_kind_is_not_found() {
    let mut s = Session::new();
    s.config("ok");
    std::fs::write(s.fake_dir().join("agents"), "t1\n").unwrap();
    s.as_terminal(Some("t1"));
    assert_eq!(s.err(&["agent", "create", "echo", "--name", "x"]).0, 2);
    assert_eq!(s.err(&["agent", "create", "nope", "--cwd", "/repo"]).1["kind"], "not_found");
    assert_eq!(s.json(&["agent", "kinds"]), json!([{"name":"echo","runtime":"fake","summary":"假 Agent","command":[]}]));
}

#[test]
fn a_failed_launch_leaves_a_gone_record_and_returns_the_plugin_error() {
    let mut s = Session::new();
    s.config("fail-start");
    std::fs::write(s.fake_dir().join("agents"), "t1\n").unwrap();
    s.as_terminal(Some("t1"));
    assert_eq!(s.err(&["agent", "create", "echo", "--cwd", "/repo"]).1["kind"], "spawn_failed");
    let all = s.json(&["agent", "ls", "--json"]);
    assert_eq!(all.as_array().unwrap().last().unwrap()["state"], "gone");
}

#[test]
fn stopping_an_agent_tells_the_plugin() {
    let mut s = Session::new();
    let (r2, _) = master_and_worker(&mut s, "ok");
    assert_eq!(s.json(&["agent", "stop", &r2])["state"], "gone");
    assert!(s.read("stopped").contains(&r2));
    assert_eq!(s.err(&["agent", "stop", &r2]).1["kind"], "gone", "不在的不能再停");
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
    assert_eq!(s.err(&["agent", "claim", "r2"]).1["kind"], "not_claimable", "名下有东西的不能认领别的");
    s.as_terminal(Some("t1"));
    assert_eq!(s.json(&["agent", "ls", "--json"])[0]["origin"], "joined", "旧终端成了新来的");
}
```

- [ ] **Step 3: 运行，确认失败**

Run: `cargo test --workspace --test e2e`
Expected: FAIL，`agent` 不是认识的子命令。

- [ ] **Step 4: 实现认人和建 Agent**

`Core::identify` 照设计第 5.2 节：

1. 对每个插件，看调用方环境里有没有它声明的 ID 变量。没有就跳过。有，而插件不是 `ready`，回 `Unavailable`。
2. 拿「运行时标识、运行时里的 ID」对账本，对上一条活着的记录就是它。
3. 对不上，调 `identify`，把这个插件声明过的变量的值交给它。它认领，就插一条 `joined` 的记录，`cwd`、`name`、`extra` 用它报的。它回的 `runtime_id` 必须等于环境里那个值，不等就当插件出了错，回 `Internal`。
4. 两个插件都认领，回 `Conflict`，`kind` 是 `ambiguous_runtime`。没有插件认领，调用方是操作者。

`Core::agent_create` 照设计第 8 节：解析种类，先在调用方所在运行时的插件里找，找不到而别的插件有且只有一个同名的就用它；都找不到回 `not_found`。先插一条 `starting` 的记录并提交，`under_task_id` 取调用方手里的任务；再调 `start`；回来再记运行时 ID、转 `idle`。`start` 失败，记录标成 `gone`，`gone_reason` 记原因，错误原样回给调用方。

`Core::agent_claim` 照设计第 6 节：把 `id` 的映射换成调用方现在的。调用方已经对应一条名下有东西的记录，回 `not_claimable`；对应着一条空记录，那条空记录删掉。

- [ ] **Step 5: 运行，确认通过**

Run: `cargo test --workspace --test e2e`
Expected: PASS。

- [ ] **Step 6: 更新文档并提交**

跑 `BUS_UPDATE_SCHEMA=1 cargo test --workspace` 更新 `schema/bus.openrpc.json`。在 `SKILL.md` 里补上 `bus agent create`、`bus agent ls`、`bus agent kinds`、`bus agent stop`、`bus agent claim`。

```bash
git add crates/task_bus
git commit -m "feat(runtime): 认人、建 Agent、停止和认领"
```

---

### Task 11: 建任务、派发、送达、列表、详情

**Files:**
- Create: `crates/task_bus/src/notice.rs`
- Modify: `crates/task_bus/src/runtime.rs`、`view.rs`、`api.rs`、`api/types.rs`、`cli.rs`、`SKILL.md`、`lib.rs`
- Modify: `crates/task_bus/tests/fake_plugin.rs`（加模式）、`tests/common/mod.rs`（加辅助）、`tests/e2e.rs`

**Interfaces:**
- Consumes: 任务 10 的 `Core`、`Caller`、`view`。
- Produces:
  - `pub fn notice::task(task: &str, title: &str, summary: &str) -> String`，正文是 `[bus] 新任务 j1「写接口」：给订单模块补齐增删改查的 REST 接口。` 加一个换行，再一行 `运行 bus task next 领取全文。`
  - `pub fn notice::note(task: &str) -> String`，正文是 `[bus] j1 有新附注。运行 bus task notes j1 查看。`
  - `async fn Core::task_add(&self, by: Caller, p: &TaskAddParams) -> Result<TaskView, Error>`
  - `async fn Core::task_dispatch(&self, by: Caller, id: Id, to: Id) -> Result<TaskView, Error>`
  - `async fn Core::task_cancel(&self, by: Caller, id: Id) -> Result<TaskView, Error>`
  - `async fn Core::task_list(&self, by: Caller, under: Option<Id>, all: bool) -> Result<Vec<TaskView>, Error>`
  - `async fn Core::task_get(&self, by: Caller, id: Id, with_description: bool, with_events: bool) -> Result<TaskDetailView, Error>`
  - `fn Core::pump(&self, agent_id: Id)`：给一个实例送它该收的通知。放锁调插件，结果回来再记账；由派发和申报在后台触发，命令不等它
  - `pub struct TaskView { id: String, title: String, summary: String, state: String, parent: Option<String>, after: Vec<String>, owner: Option<String>, assignee: Option<String>, attempt: i64, delivered: bool, delivery_error: Option<String>, ended: bool, collected: bool }`
  - `pub struct TaskDetailView`：`TaskView` 的全部字段，加 `description: Option<String>`、`result: Option<String>`、`blocked_by: Vec<BlockedBy { id: String, state: String }>`、`notes: Vec<NoteView { id: i64, author: Option<String>, text: String, create_time: i64 }>`、`events: Vec<EventView { from: Option<String>, to: String, actor: Option<String>, detail: String, time: i64 }>`
  - `TaskAddParams { title: String, #[arg(long)] summary: String, #[arg(long = "description-file")] description_file: Option<String>, #[arg(long)] under: Option<String>, #[arg(long = "after")] after: Vec<String>, #[arg(long = "to")] to: Option<String> }`
  - API 新增：`task.add`、`task.dispatch`、`task.cancel`、`task.list`、`task.get`
  - 测试辅助：`pub fn delivered(s: &Session) -> Vec<Value>`：解析 `delivered.jsonl` 的每一行；`pub fn deliver_count(s: &Session) -> usize`

- [ ] **Step 1: 给假插件加模式**

- `blocked`：`deliver` 回 `error { kind: "blocked", message: "Agent 在等人点权限", hint: "看那个终端" }`。
- `swallow`：`deliver` 回成功，但什么都不记。

- [ ] **Step 2: 写失败的测试**

```rust
#[test]
fn a_task_is_created_ready_and_named_by_its_address() {
    let mut s = Session::new();
    master_and_worker(&mut s, "ok");
    let j = s.json(&["task", "add", "写接口", "--summary", "补增删改查的 REST 接口"]);
    assert_eq!(j, json!({"id":"j1","title":"写接口","summary":"补增删改查的 REST 接口","state":"ready","parent":null,
        "after":[],"owner":"r1","assignee":null,"attempt":1,"delivered":false,"delivery_error":null,"ended":false,"collected":false}));
    let out = s.bus(&["task", "add", "写测试", "--summary", "给接口补测试"]);
    assert_eq!(String::from_utf8_lossy(&out.stdout), "j2 可派：写测试\n");
}

#[test]
fn text_limits_and_required_arguments_hold_at_the_command() {
    let mut s = Session::new();
    master_and_worker(&mut s, "ok");
    let fifty = "需".repeat(50);
    assert_eq!(s.json(&["task", "add", "标题", "--summary", &fifty])["id"], "j1");
    assert_eq!(s.err(&["task", "add", "标题", "--summary", &"需".repeat(51)]).0, 6);
    assert_eq!(s.err(&["task", "add", "只有标题"]).0, 2);
    assert_eq!(s.err(&["task", "add", "", "--summary", "s"]).0, 6);
}

#[test]
fn the_full_text_comes_from_a_file_or_stdin() {
    let mut s = Session::new();
    master_and_worker(&mut s, "ok");
    let path = s.root().join("task.md");
    std::fs::write(&path, "# 全文\n第一行\n").unwrap();
    let out = s.bus_in(&["task", "add", "一", "--summary", "s", "--description-file", path.to_str().unwrap()], b"");
    assert!(out.status.success());
    s.bus_in(&["task", "add", "二", "--summary", "s", "--description-file", "-"], "# 从管道来\n".as_bytes());
    let one = s.json(&["task", "get", "j1", "--description"]);
    let two = s.json(&["task", "get", "j2", "--description"]);
    assert_eq!((one["description"].as_str().unwrap(), two["description"].as_str().unwrap()),
               ("# 全文\n第一行\n", "# 从管道来\n"));
    assert!(s.json(&["task", "get", "j1"]).get("description").is_none(), "不带选项不返回全文");
}

#[test]
fn a_task_with_unfinished_prerequisites_waits() {
    let mut s = Session::new();
    master_and_worker(&mut s, "ok");
    s.json(&["task", "add", "一", "--summary", "s1"]);
    let j2 = s.json(&["task", "add", "二", "--summary", "s2", "--after", "j1"]);
    assert_eq!(j2["state"], "waiting");
    assert_eq!(j2["after"], json!(["j1"]));
    assert_eq!(s.json(&["task", "get", "j2"])["blocked_by"], json!([{"id":"j1","state":"ready"}]));
    assert_eq!(s.err(&["task", "add", "三", "--summary", "s", "--after", "j9"]).1["kind"], "not_found");
    assert_eq!(s.err(&["task", "add", "三", "--summary", "s", "--under", "j9"]).1["kind"], "not_found");
}

#[test]
fn add_with_to_dispatches_and_delivers_the_notice() {
    let mut s = Session::new();
    let (r2, _) = master_and_worker(&mut s, "ok");
    let j = s.json(&["task", "add", "写接口", "--summary", "给订单模块补齐增删改查的 REST 接口", "--to", &r2]);
    assert_eq!((j["state"].as_str().unwrap(), j["assignee"].as_str().unwrap()), ("queued", "r2"));
    wait_until("通知送达", || deliver_count(&s) == 1);
    assert_eq!(delivered(&s)[0], json!({"instance":"r2","text":
        "[bus] 新任务 j1「写接口」：给订单模块补齐增删改查的 REST 接口。\n运行 bus task next 领取全文。"}));
    assert_eq!(s.json(&["task", "get", "j1"])["delivered"], true);
}

#[test]
fn a_notice_with_quotes_newlines_and_emoji_survives_the_round_trip() {
    let mut s = Session::new();
    let (r2, _) = master_and_worker(&mut s, "ok");
    let summary = "引号\" 换行\n 和 🚀";
    s.json(&["task", "add", "标题", "--summary", summary, "--to", &r2]);
    wait_until("通知送达", || deliver_count(&s) == 1);
    assert_eq!(delivered(&s)[0]["text"], format!("[bus] 新任务 j1「标题」：{summary}。\n运行 bus task next 领取全文。"));
}

#[test]
fn a_delivery_error_is_recorded_on_the_task() {
    let mut s = Session::new();
    let (r2, _) = master_and_worker(&mut s, "blocked");
    s.json(&["task", "add", "标题", "--summary", "s", "--to", &r2]);
    wait_until("记下送不过去", || s.json(&["task", "get", "j1"])["delivery_error"].is_string());
    let t = s.json(&["task", "get", "j1"]);
    assert_eq!((t["state"].as_str().unwrap(), t["delivered"].as_bool().unwrap(), t["delivery_error"].as_str().unwrap()),
               ("queued", false, "Agent 在等人点权限"));
}

#[test]
fn a_swallowed_notice_still_counts_as_delivered() {
    let mut s = Session::new();
    let (r2, _) = master_and_worker(&mut s, "swallow");
    s.json(&["task", "add", "标题", "--summary", "s", "--to", &r2]);
    wait_until("送达", || s.json(&["task", "get", "j1"])["delivered"] == true);
    assert_eq!(s.json(&["task", "get", "j1"])["state"], "queued", "接手以领取为准，这里只是送到了");
}

#[test]
fn dispatch_follows_the_rules() {
    let mut s = Session::new();
    let (r2, _) = master_and_worker(&mut s, "ok");
    s.json(&["task", "add", "一", "--summary", "s1"]);
    s.json(&["task", "dispatch", "j1", "--to", &r2]);
    assert_eq!(s.err(&["task", "dispatch", "j1", "--to", &r2]).1["kind"], "not_dispatchable");
    assert_eq!(s.err(&["task", "dispatch", "j1", "--to", "r9"]).1["kind"], "not_found");
    assert_eq!(s.err(&["task", "dispatch", "j9", "--to", &r2]).1["kind"], "not_found");
}

#[test]
fn cancel_lists_and_get_speak_in_addresses() {
    let mut s = Session::new();
    master_and_worker(&mut s, "ok");
    s.json(&["task", "add", "一", "--summary", "s1"]);
    s.json(&["task", "add", "二", "--summary", "s2"]);
    assert_eq!(s.json(&["task", "cancel", "j2"])["state"], "cancelled");
    let open = s.json(&["task", "ls", "--json"]);
    assert_eq!(open.as_array().unwrap().iter().map(|t| t["id"].as_str().unwrap()).collect::<Vec<_>>(), ["j1"]);
    assert_eq!(s.json(&["task", "ls", "--all", "--json"]).as_array().unwrap().len(), 2);
    assert_eq!(s.err(&["task", "cancel", "j2"]).1["kind"], "not_dispatchable", "结束了的不能再取消");
    assert!(s.bus(&["task", "ls"]).stdout.starts_with(b"j1"), "给人看的输出从编号开始");
}
```

- [ ] **Step 3: 运行，确认失败**

Run: `cargo test --workspace --test e2e`
Expected: FAIL，`task` 不是认识的子命令。

- [ ] **Step 4: 实现建任务、派发和送达**

`task_add`：校验三段文字的上限；`--under` 的父任务要存在、在范围内、调用方是它的经手人，父任务结束了就回 `not_dispatchable`；`--after` 每一条都要存在、在范围内；状态取 `flow::initial_state`；先 `insert_task` 提交，`owner` 是调用方；带 `--to` 就接着走 `task_dispatch`；最后对父任务跑一遍 `flow::settle`，有变更就 `apply`。

`task_dispatch`：`flow::dispatch`，`apply`，唤醒等待者，然后 `tokio::spawn` 一个 `pump`。

`pump`：在写锁里判断：实例活着、不忙、没有正在进行的送达，而且 `flow::next_delivery` 有结果；都满足就把它登记进「送达中」，取出任务，放锁，调插件的 `deliver`，回来在写锁里 `apply` 一条 `flow::delivery_result`，注销登记，唤醒等待者。然后重复，直到没有可送的。

`task_cancel`：`flow::cancel`，`apply`。

`task_list`：调用方范围内的任务，默认只列没结束的；`under` 是子树。`task_get`：范围内才给，范围外回 `not_found`；`blocked_by` 是 `after_ids` 里那些任务现在的状态。

- [ ] **Step 5: 运行，确认通过**

Run: `cargo test --workspace --test e2e`
Expected: PASS。

- [ ] **Step 6: 更新文档并提交**

跑 `BUS_UPDATE_SCHEMA=1 cargo test --workspace`。在 `SKILL.md` 里补上 `bus task add`、`bus task dispatch`、`bus task cancel`、`bus task ls`、`bus task get`。

```bash
git add crates/task_bus
git commit -m "feat(task): 建任务、派发、送达、取消、列表和详情"
```

---

### Task 12: 领取、申报、附注

**Files:**
- Modify: `crates/task_bus/src/runtime.rs`、`api.rs`、`api/types.rs`、`cli.rs`、`SKILL.md`
- Modify: `crates/task_bus/tests/fake_plugin.rs`（加模式）、`tests/common/mod.rs`（加辅助）、`tests/e2e.rs`

**Interfaces:**
- Consumes: 任务 11。
- Produces:
  - `async fn Core::task_next(&self, by: Caller) -> Result<Option<TaskDetailView>, Error>`
  - `async fn Core::task_report(&self, by: Caller, p: &TaskReportParams) -> Result<TaskDetailView, Error>`
  - `async fn Core::task_note(&self, by: Caller, id: Id, text: &str) -> Result<TaskDetailView, Error>`
  - `async fn Core::task_notes(&self, by: Caller, id: Id) -> Result<Vec<NoteView>, Error>`
  - `async fn Core::on_gone(&self, plugin: &str, instance: &str, reason: &str) -> Result<(), Error>`
  - `TaskReportParams { task: String, state: ReportState, #[arg(long)] note: Option<String>, #[arg(long)] result: Option<String>, #[arg(long = "result-file")] result_file: Option<String> }`：结果是一段文字，用 `--result` 或者文件给，`--result-file -` 读标准输入；`ReportState` 是 `running | blocked | done | failed`
  - API 新增：`task.next`、`task.report`、`task.note`、`task.notes`
  - 测试辅助：`Session::bus_as(&self, terminal: Option<&str>, args: &[&str]) -> Output`、`Session::json_as(&self, terminal: Option<&str>, args: &[&str]) -> Value`、`Session::err_as(&self, terminal: Option<&str>, args: &[&str]) -> (i32, Value)`：不改 `Session` 的状态，以指定的终端身份运行一次，可以在别的线程里用

- [ ] **Step 1: 给假插件加模式**

- `gone-on-file`：和 `ok` 一样，另外每 100 毫秒看一次 `$FAKE_PLUGIN_DIR/gone-<运行时 ID>`，文件出现就发一次 `gone`，然后删掉文件。

- [ ] **Step 2: 写失败的测试**

```rust
#[test]
fn next_claims_the_lowest_queued_task_and_says_how_to_report() {
    let mut s = Session::new();
    let (r2, _) = master_and_worker(&mut s, "ok");
    s.json(&["task", "add", "写接口", "--summary", "给订单模块补齐增删改查的 REST 接口", "--to", &r2]);
    let out = s.bus_as(Some("t2"), &["task", "next"]);
    let text = String::from_utf8_lossy(&out.stdout);
    for want in ["j1  写接口", "简要描述：给订单模块补齐增删改查的 REST 接口", "状态：进行中", "--- 全文 ---",
                 "--- 怎么申报 ---", "bus task report j1 done --result-file <文件>"] {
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
    assert_eq!(s.json_as(Some("t2"), &["task", "next", "--json"])["id"], "j1");
    assert_eq!(s.json_as(Some("t2"), &["task", "next", "--json"])["id"], "j2");
    let none = s.bus_as(Some("t2"), &["task", "next"]);
    assert!(none.status.success() && String::from_utf8_lossy(&none.stdout).contains("没有"));
    assert!(s.json_as(Some("t2"), &["task", "next", "--json"]).is_null());
    assert_eq!(s.err(&["task", "next"]).1["kind"], "usage", "操作者不能领取");
}

#[test]
fn a_busy_instance_gets_one_notice_at_a_time() {
    let mut s = Session::new();
    let (r2, _) = master_and_worker(&mut s, "ok");
    s.json(&["task", "add", "一", "--summary", "s1", "--to", &r2]);
    wait_until("第一条通知", || deliver_count(&s) == 1);
    s.json(&["task", "add", "二", "--summary", "s2", "--to", &r2]);
    assert_eq!(s.json_as(Some("t2"), &["task", "next", "--json"])["id"], "j1", "先领队头");
    assert_eq!(s.json_as(Some("t2"), &["task", "report", "j1", "done", "--result", "好"])["state"], "done");
    wait_until("第二条通知", || deliver_count(&s) == 2);
    assert!(delivered(&s)[1]["text"].as_str().unwrap().contains("j2"));
}
```

- [ ] **Step 3: 运行，确认失败**

Run: `cargo test --workspace --test e2e`
Expected: FAIL。

- [ ] **Step 4: 实现领取和申报**

`task_next`：`flow::claim`，有结果就 `apply` 并返回详情，没有就返回空。`task_report`：`flow::report`，`apply`，对这条任务跑 `flow::settle` 并 `apply`，然后在后台 `pump` 这个实例，因为前一条结束了，可能该送下一条。`--result-file -` 读标准输入。

写附注用的通知是 `notice::note`。

- [ ] **Step 5: 运行，确认通过**

Run: `cargo test --workspace --test e2e`
Expected: PASS。

- [ ] **Step 6: 附注、父子、丢失的测试和实现**

```rust
#[test]
fn a_report_ends_the_task_and_keeps_the_result() {
    let mut s = Session::new();
    let (r2, _) = master_and_worker(&mut s, "ok");
    s.json(&["task", "add", "一", "--summary", "s1", "--to", &r2]);
    s.json_as(Some("t2"), &["task", "next"]);
    assert_eq!(s.json_as(Some("t2"), &["task", "report", "j1", "done", "--result", "做完了\n"])["result"], "做完了\n");
    let t = s.json(&["task", "get", "j1"]);
    assert_eq!((t["state"].as_str().unwrap(), t["ended"].as_bool().unwrap()), ("done", true));
    assert_eq!(s.err_as(Some("t2"), &["task", "report", "j1", "done"]).1["kind"], "not_open", "结束了就不能再申报");
    assert_eq!(s.err(&["task", "report", "j1", "failed"]).1["kind"], "not_found", "主控不是持有者");
}

#[test]
fn blocked_then_answered_then_resumed() {
    let mut s = Session::new();
    let (r2, _) = master_and_worker(&mut s, "ok");
    s.json(&["task", "add", "一", "--summary", "s1", "--to", &r2]);
    s.json_as(Some("t2"), &["task", "next"]);
    assert_eq!(s.json_as(Some("t2"), &["task", "report", "j1", "blocked", "--note", "缺接口文档"])["state"], "blocked");
    let t = s.json(&["task", "get", "j1"]);
    assert_eq!((t["state"].as_str().unwrap(), t["notes"][0]["text"].as_str().unwrap(), t["notes"][0]["author"].as_str().unwrap()),
               ("blocked", "缺接口文档", "r2"));
    s.json(&["task", "note", "j1", "路径是 docs/api.md"]);
    wait_until("附注通知", || deliver_count(&s) == 2);
    assert_eq!(delivered(&s)[1]["text"], "[bus] j1 有新附注。运行 bus task notes j1 查看。\n");
    assert_eq!(s.json_as(Some("t2"), &["task", "notes", "j1"])[1]["text"], "路径是 docs/api.md");
    assert_eq!(s.json_as(Some("t2"), &["task", "report", "j1", "running"])["state"], "running");
    assert!(s.json_as(Some("t2"), &["task", "note", "j1", "我也不确定"]).is_object(), "持有者自己能写");
}

#[test]
fn an_outsider_can_neither_write_a_note_nor_see_the_task() {
    let mut s = Session::new();
    let (r2, _) = master_and_worker(&mut s, "ok");
    std::fs::write(s.fake_dir().join("agents"), "t1\nt2\nt3\n").unwrap();
    s.json(&["agent", "create", "echo", "--cwd", "/repo"]);                 // 它在 t3
    s.json(&["task", "add", "一", "--summary", "s1", "--to", &r2]);
    s.json_as(Some("t2"), &["task", "next"]);
    assert_eq!(s.err_as(Some("t3"), &["task", "note", "j1", "多嘴"]).1["kind"], "not_found", "外人不能写");
    assert_eq!(s.err_as(Some("t3"), &["task", "get", "j1"]).1["kind"], "not_found", "也看不到");
}
```

```rust
#[test]
fn a_parent_cannot_finish_over_unfinished_children() {
    let mut s = Session::new();
    master_and_worker(&mut s, "ok");
    std::fs::write(s.fake_dir().join("agents"), "t1\nt2\nt3\n").unwrap();
    let r3 = s.json(&["agent", "create", "echo", "--cwd", "/repo"])["id"].as_str().unwrap().to_string();
    s.json(&["task", "add", "需求", "--summary", "做一个东西", "--to", &r3]);
    s.json(&["task", "add", "子任务", "--summary", "s", "--under", "j1", "--to", "r2"]);
    s.json_as(Some("t3"), &["task", "next"]);
    let (code, err) = {
        let out = s.bus_as(Some("t3"), &["task", "report", "j1", "done", "--json"]);
        assert_eq!(out.status.code(), Some(9));
        (9, serde_json::from_slice::<Value>(&out.stderr).unwrap()["error"].clone())
    };
    assert_eq!(err["kind"], "children_pending");
    assert!(err["message"].as_str().unwrap().contains("j2"));
    s.json_as(Some("t2"), &["task", "next"]);
    s.json_as(Some("t2"), &["task", "report", "j2", "done"]);
    assert_eq!(s.json_as(Some("t3"), &["task", "report", "j1", "done"])["state"], "done");
}

#[test]
fn an_unheld_container_derives_its_state_from_its_children() {
    let mut s = Session::new();
    let (r2, _) = master_and_worker(&mut s, "ok");
    s.json(&["task", "add", "需求", "--summary", "做一个东西"]);
    s.json(&["task", "add", "子一", "--summary", "s", "--under", "j1", "--to", &r2]);
    assert_eq!(s.json(&["task", "get", "j1"])["state"], "running");
    s.json(&["task", "add", "子二", "--summary", "s", "--under", "j1", "--to", &r2]);
    s.json_as(Some("t2"), &["task", "next"]);
    s.json_as(Some("t2"), &["task", "report", "j2", "done"]);
    assert_eq!(s.json(&["task", "get", "j1"])["state"], "running", "还有一个没结束");
    s.json_as(Some("t2"), &["task", "next"]);
    s.json_as(Some("t2"), &["task", "report", "j3", "failed", "--note", "做不成"]);
    assert_eq!(s.json(&["task", "get", "j1"])["state"], "failed");
    s.json(&["task", "add", "需求二", "--summary", "s"]);
    s.json(&["task", "add", "子三", "--summary", "s", "--under", "j4", "--to", &r2]);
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
    wait_until("任务丢失", || s.json(&["task", "get", "j1"])["state"] == "lost");
    assert_eq!(s.json(&["agent", "ls", "--json"])[1]["state"], "gone");
    assert_eq!(s.err(&["task", "dispatch", "j1", "--to", &r2]).1["kind"], "gone", "可以重派，但不能派给已经不在的");
    let fresh = s.json(&["agent", "create", "echo", "--cwd", "/repo"])["id"].as_str().unwrap().to_string();
    assert_eq!(s.json(&["task", "dispatch", "j1", "--to", &fresh])["attempt"], 2, "重派是新的一次尝试");
}
```

实现要点：

- `task_note`：`flow::note`，`apply`，然后 `pump` 持有者。任务没有持有者就不送通知。
- `task_notes`：范围内的任务才给。
- `on_gone`：`flow::instance_gone`，`apply`，唤醒等待者。它由宿主的 `Incoming::Gone` 触发。

- [ ] **Step 7: 运行，确认通过**

Run: `cargo test --workspace --test e2e`
Expected: PASS。

- [ ] **Step 8: 更新文档并提交**

跑 `BUS_UPDATE_SCHEMA=1 cargo test --workspace`。在 `SKILL.md` 里补上 `bus task next`、`bus task report`、`bus task note`、`bus task notes`，包括 `bus task next` 输出末尾那段固定的申报说明。

```bash
git add crates/task_bus
git commit -m "feat(task): 领取、申报和附注"
```

---

### Task 13: 下级接手子树

**Files:**
- Modify: `crates/task_bus/tests/common/mod.rs`（加辅助）、`tests/e2e.rs`
- Modify: `crates/task_bus/src/runtime.rs`（只修这个任务暴露的问题）

**Interfaces:**
- Consumes: 任务 10–12 的全部命令。
- Produces（测试辅助）: `pub fn split_family(s: &mut Session) -> (String, String)`：主控 `t1` 把父任务 `j1` 派给 `r2`；`r2` 领了它，在它下面建子任务 `j2`，再建一个 Agent `r3`，把 `j2` 派给 `r3`。返回 `(r2, r3)`。调用之后 `s` 的身份是 `t2`，也就是 `r2`

- [ ] **Step 1: 写失败的测试**

```rust
#[test]
fn a_holder_splits_its_task_and_each_agent_sees_only_its_own_layer() {
    let mut s = Session::new();
    split_family(&mut s);
    assert_eq!(s.json(&["agent", "ls", "--json"]).as_array().unwrap().len(), 2, "r2 看得到自己建的 r3");
    assert_eq!(s.json(&["task", "ls", "--json"]).as_array().unwrap().len(), 2, "r2 看得到整棵子树：j1 和 j2");
    s.as_terminal(Some("t1"));
    let mine = s.json(&["task", "ls", "--json"]);
    assert_eq!(mine.as_array().unwrap().iter().map(|t| t["id"].as_str().unwrap()).collect::<Vec<_>>(), ["j1"], "主控只看得到自己那一层");
    assert_eq!(s.err(&["task", "get", "j2"]).1["kind"], "not_found");
    assert_eq!(s.json(&["agent", "ls", "--json"]).as_array().unwrap().len(), 2, "主控看不到 r3");
}

#[test]
fn rehanding_a_parent_hands_over_its_whole_subtree() {
    let mut s = Session::new();
    let (r2, r3) = split_family(&mut s);
    s.as_terminal(Some("t1"));
    s.json(&["agent", "stop", &r2]);
    assert_eq!(s.json(&["task", "get", "j1"])["state"], "lost");
    assert_eq!(s.json_as(None, &["task", "get", "j2"])["state"], "queued", "下级的任务不动");
    std::fs::write(s.fake_dir().join("agents"), "t1\nt2\nt3\nt4\n").unwrap();
    let r4 = s.json(&["agent", "create", "echo", "--cwd", "/repo"])["id"].as_str().unwrap().to_string();
    assert_eq!(s.json(&["task", "dispatch", "j1", "--to", &r4])["attempt"], 2);
    assert_eq!(s.json(&["task", "ls", "--json"]).as_array().unwrap().len(), 1, "主控还是只看得到 j1");
    let mine = s.json_as(Some("t4"), &["task", "ls", "--json"]);
    assert_eq!(mine.as_array().unwrap().iter().map(|t| t["id"].as_str().unwrap()).collect::<Vec<_>>(), ["j1", "j2"]);
    assert!(s.json_as(Some("t4"), &["agent", "ls", "--json"]).as_array().unwrap().iter().any(|a| a["id"] == r3), "接手的人看得到子树里的 Agent");
    assert!(s.json_as(Some("t4"), &["task", "note", "j2", "接着做"]).is_object(), "也管得了");
    assert_eq!(s.err_as(Some("t4"), &["task", "get", "j9"]).1["kind"], "not_found");
}
```

- [ ] **Step 2: 运行**

Run: `cargo test --workspace --test e2e`
Expected: 多半有失败。逐条对照设计第 6 节的范围规则，修 `runtime.rs` 里把规则接起来的地方，不改 `rules.rs`。

- [ ] **Step 3: 运行，确认通过**

Run: `cargo test --workspace --test e2e`
Expected: PASS。

- [ ] **Step 4: 提交**

```bash
git add crates/task_bus
git commit -m "test(runtime): 下级接手子树的端到端覆盖"
```

---

### Task 14: `bus wait`

**Files:**
- Create: `crates/task_bus/src/wait.rs`
- Modify: `crates/task_bus/src/runtime.rs`、`api.rs`、`api/types.rs`、`cli.rs`、`cli/output.rs`、`SKILL.md`、`lib.rs`
- Modify: `crates/task_bus/tests/e2e.rs`

**Interfaces:**
- Consumes: 任务 12。
- Produces:
  - `pub enum Watch { Ids(Vec<Id>), Under(Id), MyLayer }`
  - `pub fn watch_ids(s: &Snapshot, by: Caller, watch: &Watch) -> Vec<Id>`：没结束的，加上结束了但结果还没取走的；按编号升序
  - `pub struct Extra { pub blocked_since: Option<i64>, pub answered: bool }`
  - `pub fn action_of(s: &Snapshot, t: &Task, extra: &Extra, now: i64) -> Option<&'static str>`：`ready`、`blocked`、`stuck`、`undelivered`、`unclaimed`、`ended` 之一，或者空
  - `pub struct WaitResult { reason: String, tasks: Vec<TaskView>, actions: BTreeMap<String, String> }`，`reason` 是 `news`、`settled`、`timeout` 之一
  - `async fn Core::wait(&self, by: Caller, watch: Watch, timeout: Duration) -> Result<WaitResult, Error>`
  - `TaskWaitParams { tasks: Vec<String>, #[arg(long)] under: Option<String>, #[arg(long)] timeout: Option<f64> }`
  - API 新增：`task.wait`

- [ ] **Step 1: 写失败的单元测试**

```rust
#[test]
fn what_counts_as_needing_action() {
    let mut s = Snapshot::default();
    let mut t = task(1, None, Some(1), None, TaskState::Ready);
    let open = Extra { blocked_since: None, answered: false };
    assert_eq!(action_of(&s, &t, &open, 1), Some("ready"));
    t.state = TaskState::Done;
    assert_eq!(action_of(&s, &t, &open, 1), Some("ended"));
    t.state = TaskState::Blocked;
    assert_eq!(action_of(&s, &t, &Extra { blocked_since: Some(1), answered: false }, 2), Some("blocked"));
    assert_eq!(action_of(&s, &t, &Extra { blocked_since: Some(1), answered: true }, 2), None, "答复过就不算");
    t.state = TaskState::Queued;
    t.delivery_error = Some("blocked".into());
    assert_eq!(action_of(&s, &t, &open, 2), Some("undelivered"));
    t.delivery_error = None;
    t.delivered_time = Some(0);
    assert_eq!(action_of(&s, &t, &open, UNCLAIMED_MS - 1), None);
    assert_eq!(action_of(&s, &t, &open, UNCLAIMED_MS), Some("unclaimed"));
    t.delivered_time = None;
    assert_eq!(action_of(&s, &t, &open, 2), None, "刚排上队不算事");
    t.state = TaskState::Waiting;
    t.after_ids = vec![7];
    assert_eq!(action_of(&s, &t, &open, 2), None, "前置还没结束，不算事");
    s.tasks.insert(7, task(7, None, Some(1), None, TaskState::Failed));
    assert_eq!(action_of(&s, &t, &open, 2), Some("stuck"));
    t.state = TaskState::Running;
    assert_eq!(action_of(&s, &t, &open, 2), None);
}

#[test]
fn the_default_watch_is_my_layer_and_keeps_uncollected_results() {
    let mut s = Snapshot::default();
    s.agents.insert(1, agent(1, AgentOrigin::Joined, None, None));
    s.agents.insert(2, agent(2, AgentOrigin::Created, Some(1), None));
    s.tasks.insert(1, task(1, None, Some(1), None, TaskState::Ready));
    s.tasks.insert(5, task(5, None, Some(1), Some(2), TaskState::Running));
    s.tasks.insert(6, task(6, Some(5), Some(2), None, TaskState::Ready));
    let mut j9 = task(9, None, Some(1), None, TaskState::Done);
    j9.ended_time = Some(1);
    s.tasks.insert(9, j9.clone());
    assert_eq!(watch_ids(&s, Caller(Some(1)), &Watch::MyLayer), [1, 5, 9]);
    assert_eq!(watch_ids(&s, Caller(Some(2)), &Watch::MyLayer), [6], "r2 的上一级是 r1，j5 不在它这一层");
    assert_eq!(watch_ids(&s, Caller(None), &Watch::MyLayer), [1, 5, 6, 9], "操作者看整本账");
    j9.collected_time = Some(2);
    s.tasks.insert(9, j9);
    assert_eq!(watch_ids(&s, Caller(Some(1)), &Watch::MyLayer), [1, 5], "取走的结果不再出现");
    assert_eq!(watch_ids(&s, Caller(Some(1)), &Watch::Under(5)), [6]);
    assert_eq!(watch_ids(&s, Caller(Some(1)), &Watch::Ids(vec![6, 9])), [6, 9], "点名的任务哪怕取走了也报");
}
```

测试开头上 `use crate::runtime::flow::{agent, task};`，用的是任务 5 里那两个测试构造函数。

- [ ] **Step 2: 运行，确认失败**

Run: `cargo test -p task_bus wait::`
Expected: 编译失败。

- [ ] **Step 3: 写失败的端到端测试**

```rust
fn wait_in<'a>(scope: &'a std::thread::Scope<'a, '_>, s: &'a Session, who: Option<&str>, args: &'a [&'a str])
    -> std::thread::ScopedJoinHandle<'a, std::process::Output> {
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
    let r: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(r["reason"], "news");
    assert_eq!((r["tasks"][0]["id"].as_str().unwrap(), r["actions"]["j1"].as_str().unwrap()), ("j1", "ended"));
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
    assert_eq!(s.json(&["wait"])["actions"]["j1"], "ended", "主控没在等的时候做完的，也不能漏");
    assert_eq!(s.json(&["wait"])["reason"], "settled");
}

#[test]
fn wait_reports_a_task_that_became_ready() {
    let mut s = Session::new();
    master_and_worker(&mut s, "ok");
    assert_eq!(s.json(&["wait"])["reason"], "settled");
    s.json(&["task", "add", "一", "--summary", "s1"]);
    let r = s.json(&["wait"]);
    assert_eq!((r["reason"].as_str().unwrap(), r["actions"]["j1"].as_str().unwrap()), ("news", "ready"));
    s.json(&["task", "cancel", "j1"]);
    assert_eq!(s.json(&["wait"])["reason"], "settled", "处理掉了就不再提醒");
}

#[test]
fn wait_reports_an_unanswered_block_until_the_superior_answers() {
    let mut s = Session::new();
    let (r2, _) = master_and_worker(&mut s, "ok");
    s.json(&["task", "add", "一", "--summary", "s1", "--to", &r2]);
    s.json_as(Some("t2"), &["task", "next"]);
    s.json_as(Some("t2"), &["task", "report", "j1", "blocked", "--note", "缺文档"]);
    assert_eq!(s.json(&["wait"])["actions"]["j1"], "blocked");
    s.json(&["task", "note", "j1", "在这里"]);
    assert_eq!(s.json(&["wait", "--timeout", "1"])["reason"], "timeout", "答复之后不再算事");
}

#[test]
fn wait_reports_a_task_stuck_behind_a_failed_prerequisite() {
    let mut s = Session::new();
    let (r2, _) = master_and_worker(&mut s, "ok");
    s.json(&["task", "add", "一", "--summary", "s1", "--to", &r2]);
    s.json(&["task", "add", "二", "--summary", "s2", "--after", "j1"]);
    s.json_as(Some("t2"), &["task", "next"]);
    s.json_as(Some("t2"), &["task", "report", "j1", "failed", "--note", "做不成"]);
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
    wait_until("算作没人领", || s.json(&["wait", "--timeout", "5"])["actions"]["j1"] == "unclaimed");
}

#[test]
fn wait_times_out_as_a_check_in_with_exit_code_0() {
    let mut s = Session::new();
    let (r2, _) = master_and_worker(&mut s, "ok");
    s.json(&["task", "add", "一", "--summary", "s1", "--to", &r2]);
    s.json_as(Some("t2"), &["task", "next"]);
    let out = s.bus(&["wait", "--timeout", "1"]);
    assert!(out.status.success());
    assert!(String::from_utf8_lossy(&out.stdout).contains("j1") && String::from_utf8_lossy(&out.stdout).contains("进行中"));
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
    assert!(String::from_utf8_lossy(&out.stderr).contains("unavailable"));
}
```

- [ ] **Step 4: 运行，确认失败**

Run: `cargo test --workspace --test e2e wait_`
Expected: FAIL。

- [ ] **Step 5: 实现**

`Core::wait`：算出范围，先看一遍有没有需要处理的，有就立刻回 `news`；否则等到唤醒或者到点，每次醒来重算。回 `news` 之前，对结果里结束了的、而调用方是它上级的任务，`apply` 一条 `flow::collect`。`answered` 的算法是：最近一次进入阻塞之后，上级写过附注就是答复过。没人领取的时限读环境变量 `BUS_UNCLAIMED_MS`，默认 60000。

给人看的输出每个任务一行：编号、标题、状态，需要处理的加上原因。

- [ ] **Step 6: 运行，确认通过**

Run: `cargo test --workspace`
Expected: PASS。

- [ ] **Step 7: 更新文档并提交**

跑 `BUS_UPDATE_SCHEMA=1 cargo test --workspace`。在 `SKILL.md` 里补上 `bus wait`，讲清三种返回原因和那张「需要你处理」的清单。

```bash
git add crates/task_bus
git commit -m "feat(wait): bus wait"
```

---

### Task 15: 对账和异常消息

**Files:**
- Modify: `crates/task_bus/src/plugin.rs`（重启和退避）、`runtime.rs`（`reconcile`）、`server.rs`
- Modify: `crates/task_bus/tests/fake_plugin.rs`（加模式）、`tests/e2e.rs`

**Interfaces:**
- Consumes: 任务 7 的 `Incoming`，任务 10–12 的 `Core`。
- Produces:
  - `async fn Core::reconcile(&self) -> Result<(), Error>`：常驻进程启动时，以及每个插件重启之后调用
  - `async fn Core::on_exited(&self, plugin: &str)`：插件进程退出了
  - 测试用的环境变量：`BUS_PLUGIN_TIMEOUT_MS`（插件调用的超时，默认 120000）、`BUS_RESTART_MS`（重启退避的起点，默认 1000）

- [ ] **Step 1: 给假插件加模式**

- `crash-once`：第一次启动时登记完就退出，留下记号文件；之后和 `ok` 一样。
- `crash-after-start`：每次 `start` 都先把实例记进 `started`，然后进程退出；被重新拉起后和 `ok` 一样。
- `hang-start`、`hang-deliver`：对应的请求永远不回。
- `noisy`：和 `ok` 一样，另外 `start` 回两次；`start` 之后发一条 `gone`，实例编号是 `r999`；收到 `deliver` 时对真正的实例发两条一样的 `gone`。

- [ ] **Step 2: 写失败的测试**

```rust
#[test]
fn a_crashed_plugin_is_restarted_and_its_agents_are_probed() {
    let mut s = Session::new();
    s.set_env("BUS_RESTART_MS", "200");
    let (r2, _) = master_and_worker(&mut s, "crash-once");
    wait_until("插件重启并登记", || s.json(&["server", "status"])["plugins"][0]["state"] == "ready");
    assert_eq!(s.json(&["agent", "ls", "--json"])[1]["state"], "idle", "对账之后实例还在");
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
    assert_eq!(s.err(&["agent", "create", "echo", "--cwd", "/repo"]).1["kind"], "unavailable");
    assert_eq!(s.json(&["agent", "ls", "--json"])[1]["state"], "starting");
    s.json(&["server", "stop"]);
    s.config("ok");
    assert_eq!(s.json(&["agent", "ls", "--json"])[1]["state"], "idle", "重启后按实例编号找到了它");
    assert_eq!(s.json(&["agent", "ls", "--json"])[1]["runtime_id"], "t2");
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
    assert_eq!(s.json(&["agent", "ls", "--json"]).as_array().unwrap().len(), 2, "不认识的实例编号不产生记录");
    s.json(&["task", "add", "一", "--summary", "s1", "--to", &r2]);
    wait_until("任务丢失", || s.json(&["task", "get", "j1"])["state"] == "lost");
    assert_eq!(s.json(&["task", "add", "二", "--summary", "s2"])["id"], "j2", "之后的命令照常");
    assert!(s.root().join("home/logs/bus.log").exists());
}
```

- [ ] **Step 3: 运行，确认失败**

Run: `cargo test --workspace --test e2e`
Expected: FAIL。

- [ ] **Step 4: 实现对账和重启**

`on_exited`：把插件标成 `down`，按退避重新拉起，从 `BUS_RESTART_MS` 起每次翻倍，最长 60 秒；重新握手、登记之后调 `reconcile`。

`reconcile`：对每个就绪的插件，把它名下活着的实例一次性交给 `probe`。回来说不在了，走 `flow::instance_gone`，原因是「实例不在了」；还在而账上缺运行时 ID 的，补上；然后给每个活着的实例跑一遍 `pump`。配置里已经没有的插件，它名下的实例一律标成 `gone`，原因是「插件已移除」。

`on_gone`：实例编号在账上找不到，记一条日志就丢掉；同一个实例的第二条 `gone`，因为它已经不在了，同样丢掉。

- [ ] **Step 5: 运行，确认通过**

Run: `cargo test --workspace`
Expected: PASS。

- [ ] **Step 6: 提交**

```bash
git add crates/task_bus
git commit -m "feat(runtime): 对账、插件重启和异常消息"
```

---

### Task 16: 收尾

**Files:**
- Modify: `README.md`、`crates/task_bus/src/SKILL.md`
- Modify: `crates/task_bus/tests/e2e.rs`

- [ ] **Step 1: 写一条贯穿全程的测试**

```rust
#[test]
fn the_whole_scenario_from_the_design_runs_end_to_end() {
    let mut s = Session::new();
    let (r2, _) = master_and_worker(&mut s, "ok");     // 1 到 3：主控被登记成 r1，建 Agent 得到 r2
    assert_eq!(s.json(&["agent", "ls", "--json"])[0]["id"], "r1");
    let j = s.json(&["task", "add", "写接口", "--summary", "给订单模块补齐增删改查的 REST 接口", "--to", &r2]);
    assert_eq!(j["id"], "j1");                         // 4. 建任务并派发
    wait_until("通知送达", || deliver_count(&s) == 1); // 5. 插件送达通知，执行者领取并申报
    s.json_as(Some("t2"), &["task", "next"]);
    s.json_as(Some("t2"), &["task", "report", "j1", "done", "--result", "接口写好了"]);
    let r = s.json(&["wait"]);                         // 6. 主控等到结果
    assert_eq!((r["reason"].as_str().unwrap(), r["tasks"][0]["id"].as_str().unwrap()), ("news", "j1"));
    assert_eq!(s.json(&["task", "get", "j1"])["result"], "接口写好了");
}
```

- [ ] **Step 2: 跑全套**

Run: `cargo fmt --all -- --check && cargo clippy --workspace --all-targets -- -D warnings && cargo test --workspace`
Expected: 全部通过。

- [ ] **Step 3: 补 README 和手册**

`README.md` 加「使用」一节：怎么构建、最小的一份配置、主控的流程（建 Agent、建任务并派发、`bus wait`、取结果）、执行 Agent 的流程（`bus task next`、`bus task report`）。状态一节改成「核心已实现，herdr-core 插件见第二份计划」。

`SKILL.md` 从头读一遍，对照 `cli::command_names()` 没有遗漏，示例里的输出和真实输出一致。

- [ ] **Step 4: 提交**

```bash
git add README.md crates/task_bus
git commit -m "docs: README 的使用说明和手册收尾"
```

