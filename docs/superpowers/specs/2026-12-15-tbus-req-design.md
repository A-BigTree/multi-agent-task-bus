# tbus 迭代：改名、拉起参数、查询接口、需求与推送通知

- 日期：2026-12-15
- 分支：`feature/tbus_req`
- 状态：已审批（设计在 2026-12-15 的讨论中逐段确认）。下一步是实现计划，见 `docs/superpowers/plans/`。
- 上游：[技术设计（2026-12-10）](2026-12-10-task-bus-design.md)。本文修订它的第 8 节（命令）、第 9 节（`bus wait`）、第 10.5 节（送不过去时不重试）和第 12 节（账本）；没提到的部分照旧。工具没有公开使用，不考虑历史兼容。

每条结论标了来源：**已确认**是用户在讨论里明确决定的；**待核**是写这份文档时才提出的实现细节，用户没有逐条确认。

## 1. 要做成什么

四件事，外加一个由讨论引出的改动：

1. 命令从 `bus` 改名为 `tbus`，突出 task。
2. 拉起 Agent 的参数可以在创建时传入：配置里的种类命令只写启动程序，其余参数由 `--arg` 给。
3. 透出一套完善的查询接口，供看板直连常驻进程调用。
4. 需求（`req`）：一条需求初始化一个调度 Agent，后续任务都挂在需求之下；调度模式只是约定，和现有模式并存。
5. **通知改为推送**：主控不再 `wait`。A1 建任务，总线通知 A2；A2 上报，总线通知 A1。通知会不会丢由总线负责解决。

## 2. 决定一览

| 问题 | 选了什么 | 谁定的 |
|---|---|---|
| `bus` 改名的范围 | 命令及其派生名全改；根目录、`TASK_BUS_HOME`、hc 终端的 label、crate 名不动 | 已确认 |
| 创建时传的参数怎么和种类命令合并 | 追加在种类命令后面。配置里的命令只写启动程序，比如 `["mf"]` | 已确认 |
| 看板怎么接入 | 直连 socket 调 JSON-RPC，不经过命令行；查询接口要完善；不做轮询和推送 | 已确认 |
| 看板调用前要不要 `hello` | 不要。任何方法都可以作为连接的第一条消息 | 已确认 |
| 需求怎么和任务区隔 | 账本里仍是任务，`tasks.type` 区分（`task` / `req`）；命令是 `tbus req init`，地址沿用 `j<n>` | 已确认 |
| 调度 Agent 怎么指定 | `--scheduler <种类\|r地址\|self>`：新拉一个、用已有的、或者调用方自己 | 已确认 |
| 调度模式下非调度 Agent 能不能 `report` | 不拦，靠编排约定。层级深时上下文在下级手里，由下级判定 | 已确认 |
| 主控怎么拿到消息 | 推送。`tbus wait` 和 `inbox` 都不要 | 已确认 |
| 总线通知上级的范围 | 只有三类：任务结束、长时间没有上报、调度模式下的执行方附注。可派、阻塞、卡在前置、送不过去、没人领都不通知，看板上看 | 已确认 |
| 结果通知的回执 | 上级 `task get`，记 `collected_time`。没取走就隔一段时间再通知 | 已确认 |
| 长时间没有上报怎么判 | 按任务指定：配置里给默认值，派任务时用参数覆盖，单位分钟；任何模式都适用 | 已确认 |
| 结果通知再通知的间隔 | 配置 `[tbus] renotify_timeout`，缺省 5 分钟 | 待核 |
| 账本怎么改 | 直接改 `0001_init.sql`，不加新迁移 | 已确认 |
| 静默到期要不要直接通知上级 | 不。先探活：实例还在就只记一笔，探不出死活才通知（见第 12 节） | 已确认 |
| 依赖任务怎么自动推 | 派发那一刻就记 `assignee_id`，状态 `queued`；送达条件是「前置全齐 + 实例不忙」，不回 `ready`，也不加「打算派给谁」的列（见第 12 节） | 已确认 |

