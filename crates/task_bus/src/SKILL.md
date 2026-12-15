# tbus

`tbus` 是多 Agent 任务总线的命令行。这份手册写给调 `tbus` 的 Agent：每条
命令一段——它做什么、什么时候用、`--json` 后返回哪些字段。命令每加一组，
手册就补一段，和代码一起更新。

输出的分界：成功的输出默认是人看的一行文字；加 `--json` 得到单行 JSON，
给程序解析。出错时 stderr 永远是 `{"error":{"kind","message","hint"}}`：
`kind` 是稳定的错误标识，`hint` 是下一步建议（可能为空）；退出码由
`kind` 决定——`usage` 是 2、`not_found` 3、`unavailable` 5、
`invalid_params` 6、状态冲突类 9、其余 1。要查方法的确切参数和返回值，
用 `tbus schema`。

## tbus agent create <种类> --cwd <目录> [--name 名字] [--plugin 插件] [--arg 值]…

建一个 Agent：让插件拉起一个实例，账本记下编号和映射，状态从 starting
走到 idle。目录必须给。种类是 `tbus agent kinds` 里列的；缺省用调用方
所在运行时的插件建，它没有这个种类而别的插件恰好只有一个同名种类时，
就用那个插件；名字缺省用种类名。`--arg` 可以重复，按先后接在种类命令
的后面（配置里的种类命令只写启动程序，比如 `mf`，模型这类参数在这里给，
例如 `--arg -m --arg glm-4.6`）；值以 `-` 开头时写成 `--arg=-m`。

什么时候用：手头的活要分给下级去做。

`--json` 后的字段：`id`（`r2` 这样的编号）、`name`、`runtime`（插件名）、
`runtime_id`（运行时那边的标识）、`state`、`gone_reason`（不在的原因，
活着就是没有）、`origin`（`created`）、`owner`（创建者的编号）、
`under_task`、`cwd`、`extra`（里面有实际拉起的完整命令 `command`）、`busy`。

## tbus agent ls

列出自己范围里的 Agent：它自己、它创建的，还有它经手任务的子树里挂着
的；操作者看整本账。已经 `gone` 的也在列，看 `state` 分辨。

什么时候用：挑一个能接活的 Agent，或者看自己名下有哪些。

`--json` 后的字段：数组，每项同 `tbus agent create` 的返回；`origin` 是
`joined`（自己加进来的）或 `created`（总线拉起的），`busy` 表示手上
有没有正在干的活，`gone_reason` 是不在的原因。插件起不来时，它名下
拉起中的记录会在对账时标成 `gone`，`gone_reason` 是「插件不可用，拉起
没有完成」；实例若其实起来了，用 `hc ls --all --label task-bus=<编号>`
找到后手停。

## tbus agent kinds

现在能建的种类：名字、运行时、说明、创建命令。内容来自插件登记，
不落账。

什么时候用：建 Agent 之前看有什么种类、每种是干什么的。

`--json` 后的字段：数组，每项是 `name`、`runtime`（哪个插件能建）、
`summary`、`command`（配置里的启动命令，可能为空；模型这类参数在创建时用 `--arg` 给）。

## tbus agent stop <r>

让插件停掉这个实例，账本记成 `gone`。谁能停：创建它的人、它自己、
操作者，以及它所在任务子树的经手人。拉起中的也能停，记的原因是
「拉起中断，手动停止」。不在的不能再停（`gone`，退出码 9）。名下的
任务不会跟着消失，要继续就得重派。

什么时候用：下级卡死了，或者活干完收摊。

`--json` 后的字段：同 `tbus agent create`，`state` 是 `gone`，
`gone_reason` 是停掉的原因。

## tbus agent claim <r>

认领：把这个 Agent 的映射换成调用方现在的终端，旧终端从此算新来的。
换一个终端接着干一个 Agent 的活时用。调用方名下已经有东西——活着创建
的 Agent，或者派给它还没结束的任务——时被拒（`not_claimable`，退出码 9）；
对应着一条名下没有东西的空记录时，那条空记录作废。

