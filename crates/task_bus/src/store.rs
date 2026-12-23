//! SQLite 账本：迁移、连接、快照读写和变更应用。
//!
//! 文件库开 WAL，`busy_timeout` 5 秒，最多 5 个连接，同步级别 `Full`；内存库只留 1 个
//! 连接。打开时先迁移，再跑 `PRAGMA integrity_check`，结果不是 `ok` 就拒绝打开，
//! 任何一种失败都不动原文件。

use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;

use serde_json::Value;
use sqlx::SqlitePool;
use sqlx::migrate::Migrator;
use sqlx::sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions, SqliteSynchronous};
use thiserror::Error;

use crate::model::{
    Agent, AgentOrigin, AgentState, Error, Event, Id, Note, Task, TaskState, TaskType, agent_addr,
    now_ms, task_addr,
};

mod rows;

use rows::{AgentRow, TaskRow};

static MIGRATOR: Migrator = sqlx::migrate!();

/// 打开账本被拒的三种原因；消息里带着账本文件，原文件一律不动。
#[derive(Debug, Error)]
pub enum OpenError {
    /// 账本里有本程序不认识的迁移，或迁移跑挂了。
    #[error("账本迁移失败：{0}")]
    Migrate(String),
    /// `PRAGMA integrity_check` 没有说 `ok`。
    #[error("账本完整性检查没有通过：{0}")]
    Integrity(String),
    /// 连接、打开文件之类的其它失败。
    #[error("打不开账本：{0}")]
    Other(String),
}

/// 一份账本快照：全部 Agent 和任务。
#[derive(Debug, Default, Clone)]
pub struct Snapshot {
    pub agents: BTreeMap<Id, Agent>,
    pub tasks: BTreeMap<Id, Task>,
}

/// 一批要写进账本的变更；`Agent` 和 `Task` 是整行覆盖。
#[derive(Debug, Clone)]
pub enum Change {
    Agent(Agent),
    /// 任务整行覆盖，可选地带一条状态流转记录。
    Task(Task, Option<Event>),
    Note(Note),
    /// 删掉一条 Agent 记录（认领时作废调用方的空记录用）。
    DeleteAgent(Id),
}

impl Change {
    pub fn task(&self) -> Option<&Task> {
        match self {
            Change::Task(task, _) => Some(task),
            _ => None,
        }
    }

    pub fn agent(&self) -> Option<&Agent> {
        match self {
            Change::Agent(agent) => Some(agent),
            _ => None,
        }
    }
}

/// 新建一条 Agent 记录的草稿；`id` 和时间由账本填，默认是空闲的外来 Agent。
#[derive(Debug, Clone)]
pub struct AgentDraft {
    pub runtime: String,
    pub runtime_id: Option<String>,
    pub name: String,
    pub origin: AgentOrigin,
    pub owner_id: Option<Id>,
    pub under_task_id: Option<Id>,
    pub state: AgentState,
    pub gone_reason: Option<String>,
    pub cwd: String,
    pub extra_info: Option<Value>,
}

impl Default for AgentDraft {
    fn default() -> Self {
        Self {
            runtime: String::new(),
            runtime_id: None,
            name: String::new(),
            origin: AgentOrigin::Joined,
            owner_id: None,
            under_task_id: None,
            state: AgentState::Idle,
            gone_reason: None,
            cwd: String::new(),
            extra_info: None,
        }
    }
}

/// 新建一条任务记录的草稿；`id`、时间和交付痕迹由账本填，默认是 `ready` 的第一稿。
#[derive(Debug, Clone)]
pub struct TaskDraft {
    pub title: String,
    pub summary: String,
    pub description: Option<String>,
    pub parent_id: Option<Id>,
    pub after_ids: Vec<Id>,
    pub owner_id: Option<Id>,
    pub assignee_id: Option<Id>,
    pub state: TaskState,
    pub attempt: i64,
    pub delivery_error: Option<String>,
    pub result: Option<String>,
    pub task_type: TaskType,
    pub silent_timeout: Option<i64>,
}

impl Default for TaskDraft {
    fn default() -> Self {
        Self {
            title: String::new(),
            summary: String::new(),
            description: None,
            parent_id: None,
            after_ids: Vec::new(),
            owner_id: None,
            assignee_id: None,
            state: TaskState::Ready,
            attempt: 1,
            delivery_error: None,
            result: None,
            task_type: TaskType::Task,
            silent_timeout: None,
        }
    }
}

