# multi-agent-task-bus

A task bus for multi-agent systems: the todo list is the only goal, agents never see each other, and every runtime plugs in.

以需求任务为中心、把多个 Agent 的协作串起来的任务总线，用 Rust 实现，命令行叫 `tbus`。

## 定位

- **完成任务是唯一目标。** 工具眼里只有一份 todo；一个需求拆出来的任务全部结束，才算完成。
- **Agent 之间互不可见。** 总线上没有「给某个 Agent 发消息」这个动作，Agent 之间唯一的通道是任务的状态。执行 Agent 只能领取任务、申报自己那个任务的状态；主控只能建任务、查看或等待任务状态。
- **调度完全交给总线。** 哪个任务什么时候交给谁、结果放在哪里，由总线负责，Agent 不需要关心 A2A。
- **运行时可插拔。** Agent 的创建和任务交付因运行时而异，由运行时扩展插件实现。插件提供统一的入口，主控只认 Agent 的名字，不需要感知运行时。
- **账本是唯一记录。** 任务、Agent 的登记和流转都记在总线的账本里，不依赖任何一次通知，也不怕主控忘记。

## 要解决的问题

主控 Agent 给多个执行 Agent 派任务时，为了同步状态，执行 Agent 往往知道怎么找到主控。于是：

- 执行 Agent 可以随时触达主控，发来与任务无关的信息；
- 状态靠消息传来传去，没有谁保管记录，任务会丢失。

## 三个模块

| 模块 | 职责 |
|---|---|
| 任务建模 | 任务的记录与状态：先后、主子、结果 |
| Agent 注册 | 哪些 Agent 可以派，由哪个插件提供 |
| 运行时扩展 | 每种运行时一个插件：拉起 Agent 实例、交付任务、报告实例的生死 |

## 使用

构建：`cargo build --release`，产物是 `target/release/tbus` 和 `target/release/tbus-plugin-herdr`。也可以在 GitHub 的 Releases 页下载对应平台的发布包：解压后运行 `./install.sh`——`tbus` 装到应用根目录 `~/.task-bus/bin/` 并自动加入 PATH，插件装到 `~/.task-bus/plugins/tbus-plugin-herdr/`，没有配置文件时自动生成一份默认配置（已有的不动）；macOS 上脚本会给两个二进制去掉下载带来的隔离属性，重新运行即可直接用。安装后当前终端需先执行脚本提示的 `source ~/.zshrc`（或新开终端）才能用 `tbus`。

发版：从 master 开 `release/vX.Y.Z` 分支，在 `docs/releases/vX.Y.Z.md` 写版本说明，开 PR 合入 master；合并后 Release 工作流自动校验、打包并创建 tag 和 GitHub Release（详见[发版说明](docs/releases/README.md)）。

配置在根目录的 `config/config.toml`，根目录缺省是 `~/.task-bus`，也可以用环境变量 `TASK_BUS_HOME` 指到别处。最小的一份，以 herdr-core 运行时为例：

```toml
[tbus]
silent_timeout = 30             # 任务多久没有一点动静就先探一次活（分钟），缺省 30；派任务时可以按任务覆盖
renotify_timeout = 5            # 结果通知送达后上级多久没取走就再通知一次（分钟），缺省 5

[plugin.herdr-core]
command = ["tbus-plugin-herdr"]  # 插件的拉起命令：裸名先找 <根目录>/plugins/<名>/<名> 或 <根目录>/plugins/<名>，再按 PATH 找；带 / 的路径原样使用
detect = "HC_TERMINAL_ID"       # 总线靠这个变量认调用方是谁（见下）
hc = "hc"                       # herdr 运行时的命令行入口，缺省就是 hc
ready_timeout = 30              # 拉起之后等 Agent 就绪的秒数，缺省 30

[plugin.herdr-core.agent.worker]
summary = "干活的执行 Agent"
command = ["mf"]                # 启动这种 Agent 的命令；模型这类参数在创建时用 --arg 给

[plugin.herdr-core.params]
start = ["--no-notify"]         # 透传给运行时的额外参数：拉起终端时不发通知
```