什么时候用：旧终端关了，在新终端里接手原来的编号。

`--json` 后的字段：同 `tbus agent create`，`runtime_id` 是现在这个终端的。

## tbus req init <标题> --summary 简述 --scheduler <种类|r地址|self> [--description-file 文件] [--cwd 目录] [--name 名字] [--plugin 插件] [--arg 值]…

建一条需求：它是一条根任务（地址还是 `j<n>`，`type` 是 `req`），后续的任务用
`tbus task add … --under j<n>` 挂在它下面，任意深度。`--scheduler` 指定调度
Agent，有三种写法：`self` 是调用方自己当调度 Agent（需求建出来就是进行中、
归调用方持有；操作者不能写 `self`）；`r<n>` 是已有的 Agent，需求派给它，它
`tbus task next` 领取之后成为调度 Agent；种类名是按 `tbus agent create` 的
规则新拉起一个再派给它（这时 `--cwd` 必须给，`--arg` 原样交给它）。

什么时候用：一件需求要分给多个 Agent 做，由一个调度 Agent 负责安排和判定。

`--json` 后的字段：`task`（同 `tbus task add` 的返回）、`scheduler`（同
`tbus agent create` 的返回）。

## tbus req ls

列出范围内的需求（操作者看整本账），每条带它全部后代按状态的计数。

什么时候用：看有哪些需求、各自做到了哪一步。

`--json` 后的字段：数组，每项是 `id`、`title`、`summary`、`state`、
`scheduler`（调度 Agent 的地址，需求没被持有就是没有）、`counts`（`total`、
`open`、`done`、`failed`、`lost`、`cancelled`，都是后代的数据，不含需求
自己）、`create_time`、`update_time`、`ended_time`。

## 调度模式

一条任务所属的需求有调度 Agent（需求被领取、进行中）时，这条任务就在
调度模式里。总线不拦任何人：执行方照常 `next`、`report`、`note`，谁来
判定由编排决定。约定的用法是：

- 执行方做完或做到一个节点，用 `tbus task note <j> "进度或结果"` 上报；
  总线把每条上报通知给调度 Agent。
- 调度 Agent 读附注（`tbus task notes`），自己判断或者分析产物，然后用
  `tbus task report <j> done|failed` 判定。判定权可以下放：任务的上下文
  在中间那层 Agent 手里时，由它判定自己子树里的任务。
- 需求本身由调度 Agent `report` 结束，子任务要先全部结束。

## tbus task add <标题> --summary 简述 [--description-file 文件] [--under j] [--after j]… [--to r] [--silent-timeout 分钟]

建一条任务：标题必给，给 Agent 看的简述必给；全文从 `--description-file`
读，`-` 是标准输入，不带就没有全文。`--under` 把任务建在某个任务之下，
父任务要还没结束、而且调用方是它的经手人；`--after` 列出要先完成的
前置，有一条没完成它就停在 waiting。带 `--to` 时建好就派给那个 Agent，
通知随即送过去，状态是 queued。`--silent-timeout` 是这条任务多久没有上报
就提醒上级（分钟，正数），不给就用配置的默认值。

什么时候用：给下级派一件新活，或者先把任务挂上去等前置完成。

`--json` 后的字段：`id`（`j1` 这样的编号）、`title`、`summary`、`state`
（`ready` 或 `waiting`，带 `--to` 是 `queued`）、`parent`（父任务的编号）、
`after`（前置编号的数组）、`owner`（创建者的编号）、`assignee`、
`attempt`（第几次派工）、`delivered`（通知送到没有）、`delivery_error`、
`ended`（到没到终态）、`collected`（上级取走结果没有）、`type`（`task` 或
`req`）、`requirement`（所属需求的编号）、`scheduler`（所属需求的调度
Agent 的编号）、`create_time`、`update_time`、`ended_time`（毫秒）、
`notes`（附注条数）、`silent_timeout`（分钟，没按任务指定就是没有）。

