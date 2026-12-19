//! 整合包安装任务：把「下载整合包 → 装游戏与加载器 → 落内容 → 覆盖 → 校验」
//! 收敛成一条落库的任务。提交后立刻返回，下载中心据此显示与操作。

use std::{
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::{SystemTime, UNIX_EPOCH},
};

use rusqlite::params;
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::{
    error::KernelError,
    modules::{bepack::market, game_download::install_api},
    state::KernelContext,
};

/// 任务变更事件：创建、进度、结束都发这一条。
pub const JOB_EVENT: &str = "bepack.job";

pub const KIND_INSTALL: &str = "pack_install";
pub const KIND_UPDATE: &str = "pack_update";

/// 安装阶段：键、起始百分比、结束百分比。
pub const PHASES_INSTALL: &[(&str, u8, u8)] = &[
    ("pack", 0, 15),
    ("game", 15, 55),
    ("content", 55, 85),
    ("overrides", 85, 95),
    ("verify", 95, 100),
];

/// 升级阶段：从装加载器开始，不重装游戏。
pub const PHASES_UPDATE: &[(&str, u8, u8)] = &[
    ("payload", 0, 25),
    ("content", 25, 80),
    ("overrides", 80, 92),
    ("verify", 92, 100),
];

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubmitRequest {
    pub kind: String,
    pub pack_id: String,
    pub version: String,
    pub instance: String,
    /// 展示名（整合包名）；为空时回退实例名。
    #[serde(default)]
    pub title: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InstallJob {
    pub id: i64,
    pub kind: String,
    pub pack_id: String,
    pub version: String,
    pub instance: String,
    pub title: String,
    pub phase: String,
    pub phase_index: u32,
    pub phase_count: u32,
    pub percent: u8,
    /// 更细的阶段键（解包 / 装加载器）；为空时前端只用 phase。
    pub detail: String,
    /// 阶段里的人类可读细节（「下载 12.3 MB / 45.6 MB」）。
    pub detail_text: String,
    pub state: String,
    pub error: Option<String>,
    pub failed: Vec<market::FailedItem>,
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
        "CREATE TABLE IF NOT EXISTS core_install_job(
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            kind TEXT NOT NULL,
            pack_id TEXT NOT NULL DEFAULT '',
            version TEXT NOT NULL DEFAULT '',
            instance TEXT NOT NULL,
            title TEXT NOT NULL DEFAULT '',
            phase TEXT NOT NULL DEFAULT '',
            phase_index INTEGER NOT NULL DEFAULT 0,
            phase_count INTEGER NOT NULL DEFAULT 0,
            percent INTEGER NOT NULL DEFAULT 0,
            state TEXT NOT NULL DEFAULT 'queued',
            error TEXT,
            failed TEXT NOT NULL DEFAULT '[]',
            created_at INTEGER NOT NULL,
            updated_at INTEGER NOT NULL,
            detail TEXT NOT NULL DEFAULT '',
            detail_text TEXT NOT NULL DEFAULT ''
        );",
    )?;
    // 旧库没有 detail 列：CREATE TABLE IF NOT EXISTS 不会补列，这里单独迁移。
    let has_detail = conn
        .prepare("SELECT COUNT(*) FROM pragma_table_info('core_install_job') WHERE name='detail'")?
        .query_row([], |row| row.get::<_, i64>(0))?;
    if has_detail == 0 {
        conn.execute(
            "ALTER TABLE core_install_job ADD COLUMN detail TEXT NOT NULL DEFAULT ''",
            [],
        )?;
    }
    let has_text = conn
        .prepare("SELECT COUNT(*) FROM pragma_table_info('core_install_job') WHERE name='detail_text'")?
        .query_row([], |row| row.get::<_, i64>(0))?;
    if has_text == 0 {
        conn.execute(
            "ALTER TABLE core_install_job ADD COLUMN detail_text TEXT NOT NULL DEFAULT ''",
            [],
        )?;
    }
    Ok(())
}

fn phases_for(kind: &str) -> &'static [(&'static str, u8, u8)] {
    if kind == KIND_UPDATE { PHASES_UPDATE } else { PHASES_INSTALL }
}