`agent.<种类>` 可以配多段，`tbus agent create <种类>` 按名字取用。创建时给的 `--arg` 按先后接在种类的 `command` 后面，例如 `tbus agent create worker --cwd /repo --arg -m --arg glm-4.6` 拉起的就是 `mf -m glm-4.6`；值以 `-` 开头时写成 `--arg=-m`。总线自己只读 `command` 和 `detect`，这段里其余的键在握手时原样交给插件。`detect` 是给总线看的：它在插件握手之前就知道该看调用方环境里的哪个变量来认人——插件还没起来时，带着这个变量的调用方会收到报错，而不会被当成操作者。herdr 拉起的终端挂在「第一次启动总线的那个终端」之下（Herdr Desktop 中显示在它的子项），之后换了终端派活也不跟着换；想换身份，先 `tbus server stop`，再从新的终端里运行一次 `tbus`。`params.start = ["--no-notify"]` 关掉拉起时的通知提示。herdr-core 插件的完整配置（`hc` 的位置、Agent 种类、各功能的参数）见[技术设计](docs/superpowers/specs/2026-12-10-task-bus-design.md)第 13 节。没有配置文件就是没有插件；第一条 `tbus` 命令会顺手把常驻进程拉起来。

herdr-core 插件在握手时会把 `agent.<种类>` 里不带 `/` 的程序名按自己的 PATH（继承自 `tbus` 常驻进程）解析成绝对路径再交给 `hc run`——herdr-core 的 core 进程常由 launchd 拉起，PATH 里没有用户 shell 的那些目录，写裸名 `mf` 也不会找不到；`register` 上报的种类命令与拉起时用的是同一份解析结果。

### 常驻进程

每条 `tbus <命令>` 都是一次性的短进程，它连到同根目录的**常驻进程**（Unix socket，`~/.task-bus/run/tbus.sock`）干活：常驻进程持有账本和插件连接，第一次使用时自动拉起，之后一直活着。同一个根目录同时只有一个常驻进程（锁文件保证）。

| 命令 | 作用 |
|---|---|
| `tbus server status` | 看常驻进程的 pid、已运行时长和各插件的状态（`starting`/`ready`/`down`/`unavailable`）。没在跑会顺手拉起再报 |
| `tbus server stop` | 让常驻进程回完当前请求后优雅退出；没在跑也返回成功。**不停 Agent 实例**——hc 终端照常活着 |
| `tbus server restart` | 停掉常驻进程并按当前配置拉起一个新的，返回新进程状态；**不停 Agent 实例**。改了 `config.toml` 之后用它让配置生效 |
| `tbus serve` | 常驻进程本体（隐藏命令，自动拉起内部用的；想前台看日志可以手动跑） |

`stop` 之后再跑任何 `tbus` 命令，客户端会再次自动拉起——停常驻进程不影响 Agent 干活，只在换根目录/换身份时才需要。配置只在常驻进程启动时读一次，改了 `config/config.toml` 用 `tbus server restart` 生效。日志在 `~/.task-bus/logs/`：常驻进程写 `tbus.log`，每个插件写 `plugin-<名字>.log`，排查问题先看这两个文件。

主控的流程。主控在自己所在运行时的终端里调 `tbus`，总线检测出运行时，把它登记成 `r1`（下面的输出是真实格式）：

```console
$ tbus agent ls
1（r1）
$ tbus agent create worker --cwd /repo --arg -m --arg glm-4.6
已建 r2（worker），运行时 ID 是 t8q
$ tbus task add "写接口" --summary "给订单模块补齐增删改查的 REST 接口" --to r2
j1 排队中：写接口
```

之后主控什么都不用做。执行 Agent 做完申报，总线把结果通知推进主控的终端：

```
[tbus] j1「写接口」完成，运行 tbus task get j1 取结果。
```

```console
$ tbus task get j1
j1 完成：写接口
```

主控 `task get` 这条任务，才算通知送到了；一直不取，总线隔一段时间（缺省 5 分钟）再通知一次，直到取走。总线只在三件事上通知：任务结束、静默到期又探不出实例死活、调度模式下执行方的上报。

静默这一条是有意收窄的：执行 Agent 埋头干半小时代码、一次也不调 `tbus`，是正常的。所以到了 `silent_timeout`（派任务时可用 `--silent-timeout <分钟>` 按任务指定）总线先去问插件实例还在不在——还在就只记一笔，不惊动任何人；不在了按「实例没了」处理，任务转丢失；只有插件答不上来、分不清死活时才通知上级。可派、阻塞、卡在前置、送不过去、没人领这些都不通知，`tbus task ls` 和看板上看得到。通知送不进去时总线自己按退避重试，不需要谁来重新派发。

执行 Agent 的流程——收到「新任务」的通知之后领取全文，干完申报：

```console
$ tbus task next
j1  写接口
简要描述：给订单模块补齐增删改查的 REST 接口
状态：进行中
--- 全文 ---
……
--- 怎么申报 ---
……
$ tbus task report j1 done --result "接口写好了"
j1 完成：写接口
```

