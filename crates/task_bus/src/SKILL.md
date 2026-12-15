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
`runtime_id`（运行时那边的标识）、`state`、`gone_reason`（不在的原因，
活着就是没有）、`origin`（`created`）、`owner`（创建者的编号）、
`under_task`、`cwd`、`extra`、`busy`。

## bus agent ls

列出自己范围里的 Agent：它自己、它创建的，还有它经手任务的子树里挂着
的；操作者看整本账。已经 `gone` 的也在列，看 `state` 分辨。

什么时候用：挑一个能接活的 Agent，或者看自己名下有哪些。

`--json` 后的字段：数组，每项同 `bus agent create` 的返回；`origin` 是
`joined`（自己加进来的）或 `created`（总线拉起的），`busy` 表示手上
有没有正在干的活，`gone_reason` 是不在的原因。插件起不来时，它名下
拉起中的记录会在对账时标成 `gone`，`gone_reason` 是「插件不可用，拉起
没有完成」；实例若其实起来了，用 `hc ls --all --label task-bus=<编号>`
找到后手停。

## bus agent kinds

现在能建的种类：名字、运行时、说明、创建命令。内容来自插件登记，
不落账。

什么时候用：建 Agent 之前看有什么种类、每种是干什么的。

`--json` 后的字段：数组，每项是 `name`、`runtime`（哪个插件能建）、
`summary`、`command`（拉起命令，可能为空）。

## bus agent stop <r>

让插件停掉这个实例，账本记成 `gone`。谁能停：创建它的人、它自己、
操作者，以及它所在任务子树的经手人。拉起中的也能停，记的原因是
「拉起中断，手动停止」。不在的不能再停（`gone`，退出码 9）。名下的
任务不会跟着消失，要继续就得重派。

什么时候用：下级卡死了，或者活干完收摊。

`--json` 后的字段：同 `bus agent create`，`state` 是 `gone`，
`gone_reason` 是停掉的原因。

## bus agent claim <r>

认领：把这个 Agent 的映射换成调用方现在的终端，旧终端从此算新来的。
换一个终端接着干一个 Agent 的活时用。调用方名下已经有东西——活着创建
的 Agent，或者派给它还没结束的任务——时被拒（`not_claimable`，退出码 9）；
对应着一条名下没有东西的空记录时，那条空记录作废。

什么时候用：旧终端关了，在新终端里接手原来的编号。

`--json` 后的字段：同 `bus agent create`，`runtime_id` 是现在这个终端的。

## bus task add <标题> --summary 简述 [--description-file 文件] [--under j] [--after j]… [--to r]

建一条任务：标题必给，给 Agent 看的简述必给；全文从 `--description-file`
读，`-` 是标准输入，不带就没有全文。`--under` 把任务建在某个任务之下，
父任务要还没结束、而且调用方是它的经手人；`--after` 列出要先完成的
前置，有一条没完成它就停在 waiting。带 `--to` 时建好就派给那个 Agent，
通知随即送过去，状态是 queued。

什么时候用：给下级派一件新活，或者先把任务挂上去等前置完成。

`--json` 后的字段：`id`（`j1` 这样的编号）、`title`、`summary`、`state`
（`ready` 或 `waiting`，带 `--to` 是 `queued`）、`parent`（父任务的编号）、
`after`（前置编号的数组）、`owner`（创建者的编号）、`assignee`、
`attempt`（第几次派工）、`delivered`（通知送到没有）、`delivery_error`、
`ended`（到没到终态）、`collected`。

## bus task dispatch <j> --to <r>

把任务派给一个 Agent：账本记成 queued，通知送过去，它 `bus task next`
领取之后开始干。能派的是可派的任务，失败、丢失、已取消的也行（重派，
另起一次尝试）；派给不在的 Agent 报错，两种情形分开：地址从未存在过的
报 `not_found`（退出码 3），存在过、现在已经不在了的报 `gone`（退出码
9）。任务状态不对或它已经排队报 `not_dispatchable`（退出码 9）。

什么时候用：建任务时没带 `--to`，或者没做成的任务要换人重做。

`--json` 后的字段：同 `bus task add`，`state` 是 `queued`，`assignee` 是
派给的那个 Agent。

## bus task cancel <j>

取消一条还没被领取的任务：能取消的是待前置、可派、排队中的，还有没被
持有的容器；没结束的后代一起取消。正在被干着的报 `held`（退出码 9），
后代里有进行中的报 `has_running_children`（退出码 9），已经结束的报
`not_dispatchable`。

什么时候用：活不做了，或者上层任务的方向变了。

`--json` 后的字段：同 `bus task add`，`state` 是 `cancelled`。

## bus task ls [--under j] [--all]

列出自己范围里的任务，按编号升序。默认只列没结束的；`--all` 连结束的
也列上；`--under` 只看某个任务的子树（它自己也在内）。

什么时候用：看看手头有哪些活、各是什么状态。

`--json` 后的字段：数组，每项同 `bus task add` 的返回。

## bus task get <j> [--description] [--events]

看一条任务的详情；范围外的任务当不存在（`not_found`，退出码 3）。默认
给状态、前置、附注；`--description` 连全文一起给，`--events` 连状态流转
记录一起给。

什么时候用：领取之前看全文，或者接手别人的任务时先看它走到哪了。