## tbus task dispatch <j> --to <r> [--silent-timeout 分钟]

把任务派给一个 Agent：账本记成 queued，通知送过去，它 `tbus task next`
领取之后开始干。能派的是可派的任务，失败、丢失、已取消的也行（重派，
另起一次尝试）；派给不在的 Agent 报错，两种情形分开：地址从未存在过的
报 `not_found`（退出码 3），存在过、现在已经不在了的报 `gone`（退出码
9）。任务状态不对或它已经排队报 `not_dispatchable`（退出码 9）。

什么时候用：建任务时没带 `--to`，或者没做成的任务要换人重做。

`--json` 后的字段：同 `tbus task add`，`state` 是 `queued`，`assignee` 是
派给的那个 Agent。

## tbus task cancel <j>

取消一条还没被领取的任务：能取消的是待前置、可派、排队中的，还有没被
持有的容器；没结束的后代一起取消。正在被干着的报 `held`（退出码 9），
后代里有进行中的报 `has_running_children`（退出码 9），已经结束的报
`not_dispatchable`。

什么时候用：活不做了，或者上层任务的方向变了。

`--json` 后的字段：同 `tbus task add`，`state` 是 `cancelled`。

## tbus task ls [--under j] [--req j] [--state 状态]… [--assignee r] [--all]

列出自己范围里的任务，按编号升序。默认只列没结束的；`--all` 连结束的也列上；
`--under` 只看某个任务的子树（它自己也在内）；`--req` 只看属于某个需求的
任务；`--state` 只看这些状态（可重复）；`--assignee` 只看派给某个 Agent 的。

什么时候用：看看手头有哪些活、各是什么状态。

`--json` 后的字段：数组，每项同 `tbus task add` 的返回，另有 `notes`
（附注的条数）。

## tbus task get <j> [--description] [--events]

看一条任务的详情；范围外的任务当不存在（`not_found`，退出码 3）。默认
给状态、前置、附注；`--description` 连全文一起给，`--events` 连状态流转
记录一起给。

什么时候用：领取之前看全文，或者接手别人的任务时先看它走到哪了。

`--json` 后的字段：`tbus task add` 的全部字段，加上 `result`（Agent 交回
来的结果）、`blocked_by`（数组，每项是前置的 `id` 和它现在的 `state`）、
`notes`（数组，每项是 `id`、`author`、`text`、`create_time`）；带了
`--description` 有 `description`，带了 `--events` 有 `events`（数组，
每项是 `from`、`to`、`actor`、`detail`、`time`）。

## tbus task next

领取派给自己的下一条任务：拿到编号最小的排队任务，转进行中，回它的标题、
简要描述、状态、全文和已有的附注；末尾带一段固定的申报说明。没有派来的
任务就立刻回「没有」，不阻塞；手上有活也照样能领。领取是总线拉起的执行
Agent 的事：操作者和自己加进来的终端领不了（`usage`，退出码 2）——人的
终端要接手执行实例，用 `tbus agent claim`。

什么时候用：收到新任务的通知之后领全文，或者干完手头的来看看有没有新活。

`--json` 后的字段：同 `tbus task get`，连 `description`（全文）一起给；
没有派来的任务是 `null`。

## tbus task report <j> <running|blocked|done|failed> [--note 问题] [--result 文字] [--result-file 文件]

申报进度，只有持有者能报：领了开干报 `running`；卡住了报 `blocked`，
`--note` 的问题落成任务的附注，主控在任务上写附注就答得了；干完报
`done`、做不成报 `failed`，结果用 `--result` 给文字，或者 `--result-file`
从文件读（`-` 是标准输入）。结束之后再报报 `not_open`（退出码 9）；父
任务报 `done` 前子任务必须全部结束，否则 `children_pending`（退出码 9）。
申报结束之后，总线会把派给这个实例的下一条排队任务的通知送过来。