每条命令什么时候用、`--json` 后给哪些字段，运行 `tbus --skill` 看手册；要查方法的精确参数和返回值，用 `tbus schema`。

### 需求与调度 Agent

一件需求要分给多个 Agent 做时，用 `tbus req init` 建一条需求，并指定负责调度的 Agent：

```console
$ tbus req init "给订单模块补齐接口" --summary "订单模块的 REST 接口" --scheduler dispatcher --cwd /repo
已建需求 j1「给订单模块补齐接口」，调度 Agent 是 r2（dispatcher）
$ tbus task add "写接口" --summary "…" --under j1 --to r3
j2 排队中：写接口
```

`--scheduler` 有三种写法：种类名是新拉起一个（`--cwd` 必须给），`r<n>` 是用已有的 Agent，`self` 是调用方自己当调度 Agent。后续的任务都挂在需求之下（任意深度）。需求被领取之后，它下面的任务就在调度模式里：执行方用 `tbus task note <j> "进度或结果"` 上报，总线把每条上报通知给调度 Agent，由调度 Agent（或者更有上下文的上级）读附注、分析产物，用 `tbus task report` 判定任务有没有完成。这是约定而不是限制，`report` 对执行方照常可用。`tbus req ls` 列出每个需求和它全部后代的进度。

以 r1（主控）建需求 j1 派给 r2（调度 Agent）为例：

```mermaid
flowchart TD
    r1{{"r1 创建者（主控）"}}
    r2{{"r2 调度 Agent"}}
    r3{{"r3 执行方"}}
    r4{{"r4 执行方"}}
    j1["j1 需求"]
    j2["j2 子任务"]
    j3["j3 子任务"]
    j1 -->|子任务| j2
    j1 -->|子任务| j3
    r1 -. req init 建需求并派给 r2 .-> j1
    r1 -. task add 拆分派发 .-> j2
    r1 -. task add 拆分派发 .-> j3
    r2 -. 领取并监控 .-> j1
    r2 -. task report 判定 .-> j2
    r2 -. task report 判定 .-> j3
    r3 -. 领取执行 .-> j2
    r4 -. 领取执行 .-> j3
```

### 接入看板

看板不经过命令行，直接连常驻进程的 socket（`~/.task-bus/run/tbus.sock`）发 JSON-RPC 2.0 请求：一行一条 JSON，写一行请求、读一行回复。不需要先 `hello`；请求里不带身份变量，调用方就是操作者，看得到整本账。`tbus schema` 输出的 OpenRPC 文档是接口的契约。

```console
$ printf '%s\n' '{"jsonrpc":"2.0","id":1,"method":"task.list","params":{"all":true}}' | nc -U ~/.task-bus/run/tbus.sock
{"jsonrpc":"2.0","id":1,"result":[…]}
```

常用的几个方法：

| 方法 | 参数 | 返回 |
|---|---|---|
| `task.list` | `all`（连结束的也列）、`under`（某个任务的子树）、`req`（属于某个需求）、`states`（状态数组）、`assignee`（派给谁）；都可以省 | 任务数组：`id`、`title`、`summary`、`state`、`parent`、`requirement`、`scheduler`、`assignee`、`attempt`、`ended`、`collected`、`create_time`、`update_time`、`ended_time`、`notes`（附注条数）等 |
| `req.list` | 无 | 需求数组：`id`、`title`、`state`、`scheduler`、`counts`（后代按状态计数）、三个时间 |
| `task.get` | `id`；`description`、`events` 可选 | 一条任务的详情，含结果、附注；可选全文和流转记录 |
| `agent.list` | 无 | Agent 数组 |

结果正文不在 `task.list` 里，用 `task.get` 取。看板进程不要带着身份变量（如 `HC_TERMINAL_ID`）去连，否则会被当成某个 Agent，只能看到它范围内的记录。

## 状态

核心与 herdr-core 插件均已实现：技术设计第 1 节的六步主线有端到端测试盖着；herdr-core 插件有假 `hc` 的插件测试和端到端测试，真实 `hc` 的集成测试在装了 `hc` 且本机 core 在跑时也会跑，插件协议做过纸面检验（见[插件协议](docs/references/plugin-protocol.md)）。真实 Agent 的冒烟测试标了 `#[ignore]`——它花钱，跑之前须经人同意。讨论的结论见 [需求讨论纪要](docs/discussions/2026-12-10-task-bus-discussion.md)，技术设计见 [技术设计](docs/superpowers/specs/2026-12-10-task-bus-design.md)；改名、`--arg`、查询接口、需求与推送通知的修订见 [2026-12-15 的设计](docs/superpowers/specs/2026-12-15-tbus-req-design.md)。
