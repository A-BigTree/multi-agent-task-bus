# tbus

`tbus` 是多 Agent 任务总线的命令行。这份手册写给调 `tbus` 的 Agent：每条
命令一段，先说完整写法和参数，再说做什么、什么时候用、`--json` 后返回
哪些字段。命令每加一组，手册就补一段，和代码一起更新。

读法：

- **用法**一行给完整命令：`<...>` 是必填的位置参数，`[...]` 是可选的，
  带 `…` 的可以重复（如 `--after <j>…` 写两次就是两条前置）。
- **参数**逐个说明每个位置参数和选项；「必填」的漏了会报 `usage`。
- 所有命令都能带全局选项 `--json`（位置随意）和 `--help`；`tbus --help`
  列出所有命令，`tbus <组> <命令> --help` 看某一条的选项。
- 成功的输出默认是人看的一行文字；加 `--json` 得到单行 JSON，给程序解析。
  出错时 stderr 永远是 `{"error":{"kind","message","hint"}}`：`kind` 是稳定
  的错误标识，`hint` 是下一步建议（可能为空）；退出码由 `kind` 决定——
  `usage` 是 2、`not_found` 3、`unavailable` 5、`invalid_params` 6、
  状态冲突类 9、其余 1。要查方法的确切参数和返回值，用 `tbus schema`。

## 命令一览

| 命令 | 作用 |
|---|---|
| `tbus agent create <种类> --cwd <目录> …` | 拉起一个新 Agent |
| `tbus agent ls` | 列自己范围里的 Agent |
| `tbus agent kinds` | 看现在能建的种类 |
| `tbus agent stop <r>` | 停掉一个 Agent 的实例 |
| `tbus agent claim <r>` | 把这个 Agent 的映射换到当前终端 |
| `tbus req init <标题> --summary <简述> --scheduler <self\|r地址\|种类> …` | 建一条需求并指定调度 Agent |
| `tbus req ls` | 列需求和各需求的进度计数 |
| `tbus task add <标题> --summary <简述> …` | 建一条任务（带 `--to` 就派出去） |
| `tbus task dispatch <j> --to <r> …` | 把任务派给一个 Agent（也可重派） |
| `tbus task cancel <j>` | 取消一条还没被领取的任务 |
| `tbus task ls …` | 列自己范围里的任务 |
| `tbus task get <j> …` | 看一条任务的详情 |
| `tbus task next` | 领取派给自己的下一条任务 |
| `tbus task report <j> <running\|blocked\|done\|failed> …` | 申报进度或交结果 |
| `tbus task note <j> "<正文>"` | 在任务上写一条附注 |
| `tbus task notes <j>` | 看一条任务下的附注 |
| `tbus server status` | 看常驻进程和各插件的状态 |
| `tbus server stop` | 让常驻进程退出 |
| `tbus server restart` | 重启常驻进程，让改过的配置生效 |
| `tbus schema` | 打印 OpenRPC 文档 |

## tbus agent create

用法：tbus agent create <种类> --cwd <目录> [--name <名字>] [--plugin <插件>] [--arg <值>]…

参数：

- `<种类>`（必填）：要建的种类，`tbus agent kinds` 里列的名字。
- `--cwd <目录>`（必填）：工作目录。
- `--name <名字>`：给人看的名字，缺省用种类名。
- `--plugin <插件>`：用哪个插件。缺省先找调用方所在运行时的插件；它没有
  这个种类而别的插件恰好只有一个同名种类时，就用那个插件。
- `--arg <值>`：拉起时接在种类命令后面的参数，按先后排，可以给多次。配置
  里的种类命令只写启动程序（比如 `mf`），模型这类参数在这里给，例如
  `--arg -m --arg glm-4.6`；值以 `-` 开头时写成 `--arg=-m`。

做什么：建一个 Agent——让插件拉起一个实例，账本记下编号和映射，状态从
`starting` 走到 `idle`。