## 3. 改名（需求 1）

**跟着改的**

| 原来 | 现在 |
|---|---|
| 二进制 `bus` | `tbus` |
| 插件二进制 `bus-plugin-herdr` | `tbus-plugin-herdr` |
| `run/bus.sock`、`run/bus.lock` | `run/tbus.sock`、`run/tbus.lock` |
| `logs/bus.log` | `logs/tbus.log` |
| 环境变量 `BUS_PLUGIN_TIMEOUT_MS` | `TBUS_PLUGIN_TIMEOUT_MS` |
| 配置段 `[bus]` | `[tbus]` |
| 通知前缀 `[bus]` | `[tbus]` |
| `schema/bus.openrpc.json` | `schema/tbus.openrpc.json` |

手册（`SKILL.md`）、README、AGENTS.md、插件协议文档里的命令示例、安装脚本、发布工作流、测试夹具里出现的命令和文件名，全部跟着改。

**不动的**

- 根目录 `~/.task-bus`，环境变量 `TASK_BUS_HOME`。它们已经是 task 的全称。
- hc 终端的 label `task-bus=<实例编号>`。
- crate 名 `task_bus`、`task_bus_herdr`。
- 插件协议里的 `hello.params.bus`。它指的是总线的版本号，不是命令名。
- 2026-12-10 的设计文档和讨论纪要。它们是过程记录。

**删掉的**：`[tbus] wait_timeout` 和环境变量 `BUS_UNCLAIMED_MS`。两者都只给 `wait` 用，`wait` 删了（第 6 节），它们一起删。

## 4. 拉起参数（需求 2）

```console
$ tbus agent create worker --cwd /repo --arg -m --arg glm-4.6
```

- `--arg` 可以重复，按先后顺序追加在配置里种类命令的后面。上例的配置是 `command = ["mf"]`，实际拉起的是 `mf -m glm-4.6`。
- 值以 `-` 开头时要写成 `--arg=-m`，否则会被当成选项。
- 不给 `--arg` 就只执行配置里的命令。
- 同一个种类建两个 Agent 可以给不同的参数。想给某个种类固定一组参数，仍然可以写在配置的 `command` 里，`--arg` 接在它后面。

**线上和协议**

- `agent.create` 的参数多一个 `args: string[]`，缺省是空数组。
- 插件协议的 `start` 多一个可选的 `params.args`，没给就不出现。插件把它接在种类命令后面。
- 实际拉起的完整命令（种类命令加 `args`）记进 Agent 的 `extra.command`。
- 手册和 `tbus agent kinds` 里，种类的创建命令只显示配置里写的那一条；参数在创建时给，写进手册。

总线不认识任何运行时，不能自己拼命令，所以 `args` 只能原样交给插件。

## 5. 需求与调度模式（需求 4）

### 5.1 模型

需求是一条根任务，不建新表，地址就是 `j<n>`。

- `tasks` 加一列 `type TEXT NOT NULL DEFAULT 'task'`，取值 `task` 或 `req`。
- 子任务用 `tbus task add … --under j<n>` 挂在需求之下，任意深度。一条任务**所属的需求**是：沿 `parent_id` 走到根，根的 `type` 是 `req` 的那一条；不是的话就没有所属需求。
- 需求的**调度 Agent** 是需求任务的持有者，前提是需求正被持有（进行中或阻塞）。需求没人持有（还没领、调度 Agent 不在了）就没有调度 Agent，它下面的一切按现有规则走。
- 调度 Agent 是它整棵子树的经手人，这是现有范围规则推出来的，不另加规则。

### 5.2 命令

```console
$ tbus req init "给订单模块补齐接口" --summary "订单模块的 REST 接口" --scheduler dispatcher --cwd /repo
已建需求 j1「给订单模块补齐接口」，调度 Agent 是 r2（dispatcher）
```

