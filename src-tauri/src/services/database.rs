//! 数据库服务：SQLite 全局持久化。
//!
//! 约定：
//! - 核心表命名空间 `core_*`（设置、账户、下载记录等）。
//! - 模块表命名空间 `module_<名>_*`，由各模块通过 `migrate_scope` 提供迁移。
//! - schema 变更走版本迁移（`schema_migrations` 记录），事务内执行，失败回滚。

use std::path::Path;

use parking_lot::Mutex;
use rusqlite::{Connection, OptionalExtension};

use crate::error::KernelError;

/// 一次 schema 迁移。
#[derive(Debug, Clone, Copy)]
pub struct Migration {
    pub version: u32,
    pub name: &'static str,
    pub sql: &'static str,
}

/// 数据库服务。内部持有一把互斥锁保护的连接（同步访问，短临界区）。
pub struct DatabaseService {
    conn: Mutex<Connection>,
}

impl DatabaseService {
    /// 打开（必要时创建）数据库文件并初始化迁移记录表。
    pub fn open(path: &Path) -> Result<Self, KernelError> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let conn = Connection::open(path)?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        conn.pragma_update(None, "busy_timeout", 5000)?;
        let service = Self {
            conn: Mutex::new(conn),
        };
        service.exec_batch(
            "CREATE TABLE IF NOT EXISTS schema_migrations (
                scope     TEXT    NOT NULL,
                version   INTEGER NOT NULL,
                name      TEXT    NOT NULL,
                applied_at TEXT   NOT NULL DEFAULT (datetime('now')),
                PRIMARY KEY (scope, version)
            )",
        )?;
        Ok(service)
    }

    /// 在作用域内执行迁移（幂等）：按版本升序执行未应用项，事务内提交。
    ///
    /// `scope` 取 `"core"`（内核自身）或 `"module:<模块名>"`（模块）。
    pub fn migrate_scope(&self, scope: &str, migrations: &[Migration]) -> Result<(), KernelError> {
        let mut conn = self.conn.lock();
        let applied: Vec<u32> = {
            let mut stmt = conn.prepare(
                "SELECT version FROM schema_migrations WHERE scope = ?1 ORDER BY version",
            )?;
            let rows = stmt.query_map([scope], |r| r.get::<_, u32>(0))?;
            rows.collect::<Result<Vec<_>, _>>()?
        };
        let mut pending: Vec<&Migration> = migrations
            .iter()
            .filter(|m| !applied.contains(&m.version))
            .collect();
        pending.sort_by_key(|m| m.version);

        for m in pending {
            let tx = conn.transaction()?;
            {
                tx.execute_batch(m.sql)?;
                tx.execute(
                    "INSERT INTO schema_migrations (scope, version, name) VALUES (?1, ?2, ?3)",
                    rusqlite::params![scope, m.version, m.name],
                )?;
            }
            tx.commit()?;
        }
        Ok(())
    }

    /// 当前已应用的最高版本（无则 0）。
    pub fn schema_version(&self, scope: &str) -> Result<u32, KernelError> {
        let conn = self.conn.lock();
        let v = conn
            .query_row(
                "SELECT COALESCE(MAX(version), 0) FROM schema_migrations WHERE scope = ?1",
                [scope],
                |r| r.get::<_, u32>(0),
            )
            .optional()?
            .unwrap_or(0);
        Ok(v)
    }

    /// 执行一段 SQL（多语句），用于内核初始化建表。
    pub fn exec_batch(&self, sql: &str) -> Result<(), KernelError> {
        let conn = self.conn.lock();
        conn.execute_batch(sql)?;
        Ok(())
    }

    /// 同步访问连接。`f` 内不得再调用本服务的锁方法，避免死锁。
    pub fn with_conn<T>(
        &self,
        f: impl FnOnce(&mut Connection) -> Result<T, KernelError>,
    ) -> Result<T, KernelError> {
        let mut conn = self.conn.lock();
        f(&mut conn)
    }
}