什么时候用：手头的活要分给下级去做。

`--json` 后的字段：`id`（`r2` 这样的编号）、`name`、`runtime`（插件名）、
`runtime_id`（运行时那边的标识）、`state`、`gone_reason`（不在的原因，
活着就是没有）、`origin`（`created`）、`owner`（创建者的编号）、
`under_task`、`cwd`、`extra`（里面有实际拉起的完整命令 `command`）、`busy`。

## tbus agent ls

用法：tbus agent ls

参数：无。

做什么：列出自己范围里的 Agent：它自己、它创建的，还有它经手任务的子树里
挂着的；操作者看整本账。已经 `gone` 的也在列，看 `state` 分辨。

什么时候用：挑一个能接活的 Agent，或者看自己名下有哪些。

`--json` 后的字段：数组，每项同 `tbus agent create` 的返回；`origin` 是
`joined`（自己加进来的）或 `created`（总线拉起的），`busy` 表示手上
有没有正在干的活，`gone_reason` 是不在的原因。插件起不来时，它名下
拉起中的记录会在对账时标成 `gone`，`gone_reason` 是「插件不可用，拉起
没有完成」；实例若其实起来了，用 `hc ls --all --label task-bus=<编号>`
找到后手停。

## tbus agent kinds

用法：tbus agent kinds

参数：无。

做什么：列现在能建的种类：名字、运行时、说明、创建命令。内容来自插件
登记，不落账。

什么时候用：建 Agent 之前看有什么种类、每种是干什么的。

`--json` 后的字段：数组，每项是 `name`、`runtime`（哪个插件能建）、
`summary`、`command`（配置里的启动命令，可能为空；模型这类参数在创建时
用 `--arg` 给）。

## tbus agent stop

用法：tbus agent stop <r>

参数：

- `<r>`（必填）：要停的 Agent 地址，如 `r2`。

做什么：让插件停掉这个实例，账本记成 `gone`。谁能停：创建它的人、它自己、
操作者，以及它所在任务子树的经手人。拉起中的也能停，记的原因是
「拉起中断，手动停止」。不在的不能再停（`gone`，退出码 9）。名下的
任务不会跟着消失，要继续就得重派。

什么时候用：下级卡死了，或者活干完收摊。

`--json` 后的字段：同 `tbus agent create`，`state` 是 `gone`，
`gone_reason` 是停掉的原因。

## tbus agent claim

用法：tbus agent claim <r>

参数：

- `<r>`（必填）：要认领的 Agent 地址，如 `r2`。

做什么：认领——把这个 Agent 的映射换成调用方现在的终端，旧终端从此算
新来的。调用方名下已经有东西（活着创建的 Agent，或者派给它还没结束的
任务）时被拒（`not_claimable`，退出码 9）；对应着一条名下没有东西的空
记录时，那条空记录作废。

什么时候用：旧终端关了，在新终端里接手原来的编号。

`--json` 后的字段：同 `tbus agent create`，`runtime_id` 是现在这个终端的。

## tbus req init

用法：tbus req init <标题> --summary <简述> --scheduler <self|r地址|种类> [--description-file <文件>] [--cwd <目录>] [--name <名字>] [--plugin <插件>] [--arg <值>]…

参数：

- `<标题>`（必填）：需求的标题。
- `--summary <简述>`（必填）：给 Agent 看的简述。
- `--scheduler <self|r地址|种类>`（必填）：谁来当调度 Agent，三种写法：
  - `self`：调用方自己。需求建出来就是进行中、归调用方持有；操作者不能
    写 `self`。
  - `r<n>`：已有的 Agent（如 `r2`）。需求派给它，它 `tbus task next`
    领取之后成为调度 Agent。
  - 种类名：按 `tbus agent create <种类> --cwd <目录>` 的规则新拉起一个
    再派给它，这时 `--cwd` 必须给，`--arg` 原样交给它。
- `--description-file <文件>`：全文从文件读，`-` 是标准输入；不带就没有
  全文。