完整的参数：`tbus req init <标题> --summary <简述> [--description-file 文件] --scheduler <种类|r地址|self> [--cwd 目录] [--name 名字] [--plugin 插件] [--arg 值]…`

`--scheduler` 有三种写法：

| 写法 | 做什么 | 需求的状态 |
|---|---|---|
| `self` | 调用方自己当调度 Agent。操作者不能写 `self`（`usage`） | 建出来就是进行中，持有者是调用方。自己加进来的终端领不了任务，所以在创建这一步直接算领走 |
| `r<n>` | 用已有的 Agent | 排队中，通知送过去；它 `tbus task next` 领取之后成为调度 Agent |
| 种类名 | 按 `agent create` 的规则拉起一个，再派给它。`--cwd` 必须给，`--arg` 原样交给 `agent create` | 同上 |

- 回显需求的地址和调度 Agent 的地址。`--json` 返回 `{"task": <任务视图>, "scheduler": <Agent 视图或 null>}`。
- 结束需求由调度 Agent 执行 `tbus task report j<n> done` 或 `failed`，子任务要先全部结束，是现有规则。
- 需求是根任务，不能建在别的任务之下。`task add` 建出来的都是 `task`。

### 5.3 上报与判定

总线不拦任何人，需求下的任务照常 `next`、`report`、`note`。判定权由编排决定：

- 任务的上下文在调度 Agent 手里时，执行方用 `tbus task note j<n> "进度或结果"` 上报，调度 Agent 读附注、判定并 `report`。
- 层级深的时候，上下文在中间那层 Agent 手里，由它判定自己子树里的任务，调度 Agent 不必插手。

**工具给的支持**只有两处：

1. `tbus task next` 输出末尾的「怎么申报」一段，在任务所属需求有调度 Agent 时多一行：`tbus task note j2 "进度或结果"   上报信息，由调度 Agent 或有上下文的上级判定`。
2. 手册加「调度模式」一节，写明这套约定。

## 6. 通知推送

### 6.1 主控不再等待

`tbus wait` 命令和 `task.wait` 方法删除，常驻进程里的阻塞等待逻辑一并删除。主控全程只响应通知。

### 6.2 通知哪些事

总线只在和「任务完成」有关的事上通知上级，别的事不上报，留在账本里，看板上看得到。

| 事件 | 通知谁 | 正文 | 怎么算送达 | 没送达怎么办 |
|---|---|---|---|---|
| 任务结束：完成、失败、丢失 | 上级 | `[tbus] j5「写接口」完成，运行 tbus task get j5 取结果` | 上级 `task get` 这条任务，记 `collected_time` | 送不进去按退避重试；送进去了但一直没取走，超过 `renotify_timeout` 再通知一次，直到取走 |
| 静默到期又探不出实例死活 | 上级 | `[tbus] j6「写测试」已经 30 分钟没有上报，也查不到执行者 r3 的实例状态。运行 tbus task get j6 确认它还在不在。` | 不需要回执 | 每个静默期只查、只提醒一次 |
| 调度模式下，执行方在任务上写附注 | 调度 Agent | `[tbus] j2 有新的上报，运行 tbus task notes j2 查看` | 不需要回执 | 每条附注通知一次；送不进去按退避重试，补送到为止 |

说明：

- **上级**是现有规则里的上级（`superior_of`）：沿父任务往上，第一个被持有的任务的持有者；没有就是创建者；都没有就是操作者。
- **收件人是操作者，或者已经不在了**：没有可通知的对象，不送。`collected_time` 留空，看板上看得到。
- **取消不算结束**，取消是有人主动处理的，不通知。
- **操作者 `task get` 不算回执**，只是看，不记 `collected_time`。
- **重派会清空 `collected_time`**，下次结束再通知。
- `task get` 从此是这条规则里唯一会记 `collected_time` 的动作，`wait` 里顺带取走结果的那一步删掉了。

