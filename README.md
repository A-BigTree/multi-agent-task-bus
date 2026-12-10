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

## 状态

需求和技术设计已定，尚无实现。讨论的结论见 [需求讨论纪要](docs/discussions/2026-12-10-task-bus-discussion.md)，技术设计见 [技术设计](docs/superpowers/specs/2026-12-10-task-bus-design.md)。