/// 账本：一个 SQLite 连接池。
pub struct Store {
    pool: SqlitePool,
}

impl Store {
    pub fn pool(&self) -> &SqlitePool {
        &self.pool
    }

    /// 打开一个文件账本，没有就新建；被拒时见 [`OpenError`]，原文件不动。
    pub async fn open(path: &Path) -> Result<Store, OpenError> {
        let options = SqliteConnectOptions::new()
            .filename(path)
            .create_if_missing(true)
            .journal_mode(SqliteJournalMode::Wal)
            .synchronous(SqliteSynchronous::Full)
            .busy_timeout(Duration::from_secs(5));
        let pool = SqlitePoolOptions::new()
            .max_connections(5)
            .connect_with(options)
            .await
            .map_err(|error| OpenError::Other(format!("{}：{error}", path.display())))?;
        Self::migrate(&pool)
            .await
            .map_err(|message| OpenError::Migrate(format!("{}：{message}", path.display())))?;
        Self::integrity_check(&pool)
            .await
            .map_err(|message| OpenError::Integrity(format!("{}：{message}", path.display())))?;
        Ok(Store { pool })
    }

    /// 开一个只在进程里存在的内存账本，测试用。
    pub async fn open_memory() -> Result<Store, Error> {
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(SqliteConnectOptions::new().in_memory(true))
            .await
            .map_err(|error| Error::Store(format!("打不开内存账本：{error}")))?;
        Self::migrate(&pool).await.map_err(Error::Store)?;
        Self::integrity_check(&pool).await.map_err(Error::Store)?;
        Ok(Store { pool })
    }

    async fn migrate(pool: &SqlitePool) -> Result<(), String> {
        MIGRATOR
            .run(pool)
            .await
            .map_err(|error| format!("迁移失败：{error}"))
    }

    async fn integrity_check(pool: &SqlitePool) -> Result<(), String> {
        let verdict: String = sqlx::query_scalar("PRAGMA integrity_check")
            .fetch_one(pool)
            .await
            .map_err(|error| format!("跑不了完整性检查：{error}"))?;
        if verdict != "ok" {
            return Err(format!("完整性检查没有通过：{verdict}"));
        }
        Ok(())
    }

    /// 读一份快照：全部 Agent 和任务，按行号排。
    pub async fn snapshot(&self) -> Result<Snapshot, Error> {
        let agent_rows: Vec<AgentRow> = sqlx::query_as(
            "SELECT id, runtime, runtime_id, name, origin, owner_id, under_task_id, state, \
             gone_reason, cwd, extra_info, create_time, update_time FROM agents ORDER BY id",
        )
        .fetch_all(&self.pool)
        .await?;
        let mut agents = BTreeMap::new();
        for row in agent_rows {
            let agent = Agent::try_from(row)?;
            agents.insert(agent.id, agent);
        }
        let task_rows: Vec<TaskRow> = sqlx::query_as(
            "SELECT id, title, summary, description, parent_id, after_ids, owner_id, \
             assignee_id, state, attempt, delivered_time, delivery_error, result, create_time, \
             update_time, ended_time, collected_time, type, silent_timeout, result_notified_time, \
             silent_checked_time, notes_notified_time FROM tasks ORDER BY id",
        )
        .fetch_all(&self.pool)
        .await?;
        let mut tasks = BTreeMap::new();
        for row in task_rows {
            let task = Task::try_from(row)?;
            tasks.insert(task.id, task);
        }
        Ok(Snapshot { agents, tasks })
    }

    /// 新建一条 Agent 记录，返回带上 `id` 和时间的完整记录。
    pub async fn insert_agent(&self, draft: &AgentDraft) -> Result<Agent, Error> {
        let now = now_ms();
        let row: AgentRow = sqlx::query_as(
            "INSERT INTO agents (runtime, runtime_id, name, origin, owner_id, under_task_id, \
             state, gone_reason, cwd, extra_info, create_time, update_time)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)
             RETURNING id, runtime, runtime_id, name, origin, owner_id, under_task_id, state, \
             gone_reason, cwd, extra_info, create_time, update_time",
        )
        .bind(&draft.runtime)
        .bind(&draft.runtime_id)
        .bind(&draft.name)
        .bind(draft.origin)
        .bind(draft.owner_id)
        .bind(draft.under_task_id)
        .bind(draft.state)
        .bind(&draft.gone_reason)
        .bind(&draft.cwd)
        .bind(draft.extra_info.as_ref().map(|value| value.to_string()))
        .bind(now)
        .bind(now)
        .fetch_one(&self.pool)
        .await?;
        row.try_into()
    }

