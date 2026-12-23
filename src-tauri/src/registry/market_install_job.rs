//! Persistent parent jobs for extension market installs. The shared downloader
//! owns transport; only this job represents the outcome of installing a module.

use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::{params, OptionalExtension};
use serde::Serialize;
use tokio::sync::Mutex;

use super::{
    install::{self, InstallOutcome},
    modules::is_valid_module_id,
};
use crate::{error::KernelError, services::database::Migration, state::KernelContext};

static WORKER: Mutex<()> = Mutex::const_new(());
const EVENT: &str = "module.market.install.job";
const MIGRATIONS: &[Migration] = &[Migration {
    version: 1,
    name: "extension_market_install_jobs",
    sql: "CREATE TABLE core_market_install_job (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        module_id TEXT NOT NULL,
        name TEXT NOT NULL,
        version TEXT NOT NULL,
        update_from TEXT,
        state TEXT NOT NULL,
        cancel_requested INTEGER NOT NULL DEFAULT 0,
        task_id INTEGER,
        error TEXT,
        error_code TEXT,
        outcome TEXT,
        created_at_ms INTEGER NOT NULL
    );
    CREATE UNIQUE INDEX core_market_install_one_active ON core_market_install_job(module_id)
      WHERE state IN ('queued','downloading','installing');",
}];

const COLUMNS: &str =
    "id,module_id,name,version,update_from,state,task_id,error,error_code,outcome,created_at_ms";
const ACTIVE: &str = "('queued','downloading','installing')";
const TERMINAL: &str = "('completed','failed','cancelled')";

#[derive(Clone, Serialize)]
pub struct Job {
    pub id: i64,
    pub module_id: String,
    pub name: String,
    pub version: String,
    pub update_from: Option<String>,
    pub state: String,
    pub task_id: Option<u64>,
    pub error: Option<String>,
    pub error_code: Option<String>,
    pub outcome: Option<InstallOutcome>,
    pub created_at_ms: i64,
    pub progress: Option<f64>,
}

fn row_to_job(row: &rusqlite::Row<'_>) -> rusqlite::Result<Job> {
    let outcome = row
        .get::<_, Option<String>>(9)?
        .map(|raw| {
            serde_json::from_str(&raw).map_err(|error| {
                rusqlite::Error::FromSqlConversionFailure(
                    9,
                    rusqlite::types::Type::Text,
                    Box::new(error),
                )
            })
        })
        .transpose()?;
    Ok(Job {
        id: row.get(0)?,
        module_id: row.get(1)?,
        name: row.get(2)?,
        version: row.get(3)?,
        update_from: row.get(4)?,
        state: row.get(5)?,
        task_id: row.get(6)?,
        error: row.get(7)?,
        error_code: row.get(8)?,
        outcome,
        created_at_ms: row.get(10)?,
        progress: None,
    })
}

fn find(conn: &rusqlite::Connection, id: i64) -> Result<Job, KernelError> {
    conn.query_row(
        &format!("SELECT {COLUMNS} FROM core_market_install_job WHERE id=?1"),
        [id],
        row_to_job,
    )
    .optional()?
    .ok_or_else(|| KernelError::InvalidArgument("扩展安装任务不存在".into()))
}

fn ratio(done: u64, total: u64) -> Option<f64> {
    (total != 0).then(|| done.min(total) as f64 / total as f64)
}

fn progress(kernel: &KernelContext, mut job: Job) -> Job {
    job.progress = match job.state.as_str() {
        "completed" => Some(1.0),
        "downloading" => job
            .task_id
            .and_then(|id| kernel.download().task(id))
            .and_then(|task| ratio(task.downloaded_bytes, task.total_bytes)),
        _ => None,
    };
    job
}

fn emit(kernel: &KernelContext, job: &Job) {
    match serde_json::to_value(job) {
        Ok(payload) => kernel.events().publish(EVENT, payload),
        Err(error) => log::warn!("[market-install] Could not publish job {}: {error}", job.id),
    }
}

