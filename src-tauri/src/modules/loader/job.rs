//! 加载器安装任务：把安装 / 重装 / 升级落成下载中心里可跟踪的一条记录。
//!
//! 与内容下载记录的区别：这里只管理「实例加载器」这一件事，不复用内容目录的
//! 记录表，也不把加载器伪装成内容包。任务落库后由后台 worker 执行，界面刷新、
//! 重启都不会丢失；进度、取消、重试与移除都由本模块负责。

use std::{
    collections::HashMap,
    sync::{Mutex, OnceLock},
    time::{SystemTime, UNIX_EPOCH},
};

use rusqlite::params;
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::{
    error::KernelError,
    modules::lip::{self, Cancel, Sink},
    registry::events::EventBus,
    services::database::DatabaseService,
    state::KernelContext,
};

/// 任务变更事件（创建、进度、结束都发这一条）。
pub const JOB_EVENT: &str = "loader.job";
/// 任务类型：下载中心用它区分加载器任务与整合包任务。
pub const KIND_INSTALL: &str = "loader_install";

const STAGE_PREPARING: &str = "download.stage.loader_preparing";
const STAGE_DOWNLOADING: &str = "download.stage.loader_downloading";
const STAGE_INSTALLING: &str = "download.stage.loader_installing";
const STAGE_DONE: &str = "download.stage.loader_done";

/// 加载器安装任务快照。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LoaderJob {
    pub id: i64,
    pub kind: String,
    pub instance: String,
    pub version: String,
    /// true 表示强制重装（同一版本也重新覆盖）。
    pub force: bool,
    pub state: String,
    /// 当前阶段的 i18n 键。
    pub stage: String,
    /// 阶段进度 0~1；未知时为 None。
    pub progress: Option<f64>,
    /// 阶段细节（正在下载的文件、字节数等）。
    pub detail: String,
    pub error: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|value| value.as_millis() as i64)
        .unwrap_or_default()
}

fn invalid(field: &str, reason: impl std::fmt::Display) -> KernelError {
    KernelError::InvalidArgument(format!("{field}: {reason}"))
}

fn ensure(conn: &rusqlite::Connection) -> Result<(), KernelError> {
    conn.execute_batch(
        "CREATE TABLE IF NOT EXISTS core_loader_job(
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            kind TEXT NOT NULL DEFAULT 'loader_install',
            instance TEXT NOT NULL,
            version TEXT NOT NULL,
            force INTEGER NOT NULL DEFAULT 0,
            state TEXT NOT NULL DEFAULT 'queued',
            stage TEXT NOT NULL DEFAULT '',
            progress REAL,
            detail TEXT NOT NULL DEFAULT '',
            error TEXT,
            created_at INTEGER NOT NULL,
            updated_at INTEGER NOT NULL
        );",
    )?;
    Ok(())
}

const COLUMNS: &str = "id, kind, instance, version, force, state, stage, progress, detail, error, created_at, updated_at";

fn row_to_job(row: &rusqlite::Row<'_>) -> rusqlite::Result<LoaderJob> {
    Ok(LoaderJob {
        id: row.get(0)?,
        kind: row.get(1)?,
        instance: row.get(2)?,
        version: row.get(3)?,
        force: row.get::<_, i64>(4)? != 0,
        state: row.get(5)?,
        stage: row.get(6)?,
        progress: row.get(7)?,
        detail: row.get(8)?,
        error: row.get(9)?,
        created_at: row.get(10)?,
        updated_at: row.get(11)?,
    })
}

pub fn list(kernel: &KernelContext) -> Result<Vec<LoaderJob>, KernelError> {
    kernel.db().with_conn(|conn| {
        ensure(conn)?;
        let mut statement =
            conn.prepare(&format!("SELECT {COLUMNS} FROM core_loader_job ORDER BY id ASC"))?;
        let rows = statement.query_map([], row_to_job)?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    })
}

