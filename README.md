# multi-agent-task-bus

A task bus for multi-agent systems: the todo list is the only goal, agents never see each other, and every runtime plugs in.

以需求任务为中心、把多个 Agent 的协作串起来的任务总线，用 Rust 实现。命令暂称 `bus`。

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

构建：`cargo build --release`，产物是 `target/release/bus`。

配置在根目录的 `config/config.toml`，根目录缺省是 `~/.task-bus`，也可以用环境变量 `TASK_BUS_HOME` 指到别处。最小的一份，以 herdr-core 运行时为例：

```toml
[bus]
wait_timeout = 180              # bus wait 一次最多等多久（秒），缺省 180

[plugin.herdr-core]
command = ["bus-plugin-herdr"]  # 插件的拉起命令，不在 PATH 上就写绝对路径
```

总线只读 `command`，这段里其余的键在握手时原样交给插件；herdr-core 插件的完整配置（`hc` 的位置、Agent 种类、各功能的参数）见[技术设计](docs/superpowers/specs/2026-12-10-task-bus-design.md)第 13 节。没有配置文件就是没有插件；第一条 `bus` 命令会顺手把常驻进程拉起来。

主控的流程。主控在自己所在运行时的终端里调 `bus`，总线检测出运行时，把它登记成 `r1`（下面的输出是真实格式）：

```console
$ bus agent ls
1（r1）
$ bus agent create reviewer --cwd /repo
已建 r2（reviewer），运行时 ID 是 t8q
$ bus task add "写接口" --summary "给订单模块补齐增删改查的 REST 接口" --to r2
j1 排队中：写接口
$ bus wait
j1 写接口 完成 ended
$ bus task get j1
j1 完成：写接口
```

`bus wait` 回来的每件事都要主控处理：`ended` 就去取结果，`blocked` 就在任务上写附注答复，处理完再 `wait` 直到它说「没有要等的任务」。

执行 Agent 的流程——收到「新任务」的通知之后领取全文，干完申报：

```console
$ bus task next
j1  写接口
简要描述：给订单模块补齐增删改查的 REST 接口
状态：进行中
--- 全文 ---
……
--- 怎么申报 ---
……
$ bus task report j1 done --result "接口写好了"
j1 完成：写接口
```

每条命令什么时候用、`--json` 后给哪些字段，运行 `bus --skill` 看手册；要查方法的精确参数和返回值，用 `bus schema`。

## 状态

核心已实现：技术设计第 1 节的六步主线有端到端测试盖着。herdr-core 插件见第二份计划。讨论的结论见 [需求讨论纪要](docs/discussions/2026-12-10-task-bus-discussion.md)，技术设计见 [技术设计](docs/superpowers/specs/2026-12-10-task-bus-design.md)。
