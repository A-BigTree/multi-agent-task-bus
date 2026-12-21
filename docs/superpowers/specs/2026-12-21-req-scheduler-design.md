# 需求与调度 Agent 的定位修订（2026-12-21）

在 2026-12-15 设计（需求与调度模式）基础上的修订。需求任务本身对经手人透明，
调度 Agent 是需求创建者派出的监控代理，需求状态由子任务自动推导。

## 背景

原设计里，调度 Agent 通过领取需求成为需求的持有者。持有需求同时承担了三个职责：
调度 Agent 的身份、整棵子树的经手权、整棵子树的可见性。于是需求创建者（主控）
把需求派给调度 Agent 之后，就不能再在需求下拆分任务、派发任务；而且需求只能靠
调度 Agent 手工 `report` 结束。实际使用里，调度 Agent 负责监控和判定，拆分任务
的是创建者，需求是否完成由子任务决定。

## 裁定

### 1. 需求任务对经手人透明

- 经手人（`rules::manager_of`）沿父链向上找时跳过需求任务（`TaskType::Req`）：
  需求任务的持有者不接管子树。创建者 r1 建需求 j0 派给 r0，r0 领取后：
  - `manager_of(j1)` 沿父链跳过 j0，落到创建者 r1 → r1 仍能 `task add --under j0`、
    `dispatch` 子任务给 r2/r3；
  - `manager_of(j0)` 沿父链没人持有，落到创建者 r1 → r1 仍能在 j0 下建任务；
    r0 不能往 j0 下建任务（调度 Agent 不拆分任务）。
- 上级（`rules::superior_of` / `flow::raw_superior`）不变：需求任务仍算被持有。
  - `superior_of(j1/j2/j3)` → r0：子任务的结束通知发给调度 Agent，由它监控；
  - `superior_of(j0)` → 创建者 r1：需求结束的通知发给创建者，`task get j0` 记回执。
- 可见性不变：r0 靠持有 j0 看得到整棵子树（读附注、`req ls`）；r1 因经手 j0 也
  看得到整棵子树（看得到不等于被通知）。

### 2. 需求状态由子任务自动推导

- `flow::derive` 对需求任务忽略持有者，照常从子任务推导状态：子任务有没结束的是
  `running`，全部 `done` 是 `done`，有没做成的是 `failed`；还没有子任务时不动。
- 需求任务不能手工 `report`（`not_dispatchable`，提示状态由子任务推导）。调度
  Agent 不负责结束需求：最后一个子任务结束时，需求自动变 `done`（或 `failed`），
  由通知循环发给创建者。

### 3. 调度 Agent 可以判定子树里的任务

原实现里 `flow::report` 只允许任务的持有者申报，调度 Agent 判定子任务完成时没有
权限。修订为：需求所属需求的调度 Agent（`rules::scheduler_of`）可以申报该需求
子树里的任务，其余规则（状态取值、前置、子任务先结束）不变。执行方自己 `report`
照常可用；判定权下放给中间层 Agent 的约定不变。

## 通知

- 子任务结束 → 调度 Agent（`superior_of` = 需求的持有者）。
- 需求结束 → 创建者（`superior_of(j0)` = 创建者），以 `task get j0` 为回执。
- 调度模式下执行方写附注 → 调度 Agent（不变）。

## 测试

- `rules.rs`：r0 持有需求 j0 时 `manager_of(j1)`、`manager_of(j0)` 为 r1，
  `superior_of(j1)` 为 r0，`superior_of(j0)` 为 r1，`scheduler_of(j0)` 为 r0，
  r0 仍看得到 j1。
- `flow.rs`：需求被子任务推导出 `done`/`failed`；`report` 拒绝需求任务；调度
  Agent 能 `report` 子树任务，别人不能。
- `e2e.rs`：r1 建需求派给 r0 → r0 领取 → r1 拆 j1/j2/j3 派给 r1/r2/r3 →
  r0 收到子任务结束通知、r1 不收 → r0 用 `report` 判定子任务 → 最后一个子任务
  结束后 j0 自动 `done`，r1 收到 j0 完成通知并 `task get` 记回执。
