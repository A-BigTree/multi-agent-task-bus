# 插件协议

一个插件是一段总线拉起来的常驻进程，它把一种运行时的细节包起来：认领外面的终端、拉起 Agent、送通知、报告实例死活。总线不认识任何具体的运行时，只认识这份协议。

总线按配置里 `[plugin.<名字>]` 的 `command` 拉起插件进程，接住它的标准输入和标准输出。之后双方在这对管道上说话：一行一条完整的 JSON 对象，UTF-8，以换行结尾；请求带 `id`，回 `ok` 或者 `error`；通知不带 `id`，没有回答。插件往标准错误写的任何东西都是给人看的日志，总线把它追加到 `logs/plugin-<名字>.log`，不参与协议。

拉起之后总线发 `hello` 握手，插件回 `ok` 之后紧接着发一条 `register` 报出它能提供的种类。握手超过 10 秒没有完成，或者插件报的协议版本不是总线认的版本，这个插件标成不可用，这次启动不再重试（重启和退避是后面单独的事）。

## `hello`

总线到插件的第一条请求。`config` 是这个插件自己的设置：配置文件里它那一段去掉 `command` 和 `detect` 之后的内容。插件不用读总线的配置文件，它的设置和别的插件的互不相干。

| 字段 | 说明 |
|---|---|
| `id` | 请求号，回复要带上它 |
| `params.protocol` | 总线认的协议版本，现在是 1 |
| `params.bus` | 总线自己的版本号，只是给插件看的 |
| `params.plugin` | 插件在配置里的名字 |
| `params.root` | 总线的根目录 |
| `params.config` | 这个插件自己的设置 |

回答里的 `detect` 是插件声明的认领规则：`id_env` 是运行时里的 ID 所在的环境变量，`env` 是它认领时还要看的其他变量。配置里也可以声明一个 `detect`：它是总线在握手之前就知道要看的 ID 变量，可选；握过手以插件报的为准。

```json
{"id":1,"method":"hello","params":{"protocol":1,"bus":"0.1.0","plugin":"herdr-core","root":"/Users/me/.task-bus","config":{"hc":"hc","agent":{"mf-glm":{"summary":"MyFlicker，glm-5.4","command":["mf","-m","glm-5.4"]}},"params":{"identify":[],"start":["--no-notify"],"deliver":[],"stop":[],"probe":[]}}}}
{"id":1,"ok":{"protocol":1,"plugin":"herdr-core","version":"0.1.0","detect":{"id_env":"HC_TERMINAL_ID","env":[]}}}
```

回答里的 `plugin` 和 `version` 是插件自报的名字和版本，总线只记录，不校验。

## `identify`

总线问插件：这个环境变量描述的终端是不是你的。`params.env` 是调用方环境里 `detect` 声明的那几个变量的取值。是自己的就认领，回运行时里的 ID、名字、工作目录和插件自己定义的 `extra`；不是自己的回一个 `ok`，里面没有认领字段（比如 `{"none": true}`）。

```json
{"id":5,"method":"identify","params":{"env":{"HC_TERMINAL_ID":"t8m"}}}
{"id":5,"ok":{"runtime_id":"t8m","name":"lead","cwd":"/repo","extra":{"tool":"mf","command":"mf -m glm-5.4"}}}
```

## `start`

总线让插件拉起一个 Agent。`params.env` 是调用方环境里各插件声明的变量，原样交给插件，插件要用哪个自己挑。`cwd` 必须有，由主控指定。回答可以带 `extra`，是插件自己定义的扩展信息，总线不解读，原样记进 Agent 记录。

| 字段 | 说明 |
|---|---|
| `params.instance` | 实例编号，比如 `r2` |
| `params.kind` | 种类名 |
| `params.name` | 给人看的名字 |
| `params.cwd` | 工作目录 |
| `params.env` | 调用方环境里各插件声明的变量 |
| `ok.extra` | 插件自己定义的扩展信息，可省；总线原样记进 Agent 记录 |

```json
{"id":2,"method":"start","params":{"instance":"r2","kind":"mf-glm","name":"reviewer","cwd":"/repo","env":{"HC_TERMINAL_ID":"t8m"}}}
{"id":2,"ok":{"runtime_id":"t8q","extra":{"tool":"mf","command":"mf -m glm-5.4","params":{"start":["--no-notify"]}}}}
```

## `deliver`

总线给实例送正文：任务通知或者附注通知都是这一条。

```json
{"id":3,"method":"deliver","params":{"instance":"r2","runtime_id":"t8q","text":"[bus] 新任务 j1：…\n运行 bus task next 领取全文。"}}
{"id":3,"error":{"kind":"blocked","message":"这个 Agent 正在等人处理权限，送不进去","hint":"hc read t8q"}}
```

`error` 里的 `kind` 是插件自己定的短词，`message` 是给人看的一句话，`hint` 是下一步可以试的命令。

## `stop`

总线让实例停下。停不掉回 `error`。`runtime_id` 可以是空串，表示总线
只有实例编号（实例停在拉起中）；插件凭实例编号尽力找回并停掉，找不到
就回 `ok`。

```json
{"id":4,"method":"stop","params":{"instance":"r2","runtime_id":"t8q"}}
{"id":4,"ok":{}}
```

## `probe`

总线问一批实例的死活，用来对账。`runtime_id` 可以是 `null`，表示总线只有实例编号、没有运行时里的 ID。还在的进 `alive`，带运行时里的 ID；不在的进 `gone`，只有实例编号。

```json
{"id":6,"method":"probe","params":{"instances":[{"instance":"r2","runtime_id":"t8q"},{"instance":"r3","runtime_id":null}]}}
{"id":6,"ok":{"alive":[{"instance":"r2","runtime_id":"t8q"}],"gone":["r3"]}}
```

## `register`

插件到总线的通知，握手之后发一次，以后想改就再发，新表整体替换旧表。种类来自插件自己的设置，总线只放在内存里，不落账。

```json
{"method":"register","params":{"kinds":[{"name":"mf-glm","summary":"MyFlicker，glm-5.4"}]}}
```

种类里的 `command` 是拉起这种 Agent 的命令，插件设置里没写就当没有。

## `gone`

插件到总线的通知：它报告一个实例没了，以及为什么。总线自己发现的进程退出走的是宿主的退出事件，不发这条。

```json
{"method":"gone","params":{"instance":"r2","reason":"exited"}}
```

## 版本和超时

- `hello` 里两边各报一个协议版本。插件报的版本不是总线认的那个，握手就算失败：插件标成不可用，这次启动不再重试。
- 握手（发 `hello` 到收到回答）以 10 秒为限，超时插件标成不可用，进程留着不杀，但总线不再用它。
- 握手之后的每次调用以 120 秒为限；环境变量 `BUS_PLUGIN_TIMEOUT_MS` 可以在常驻进程启动时把这个毫秒数改小。超时的调用回「不可用」，插件晚到的回答按没有主的消息丢掉。
- 插件晚到的回复、没人等的 `id`、同一条回复发两次，总线都只记一条日志，不影响别的调用，也不会断开连接。