pub(crate) fn recover(kernel: &KernelContext) -> Result<(), KernelError> {
    kernel
        .db()
        .migrate_scope("core:market-install", MIGRATIONS)?;
    kernel.db().with_conn(|conn| {
        conn.execute(
            &format!(
                "UPDATE core_market_install_job SET state='failed', task_id=NULL,
            error='启动器退出，安装已中断。请检查当前扩展版本后重试。', error_code='interrupted'
            WHERE state IN {ACTIVE}"
            ),
            [],
        )?;
        Ok(())
    })
}

pub(crate) fn list(kernel: &KernelContext) -> Result<Vec<Job>, KernelError> {
    let jobs = kernel.db().with_conn(|conn| {
        let mut stmt = conn.prepare(&format!(
            "SELECT {COLUMNS} FROM core_market_install_job ORDER BY id"
        ))?;
        let rows = stmt.query_map([], row_to_job)?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    })?;
    Ok(jobs.into_iter().map(|job| progress(kernel, job)).collect())
}

fn ensure_idle(conn: &rusqlite::Connection, id: &str) -> Result<(), KernelError> {
    let exists: bool = conn.query_row(
        &format!(
            "SELECT EXISTS(SELECT 1 FROM core_market_install_job
        WHERE module_id=?1 AND state IN {ACTIVE})"
        ),
        [id],
        |row| row.get(0),
    )?;
    if exists {
        return Err(KernelError::Conflict("该扩展已有安装任务".into()));
    }
    Ok(())
}