fn row_to_job(row: &rusqlite::Row<'_>) -> rusqlite::Result<InstallJob> {
    let failed: String = row.get(12)?;
    Ok(InstallJob {
        id: row.get(0)?,
        kind: row.get(1)?,
        pack_id: row.get(2)?,
        version: row.get(3)?,
        instance: row.get(4)?,
        title: row.get(5)?,
        phase: row.get(6)?,
        phase_index: row.get::<_, i64>(7)?.max(0) as u32,
        phase_count: row.get::<_, i64>(8)?.max(0) as u32,
        percent: row.get::<_, i64>(9)?.clamp(0, 100) as u8,
        state: row.get(10)?,
        error: row.get(11)?,
        failed: serde_json::from_str(&failed).unwrap_or_default(),
        created_at: row.get(13)?,
        updated_at: row.get(14)?,
        detail: row.get(15)?,
        detail_text: row.get(16)?,
    })
}

const COLUMNS: &str = "id, kind, pack_id, version, instance, title, phase, phase_index, phase_count, percent, state, error, failed, created_at, updated_at, detail, detail_text";

pub fn list(kernel: &KernelContext) -> Result<Vec<InstallJob>, KernelError> {
    kernel.db().with_conn(|conn| {
        ensure(conn)?;
        let mut statement = conn.prepare(&format!("SELECT {COLUMNS} FROM core_install_job ORDER BY id ASC"))?;
        let rows = statement.query_map([], row_to_job)?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    })
}

pub fn get(kernel: &KernelContext, id: i64) -> Result<Option<InstallJob>, KernelError> {
    kernel.db().with_conn(|conn| {
        ensure(conn)?;
        let mut statement = conn.prepare(&format!("SELECT {COLUMNS} FROM core_install_job WHERE id = ?1"))?;
        let mut rows = statement.query(params![id])?;
        Ok(rows.next()?.map(|row| row_to_job(row)).transpose()?)
    })
}

fn broadcast(kernel: &KernelContext, id: i64) {
    if let Ok(Some(job)) = get(kernel, id) {
        kernel.events().publish(JOB_EVENT, json!(job));
    }
}

fn update(kernel: &KernelContext, id: i64, phase: &str, index: u32, count: u32, percent: u8) -> Result<(), KernelError> {
    kernel.db().with_conn(|conn| {
        ensure(conn)?;
        conn.execute(
            "UPDATE core_install_job SET phase=?1, phase_index=?2, phase_count=?3, percent=?4, updated_at=?5 WHERE id=?6",
            params![phase, index as i64, count as i64, percent as i64, now_ms(), id],
        )?;
        Ok(())
    })?;
    broadcast(kernel, id);
    Ok(())
}

fn finish(kernel: &KernelContext, id: i64, state: &str, percent: Option<u8>, error: Option<String>, failed: Vec<market::FailedItem>) -> Result<(), KernelError> {
    kernel.db().with_conn(|conn| {
        ensure(conn)?;
        conn.execute(
            "UPDATE core_install_job SET state=?1, percent=COALESCE(?2, percent), error=?3, failed=?4, updated_at=?5 WHERE id=?6",
            params![state, percent.map(|value| value as i64), error, serde_json::to_string(&failed).unwrap_or_else(|_| "[]".into()), now_ms(), id],
        )?;
        Ok(())
    })?;
    broadcast(kernel, id);
    Ok(())
}

struct Reporter<'a> {
    kernel: &'a KernelContext,
    id: i64,
    phases: &'static [(&'static str, u8, u8)],
    index: Mutex<usize>,
    percent: Mutex<u8>,
    detail: Mutex<String>,
    text: Mutex<String>,
    cancel: Arc<AtomicBool>,
}

impl Reporter<'_> {
    fn enter(&self, key: &str) {
        let Some(index) = self.phases.iter().position(|(name, _, _)| *name == key) else { return };
        let base = self.phases[index].1;
        *self.index.lock().unwrap_or_else(|error| error.into_inner()) = index;
        *self.percent.lock().unwrap_or_else(|error| error.into_inner()) = base;
        let _ = update(self.kernel, self.id, key, index as u32, self.phases.len() as u32, base);
    }
}