**通知送进了运行时，不等于 Agent 看到了。** 所以结束的通知要等上级 `task get` 才算数。另外两类通知不需要回执：静默提醒下一个静默期还会再提醒，附注通知的回执是调度 Agent 读这条任务的附注，不读到就一直留着。

### 6.3 长时间没有上报

- 一条任务进行中或阻塞时，从最近一次上报起，超过 `silent_timeout` 没有新的上报，就先去看一眼执行方的实例还在不在（见第 12 节）——还在就不通知。
- **最近一次上报**是持有者的申报（`report`）和持有者写的附注里最晚的那一次。一次都没有，就取任务进入进行中或阻塞的时间。
- **`silent_timeout` 按任务定**：配置 `[tbus] silent_timeout` 给默认值，单位分钟，配置里不写就是 30。派任务时用 `--silent-timeout <分钟>` 覆盖：
  - `tbus task add … --to r2 --silent-timeout 120`
  - `tbus task dispatch j1 --to r2 --silent-timeout 120`
  - 线上是 `task.add` 和 `task.dispatch` 的 `silent_timeout` 字段，单位分钟，必须是正数，否则 `invalid_params`。重派时可以重新给。
- 账本 `tasks` 加一列 `silent_timeout INTEGER`（毫秒，空表示用配置的默认值）。
- 任何模式都适用。有新的申报或附注之后重新计时。

### 6.4 通知怎么送、怎么重试

- 通知都经插件的 `deliver` 送，和执行 Agent 的任务通知走同一条路。
- **送不进去就自动重试**：从 1 秒起每次翻倍，最长 60 秒，直到送进去，或者这件事已经不用通知了（任务被重派、上级取走了结果）。这修订了原设计第 10.5 节「总线自己不重试」。
- **执行 Agent 的任务通知同样自动重试**。原来送不过去要等上级重新派发，现在上级不再管这件事。
- **常驻进程什么时候看有没有要通知的**：账本每次变化之后看一次；另外每 10 秒看一次，因为静默提醒是按时间到的，账本不变也要到点触发。两次取值是初值【待核】。
- 「有没有要通知的」是一个纯函数：吃账本快照和当前时间，吐出这次要送的通知列表。重试的退避时刻记在内存里，不落账。

### 6.5 账本为此加的列

都在 `tasks` 上，直接写进 `0001_init.sql`：

| 列 | 含义 |
|---|---|
| `result_notified_time` | 结果通知最近一次送进运行时的时间。空：还没送进去过 |
| `silent_checked_time` | 静默到期最近一次处理的时间：探到实例还在就记检查，探不出死活就记提醒。每一期只处理一次 |
| `notes_notified_time` | 调度模式下，已经通知给调度 Agent 的附注里最晚一条的时间 |

`collected_time` 保留，含义不变。

## 7. 查询接口（需求 3）

### 7.1 怎么接

看板直接连 `~/.task-bus/run/tbus.sock`，一行一条 JSON 地发 JSON-RPC 2.0 请求，一行读一条回复。**不需要先 `hello`**：常驻进程不再要求连接的第一条消息是 `hello`，任何方法都可以直接调。`tbus schema` 输出的 OpenRPC 文档是接口的契约。

- 请求里不带身份变量的调用方就是操作者，看得到整本账。看板进程不要带着身份变量去连。
- 命令行客户端照旧先 `hello`，它要从回答里拿到身份变量的名单。
- README 加一节「接入看板」，写清连接方式和下面的字段。

### 7.2 `task.list`（命令 `tbus task ls`）

**新加的筛选参数**

| 参数 | 含义 |
|---|---|
| `req` | 只列属于这个需求的任务，`j1` 这样的地址 |
| `states` | 只列这些状态的任务，可以给多个，比如 `running`、`done` |
| `assignee` | 只列派给这个 Agent 的任务，`r2` 这样的地址 |