fn get(kernel: &KernelContext, id: i64) -> Result<Option<LoaderJob>, KernelError> {
    get_db(kernel.db(), id)
}

fn get_db(db: &DatabaseService, id: i64) -> Result<Option<LoaderJob>, KernelError> {
    db.with_conn(|conn| {
        ensure(conn)?;
        let mut statement =
            conn.prepare(&format!("SELECT {COLUMNS} FROM core_loader_job WHERE id = ?1"))?;
        let mut rows = statement.query(params![id])?;
        Ok(rows.next()?.map(row_to_job).transpose()?)
    })
}

fn broadcast(kernel: &KernelContext, id: i64) {
    publish_snapshot(kernel.db(), kernel.events(), id);
}

fn publish_snapshot(db: &DatabaseService, events: &EventBus, id: i64) {
    if let Ok(Some(job)) = get_db(db, id) {
        events.publish(JOB_EVENT, json!(job));
    }
}

fn cancels() -> &'static Mutex<HashMap<i64, Cancel>> {
    static FLAGS: OnceLock<Mutex<HashMap<i64, Cancel>>> = OnceLock::new();
    FLAGS.get_or_init(|| Mutex::new(HashMap::new()))
}

fn cancel_for(id: i64) -> Cancel {
    cancels()
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .get(&id)
        .cloned()
        .unwrap_or_default()
}

fn register_cancel(id: i64) -> Cancel {
    let cancel = Cancel::new();
    cancels()
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .insert(id, cancel.clone());
    cancel
}

fn drop_cancel(id: i64) {
    cancels()
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .remove(&id);
}

/// lip 引擎阶段 → 下载中心文案键。
fn stage_key(stage: &str) -> &'static str {
    match stage {
        "download" => STAGE_DOWNLOADING,
        "install" | "uninstall" => STAGE_INSTALLING,
        "done" => STAGE_DONE,
        _ => STAGE_PREPARING,
    }
}

fn apply_progress(
    db: &DatabaseService,
    events: &EventBus,
    id: i64,
    stage: &str,
    percent: Option<f64>,
    detail: Option<&str>,
) {
    let result = db.with_conn(|conn| {
        ensure(conn)?;
        conn.execute(
            "UPDATE core_loader_job
             SET stage=?1,
                 progress=CASE WHEN ?2 IS NULL THEN progress ELSE ?2 END,
                 detail=CASE WHEN ?3 IS NULL THEN detail ELSE ?3 END,
                 updated_at=?4
             WHERE id=?5 AND state='running'",
            params![stage, percent, detail, now_ms(), id],
        )?;
        Ok(())
    });
    if result.is_err() {
        // 进度写库失败不影响安装本身；事件仍会让界面继续动。
        log::warn!("[loader/job] 写入任务 {id} 进度失败");
    }
    publish_snapshot(db, events, id);
}

fn finish(
    kernel: &KernelContext,
    id: i64,
    state: &str,
    progress: Option<f64>,
    stage: &str,
    error: Option<String>,
) -> Result<(), KernelError> {
    kernel.db().with_conn(|conn| {
        ensure(conn)?;
        conn.execute(
            "UPDATE core_loader_job
             SET state=?1, progress=COALESCE(?2, progress), stage=?3, error=?4, updated_at=?5
             WHERE id=?6",
            params![state, progress, stage, error, now_ms(), id],
        )?;
        Ok(())
    })?;
    broadcast(kernel, id);
    Ok(())
}

fn mark_running(kernel: &KernelContext, id: i64) -> Result<(), KernelError> {
    kernel.db().with_conn(|conn| {
        ensure(conn)?;
        conn.execute(
            "UPDATE core_loader_job
             SET state='running', stage=?1, error=NULL, updated_at=?2
             WHERE id=?3 AND state<>'cancelled'",
            params![STAGE_PREPARING, now_ms(), id],
        )?;
        Ok(())
    })?;
    broadcast(kernel, id);
    Ok(())
}