- `--cwd <目录>`：新拉调度 Agent 时的工作目录；`--scheduler` 给的是种类名
  时必须给。
- `--name <名字>`：新拉调度 Agent 时给人看的名字。
- `--plugin <插件>`：新拉调度 Agent 时用哪个插件。
- `--arg <值>`：新拉调度 Agent 时接在种类命令后面的参数，可以给多次，写法
  同 `tbus agent create --arg <值>`。

做什么：建一条需求——它是一条根任务（地址还是 `j<n>`，`type` 是 `req`），
后续的任务用 `tbus task add <标题> --summary <简述> --under <j>` 挂在它
下面，任意深度。

什么时候用：一件需求要分给多个 Agent 做，由一个调度 Agent 负责监控和
判定。调度 Agent 是创建者派出的监控代理：领取需求后只负责读附注、判定
子任务，不接管子树的拆分——创建者仍可在需求下建任务、派发任务，子任务
的结束通知发给调度 Agent，需求结束的通知发给创建者。

`--json` 后的字段：`task`（同 `tbus task add` 的返回）、`scheduler`（同
`tbus agent create` 的返回）。

## tbus req ls

用法：tbus req ls

参数：无。

做什么：列出范围内的需求（操作者看整本账），每条带它全部后代按状态的计数。

什么时候用：看有哪些需求、各自做到了哪一步。

`--json` 后的字段：数组，每项是 `id`、`title`、`summary`、`state`、
`scheduler`（调度 Agent 的地址，需求没被持有就是没有）、`counts`（`total`、
`open`、`done`、`failed`、`lost`、`cancelled`，都是后代的数据，不含需求
自己）、`create_time`、`update_time`、`ended_time`。

## 调度模式

一条任务所属的需求有调度 Agent（需求被领取、进行中）时，这条任务就在
调度模式里。总线不拦任何人：执行方照常 `tbus task next`、
`tbus task report <j> <状态>`、`tbus task note <j> "<正文>"`，谁来判定由编排
决定。约定的用法是：

- 执行方做完或做到一个节点，用 `tbus task note <j> "<正文>"` 上报；
  总线把每条上报通知给调度 Agent。领取任务本身不是上报，不发通知。
- 调度 Agent 用 `tbus task notes <j>` 读附注，自己判断或者分析产物，然后
  用 `tbus task report <j> done` 或 `tbus task report <j> failed` 判定。判定
  权可以下放：任务的上下文在中间那层 Agent 手里时，由它判定自己子树里的
  任务。
- 需求本身不用手工申报：子任务全部完成时总线自动把需求标成 `done`（有没
  做成的标成 `failed`），并通知需求的创建者来取结果；对需求 `report` 会
  报 `not_dispatchable`。

## tbus task add

用法：tbus task add <标题> --summary <简述> [--description-file <文件>] [--under <j>] [--after <j>]… [--to <r>] [--silent-timeout <分钟>]

参数：

- `<标题>`（必填）：一句话标题。
- `--summary <简述>`（必填）：给 Agent 看的简述。
- `--description-file <文件>`：全文从文件读，`-` 是标准输入；不带就没有
  全文。
- `--under <j>`：把任务建在某个任务之下（父任务地址，如 `j1`）。父任务要
  还没结束、而且调用方是它的经手人。
- `--after <j>`：要先完成的前置任务，可以给多条（`--after j1 --after j2`）。
  有一条没完成，任务就停在 `waiting`。
- `--to <r>`：建好就派给这个 Agent（如 `r2`）。状态是 `queued`：前置已经
  齐了通知随即送过去，没齐就等前置完成、总线自己把通知送过去，不用谁再
  派一次。
- `--silent-timeout <分钟>`：这条任务多久没有任何动静就去看一眼（正数的
  分钟），不给就用配置的默认值。

做什么：建一条任务。

什么时候用：给下级派一件新活，或者先把任务挂上去等前置完成。