impl market::InstallReporter for Reporter<'_> {
    fn phase(&self, key: &str) {
        self.enter(key);
    }

    fn percent(&self, percent: u8) {
        let index = *self.index.lock().unwrap_or_else(|error| error.into_inner());
        let (_, base, end) = self.phases[index];
        let overall = (base as u32 + (percent.min(100) as u32 * (end - base) as u32) / 100) as u8;
        let mut current = self.percent.lock().unwrap_or_else(|error| error.into_inner());
        if overall == *current {
            return;
        }
        *current = overall;
        let key = self.phases[index].0;
        let _ = update(self.kernel, self.id, key, index as u32, self.phases.len() as u32, overall);
    }

    fn detail(&self, key: &str) {
        let mut current = self.detail.lock().unwrap_or_else(|error| error.into_inner());
        if current.as_str() == key {
            return;
        }
        *current = key.to_owned();
        let _ = self.kernel.db().with_conn(|conn| {
            ensure(conn)?;
            conn.execute(
                "UPDATE core_install_job SET detail=?1, updated_at=?2 WHERE id=?3",
                params![key, now_ms(), self.id],
            )?;
            Ok(())
        });
        drop(current);
        broadcast(self.kernel, self.id);
    }

    fn detail_text(&self, text: &str) {
        let mut current = self.text.lock().unwrap_or_else(|error| error.into_inner());
        if current.as_str() == text {
            return;
        }
        *current = text.to_owned();
        let _ = self.kernel.db().with_conn(|conn| {
            ensure(conn)?;
            conn.execute(
                "UPDATE core_install_job SET detail_text=?1, updated_at=?2 WHERE id=?3",
                params![text, now_ms(), self.id],
            )?;
            Ok(())
        });
        drop(current);
        broadcast(self.kernel, self.id);
    }

    fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }
}

async fn run(kernel: KernelContext, id: i64, cancel: Arc<AtomicBool>) {
    let job = match get(&kernel, id) {
        Ok(Some(job)) => job,
        Ok(None) => return,
        // 读不到任务不能静默退出：那会留下一条永远 queued 的记录，界面上就是「点了没反应」。
        Err(error) => {
            let _ = finish(&kernel, id, "failed", None, Some(error.to_string()), Vec::new());
            return;
        }
    };
    let phases = phases_for(&job.kind);
    let reporter = Reporter {
        kernel: &kernel,
        id,
        phases,
        index: Mutex::new(0),
        percent: Mutex::new(0),
        detail: Mutex::new(String::new()),
        text: Mutex::new(String::new()),
        cancel: cancel.clone(),
    };
    let _ = kernel.db().with_conn(|conn| {
        ensure(conn)?;
        conn.execute(
            "UPDATE core_install_job SET state='running', error=NULL, failed='[]', updated_at=?1 WHERE id=?2 AND state<>'cancelled'",
            params![now_ms(), id],
        )?;
        Ok(())
    });
    reporter.enter(phases[0].0);
    broadcast(&kernel, id);

    let result = market::run_job(&kernel, &job.kind, &job.pack_id, &job.version, &job.instance, &reporter).await;
    let terminal = cancel.load(Ordering::Relaxed);
    match result {
        Ok(market::JobOutcome::Done(report)) if !terminal => {
            let _ = finish(&kernel, id, "done", Some(100), None, report.failed);
        }
        Ok(market::JobOutcome::Done(report)) => {
            let _ = finish(&kernel, id, "cancelled", None, None, report.failed);
        }
        Ok(market::JobOutcome::Cancelled) => {
            let _ = finish(&kernel, id, "cancelled", None, None, Vec::new());
        }
        Err(error) => {
            let _ = finish(&kernel, id, "failed", None, Some(error.to_string()), Vec::new());
        }
    }
    kernel.game_install().pack_cancels.lock().unwrap_or_else(|error| error.into_inner()).remove(&id);
}