    /// 新建一条任务记录，返回带上 `id` 和时间的完整记录。
    pub async fn insert_task(&self, draft: &TaskDraft) -> Result<Task, Error> {
        let now = now_ms();
        let after_ids = serde_json::to_string(&draft.after_ids)
            .map_err(|error| Error::Store(error.to_string()))?;
        let row: TaskRow = sqlx::query_as(
            "INSERT INTO tasks (title, summary, description, parent_id, after_ids, owner_id, \
             assignee_id, state, attempt, delivered_time, delivery_error, result, create_time, \
             update_time, ended_time, collected_time, type, silent_timeout)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18)
             RETURNING id, title, summary, description, parent_id, after_ids, owner_id, \
             assignee_id, state, attempt, delivered_time, delivery_error, result, create_time, \
             update_time, ended_time, collected_time, type, silent_timeout, result_notified_time, \
             silent_checked_time, notes_notified_time",
        )
        .bind(&draft.title)
        .bind(&draft.summary)
        .bind(&draft.description)
        .bind(draft.parent_id)
        .bind(&after_ids)
        .bind(draft.owner_id)
        .bind(draft.assignee_id)
        .bind(draft.state)
        .bind(draft.attempt)
        .bind(None::<i64>)
        .bind(&draft.delivery_error)
        .bind(&draft.result)
        .bind(now)
        .bind(now)
        .bind(None::<i64>)
        .bind(None::<i64>)
        .bind(draft.task_type)
        .bind(draft.silent_timeout)
        .fetch_one(&self.pool)
        .await?;
        row.try_into()
    }

    /// 在一个事务里应用一批变更；更新不存在的行算 [`Error::NotFound`]，整体回滚。
    pub async fn apply(&self, changes: &[Change]) -> Result<(), Error> {
        let mut tx = self.pool.begin().await?;
        for change in changes {
            match change {
                Change::Agent(agent) => {
                    let row = AgentRow::from(agent);
                    let result = sqlx::query(
                        "UPDATE agents SET runtime = ?1, runtime_id = ?2, name = ?3, origin = ?4, \
                         owner_id = ?5, under_task_id = ?6, state = ?7, gone_reason = ?8, \
                         cwd = ?9, extra_info = ?10, update_time = ?11 WHERE id = ?12",
                    )
                    .bind(&row.runtime)
                    .bind(&row.runtime_id)
                    .bind(&row.name)
                    .bind(row.origin)
                    .bind(row.owner_id)
                    .bind(row.under_task_id)
                    .bind(row.state)
                    .bind(&row.gone_reason)
                    .bind(&row.cwd)
                    .bind(&row.extra_info)
                    .bind(row.update_time)
                    .bind(row.id)
                    .execute(&mut *tx)
                    .await?;
                    if result.rows_affected() == 0 {
                        return Err(Error::NotFound(agent_addr(agent.id)));
                    }
                }
                Change::Task(task, event) => {
                    let row = TaskRow::from(task);
                    let result = sqlx::query(
                        "UPDATE tasks SET title = ?1, summary = ?2, description = ?3, \
                         parent_id = ?4, after_ids = ?5, owner_id = ?6, assignee_id = ?7, \
                         state = ?8, attempt = ?9, delivered_time = ?10, delivery_error = ?11, \
                         result = ?12, update_time = ?13, ended_time = ?14, collected_time = ?15, \
                         type = ?16, silent_timeout = ?17, result_notified_time = ?18, \
                         silent_checked_time = ?19, notes_notified_time = ?20 WHERE id = ?21",
                    )
                    .bind(&row.title)
                    .bind(&row.summary)
                    .bind(&row.description)
                    .bind(row.parent_id)
                    .bind(&row.after_ids)
                    .bind(row.owner_id)
                    .bind(row.assignee_id)
                    .bind(row.state)
                    .bind(row.attempt)
                    .bind(row.delivered_time)
                    .bind(&row.delivery_error)
                    .bind(&row.result)
                    .bind(row.update_time)
                    .bind(row.ended_time)
                    .bind(row.collected_time)
                    .bind(row.task_type)
                    .bind(row.silent_timeout)
                    .bind(row.result_notified_time)
                    .bind(row.silent_checked_time)
                    .bind(row.notes_notified_time)
                    .bind(row.id)
                    .execute(&mut *tx)
                    .await?;
                    if result.rows_affected() == 0 {
                        return Err(Error::NotFound(task_addr(task.id)));
                    }
                    if let Some(event) = event {
                        sqlx::query(
                            "INSERT INTO task_events (task_id, from_state, to_state, actor_id, \
                             detail, create_time)
                             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                        )
                        .bind(event.task_id)
                        .bind(event.from_state)
                        .bind(event.to_state)
                        .bind(event.actor_id)
                        .bind(&event.detail)
                        .bind(event.create_time)
                        .execute(&mut *tx)
                        .await?;
                    }
                }
                Change::Note(note) => {
                    sqlx::query(
                        "INSERT INTO task_notes (task_id, author_id, text, create_time)
                         VALUES (?1, ?2, ?3, ?4)",
                    )
                    .bind(note.task_id)
                    .bind(note.author_id)
                    .bind(&note.text)
                    .bind(note.create_time)
                    .execute(&mut *tx)
                    .await?;
                }
                Change::DeleteAgent(id) => {
                    let result = sqlx::query("DELETE FROM agents WHERE id = ?1")
                        .bind(id)
                        .execute(&mut *tx)
                        .await?;
                    if result.rows_affected() == 0 {
                        return Err(Error::NotFound(agent_addr(*id)));
                    }
                }
            }
        }
        tx.commit().await?;
        Ok(())
    }