原有的 `under`（只看某个任务的子树）和 `all`（连结束的也列）不变。命令行对应 `--req`、`--state`（可重复）、`--assignee`。

**每条任务多出的字段**

| 字段 | 含义 |
|---|---|
| `type` | `task` 或 `req` |
| `requirement` | 所属需求的地址，没有就是 `null` |
| `scheduler` | 所属需求的调度 Agent 的地址，没有就是 `null` |
| `create_time`、`update_time` | 创建、最近更新的时间，毫秒 |
| `ended_time` | 结束的时间，没结束是 `null` |
| `notes` | 附注的条数 |
| `silent_timeout` | 这条任务的静默时限，分钟；没有按任务指定过就是 `null` |

结果正文不进列表，单条可能有 1 MiB，用 `task.get` 取。

### 7.3 `req.list`（命令 `tbus req ls`）

每个需求一条：

| 字段 | 含义 |
|---|---|
| `id`、`title`、`summary`、`state` | 同任务 |
| `scheduler` | 调度 Agent 的地址，没有就是 `null` |
| `counts` | 全部后代按状态计数：`total`、`open`、`done`、`failed`、`lost`、`cancelled` |
| `create_time`、`update_time`、`ended_time` | 毫秒 |

`agent.list` 不变。

## 8. 命令表的变化

| 变化 | 命令 | 方法 |
|---|---|---|
| 新增 | `tbus req init` | `req.init` |
| 新增 | `tbus req ls` | `req.list` |
| 删除 | `tbus wait` | `task.wait` |
| 加参数 | `tbus agent create … [--arg 值]…` | `agent.create` |
| 加参数 | `tbus task add … [--silent-timeout 分钟]` | `task.add` |
| 加参数 | `tbus task dispatch … [--silent-timeout 分钟]` | `task.dispatch` |
| 加参数 | `tbus task ls … [--req j] [--state 状态]… [--assignee r]` | `task.list` |

`req.init` 可能报出的错误：`usage`（操作者写了 `self`）、`invalid_params`、`not_found`（`r<n>` 不在范围内）、`unavailable`、`gone`。

## 9. 测试

先写测试，放在 `#[cfg(test)]`，测试名描述行为。

- **规则**（`runtime/rules.rs`）：所属需求、调度 Agent 的推导。
- **流转**（`runtime/flow.rs`）：`self` 直接领走需求；`type` 是 `req` 的任务不能有父任务。
- **通知的判定**（新模块，纯函数）：三类通知各自的触发条件、去重、再通知、收件人不在时不送。
- **账本**（`store.rs`）：新列的读写。
- **协议**：`start` 带 `args` 的示例能被核心和插件两侧解析；不带 `args` 的旧形状也认。
- **端到端**（`cargo test --workspace`，默认用假 `hc` 和 `fake_agent`）：
  - 主控建任务并派发，执行方做完申报，主控的终端收到「完成，运行 tbus task get」的通知；主控 `task get` 之后不再通知；一直不 `task get` 的会再通知。
  - 任务超过静默时限没有上报，探活说实例还在，上级收不到任何消息；实例不在的转丢失；探不出死活的，上级收到提醒。
  - 带 `--after` 和 `--to` 建的任务，前置完成之后总线自己把通知送给那个 Agent；前置没完成时不能申报。
  - `req init` 的三种写法；调度模式下执行方写附注，调度 Agent 收到通知。
  - `--arg` 追加到种类命令后面，记进 `extra.command`。
  - `task.list` 的三个筛选和 `req.list` 的计数。
  - 看板不带 `hello` 直接调 `task.list` 能成功。
- **文档一致性**：手册和命令表一致（已有的测试）；`tbus schema` 的输出和 `schema/tbus.openrpc.json` 一致（已有）。
- 原来依赖 `wait` 的端到端测试改写：主控一侧改成从假 `hc` 记录的送达里断言收到了通知。