什么时候用：领取之后同步进度，卡住要主控搭手，或者交结果。

`--json` 后的字段：同 `tbus task get`。

## tbus task note <j> "<正文>"

在任务上写一条附注：经手人、持有者、上级、操作者都行，范围外的任务当
不存在（`not_found`，退出码 3）。写了之后总线让插件给持有者送一条通知，
它运行 `tbus task notes` 就看得到；任务没有持有者就不送。

什么时候用：答执行 Agent 阻塞时提的问题（它报 `blocked` 就是在等你这条），
或者把重要的上下文留在任务上。

`--json` 后的字段：同 `tbus task get`。

## tbus task notes <j>

看一条任务下的附注，按先后排；范围外的任务当不存在。

什么时候用：收到「有新附注」的通知之后来看内容，或者接手任务前先翻一翻。

`--json` 后的字段：数组，每项是 `id`、`author`（写的那个 Agent 的编号，
人写的就是没有）、`text`、`create_time`。

## 通知

主控不需要轮询，也不要主动查询：该它处理的事，总线会把通知送进它的终端。

| 什么时候 | 通知谁 | 正文示例 |
|---|---|---|
| 任务结束：完成、失败、丢失 | 上级 | `[tbus] j5「写接口」完成，运行 tbus task get j5 取结果。` |
| 任务长时间没有上报：进行中或阻塞的任务，超过静默时限没有新的申报或附注 | 上级 | `[tbus] j6「写测试」已经 30 分钟没有上报，运行 tbus task get j6 查看，或 tbus agent stop r3 停掉它。` |
| 调度模式下，执行方在任务上写附注 | 调度 Agent | `[tbus] j2 有新的上报，运行 tbus task notes j2 查看。` |

- **回执**：结束的通知以「上级 `tbus task get` 这条任务」为准；上级超过 5 分钟
  （配置 `renotify_timeout`）没取走，总线再通知一次，直到取走。另外两类通知
  不需要回执：静默提醒每个静默期只提醒一次，附注通知按附注逐条通知。
- **送不过去**：总线自己按退避重试（1 秒起每次翻倍，最长 60 秒），不靠上级
  重新派发；执行 Agent 的任务通知送不过去时同样自动重试。
- **静默时限**：配置 `[tbus] silent_timeout` 给默认值（分钟，缺省 30）；派任务时
  用 `--silent-timeout <分钟>` 按任务覆盖。
- **不通知的事**：可派、阻塞、卡在前置、通知送不过去、没人领，这些只在账本
  里，`tbus task ls` 和看板上看得到。
- 上级是操作者或已经不在了，就没有可通知的对象。

## tbus server status

看常驻进程和各插件的状态。没有常驻进程时，这条命令会顺手把它拉起来再回
状态，所以"确认总线在不在跑"用它一条就够。

什么时候用：派任务之前确认总线可用；插件没起来时看它的 `state`。

`--json` 后的字段：`pid`（常驻进程号）、`uptime_ms`（已运行毫秒数）、
`version`（总线版本）、`plugins`（数组，每项是插件名 `name` 和状态
`state`；状态有 starting、ready、unavailable、down）。

## tbus server stop

让常驻进程回完这条就退出。它不会拉起新的常驻进程；没有在跑的就当成功，
`--json` 后返回 `{"stopped": false}`。收摊用这条命令，别直接 kill。

什么时候用：这个根目录的活全部干完了，或者要换根目录之前。

## tbus schema

打印总线的 OpenRPC 文档：每个方法的参数、返回值和可能报出的错误。`tbus`
的每条命令背后就是一个方法；想绕过命令行直接调方法，或者想知道某条命令
的精确返回结构，先看它。接口变了它跟着变，以它为准。输出本身就是这份
文档，带不带 `--json` 都是（带时是紧凑单行）。