    /// 一个任务下的全部备注，按行号排。
    pub async fn notes(&self, task_id: Id) -> Result<Vec<Note>, Error> {
        Ok(sqlx::query_as::<_, Note>(
            "SELECT id, task_id, author_id, text, create_time FROM task_notes WHERE task_id = ?1 \
             ORDER BY id",
        )
        .bind(task_id)
        .fetch_all(&self.pool)
        .await?)
    }

    /// 一个任务的状态流转记录，按行号排。
    pub async fn events(&self, task_id: Id) -> Result<Vec<Event>, Error> {
        Ok(sqlx::query_as::<_, Event>(
            "SELECT id, task_id, from_state, to_state, actor_id, detail, create_time \
             FROM task_events WHERE task_id = ?1 ORDER BY id",
        )
        .bind(task_id)
        .fetch_all(&self.pool)
        .await?)
    }

    /// 每条任务的附注条数，按任务编号排。
    pub async fn note_counts(&self) -> Result<BTreeMap<Id, i64>, Error> {
        Ok(sqlx::query_as::<_, (Id, i64)>(
            "SELECT task_id, COUNT(*) FROM task_notes GROUP BY task_id",
        )
        .fetch_all(&self.pool)
        .await?
        .into_iter()
        .collect())
    }

    /// 持有者最近一次申报的时刻：它触发的、进入进行中或阻塞的流转记录里
    /// 最晚的一条；没有就是 `None`。
    pub async fn last_report_ms(&self, task_id: Id, holder: Id) -> Result<Option<i64>, Error> {
        let time: Option<i64> = sqlx::query_scalar(
            "SELECT MAX(create_time) FROM task_events WHERE task_id = ?1 AND actor_id = ?2 \
             AND to_state IN ('running', 'blocked')",
        )
        .bind(task_id)
        .bind(holder)
        .fetch_optional(&self.pool)
        .await?
        .flatten();
        Ok(time)
    }

    /// 某个作者在一条任务上最近一次写附注的时刻；没有就是 `None`。
    pub async fn last_note_ms(&self, task_id: Id, author: Id) -> Result<Option<i64>, Error> {
        let time: Option<i64> = sqlx::query_scalar(
            "SELECT MAX(create_time) FROM task_notes WHERE task_id = ?1 AND author_id = ?2",
        )
        .bind(task_id)
        .bind(author)
        .fetch_optional(&self.pool)
        .await?
        .flatten();
        Ok(time)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Agent, AgentState, Task, TaskState, TaskType};
    use sqlx::sqlite::SqlitePool;