/// 内核自身 schema 迁移。模块的迁移由模块各自提供并调用 `migrate_scope`。
pub const CORE_MIGRATIONS: &[Migration] = &[
    Migration {
        version: 1,
        name: "core_settings",
        sql: "CREATE TABLE IF NOT EXISTS core_settings (
                key   TEXT PRIMARY KEY,
                value TEXT NOT NULL
              );
              CREATE TABLE IF NOT EXISTS core_account (
                id          TEXT PRIMARY KEY,
                gamertag    TEXT,
                xuid        TEXT,
                uuid        TEXT,
                ms_refresh_token TEXT,
                ms_access_token   TEXT,
                xbox_token  TEXT,
                created_at  INTEGER NOT NULL,
                updated_at  INTEGER NOT NULL
              );
              CREATE TABLE IF NOT EXISTS core_download_task (
                id         INTEGER PRIMARY KEY,
                url        TEXT NOT NULL,
                dest       TEXT NOT NULL,
                filename   TEXT,
                status     TEXT NOT NULL,
                total_bytes INTEGER NOT NULL DEFAULT 0,
                error      TEXT,
                created_at INTEGER NOT NULL
              );
              CREATE INDEX IF NOT EXISTS idx_download_task_created ON core_download_task(created_at);",
    },
    // v2：历史任务可操作性。
    //
    // 此前 `core_download_task` 只存 url/dest/filename/status/total_bytes/error，
    // 缺三样让「重试 / 删除」在重启后彻底不可用的东西：
    // - `downloaded_bytes`：历史行进度恒显示 0（前端进度条永远空的）。
    // - `retry_count`：详情弹窗的重试次数恒为 0。
    // - `options`：投递参数（断点续传、期望校验和、请求头…）。没有它，重启后
    //   重投只能退化成「用默认值重新下一个全新文件」——既丢掉断点，也丢掉完整性
    //   校验那样的安全约束，等于把一个可控失败变成静默的坏包。
    // 这三列都允许为空（历史库迁移后为 NULL），读取侧按默认值兜底。
    Migration {
        version: 2,
        name: "core_download_task_restore",
        sql: "ALTER TABLE core_download_task ADD COLUMN downloaded_bytes INTEGER NOT NULL DEFAULT 0;
              ALTER TABLE core_download_task ADD COLUMN retry_count INTEGER NOT NULL DEFAULT 0;
              ALTER TABLE core_download_task ADD COLUMN options TEXT;",
    },
    // v3：账户身份拆成 PUID（WAM AccountID）与真实 XUID。
    //
    // 旧实现把 Store scope 的 `WebAccount.Id`（PUID，含 A-F 的十六进制）当成
    // XUID 存进 `xuid`，导致 profile 比对、device/content license 全部用错身份。
    // 这里补 `wam_account_id`，并清掉明显不是十进制 XUID 的历史行（PUID 一定
    // 含 A-F 或长度异常；真实 XUID 是纯十进制）。
    Migration {
        version: 3,
        name: "core_account_wam_identity",
        sql: "ALTER TABLE core_account ADD COLUMN wam_account_id TEXT;
              DELETE FROM core_account
               WHERE xuid IS NULL OR xuid = '' OR xuid GLOB '*[^0-9]*';",
    },
    // v4：账户头像。
    //
    // 头像来自 Xbox 档案（`GameDisplayPicRaw`），必须带 XSTS 票据才取得到，
    // 因此登录时顺手落库、之后直接读，避免每次启动都再去换票。允许为空：
    // 取不到时前端回退成 gamertag 首字母，不能因为一张图卡住登录。
    Migration {
        version: 4,
        name: "core_account_avatar",
        sql: "ALTER TABLE core_account ADD COLUMN avatar_url TEXT;",
    },
    // v5：多账户。
    //
    // 原模型没有「当前启动账户」的概念（`current()` 取更新时间最新的一行），
    // 也无法保存 XAL 需要的 Microsoft 账户对象 ID。这里补两列，并在迁移时
    // 收敛历史数据：
    // - `msa_user_id`：XAL 的 `user_id` / `Xal.Accounts.json` 的 `msUserId`；
    // - `active`：同一时刻只允许一个为 1，启动注入读取它。
    //
    // 去重按「XUID > MSA 用户 ID > 本地行 ID」的优先级分组，每组保留最新一行：
    // 重复登录同一账户会留下多行，若不收敛，切换/删除都会出现「删了一行还在」。
    Migration {
        version: 5,
        name: "core_account_multi",
        sql: "ALTER TABLE core_account ADD COLUMN msa_user_id TEXT;
              ALTER TABLE core_account ADD COLUMN active INTEGER NOT NULL DEFAULT 0;
              DELETE FROM core_account WHERE rowid NOT IN (
                SELECT MAX(rowid) FROM core_account
                 GROUP BY COALESCE(NULLIF(xuid, ''), NULLIF(msa_user_id, ''), id)
              );
              UPDATE core_account SET active = 1 WHERE rowid = (
                SELECT rowid FROM core_account ORDER BY updated_at DESC, rowid DESC LIMIT 1
              );
              CREATE UNIQUE INDEX IF NOT EXISTS idx_core_account_xuid
                ON core_account(xuid) WHERE xuid IS NOT NULL AND xuid <> '';
              CREATE INDEX IF NOT EXISTS idx_core_account_active ON core_account(active);",
    },
    Migration {
        version: 6,
        name: "core_download_task_extension_owner",
        sql: "ALTER TABLE core_download_task ADD COLUMN extension_owner TEXT;
              CREATE INDEX idx_download_task_extension_owner
                ON core_download_task(extension_owner, id) WHERE extension_owner IS NOT NULL;",
    },
    Migration {
        version: 7,
        name: "core_account_reauthentication",
        sql: "ALTER TABLE core_account ADD COLUMN needs_login INTEGER NOT NULL DEFAULT 0;",
    },
    #[cfg(windows)]
    Migration {
        version: 8,
        name: "windows_account_identity_by_local_id",
        sql: "DROP INDEX IF EXISTS idx_core_account_xuid;",
    },
];