`--json` 后的字段：`id`（`j1` 这样的编号）、`title`、`summary`、`state`
（`ready` 或 `waiting`，带 `--to` 是 `queued`，前置没齐也是 `queued`）、
`parent`（父任务的编号）、`after`（前置编号的数组）、`owner`（创建者的
编号）、`assignee`、`attempt`（第几次派工）、`delivered`（通知送到没有）、
`delivery_error`、`ended`（到没到终态）、`collected`（上级取走结果没有）、
`type`（`task` 或 `req`）、`requirement`（所属需求的编号）、`scheduler`
（所属需求的调度 Agent 的编号）、`create_time`、`update_time`、`ended_time`
（毫秒）、`notes`（附注条数）、`silent_timeout`（分钟，没按任务指定就是
没有）。

## tbus task dispatch

用法：tbus task dispatch <j> --to <r> [--silent-timeout <分钟>]

参数：

- `<j>`（必填）：要派的任务地址，如 `j1`。
- `--to <r>`（必填）：派给哪个 Agent，如 `r2`。
- `--silent-timeout <分钟>`：这条任务多久没有任何动静就去看一眼（正数的
  分钟）；重派时可以重新给，不给就用配置的默认值。

做什么：把任务派给一个 Agent——账本记成 `queued`，前置齐了通知就送过去，
它 `tbus task next` 领取之后开始干。能派的是待前置、可派的任务，失败、
丢失、已取消的也行（重派，另起一次尝试）。派给不在的 Agent 报错，两种
情形分开：地址从未存在过的报 `not_found`（退出码 3），存在过、现在已经
不在了的报 `gone`（退出码 9）。任务状态不对或它已经排队报
`not_dispatchable`（退出码 9）。

什么时候用：建任务时没带 `--to`，或者没做成的任务要换人重做。

`--json` 后的字段：同 `tbus task add`，`state` 是 `queued`，`assignee` 是
派给的那个 Agent。

## tbus task cancel

用法：tbus task cancel <j>

参数：

- `<j>`（必填）：要取消的任务地址，如 `j1`。

做什么：取消一条还没被领取的任务——能取消的是待前置、可派、排队中的，
还有没被持有的容器；没结束的后代一起取消。正在被干着的报 `held`（退出码
9），后代里有进行中的报 `has_running_children`（退出码 9），已经结束的报
`not_dispatchable`（退出码 9）。

什么时候用：活不做了，或者上层任务的方向变了。

`--json` 后的字段：同 `tbus task add`，`state` 是 `cancelled`。

## tbus task ls

用法：tbus task ls [--under <j>] [--req <j>] [--state <状态>]… [--assignee <r>] [--all]

参数：

- `--under <j>`：只看某个任务的子树（它自己也在内）。
- `--req <j>`：只看属于某个需求的任务。
- `--state <状态>`：只看这些状态的任务，可以给多次；状态名是 `waiting`、
  `ready`、`queued`、`running`、`blocked`、`done`、`failed`、`lost`、
  `cancelled`。
- `--assignee <r>`：只看派给某个 Agent 的任务。
- `--all`：连已经结束的也列上；默认只列没结束的。

做什么：列出自己范围里的任务，按编号升序。

什么时候用：看看手头有哪些活、各是什么状态。

`--json` 后的字段：数组，每项同 `tbus task add` 的返回，另有 `notes`
（附注的条数）。

## tbus task get

用法：tbus task get <j> [--description] [--events]

参数：

- `<j>`（必填）：要看的任务地址，如 `j1`。范围外的任务当不存在
  （`not_found`，退出码 3）。
- `--description`：连全文一起给。
- `--events`：连状态流转记录一起给。

做什么：看一条任务的详情；默认给状态、前置、附注。

什么时候用：领取之前看全文，或者接手别人的任务时先看它走到哪了。