    async fn columns(pool: &SqlitePool, table: &str) -> Vec<String> {
        let rows: Vec<(i64, String)> =
            sqlx::query_as("SELECT cid, name FROM pragma_table_info(?1) ORDER BY cid")
                .bind(table)
                .fetch_all(pool)
                .await
                .unwrap();
        rows.into_iter().map(|(_, name)| name).collect()
    }

    #[tokio::test]
    async fn no_report_or_note_means_no_time_not_zero() {
        let store = Store::open_memory().await.unwrap();
        let t = store
            .insert_task(&TaskDraft {
                title: "写接口".into(),
                summary: "补增删改查".into(),
                ..TaskDraft::default()
            })
            .await
            .unwrap();
        assert_eq!(
            store.last_report_ms(t.id, 2).await.unwrap(),
            None,
            "一次申报都没有，不能当成 0 时刻申报过"
        );
        assert_eq!(
            store.last_note_ms(t.id, 2).await.unwrap(),
            None,
            "一条附注都没有，不能当成 0 时刻写过附注"
        );
    }

    #[tokio::test]
    async fn the_first_migration_creates_exactly_the_four_tables() {
        let store = Store::open_memory().await.unwrap();
        let c = |t| columns(store.pool(), t);
        assert_eq!(
            c("tasks").await,
            [
                "id",
                "title",
                "summary",
                "description",
                "parent_id",
                "after_ids",
                "owner_id",
                "assignee_id",
                "state",
                "attempt",
                "delivered_time",
                "delivery_error",
                "result",
                "create_time",
                "update_time",
                "ended_time",
                "collected_time",
                "type",
                "silent_timeout",
                "result_notified_time",
                "silent_checked_time",
                "notes_notified_time"
            ]
            .map(String::from)
        );
        assert_eq!(
            c("agents").await,
            [
                "id",
                "runtime",
                "runtime_id",
                "name",
                "origin",
                "owner_id",
                "under_task_id",
                "state",
                "gone_reason",
                "cwd",
                "extra_info",
                "create_time",
                "update_time"
            ]
            .map(String::from)
        );
        assert_eq!(
            c("task_notes").await,
            ["id", "task_id", "author_id", "text", "create_time"].map(String::from)
        );
        assert_eq!(
            c("task_events").await,
            [
                "id",
                "task_id",
                "from_state",
                "to_state",
                "actor_id",
                "detail",
                "create_time"
            ]
            .map(String::from)
        );
        for table in ["agents", "tasks", "task_notes", "task_events"] {
            assert!(!c(table).await.iter().any(|x| x == "deleted"), "{table}");
        }
    }

    #[tokio::test]
    async fn rows_round_trip_including_the_json_fields() {
        let store = Store::open_memory().await.unwrap();
        let j = store
            .insert_task(&TaskDraft {
                title: "写接口".into(),
                summary: "补增删改查".into(),
                after_ids: vec![3, 5],
                ..TaskDraft::default()
            })
            .await
            .unwrap();
        assert_eq!(
            store.snapshot().await.unwrap().tasks[&j.id].after_ids,
            [3, 5]
        );
        let a = store
            .insert_agent(&AgentDraft {
                runtime: "fake".into(),
                cwd: "/repo".into(),
                extra_info: Some(serde_json::json!({"tool":"mf"})),
                ..AgentDraft::default()
            })
            .await
            .unwrap();
        assert_eq!(
            store.snapshot().await.unwrap().agents[&a.id]
                .extra_info
                .as_ref()
                .unwrap()["tool"],
            "mf"
        );
    }

