# bus

`bus` 是多 Agent 任务总线的命令行。这份手册写给调 `bus` 的 Agent：每条
命令一段——它做什么、什么时候用、`--json` 后返回哪些字段。命令每加一组，
手册就补一段，和代码一起更新。

输出的分界：成功的输出默认是人看的一行文字；加 `--json` 得到单行 JSON，
给程序解析。出错时 stderr 永远是 `{"error":{"kind","message","hint"}}`：
`kind` 是稳定的错误标识，`hint` 是下一步建议（可能为空）；退出码由
`kind` 决定——`usage` 是 2、`not_found` 3、`unavailable` 5、
`invalid_params` 6、状态冲突类 9、其余 1。要查方法的确切参数和返回值，
用 `bus schema`。

## bus agent create <种类> --cwd <目录> [--name 名字] [--plugin 插件]

建一个 Agent：让插件拉起一个实例，账本记下编号和映射，状态从 starting
走到 idle。目录必须给。种类是 `bus agent kinds` 里列的；缺省用调用方
所在运行时的插件建，它没有这个种类而别的插件恰好只有一个同名种类时，
就用那个插件；名字缺省用种类名。

什么时候用：手头的活要分给下级去做。

`--json` 后的字段：`id`（`r2` 这样的编号）、`name`、`runtime`（插件名）、
`runtime_id`（运行时那边的标识）、`state`、`origin`（`created`）、
`owner`（创建者的编号）、`under_task`、`cwd`、`extra`、`busy`。

## bus agent ls

列出自己范围里的 Agent：它自己、它创建的，还有它经手任务的子树里挂着
的；操作者看整本账。已经 `gone` 的也在列，看 `state` 分辨。

什么时候用：挑一个能接活的 Agent，或者看自己名下有哪些。

`--json` 后的字段：数组，每项同 `bus agent create` 的返回；`origin` 是
`joined`（自己加进来的）或 `created`（总线拉起的），`busy` 表示手上
有没有正在干的活。

## bus agent kinds

现在能建的种类：名字、运行时、说明、创建命令。内容来自插件登记，
不落账。

什么时候用：建 Agent 之前看有什么种类、每种是干什么的。

`--json` 后的字段：数组，每项是 `name`、`runtime`（哪个插件能建）、
`summary`、`command`（拉起命令，可能为空）。

## bus agent stop <r>

让插件停掉这个实例，账本记成 `gone`。谁能停：创建它的人、它自己、
操作者，以及它所在任务子树的经手人。不在的不能再停（`gone`，退出
码 9）。名下的任务不会跟着消失，要继续就得重派。

什么时候用：下级卡死了，或者活干完收摊。

`--json` 后的字段：同 `bus agent create`，`state` 是 `gone`。

## bus agent claim <r>

认领：把这个 Agent 的映射换成调用方现在的终端，旧终端从此算新来的。
换一个终端接着干一个 Agent 的活时用。调用方名下已经有东西（创建的
Agent、任务）时被拒（`not_claimable`，退出码 9）；对应着一条名下没有
东西的空记录时，那条空记录作废。

什么时候用：旧终端关了，在新终端里接手原来的编号。

`--json` 后的字段：同 `bus agent create`，`runtime_id` 是现在这个终端的。

## bus server status

看常驻进程和各插件的状态。没有常驻进程时，这条命令会顺手把它拉起来再回
状态，所以"确认总线在不在跑"用它一条就够。

什么时候用：派任务之前确认总线可用；插件没起来时看它的 `state`。

`--json` 后的字段：`pid`（常驻进程号）、`uptime_ms`（已运行毫秒数）、
`version`（总线版本）、`plugins`（数组，每项是插件名 `name` 和状态
`state`；状态有 ready、unavailable、down）。

## bus server stop

让常驻进程回完这条就退出。它不会拉起新的常驻进程；没有在跑的就当成功，
`--json` 后返回 `{"stopped": false}`。收摊用这条命令，别直接 kill。

什么时候用：这个根目录的活全部干完了，或者要换根目录之前。

## bus schema

打印总线的 OpenRPC 文档：每个方法的参数、返回值和可能报出的错误。`bus`
的每条命令背后就是一个方法；想绕过命令行直接调方法，或者想知道某条命令
的精确返回结构，先看它。接口变了它跟着变，以它为准。输出本身就是这份
文档，带不带 `--json` 都是（带时是紧凑单行）。