`--json` 后的字段：`bus task add` 的全部字段，加上 `result`（Agent 交回
来的结果）、`blocked_by`（数组，每项是前置的 `id` 和它现在的 `state`）、
`notes`（数组，每项是 `id`、`author`、`text`、`create_time`）；带了
`--description` 有 `description`，带了 `--events` 有 `events`（数组，
每项是 `from`、`to`、`actor`、`detail`、`time`）。

## bus task next

领取派给自己的下一条任务：拿到编号最小的排队任务，转进行中，回它的标题、
简要描述、状态、全文和已有的附注；末尾带一段固定的申报说明。没有派来的
任务就立刻回「没有」，不阻塞；手上有活也照样能领。领取是总线拉起的执行
Agent 的事：操作者和自己加进来的终端领不了（`usage`，退出码 2）——人的
终端要接手执行实例，用 `bus agent claim`。

什么时候用：收到新任务的通知之后领全文，或者干完手头的来看看有没有新活。

`--json` 后的字段：同 `bus task get`，连 `description`（全文）一起给；
没有派来的任务是 `null`。

## bus task report <j> <running|blocked|done|failed> [--note 问题] [--result 文字] [--result-file 文件]

申报进度，只有持有者能报：领了开干报 `running`；卡住了报 `blocked`，
`--note` 的问题落成任务的附注，主控在任务上写附注就答得了；干完报
`done`、做不成报 `failed`，结果用 `--result` 给文字，或者 `--result-file`
从文件读（`-` 是标准输入）。结束之后再报报 `not_open`（退出码 9）；父
任务报 `done` 前子任务必须全部结束，否则 `children_pending`（退出码 9）。
申报结束之后，总线会把派给这个实例的下一条排队任务的通知送过来。

什么时候用：领取之后同步进度，卡住要主控搭手，或者交结果。

`--json` 后的字段：同 `bus task get`。

## bus task note <j> "<正文>"

在任务上写一条附注：经手人、持有者、上级、操作者都行，范围外的任务当
不存在（`not_found`，退出码 3）。写了之后总线让插件给持有者送一条通知，
它运行 `bus task notes` 就看得到；任务没有持有者就不送。

什么时候用：答执行 Agent 阻塞时提的问题（它报 `blocked` 就是在等你这条），
或者把重要的上下文留在任务上。

`--json` 后的字段：同 `bus task get`。

## bus task notes <j>

看一条任务下的附注，按先后排；范围外的任务当不存在。

什么时候用：收到「有新附注」的通知之后来看内容，或者接手任务前先翻一翻。

`--json` 后的字段：数组，每项是 `id`、`author`（写的那个 Agent 的编号，
人写的就是没有）、`text`、`create_time`。

## bus wait [j]… [--under j] [--timeout 秒]

等范围内的任务出现需要调用方处理的事就回话，或者等到点。范围缺省是
「自己这一层」：上级是我的任务，操作者看整本账；给位置参数（`j1` 这样的
编号）就只等点名的这几条，结束了、结果被取走了的也一直看着；`--under j`
只等某个任务的子树（不含它自己）。`--timeout` 是最多等多少秒，不给就读
配置（`[bus] wait_timeout`，缺省 180）。范围里没有还开着的任务时立刻回，
不空等。

三种返回原因（`reason`）：`news` 是有要处理的；`settled` 是范围里已经
没有还开着的任务了；`timeout` 是等到了点——这是一次签到，不是失败，
退出码还是 0。

需要调用方处理的事（`actions`，任务编号 → 原因，没有就是空对象）：

- `ready`：可派了，派出去；
- `blocked`：执行方卡住了，在任务上写附注答复它；
- `stuck`：卡在没做成的前置后面，重新安排；
- `undelivered`：通知没送出去，重新派发；
- `unclaimed`：送到了太久没人领，重新安排；
- `ended`：结束了（完成、失败、丢失）——总线顺手把上级能取走的结果
  取走，取走之后就不再提醒。

什么时候用：主控派完活等回音，或者接手之前看一眼有没有要自己搭手的事。

`--json` 后的字段：`reason`、`tasks`（数组，每项同 `bus task add` 的
返回，按编号升序）、`actions`。常驻进程半路停了按出错算（`unavailable`，
退出码 5）。

## bus server status

看常驻进程和各插件的状态。没有常驻进程时，这条命令会顺手把它拉起来再回
状态，所以"确认总线在不在跑"用它一条就够。

什么时候用：派任务之前确认总线可用；插件没起来时看它的 `state`。

`--json` 后的字段：`pid`（常驻进程号）、`uptime_ms`（已运行毫秒数）、
`version`（总线版本）、`plugins`（数组，每项是插件名 `name` 和状态
`state`；状态有 starting、ready、unavailable、down）。

## bus server stop

让常驻进程回完这条就退出。它不会拉起新的常驻进程；没有在跑的就当成功，
`--json` 后返回 `{"stopped": false}`。收摊用这条命令，别直接 kill。

什么时候用：这个根目录的活全部干完了，或者要换根目录之前。

## bus schema

打印总线的 OpenRPC 文档：每个方法的参数、返回值和可能报出的错误。`bus`
的每条命令背后就是一个方法；想绕过命令行直接调方法，或者想知道某条命令
的精确返回结构，先看它。接口变了它跟着变，以它为准。输出本身就是这份
文档，带不带 `--json` 都是（带时是紧凑单行）。