    #[tokio::test]
    async fn a_new_task_is_plain_and_the_extra_columns_round_trip() {
        let store = Store::open_memory().await.unwrap();
        let j = store.insert_task(&TaskDraft::default()).await.unwrap();
        let fresh = &store.snapshot().await.unwrap().tasks[&j.id];
        assert_eq!(fresh.task_type, TaskType::Task);
        assert_eq!(
            (
                fresh.silent_timeout,
                fresh.result_notified_time,
                fresh.silent_checked_time,
                fresh.notes_notified_time
            ),
            (None, None, None, None)
        );
        let mut changed = j.clone();
        changed.task_type = TaskType::Req;
        changed.silent_timeout = Some(120);
        changed.result_notified_time = Some(7);
        changed.silent_checked_time = Some(8);
        changed.notes_notified_time = Some(9);
        store.apply(&[Change::Task(changed, None)]).await.unwrap();
        let back = &store.snapshot().await.unwrap().tasks[&j.id];
        assert_eq!(back.task_type, TaskType::Req);
        assert_eq!(
            (
                back.silent_timeout,
                back.result_notified_time,
                back.silent_checked_time,
                back.notes_notified_time
            ),
            (Some(120), Some(7), Some(8), Some(9))
        );
        let req = store
            .insert_task(&TaskDraft {
                task_type: TaskType::Req,
                silent_timeout: Some(30),
                ..TaskDraft::default()
            })
            .await
            .unwrap();
        assert_eq!(
            (req.task_type, req.silent_timeout),
            (TaskType::Req, Some(30))
        );
    }

    #[tokio::test]
    async fn a_live_mapping_is_unique_but_a_gone_agent_frees_its_runtime_id() {
        let store = Store::open_memory().await.unwrap();
        let live = |r: &str| AgentDraft {
            runtime: "fake".into(),
            runtime_id: Some(r.into()),
            state: AgentState::Idle,
            ..Default::default()
        };
        let a = store.insert_agent(&live("t1")).await.unwrap();
        assert!(store.insert_agent(&live("t1")).await.is_err());
        store
            .apply(&[Change::Agent(Agent {
                state: AgentState::Gone,
                ..a
            })])
            .await
            .unwrap();
        assert!(store.insert_agent(&live("t1")).await.is_ok());
    }

    #[tokio::test]
    async fn apply_is_all_or_nothing() {
        let store = Store::open_memory().await.unwrap();
        let j = store.insert_task(&TaskDraft::default()).await.unwrap();
        let moved = Task {
            state: TaskState::Running,
            ..j.clone()
        };
        let ghost = Task {
            id: 9999,
            state: TaskState::Running,
            ..j.clone()
        };
        assert!(
            store
                .apply(&[Change::Task(moved, None), Change::Task(ghost, None)])
                .await
                .is_err()
        );
        assert_eq!(
            store.snapshot().await.unwrap().tasks[&j.id].state,
            TaskState::Ready
        );
    }

    #[tokio::test]
    async fn a_migration_the_binary_does_not_know_refuses_to_open_and_keeps_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ledger.db");
        assert!(Store::open(&path).await.is_ok());
        let pool = SqlitePool::connect(&format!("sqlite:{}", path.display()))
            .await
            .unwrap();
        sqlx::query("INSERT INTO _sqlx_migrations (version, description, installed_on, success, checksum, execution_time) VALUES (999, 'x', '2026-01-01', 1, X'', 0)")
            .execute(&pool)
            .await
            .unwrap();
        pool.close().await;
        assert!(matches!(
            Store::open(&path).await,
            Err(OpenError::Migrate(_))
        ));
        assert!(path.exists(), "原文件留着");
    }

    #[tokio::test]
    async fn a_file_that_is_not_a_database_refuses_to_open() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ledger.db");
        std::fs::write(&path, b"this is not a database at all, really").unwrap();
        assert!(Store::open(&path).await.is_err());
        assert!(path.exists());
    }

    #[tokio::test]
    async fn every_task_and_agent_state_round_trips_as_snake_case_text_in_the_ledger() {
        let store = Store::open_memory().await.unwrap();
        for state in [
            TaskState::Waiting,
            TaskState::Ready,
            TaskState::Queued,
            TaskState::Running,
            TaskState::Blocked,
            TaskState::Done,
            TaskState::Failed,
            TaskState::Lost,
            TaskState::Cancelled,
        ] {
            let task = store
                .insert_task(&TaskDraft {
                    state,
                    ..TaskDraft::default()
                })
                .await
                .unwrap();
            assert_eq!(
                store.snapshot().await.unwrap().tasks[&task.id].state,
                state,
                "{state:?}"
            );
        }
        for state in [AgentState::Starting, AgentState::Idle, AgentState::Gone] {
            let agent = store
                .insert_agent(&AgentDraft {
                    state,
                    ..AgentDraft::default()
                })
                .await
                .unwrap();
            assert_eq!(
                store.snapshot().await.unwrap().agents[&agent.id].state,
                state,
                "{state:?}"
            );
        }
    }
}