fn spawn(kernel: &KernelContext, id: i64) {
    let flag = Arc::new(AtomicBool::new(false));
    kernel.game_install().pack_cancels.lock().unwrap_or_else(|error| error.into_inner()).insert(id, flag.clone());
    let next = kernel.clone();
    kernel.runtime().spawn(async move { run(next, id, flag).await });
}

/// 提交一条安装任务：只做轻校验，插行后立即返回。
pub async fn submit(kernel: &KernelContext, request: &SubmitRequest) -> Result<InstallJob, KernelError> {
    if request.kind != KIND_INSTALL && request.kind != KIND_UPDATE {
        return Err(invalid("kind", "unsupported job kind"));
    }
    let ctx = install_api::InstallSession::new(kernel);
    if request.kind == KIND_INSTALL {
        let check = ctx.check_name(&request.instance);
        if request.instance != check.name || !check.available {
            return Err(invalid("instance", "choose an available portable instance name"));
        }
    }
    let title = if request.title.trim().is_empty() { request.instance.clone() } else { request.title.clone() };
    let phases = phases_for(&request.kind);
    let now = now_ms();
    let id = kernel.db().with_conn(|conn| {
        ensure(conn)?;
        conn.execute(
            "INSERT INTO core_install_job(kind, pack_id, version, instance, title, phase, phase_index, phase_count, percent, state, created_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, 0, ?7, 0, 'queued', ?8, ?8)",
            params![request.kind, request.pack_id, request.version, request.instance, title, phases[0].0, phases.len() as i64, now],
        )?;
        Ok(conn.last_insert_rowid())
    })?;
    let job = get(kernel, id)?.ok_or_else(|| invalid("job", "insert failed"))?;
    broadcast(kernel, id);
    spawn(kernel, id);
    Ok(job)
}

/// 请求取消：运行中的任务在阶段边界退出；已经结束的任务不受影响。
pub fn cancel(kernel: &KernelContext, id: i64) -> Result<(), KernelError> {
    if let Some(job) = get(kernel, id)? {
        crate::modules::game_download::install_api::abort(kernel, &job.instance);
    }
    if let Some(flag) = kernel.game_install().pack_cancels.lock().unwrap_or_else(|error| error.into_inner()).get(&id) {
        flag.store(true, Ordering::Relaxed);
    }
    kernel.db().with_conn(|conn| {
        ensure(conn)?;
        conn.execute(
            "UPDATE core_install_job SET state='cancelled', updated_at=?1 WHERE id=?2 AND state IN ('queued', 'running', 'interrupted')",
            params![now_ms(), id],
        )?;
        Ok(())
    })?;
    broadcast(kernel, id);
    Ok(())
}

/// 从失败处重试：重置状态后重新执行；已装好的阶段会自动跳过。
pub fn retry(kernel: &KernelContext, id: i64) -> Result<InstallJob, KernelError> {
    let job = get(kernel, id)?.ok_or_else(|| invalid("job", "job not found"))?;
    if job.state == "running" || job.state == "queued" {
        return Err(invalid("job", "job is still running"));
    }
    kernel.db().with_conn(|conn| reset_for_retry(conn, &job, now_ms()))?;
    broadcast(kernel, id);
    spawn(kernel, id);
    get(kernel, id)?.ok_or_else(|| invalid("job", "job not found"))
}

fn reset_for_retry(conn: &rusqlite::Connection, job: &InstallJob, now: i64) -> Result<(), KernelError> {
    ensure(conn)?;
    conn.execute(
        "UPDATE core_install_job SET state='queued', percent=0, error=NULL, failed='[]', phase=?1, phase_index=0, updated_at=?2 WHERE id=?3",
        params![phases_for(&job.kind)[0].0, now, job.id],
    )?;
    Ok(())
}

/// 删除一条已结束的任务记录。
pub fn remove(kernel: &KernelContext, id: i64) -> Result<(), KernelError> {
    kernel.db().with_conn(|conn| {
        ensure(conn)?;
        conn.execute(
            "DELETE FROM core_install_job WHERE id=?1 AND state IN ('done', 'failed', 'cancelled', 'interrupted')",
            params![id],
        )?;
        Ok(())
    })?;
    broadcast(kernel, id);
    Ok(())
}

