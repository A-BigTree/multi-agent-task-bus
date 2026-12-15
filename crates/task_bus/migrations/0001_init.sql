-- 账本初始结构：四张表。不用 SQL 外键，枚举存 snake_case 文字，时间存毫秒，JSON 字段存文字。
-- tasks.type 区分普通任务（task）和需求（req）；silent_timeout 是这条任务的静默时限
-- （毫秒，空表示用配置默认值）；三个 *_notified_time 是总线最近一次把对应通知送进
-- 运行时的时间，用来去重和重试。
CREATE TABLE tasks (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    title TEXT NOT NULL,
    summary TEXT NOT NULL,
    description TEXT,
    parent_id INTEGER,
    after_ids TEXT NOT NULL DEFAULT '[]',
    owner_id INTEGER,
    assignee_id INTEGER,
    state TEXT NOT NULL,
    attempt INTEGER NOT NULL DEFAULT 1,
    delivered_time INTEGER,
    delivery_error TEXT,
    result TEXT,
    create_time INTEGER NOT NULL,
    update_time INTEGER NOT NULL,
    ended_time INTEGER,
    collected_time INTEGER,
    type TEXT NOT NULL DEFAULT 'task',
    silent_timeout INTEGER,
    result_notified_time INTEGER,
    silent_notified_time INTEGER,
    notes_notified_time INTEGER
);

CREATE TABLE agents (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    runtime TEXT NOT NULL,
    runtime_id TEXT,
    name TEXT NOT NULL,
    origin TEXT NOT NULL,
    owner_id INTEGER,
    under_task_id INTEGER,
    state TEXT NOT NULL,
    gone_reason TEXT,
    cwd TEXT NOT NULL,
    extra_info TEXT,
    create_time INTEGER NOT NULL,
    update_time INTEGER NOT NULL
);

CREATE TABLE task_notes (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    task_id INTEGER NOT NULL,
    author_id INTEGER,
    text TEXT NOT NULL,
    create_time INTEGER NOT NULL
);

CREATE TABLE task_events (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    task_id INTEGER NOT NULL,
    from_state TEXT,
    to_state TEXT NOT NULL,
    actor_id INTEGER,
    detail TEXT NOT NULL,
    create_time INTEGER NOT NULL
);

-- 存活的 runtime_id 映射唯一；gone 的 Agent 腾出位置。
CREATE UNIQUE INDEX agents_live_mapping ON agents(runtime, runtime_id) WHERE state <> 'gone';
CREATE INDEX tasks_parent ON tasks(parent_id);
CREATE INDEX tasks_owner ON tasks(owner_id);
CREATE INDEX tasks_assignee ON tasks(assignee_id, state);
CREATE INDEX notes_task ON task_notes(task_id);
CREATE INDEX events_task ON task_events(task_id, id);
CREATE INDEX agents_owner ON agents(owner_id);