fn progress_sink(kernel: &KernelContext, id: i64, instance: String) -> Sink {
    let db = kernel.db().clone();
    let events = kernel.events().clone();
    Sink::new(move |event| {
        match event {
            lip::LipEvent::Stage(stage) => {
                let key = stage_key(stage);
                apply_progress(&db, &events, id, key, None, None);
                events.publish(
                    "loader.progress",
                    json!({
                        "instance": instance,
                        "stage": stage,
                        "percent": null,
                        "item": null,
                    }),
                );
            }
            lip::LipEvent::Progress { item, percent } => {
                apply_progress(&db, &events, id, STAGE_INSTALLING, percent, Some(&item));
                events.publish(
                    "loader.progress",
                    json!({
                        "instance": instance,
                        "stage": "installing",
                        "percent": percent,
                        "item": item,
                    }),
                );
            }
            lip::LipEvent::Log(text) => {
                events.publish(
                    "loader.progress",
                    json!({
                        "instance": instance,
                        "stage": "log",
                        "percent": null,
                        "item": text,
                    }),
                );
            }
        }
    })
}

async fn run(kernel: KernelContext, id: i64) {
    let job = match get(&kernel, id) {
        Ok(Some(job)) => job,
        Ok(None) => return,
        Err(error) => {
            let _ = finish(&kernel, id, "failed", None, STAGE_PREPARING, Some(error.to_string()));
            drop_cancel(id);
            return;
        }
    };
    let cancel = cancel_for(id);
    if cancel.is_cancelled() {
        let _ = finish(&kernel, id, "cancelled", None, job.stage.as_str(), None);
        drop_cancel(id);
        return;
    }
    if let Err(error) = mark_running(&kernel, id) {
        let _ = finish(&kernel, id, "failed", None, STAGE_PREPARING, Some(error.to_string()));
        drop_cancel(id);
        return;
    }

    let sink = progress_sink(&kernel, id, job.instance.clone());
    let result = crate::modules::loader::install_with_sink(
        &kernel,
        &job.instance,
        Some(&job.version),
        None,
        job.force,
        &cancel,
        &sink,
    )
    .await;

    let (state, stage, error) = if cancel.is_cancelled() {
        ("cancelled", STAGE_INSTALLING, None)
    } else {
        match result {
            Ok(_) => ("done", STAGE_DONE, None),
            Err(KernelError::Cancelled(_)) => ("cancelled", STAGE_INSTALLING, None),
            Err(error) => ("failed", STAGE_INSTALLING, Some(error.to_string())),
        }
    };
    let _ = finish(
        &kernel,
        id,
        state,
        (state == "done").then_some(1.0),
        stage,
        error,
    );
    drop_cancel(id);
}

fn spawn(kernel: &KernelContext, id: i64) {
    register_cancel(id);
    let next = kernel.clone();
    kernel.runtime().spawn(async move { run(next, id).await });
}

/// 提交一次加载器安装 / 重装 / 升级；立刻返回任务快照。
pub async fn submit(
    kernel: &KernelContext,
    instance: &str,
    version: &str,
    force: bool,
) -> Result<LoaderJob, KernelError> {
    let instance = instance.trim();
    let version = version.trim();
    if instance.is_empty() {
        return Err(invalid("instance", "instance is required"));
    }
    if version.is_empty() {
        return Err(invalid("version", "version is required"));
    }
    let status = crate::modules::loader::status(kernel, instance)?;
    if status
        .blockers
        .iter()
        .any(|block| block.code == "compat_mode_unsupported")
    {
        return Err(KernelError::InvalidArgument("compat_mode_unsupported".into()));
    }

    let active: i64 = kernel.db().with_conn(|conn| {
        ensure(conn)?;
        Ok(conn.query_row(
            "SELECT COUNT(*) FROM core_loader_job WHERE instance=?1 AND state IN ('queued', 'running')",
            params![instance],
            |row| row.get(0),
        )?)
    })?;
    if active > 0 {
        return Err(KernelError::Conflict(
            "loader_job_running: 该实例已有加载器安装任务正在执行".into(),
        ));
    }

    let now = now_ms();
    let id = kernel.db().with_conn(|conn| {
        ensure(conn)?;
        conn.execute(
            "INSERT INTO core_loader_job(kind, instance, version, force, state, stage, progress, detail, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, 'queued', ?5, NULL, '', ?6, ?6)",
            params![KIND_INSTALL, instance, version, force as i64, STAGE_PREPARING, now],
        )?;
        Ok(conn.last_insert_rowid())
    })?;
    let job = get(kernel, id)?.ok_or_else(|| invalid("job", "insert failed"))?;
    broadcast(kernel, id);
    spawn(kernel, id);
    Ok(job)
}