`--json` 后的字段：`tbus task add` 的全部字段，加上 `result`（Agent 交回
来的结果）、`blocked_by`（数组，每项是前置的 `id` 和它现在的 `state`）、
`notes`（数组，每项是 `id`、`author`、`text`、`create_time`）；带了
`--description` 有 `description`，带了 `--events` 有 `events`（数组，
每项是 `from`、`to`、`actor`、`detail`、`time`）。

## tbus task next

用法：tbus task next

参数：无。

做什么：领取派给自己的下一条任务——拿到编号最小的、前置已齐的排队任务，
转进行中，回它的标题、简要描述、状态、全文和已有的附注；末尾带一段固定
的申报说明。没有派来的任务就立刻回「没有」，不阻塞；手上有活也照样能领。
领取是总线拉起的执行 Agent 的事：操作者和自己加进来的终端领不了
（`usage`，退出码 2）——人的终端要接手执行实例，用 `tbus agent claim <r>`。

什么时候用：收到新任务的通知之后领全文，或者干完手头的来看看有没有新活。

`--json` 后的字段：同 `tbus task get`，连 `description`（全文）一起给；
没有派来的任务是 `null`。

## tbus task report

用法：tbus task report <j> <running|blocked|done|failed> [--note <问题>] [--result <文字>] [--result-file <文件>]

参数：

- `<j>`（必填）：要申报的任务地址，如 `j1`。
- `<running|blocked|done|failed>`（必填）：申报成什么状态——领了开干报
  `running`；卡住了报 `blocked`；干完报 `done`；做不成报 `failed`。
- `--note <问题>`：阻塞时的问题，落成任务的一条附注，主控在任务上写附注
  就答得了。
- `--result <文字>`：结束时的结果文字。
- `--result-file <文件>`：结果从文件读，`-` 是标准输入；和 `--result <文字>`
  二选一。

做什么：申报进度，只有持有者能报；调度 Agent 可以申报所属需求子树里的
任务（不持有也能判定）。需求不能手工申报（`not_dispatchable`），状态由
子任务推导。结束之后再报报 `not_open`（退出码 9）；
父任务报 `done` 前子任务必须全部结束，否则 `children_pending`（退出码 9）；
前置还没完成的排队任务不能开始干，报 `prereqs_pending`（退出码 9）——等
前置齐了总线会自己把通知送过来。申报结束之后，总线会把派给这个实例的
下一条排队任务（前置已齐的）的通知送过去。

什么时候用：领取之后同步进度，卡住要主控搭手，或者交结果。

`--json` 后的字段：同 `tbus task get`。

## tbus task note

用法：tbus task note <j> "<正文>"

参数：

- `<j>`（必填）：要写附注的任务地址，如 `j1`。范围外的任务当不存在
  （`not_found`，退出码 3）。
- `<正文>`（必填）：附注的正文；带空格、引号或别的特殊字符时整体加引号。

做什么：在任务上写一条附注——经手人、持有者、上级、操作者都行。写了之后
总线让插件给持有者送一条通知，它运行 `tbus task notes <j>` 就看得到；任务
没有持有者就不送。

什么时候用：答执行 Agent 阻塞时提的问题（它报 `blocked` 就是在等你这条），
或者把重要的上下文留在任务上。

`--json` 后的字段：同 `tbus task get`。

## tbus task notes

用法：tbus task notes <j>

参数：

- `<j>`（必填）：要看附注的任务地址，如 `j1`。范围外的任务当不存在
  （`not_found`，退出码 3）。

做什么：看一条任务下的附注，按先后排。

什么时候用：收到「有新附注」的通知之后来看内容，或者接手任务前先翻一翻。

`--json` 后的字段：数组，每项是 `id`、`author`（写的那个 Agent 的编号，
人写的就是没有）、`text`、`create_time`。

## 通知

主控不需要轮询，也不要主动查询：该它处理的事，总线会把通知送进它的终端。