pub(crate) fn submit(
    kernel: &KernelContext,
    native: &super::native_backend::NativeBackends,
    id: &str,
    version: &str,
    update_from: Option<&str>,
) -> Result<Job, KernelError> {
    use crate::services::registry::model::parse_semver;
    if !is_valid_module_id(id)
        || version.len() > 128
        || parse_semver(version).is_none()
        || update_from.is_some_and(|v| v.len() > 128 || parse_semver(v).is_none())
    {
        return Err(KernelError::InvalidArgument("扩展标识或版本无效".into()));
    }
    let created = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64;
    let job = kernel.db().with_conn(|conn| {
        ensure_idle(conn, id)?;
        conn.execute("INSERT INTO core_market_install_job(module_id,name,version,update_from,state,created_at_ms)
            VALUES (?1,?1,?2,?3,'queued',?4)", params![id, version, update_from, created])?;
        find(conn, conn.last_insert_rowid())
    })?;
    spawn(kernel, native, &job);
    Ok(job)
}

fn spawn(kernel: &KernelContext, native: &super::native_backend::NativeBackends, job: &Job) {
    emit(kernel, job);
    let job = job.clone();
    let background = kernel.clone();
    let native = (*native).clone();
    kernel.runtime().spawn(async move {
        let reporter = Reporter {
            kernel: background.clone(),
            id: job.id,
        };
        let result = async {
            let _permit = tokio::select! {
                permit = WORKER.lock() => permit,
                Err(error) = reporter.wait_until_cancelled() => return Err(error),
            };
            reporter.check_cancelled()?;
            install::install_remote(
                &background,
                &native,
                &job.module_id,
                Some((&job.version, job.update_from.as_deref())),
                Some(&reporter),
            )
            .await
        }
        .await;
        if let Err(error) = reporter.finish(result) {
            log::error!("[market-install] Could not finish job {}: {error}", job.id);
        }
    });
}

pub(crate) fn cancel(kernel: &KernelContext, id: i64) -> Result<(), KernelError> {
    kernel.db().with_conn(|conn| {
        let n = conn.execute(
            "UPDATE core_market_install_job SET cancel_requested=1
            WHERE id=?1 AND state IN ('queued','downloading')",
            [id],
        )?;
        if n == 0 {
            return Err(KernelError::Conflict("当前任务阶段不可取消".into()));
        }
        Ok(())
    })
}

pub(crate) fn retry(kernel: &KernelContext, native: &super::native_backend::NativeBackends, id: i64) -> Result<Job, KernelError> {
    let job = kernel.db().with_conn(|conn| {
        let job = find(conn, id)?;
        if !matches!(job.state.as_str(), "failed" | "cancelled") {
            return Err(KernelError::Conflict("当前任务不可重试".into()));
        }
        ensure_idle(conn, &job.module_id)?;
        conn.execute(
            "UPDATE core_market_install_job SET state='queued', cancel_requested=0,
            task_id=NULL, error=NULL, error_code=NULL, outcome=NULL WHERE id=?1",
            [id],
        )?;
        find(conn, id)
    })?;
    spawn(kernel, native, &job);
    Ok(job)
}

pub(crate) fn remove(kernel: &KernelContext, id: i64) -> Result<(), KernelError> {
    kernel.db().with_conn(|conn| {
        let n = conn.execute(
            &format!("DELETE FROM core_market_install_job WHERE id=?1 AND state IN {TERMINAL}"),
            [id],
        )?;
        if n == 0 {
            return Err(KernelError::Conflict("当前任务不可移除".into()));
        }
        Ok(())
    })
}

pub(crate) fn clear(kernel: &KernelContext) -> Result<u64, KernelError> {
    kernel.db().with_conn(|conn| {
        Ok(conn.execute(
            &format!("DELETE FROM core_market_install_job WHERE state IN {TERMINAL}"),
            [],
        )? as u64)
    })
}

pub(crate) struct Reporter {
    kernel: KernelContext,
    id: i64,
}

impl Reporter {
    fn phase(&self, sql: &str, values: impl rusqlite::Params) -> Result<(), KernelError> {
        let job = self.kernel.db().with_conn(|conn| {
            if conn.execute(sql, values)? == 0 {
                return Err(Self::cancelled());
            }
            find(conn, self.id)
        })?;
        emit(&self.kernel, &progress(&self.kernel, job));
        Ok(())
    }

    fn cancelled() -> KernelError {
        KernelError::Cancelled("扩展安装已取消".into())
    }

    async fn wait_until_cancelled(&self) -> Result<(), KernelError> {
        loop {
            self.check_cancelled()?;
            tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        }
    }

    fn check_cancelled(&self) -> Result<(), KernelError> {
        self.kernel.db().with_conn(|conn| {
            let cancelled: bool = conn.query_row(
                "SELECT cancel_requested FROM core_market_install_job WHERE id=?1",
                [self.id],
                |row| row.get(0),
            )?;
            if cancelled {
                return Err(Self::cancelled());
            }
            Ok(())
        })
    }

    pub(crate) fn downloading(&self, name: &str, task_id: u64) -> Result<(), KernelError> {
        self.phase("UPDATE core_market_install_job SET state='downloading', name=?1, task_id=?2 WHERE id=?3 AND cancel_requested=0", params![name, task_id, self.id])
    }

    pub(crate) fn progress(&self, done: u64, total: u64) -> Result<(), KernelError> {
        self.check_cancelled()?;
        let mut job = self.kernel.db().with_conn(|conn| find(conn, self.id))?;
        job.progress = ratio(done, total);
        emit(&self.kernel, &job);
        Ok(())
    }

    pub(crate) fn installing(&self) -> Result<(), KernelError> {
        self.phase("UPDATE core_market_install_job SET state='installing' WHERE id=?1 AND cancel_requested=0", [self.id])
    }

    fn finish(&self, result: Result<InstallOutcome, KernelError>) -> Result<(), KernelError> {
        let job = self.kernel.db().with_conn(|conn| {
            let requested: bool = conn.query_row("SELECT cancel_requested FROM core_market_install_job WHERE id=?1", [self.id], |row| row.get(0))?;
            let (state, error, code, outcome) = match result {
                Ok(outcome) => ("completed", None, None, Some(serde_json::to_string(&outcome)?)),
                Err(KernelError::Cancelled(_)) => ("cancelled", None, None, None),
                Err(_) if requested => ("cancelled", None, None, None),
                Err(error) => {
                    let error = crate::commands::into_command_error(error);
                    ("failed", Some(error.message), Some(error.context.code), None)
                }
            };
            conn.execute("UPDATE core_market_install_job SET state=?1, error=?2, error_code=?3, outcome=?4 WHERE id=?5", params![state, error, code, outcome, self.id])?;
            find(conn, self.id)
        })?;
        let job = progress(&self.kernel, job);
        emit(&self.kernel, &job);
        if job.state == "completed" {
            self.kernel.events().publish(
                "modules-changed",
                serde_json::json!({ "id": job.module_id }),
            );
        }
        Ok(())
    }
}