/// 请求取消：协作式，引擎在可中断点退出。
pub fn cancel(kernel: &KernelContext, id: i64) -> Result<(), KernelError> {
    let job = get(kernel, id)?.ok_or_else(|| invalid("job", "job not found"))?;
    if !matches!(job.state.as_str(), "queued" | "running") {
        return Ok(());
    }
    cancel_for(id).cancel();
    Ok(())
}

/// 从失败 / 取消 / 中断处重试：加载器安装本身可重入。
pub fn retry(kernel: &KernelContext, id: i64) -> Result<LoaderJob, KernelError> {
    let job = get(kernel, id)?.ok_or_else(|| invalid("job", "job not found"))?;
    if matches!(job.state.as_str(), "queued" | "running") {
        return Err(invalid("job", "job is still running"));
    }
    kernel.db().with_conn(|conn| {
        ensure(conn)?;
        conn.execute(
            "UPDATE core_loader_job
             SET state='queued', stage=?1, progress=NULL, detail='', error=NULL, updated_at=?2
             WHERE id=?3",
            params![STAGE_PREPARING, now_ms(), id],
        )?;
        Ok(())
    })?;
    broadcast(kernel, id);
    spawn(kernel, id);
    get(kernel, id)?.ok_or_else(|| invalid("job", "job not found"))
}

/// 删除一条已结束的任务。
pub fn remove(kernel: &KernelContext, id: i64) -> Result<(), KernelError> {
    kernel.db().with_conn(|conn| {
        ensure(conn)?;
        conn.execute(
            "DELETE FROM core_loader_job WHERE id=?1 AND state IN ('done', 'failed', 'cancelled', 'interrupted')",
            params![id],
        )?;
        Ok(())
    })?;
    broadcast(kernel, id);
    Ok(())
}

/// 清除全部已结束的任务（下载中心「清除记录」）。
pub fn clear(kernel: &KernelContext) -> Result<(), KernelError> {
    kernel.db().with_conn(|conn| {
        ensure(conn)?;
        conn.execute(
            "DELETE FROM core_loader_job WHERE state IN ('done', 'failed', 'cancelled', 'interrupted')",
            [],
        )?;
        Ok(())
    })?;
    Ok(())
}

/// 启动时把上次没跑完的任务标为中断，保留记录供用户重试。
pub fn recover(kernel: &KernelContext) -> Result<(), KernelError> {
    kernel.db().with_conn(|conn| {
        ensure(conn)?;
        conn.execute(
            "UPDATE core_loader_job SET state='interrupted', updated_at=?1 WHERE state IN ('queued', 'running')",
            params![now_ms()],
        )?;
        Ok(())
    })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stage_mapping_covers_engine_stages() {
        assert_eq!(stage_key("download"), STAGE_DOWNLOADING);
        assert_eq!(stage_key("install"), STAGE_INSTALLING);
        assert_eq!(stage_key("done"), STAGE_DONE);
        assert_eq!(stage_key("unknown"), STAGE_PREPARING);
    }
}