## 10. 文档同步

- `crates/task_bus/src/SKILL.md`：命令全部改成 `tbus`；删 `wait` 一段；加 `req init`、`req ls`；`agent create` 加 `--arg`；`task add`、`task dispatch` 加 `--silent-timeout`；`task ls` 加筛选；加「调度模式」和「通知」两节。
- `README.md`：命令名、配置示例（`[tbus]`、种类的 `command` 只写启动程序、`silent_timeout`）、主控的流程改成收通知、「接入看板」一节。
- `AGENTS.md`：「主控只管建任务和等结果」改成收结果通知；出现的 `bus` 命令改名。
- `docs/references/plugin-protocol.md`：`start` 的 `params.args` 和示例；环境变量改名；示例里的命令名。

## 12. 2026-12-15 补充裁定

实现之后回过头补的两条，改的是第 6、7 节的细节，并入了这一版。

### 12.1 静默到期先探活，不盲通知

**问题**：执行 Agent 连着写半小时代码、一次也不调 `tbus`，是正常的。只按「多久没上报」就通知上级，长任务必然误报；总线也确实没有「它还在干活」的观测通道——`busy()` 是从任务状态推导的，不是事实。

**裁定**：

1. 静默到期不直接发通知，先对执行方的实例调一次插件 `probe`（对账已经在用）。
2. 实例还在：只记 `silent_checked_time`，不通知任何人。长时间不申报不等于出问题。
3. 实例不在：走已有的 `instance_gone`，任务转 `lost`，按「任务结束」通知上级。
4. `probe` 调不上、超时、回答不成形：这才算异常，通知上级「查不到实例状态」。
5. 每一期（`silent_timeout`）检查一次，实例一直在就每期记一笔。

判定在 `notify::plan`：产出两类东西，`Notice`（要送的通知）和 `Check`（要探活的任务）。探活在 `Core::probe_checks`，按插件分组批量调 `probe`。

### 12.2 依赖任务：派发即记，送达等前置

**问题**：`after` 只让任务停在 `waiting`，前置齐了转 `ready`，然后没有人推它。`--after` 和 `--to` 一起给还会直接 `not_dispatchable`——建出来是 `waiting`，而派发不接受 `waiting`。

**裁定**：

1. `queued` 的含义收窄成「已经派给某人、还没送到」，等前置也停在这里。`waiting` 只表示「还没派给任何人」。
2. `dispatch` 接受 `waiting` 起点：调用方说「我把 j2 派给 r2，它依赖 j1」，账本立刻记 `assignee_id = r2`、状态 `queued`。调用语义和派一条普通任务完全一样，区别只在送达时机。
3. 送达条件变成「前置全齐 + 实例不忙 + 还没送过」：`flow::next_delivery` 在排队任务里挑前置齐了的队头，等前置的不挡后面的（否则编号小的等前置任务会把队列堵死）。
4. `claim` 同样只领前置齐了的任务；`flow::report` 对等前置的排队任务报 `prereqs_pending`（退出码 9），否则执行方可以越过前置直接开干。
5. 一条任务结束之后，`Core::pump_queued` 扫一遍账本，把因为这一轮变可送达的实例都推一遍；通知循环每轮也扫一次兜底。
6. **不加「打算派给谁」的列**。`assignee_id` 就是「派给谁」，派发那一刻写；多一列等于把「派发意图」和「派发事实」拆成两份账，调用语义也割裂。

## 13. 留给实现者

- 重试的退避表、每 10 秒的扫描怎么挂在常驻进程上（扫描间隔可用 `TBUS_NOTIFY_TICK_MS` 改，测试用）。
- 送不过去的原因记在哪里：先只写日志。
- `task.list` 的 `notes` 计数和 `req.list` 的 `counts` 用一次分组查询还是逐条数，账本小，哪种简单用哪种。
- 通知正文的最终措辞。