/// 启动时把上次没跑完的任务标为中断，保留记录供用户重试。
pub fn recover(kernel: &KernelContext) -> Result<(), KernelError> {
    kernel.db().with_conn(|conn| recover_jobs(conn, now_ms()))
}

fn recover_jobs(conn: &rusqlite::Connection, now: i64) -> Result<(), KernelError> {
    ensure(conn)?;
    conn.execute(
        "UPDATE core_install_job SET state='interrupted', updated_at=?1 WHERE state IN ('queued', 'running')",
        params![now],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retry_resets_progress_without_replacing_the_original_job() {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        ensure(&conn).unwrap();
        for (id, kind, state) in [(8, KIND_INSTALL, "interrupted"), (9, KIND_UPDATE, "failed")] {
            conn.execute(
                "INSERT INTO core_install_job (id, kind, pack_id, version, instance, title, state, phase, phase_index, phase_count, percent, detail_text, error, failed, created_at, updated_at) VALUES (?1, ?2, 'example-pack', '2.0', 'named-instance', 'Pack', ?3, 'game', 1, ?4, 42, 'old detail', 'old error', '[\"old failure\"]', 1, 2)",
                params![id, kind, state, phases_for(kind).len()],
            ).unwrap();
        }
        let read = |id: i64| conn.query_row(
            &format!("SELECT {COLUMNS} FROM core_install_job WHERE id=?1"), [id], row_to_job,
        ).unwrap();
        for id in [8, 9] {
            let first = read(id);
            reset_for_retry(&conn, &first, 7).unwrap();
            let next = read(id);
            assert_eq!((next.id, next.kind, next.pack_id, next.version, next.instance, next.title, next.phase_count, next.created_at),
                       (first.id, first.kind.clone(), first.pack_id, first.version, first.instance, first.title, first.phase_count, first.created_at));
            assert_eq!((next.state.as_str(), next.phase.as_str(), next.phase_index, next.percent, next.updated_at),
                       ("queued", phases_for(&first.kind)[0].0, 0, 0, 7));
            assert!(next.error.is_none());
            assert!(next.failed.is_empty());
        }
        let count: i64 = conn.query_row("SELECT COUNT(*) FROM core_install_job", [], |row| row.get(0)).unwrap();
        assert_eq!(count, 2);
    }

    #[test]
    fn restart_preserves_job_identity_and_interrupts_only_active_jobs() {
        let dir = tempfile::tempdir().unwrap();
        let database = dir.path().join("jobs.sqlite");
        let states = ["queued", "running", "done", "failed", "cancelled", "interrupted"];
        {
            let conn = rusqlite::Connection::open(&database).unwrap();
            ensure(&conn).unwrap();
            for (index, state) in states.iter().enumerate() {
                conn.execute(
                    "INSERT INTO core_install_job (id, kind, instance, state, phase, phase_index, phase_count, percent, created_at, updated_at) VALUES (?1, ?2, 'named-instance', ?3, 'game', 1, 5, 42, 1, 2)",
                    params![index as i64 + 1, KIND_INSTALL, state],
                ).unwrap();
            }
        }
        let conn = rusqlite::Connection::open(&database).unwrap();
        recover_jobs(&conn, 7).unwrap();
        recover_jobs(&conn, 8).unwrap();
        let mut statement = conn.prepare(&format!("SELECT {COLUMNS} FROM core_install_job ORDER BY id")).unwrap();
        let jobs = statement.query_map([], row_to_job).unwrap().collect::<Result<Vec<_>, _>>().unwrap();
        assert_eq!(jobs.len(), states.len());
        for (index, (job, state)) in jobs.iter().zip(states).enumerate() {
            assert_eq!(job.id, index as i64 + 1);
            assert_eq!(job.kind, KIND_INSTALL);
            assert_eq!(job.instance, "named-instance");
            assert_eq!((job.phase.as_str(), job.phase_index, job.phase_count, job.percent), ("game", 1, 5, 42));
            assert_eq!(job.state, if index < 2 { "interrupted" } else { state });
            assert_eq!(job.updated_at, if index < 2 { 7 } else { 2 });
        }
    }
}