| 什么时候 | 通知谁 | 正文示例 |
|---|---|---|
| 任务结束：完成、失败、丢失 | 上级 | `[tbus] j5「写接口」完成，运行 tbus task get j5 取结果。` |
| 静默到期又探不出实例死活：进行中或阻塞的任务超过静默时限没有新的申报或附注，总线去问插件实例还在不在，问不出来才通知 | 上级 | `[tbus] j6「写测试」已经 30 分钟没有上报，也查不到执行者 r3 的实例状态。运行 tbus task get j6 确认它还在不在。` |
| 调度模式下，执行方在任务上写附注 | 调度 Agent | `[tbus] j2 有新的上报，运行 tbus task notes j2 查看。` |

最后一个子任务结束、需求随之完成时，这条子任务的结束通知照样发给调度 Agent，
需求自己的结束通知发给创建者；调度 Agent 仍可取走子任务的结果记回执。

- **回执**：结束的通知以「上级 `tbus task get <j>` 这条任务」为准；上级超过
  5 分钟（配置 `renotify_timeout`）没取走，总线再通知一次，直到取走。另外
  两类通知不需要回执：静默检查每个静默期做一次（实例还在就只记一笔，不
  通知），附注通知按附注逐条通知。
- **送不过去**：总线自己按退避重试（1 秒起每次翻倍，最长 60 秒），不靠上级
  重新派发；执行 Agent 的任务通知送不过去时同样自动重试。
- **静默时限**：配置 `[tbus] silent_timeout` 给默认值（分钟，缺省 30）；派任务时
  用 `--silent-timeout <分钟>` 按任务覆盖。到点先探活：实例还在就不惊动任何人
  （长时间不申报不等于出问题），实例不在了按「实例没了」处理（任务转丢失），
  只有插件答不上来、分不清死活时才通知上级。
- **不通知的事**：可派、阻塞、卡在前置、通知送不过去、没人领，这些只在账本
  里，`tbus task ls` 和看板上看得到。
- 上级是操作者或已经不在了，就没有可通知的对象。

## tbus server status

用法：tbus server status

参数：无。

做什么：看常驻进程和各插件的状态。没有常驻进程时，这条命令会顺手把它
拉起来再回状态，所以「确认总线在不在跑」用它一条就够。

什么时候用：派任务之前确认总线可用；插件没起来时看它的 `state`。

`--json` 后的字段：`pid`（常驻进程号）、`uptime_ms`（已运行毫秒数）、
`version`（总线版本）、`plugins`（数组，每项是插件名 `name` 和状态
`state`；状态有 starting、ready、unavailable、down）。

## tbus server stop

用法：tbus server stop

参数：无。

做什么：让常驻进程回完这条就退出。它不会拉起新的常驻进程；没有在跑的就当
成功，`--json` 后返回 `{"stopped": false}`。收摊用这条命令，别直接 kill。

什么时候用：这个根目录的活全部干完了，或者要换根目录之前。

## tbus server restart

用法：tbus server restart

参数：无。

做什么：停掉常驻进程，再按当前的配置拉起一个新的，返回新进程的状态（字段同
`tbus server status`）。没有常驻进程时直接拉起一个。**不停 Agent 实例**——hc
终端照常活着；在途请求会失败，重要操作别在重启时做。

什么时候用：改过 `config/config.toml`（插件命令、Agent 种类、超时等）之后。
配置只在常驻进程启动时读一次，不重启不生效。

`--json` 后的字段：同 `tbus server status`。

## tbus schema

用法：tbus schema

参数：无。

做什么：打印总线的 OpenRPC 文档：每个方法的参数、返回值和可能报出的错误。
`tbus` 的每条命令背后就是一个方法；想绕过命令行直接调方法，或者想知道
某条命令的精确返回结构，先看它。接口变了它跟着变，以它为准。

什么时候用：看某条命令对应的精确字段和错误。

`--json` 后的字段：输出本身就是这份文档，带不带 `--json` 都是（带时是
紧凑单行）。
