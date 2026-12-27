//! 游玩时长采集：会话级 UTC 毫秒记录，供开始页「游玩足迹 / 陪伴时间」小组件查询。
//!
//! # 为什么由内核记录
//!
//! 会话的开始 / 结束只有内核知道（Windows 是进程监控确认成功与进程消失，安卓是宿主
//! 交接成功与退出信箱到达）。放到前端记录会漏掉「启动器关掉、游戏还在跑」的那段，
//! 也会因为页面刷新而丢状态。内核因此是唯一写者，前端只查询。
//!
//! # 存储与误差
//!
//! 文件是内核数据目录下的 `playtime.json`（相对启动器根目录即 `data/playtime.json`，
//! 结构见开始页小组件数据契约第二节）。
//! 会话只存 UTC 毫秒，**不做本地日期切分**——按自然日聚合是前端按设备时区做的，
//! 这样 PC / 安卓、跨时区都不会因为内核算错时区而偏一天。
//!
//! 运行期每 15 分钟覆盖一次 `touched_ms` 并落盘（不是每 500ms，进程监控的轮询频率
//! 很高，每次都写盘会把一次游玩变成上万次 I/O）。崩溃时最多丢一刻钟，方向固定为
//! 「少计」：`recover` 把遗留会话截断到最后一次心跳，连一次心跳都没写成功的会话直接
//! 丢弃。
//!
//! # 容错
//!
//! 所有磁盘访问都在本服务的同一把 [`parking_lot::Mutex`] 下串行化，锁内只做读写，
//! 不做等待或网络。文件损坏时不静默清空：先把原文件重命名成
//! `playtime.json.corrupt-<时间戳>` 保留证据，再重建新文件并写 `warn` 日志。

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use parking_lot::Mutex;
use serde::{Deserialize, Serialize};

use crate::error::KernelError;

/// 存储文件名（相对内核数据目录）。
pub const FILE_NAME: &str = "playtime.json";

/// 当前存储格式版本。
pub const STORE_VERSION: u32 = 1;

/// 心跳落盘间隔：进程监控每次轮询都会 `touch`，但只有超过这个间隔才真正写盘。
pub const TOUCH_PERSIST_INTERVAL_MS: i64 = 15 * 60 * 1000;

/// 会话保留天数；更早的会话在写入时裁剪。
pub const RETENTION_DAYS: i64 = 730;

/// 会话保留时长（毫秒）。
pub const RETENTION_MS: i64 = RETENTION_DAYS * 24 * 60 * 60 * 1000;

/// 一条已结算的游玩会话（UTC 毫秒）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct PlaySession {
    pub instance: String,
    pub started_ms: i64,
    pub ended_ms: i64,
}

/// 一条进行中的会话。`touched_ms` 是最后一次心跳（也用于崩溃后截断结束时间）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct PendingSession {
    pub instance: String,
    pub started_ms: i64,
    pub touched_ms: i64,
}

/// 陪伴起点（内核首次初始化本服务时写入的 UTC 毫秒）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct CompanionInfo {
    pub first_seen_ms: i64,
}

/// 磁盘结构（契约里的 `version / first_seen_ms / pending / sessions`）。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
struct PlaytimeDoc {
    /// 缺省按当前版本读：老文件里没有该字段时不至于整份判成损坏。
    #[serde(default = "store_version")]
    version: u32,
    #[serde(default)]
    first_seen_ms: i64,
    #[serde(default)]
    pending: Option<PendingSession>,
    #[cfg(all(windows, target_arch = "x86_64"))]
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    windows_sessions: std::collections::BTreeMap<String, PendingSession>,
    #[serde(default)]
    sessions: Vec<PlaySession>,
}

fn store_version() -> u32 {
    STORE_VERSION
}

impl PlaytimeDoc {
    fn fresh(now: i64) -> Self {
        Self {
            version: STORE_VERSION,
            first_seen_ms: now,
            pending: None,
            #[cfg(all(windows, target_arch = "x86_64"))]
            windows_sessions: Default::default(),
            sessions: Vec::new(),
        }
    }
}

/// 读取磁盘的结果。`Unreadable` 与「文件不存在」必须分开：读不出来时不能立刻写回，
/// 否则一次权限 / 设备抖动就会把还能恢复的文件覆盖成空档案。
enum Loaded {
    Missing,
    Unreadable,
    Corrupt,
    Ok(PlaytimeDoc),
}

/// 服务内部状态：文档 + 心跳节流用的时间戳，全部由同一把锁保护。
struct Inner {
    doc: PlaytimeDoc,
    /// 上次成功落盘的毫秒时间戳（`touch` 用它判断是否到 15 分钟）。
    last_persist_ms: i64,
}

/// 游玩时长服务（单进程内唯一写者）。
pub struct PlaytimeService {
    path: PathBuf,
    inner: Mutex<Inner>,
}

impl PlaytimeService {
    /// 初始化服务：读取现有记录；文件不存在时写入当前时间作为陪伴起点。
    ///
    /// 这里会做一次同步磁盘 I/O，因为「首次初始化即落盘」是契约要求，且发生在内核
    /// 启动阶段（`lib.rs` setup 内），不在命令热路径上。
    pub fn new(data_dir: &Path) -> Self {
        let service = Self {
            path: data_dir.join(FILE_NAME),
            inner: Mutex::new(Inner {
                doc: PlaytimeDoc::fresh(0),
                last_persist_ms: 0,
            }),
        };
        service.initialize();
        service
    }

    fn initialize(&self) {
        let now = now_ms();
        let mut inner = self.inner.lock();
        match load(&self.path) {
            // 已有陪伴起点：只读，不覆盖。
            Loaded::Ok(doc) if doc.first_seen_ms > 0 => inner.doc = doc,
            // 文件结构合法但缺陪伴起点（手写空壳 / 迁移残留）：补一次，保留已有会话。
            Loaded::Ok(mut doc) => {
                doc.first_seen_ms = now;
                inner.doc = doc;
                if let Err(error) = self.persist_locked(&mut inner, now) {
                    log::warn!("[playtime] 补写陪伴起点失败：{error}");
                }
            }
            Loaded::Missing => {
                inner.doc = PlaytimeDoc::fresh(now);
                if let Err(error) = self.persist_locked(&mut inner, now) {
                    // 首写失败不影响本次运行：后续 begin / end 还会重试。
                    log::warn!("[playtime] 初始化 {} 失败：{error}", self.path.display());
                }
            }
            Loaded::Corrupt => {
                quarantine(&self.path, now);
                inner.doc = PlaytimeDoc::fresh(now);
                if let Err(error) = self.persist_locked(&mut inner, now) {
                    log::warn!("[playtime] 重建损坏记录失败：{error}");
                }
            }
            Loaded::Unreadable => {
                // 读失败不等于空文件：内存里先按新档案跑，但**不落盘**，留给下一次
                // 真正的写操作（那时若仍不可写会继续报错，不会静默清空）。
                inner.doc = PlaytimeDoc::fresh(now);
            }
        }
        inner.last_persist_ms = now;
    }

    /// 内核启动时结算上一次进程遗留的会话。
    ///
    /// 规则（契约第二节）：结束时间截到 `touched_ms`；`touched_ms` 不晚于
    /// `started_ms` 说明一次心跳都没写成功，整条会话丢弃，只记 `warn`。
    pub fn recover(&self) {
        self.recover_at(now_ms());
    }

    fn recover_at(&self, now: i64) {
        let mut inner = self.inner.lock();
        #[cfg(all(windows, target_arch = "x86_64"))]
        let recovered = std::mem::take(&mut inner.doc.windows_sessions);
        #[cfg(not(all(windows, target_arch = "x86_64")))]
        let recovered = std::collections::BTreeMap::<String, PendingSession>::new();
        if inner.doc.pending.is_none() && recovered.is_empty() {
            return;
        }
        let mut settled = settle_pending(&mut inner.doc, "启动恢复");
        for pending in recovered.into_values() {
            inner.doc.pending = Some(pending);
            settled |= settle_pending(&mut inner.doc, "Windows 多会话恢复");
        }
        if settled {
            sort_sessions(&mut inner.doc.sessions);
        }
        if let Err(error) = self.persist_locked(&mut inner, now) {
            log::warn!("[playtime] 恢复遗留会话后落盘失败：{error}");
        }
    }

    #[cfg(all(windows, target_arch = "x86_64"))]
    pub(crate) fn begin_windows(&self, id: &str, instance: &str) -> Result<(), KernelError> {
        let now = now_ms();
        let mut inner = self.inner.lock();
        inner.doc.windows_sessions.entry(id.to_owned()).or_insert_with(|| PendingSession {
            instance: instance.to_owned(), started_ms: now, touched_ms: now,
        });
        self.persist_locked(&mut inner, now)
    }

    #[cfg(all(windows, target_arch = "x86_64"))]
    pub(crate) fn touch_windows(&self, id: &str) {
        let now = now_ms();
        let mut inner = self.inner.lock();
        let Some(pending) = inner.doc.windows_sessions.get_mut(id) else { return };
        pending.touched_ms = now;
        if now.saturating_sub(inner.last_persist_ms) >= TOUCH_PERSIST_INTERVAL_MS {
            if let Err(error) = self.persist_locked(&mut inner, now) {
                log::warn!("[playtime] Windows 会话心跳写入失败：{error}");
            }
        }
    }

    #[cfg(all(windows, target_arch = "x86_64"))]
    pub(crate) fn end_windows(&self, id: &str) -> Result<(), KernelError> {
        let now = now_ms();
        let mut inner = self.inner.lock();
        let Some(pending) = inner.doc.windows_sessions.remove(id) else { return Ok(()) };
        inner.doc.sessions.push(PlaySession {
            instance: pending.instance, started_ms: pending.started_ms, ended_ms: now.max(pending.started_ms),
        });
        sort_sessions(&mut inner.doc.sessions);
        self.persist_locked(&mut inner, now)
    }

    /// 登记会话开始。已有 `pending` 时先按恢复规则结算旧会话，绝不直接覆盖丢数据。
    pub fn begin(&self, instance: &str) -> Result<(), KernelError> {
        self.begin_at(instance, now_ms())
    }

    /// 仅当 `pending` 属于该实例时更新心跳；内存更新是纯赋值，调用再频繁也只多一次
    /// 锁的争用。落盘由 15 分钟节流控制。
    pub fn touch(&self, instance: &str) {
        self.touch_at(instance, now_ms());
    }

    /// 登记会话结束并结算成一条 `sessions`。
    ///
    /// `pending` 属于别的实例时保持原样：同一时刻只可能有一个进行中的会话，但
    /// Windows 监控与安卓退出信箱可能交错到达，不能因为「不是我的」就把它清掉。
    pub fn end(&self, instance: &str) -> Result<(), KernelError> {
        self.end_at(instance, now_ms())
    }

    /// 与 `[from_ms, to_ms)` 相交的已结算会话，按 `started_ms` 升序。
    pub fn sessions(&self, from_ms: i64, to_ms: i64) -> Vec<PlaySession> {
        let inner = self.inner.lock();
        let mut sessions: Vec<PlaySession> = inner
            .doc
            .sessions
            .iter()
            .filter(|session| session.started_ms < to_ms && session.ended_ms > from_ms)
            .cloned()
            .collect();
        sessions.sort_by_key(|session| (session.started_ms, session.ended_ms));
        sessions
    }

    /// 陪伴起点。
    pub fn companion(&self) -> CompanionInfo {
        CompanionInfo {
            first_seen_ms: self.inner.lock().doc.first_seen_ms,
        }
    }

    fn begin_at(&self, instance: &str, now: i64) -> Result<(), KernelError> {
        let mut inner = self.inner.lock();
        // 旧会话先结算：崩溃后用户直接再开一局时，旧 pending 不能被新会话顶掉。
        if inner.doc.pending.is_some() {
            if settle_pending(&mut inner.doc, "重新开始前结算") {
                sort_sessions(&mut inner.doc.sessions);
            }
        }
        inner.doc.pending = Some(PendingSession {
            instance: instance.to_string(),
            started_ms: now,
            touched_ms: now,
        });
        // begin 立刻落盘：崩溃恢复的基准是「开始时间 + 心跳」，开始都没落盘就无从恢复。
        self.persist_locked(&mut inner, now)
    }

    fn touch_at(&self, instance: &str, now: i64) {
        let mut inner = self.inner.lock();
        let should_persist = match inner.doc.pending.as_mut() {
            Some(pending) if pending.instance == instance => {
                pending.touched_ms = now;
                now.saturating_sub(inner.last_persist_ms) >= TOUCH_PERSIST_INTERVAL_MS
            }
            _ => false,
        };
        if should_persist {
            if let Err(error) = self.persist_locked(&mut inner, now) {
                log::warn!("[playtime] 心跳落盘失败（不影响继续记录）：{error}");
            }
        }
    }

    fn end_at(&self, instance: &str, now: i64) -> Result<(), KernelError> {
        let mut inner = self.inner.lock();
        let Some(pending) = inner.doc.pending.take() else {
            return Ok(());
        };
        if pending.instance != instance {
            inner.doc.pending = Some(pending);
            return Ok(());
        }
        // 系统时钟回拨时不能让结束早于开始：时长可以为 0，但绝不能为负。
        let ended_ms = now.max(pending.started_ms);
        inner.doc.sessions.push(PlaySession {
            instance: pending.instance,
            started_ms: pending.started_ms,
            ended_ms,
        });
        sort_sessions(&mut inner.doc.sessions);
        self.persist_locked(&mut inner, now)
    }

    /// 裁剪过期会话后原子落盘。调用方必须已持有锁。
    fn persist_locked(&self, inner: &mut Inner, now: i64) -> Result<(), KernelError> {
        let cutoff = now.saturating_sub(RETENTION_MS);
        let before = inner.doc.sessions.len();
        inner.doc.sessions.retain(|session| session.ended_ms >= cutoff);
        if inner.doc.sessions.len() != before {
            log::info!(
                "[playtime] 已裁剪 {} 条早于 {} 天的会话",
                before - inner.doc.sessions.len(),
                RETENTION_DAYS
            );
        }
        let bytes = serde_json::to_vec_pretty(&inner.doc)?;
        write_atomic(&self.path, &bytes)?;
        inner.last_persist_ms = now;
        Ok(())
    }
}

/// 结算 `pending`：能结算时写入 `sessions` 并返回 `true`；没有心跳时丢弃并返回 `false`。
fn settle_pending(doc: &mut PlaytimeDoc, reason: &str) -> bool {
    let Some(pending) = doc.pending.take() else {
        return false;
    };
    if pending.touched_ms <= pending.started_ms {
        log::warn!(
            "[playtime] {reason}：实例 `{}` 的会话没有任何心跳（started={}, touched={}），按规则不计入",
            pending.instance,
            pending.started_ms,
            pending.touched_ms
        );
        return false;
    }
    // 契约要求截到 touched_ms；`touched_ms > started_ms` 已由上面的判断保证，
    // 因此这里不会产生负数时长。
    doc.sessions.push(PlaySession {
        instance: pending.instance,
        started_ms: pending.started_ms,
        ended_ms: pending.touched_ms,
    });
    true
}

fn sort_sessions(sessions: &mut [PlaySession]) {
    sessions.sort_by_key(|session| (session.started_ms, session.ended_ms));
}

fn load(path: &Path) -> Loaded {
    match std::fs::read(path) {
        Ok(bytes) => match serde_json::from_slice::<PlaytimeDoc>(&bytes) {
            Ok(doc) => Loaded::Ok(doc),
            Err(error) => {
                log::warn!(
                    "[playtime] {} 解析失败，将保留原文件并重建：{error}",
                    path.display()
                );
                Loaded::Corrupt
            }
        },
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Loaded::Missing,
        Err(error) => {
            log::warn!(
                "[playtime] 读取 {} 失败，本次按空档案运行（不覆盖原文件）：{error}",
                path.display()
            );
            Loaded::Unreadable
        }
    }
}

/// 把损坏文件改名保留，便于事后排查；改名失败只记日志，不阻断重建。
fn quarantine(path: &Path, now: i64) {
    let file_name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| FILE_NAME.to_string());
    let target = path.with_file_name(format!("{file_name}.corrupt-{now}"));
    match std::fs::rename(path, &target) {
        Ok(()) => log::warn!(
            "[playtime] 损坏的游玩时长记录已保留为 {}",
            target.display()
        ),
        Err(error) => log::warn!(
            "[playtime] 保留损坏记录失败（继续重建，原文件可能被覆盖）：{error}"
        ),
    }
}

/// 原子写入：先写临时文件，再替换目标。
///
/// 同一把锁内只有本服务在写，`.json.tmp` 不会被第二个写者抢；替换失败时（部分
/// 文件系统 / 已有目标）退化为「删目标再改名」。窗口极小，且下一次写入会补齐。
fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), KernelError> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let temporary = path.with_extension("json.tmp");
    std::fs::write(&temporary, bytes)?;
    match std::fs::rename(&temporary, path) {
        Ok(()) => Ok(()),
        Err(first) => {
            if path.exists() {
                std::fs::remove_file(path)?;
                std::fs::rename(&temporary, path)?;
                Ok(())
            } else {
                Err(KernelError::Io(first))
            }
        }
    }
}

/// 当前 UNIX 毫秒（UTC）。系统时钟早于 1970 时按 0 处理，不 panic。
pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    fn temp_dir(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "copper_playtime_{label}_{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("创建测试目录");
        dir
    }

    /// 2026-01-01T00:00:00Z（UTC 整点）的毫秒时间戳。
    const MIDNIGHT_2026_MS: i64 = 1_767_225_600_000;
    const DAY_MS: i64 = 24 * 60 * 60 * 1000;

    #[test]
    fn crossing_midnight_is_stored_as_pure_utc() {
        let dir = temp_dir("midnight");
        let service = PlaytimeService::new(&dir);
        let started = MIDNIGHT_2026_MS - 30_000;
        let ended = MIDNIGHT_2026_MS + 30_000;

        service.begin_at("跨午夜", started).expect("登记开始");
        service.end_at("跨午夜", ended).expect("登记结束");

        // 内核不做本地日期切分：起止毫秒原样保存，时长不被任何时区截断。
        let all = service.sessions(0, i64::MAX);
        assert_eq!(
            all,
            vec![PlaySession {
                instance: "跨午夜".into(),
                started_ms: started,
                ended_ms: ended,
            }]
        );
        assert_eq!(all[0].ended_ms - all[0].started_ms, 60_000);

        // 前两天、当天、后一天都能查到它，切到自然日是前端的职责。
        assert_eq!(
            service
                .sessions(MIDNIGHT_2026_MS - DAY_MS, MIDNIGHT_2026_MS)
                .len(),
            1
        );
        assert_eq!(
            service.sessions(MIDNIGHT_2026_MS, MIDNIGHT_2026_MS + DAY_MS).len(),
            1
        );
        // 区间与半开边界：正好从 ended 开始的查询不相交。
        assert!(service.sessions(ended, i64::MAX).is_empty());
        assert!(service.sessions(0, started).is_empty());
    }

    #[test]
    fn recover_truncates_to_last_heartbeat() {
        let dir = temp_dir("recover");
        let service = PlaytimeService::new(&dir);
        let started = now_ms();
        let last_beat = started + 5 * 60_000;

        service.begin_at("生存档", started).expect("登记开始");
        service.touch_at("生存档", last_beat);
        assert!(service.sessions(0, i64::MAX).is_empty(), "会话未结束前不出现");

        // 模拟进程被杀三小时后重新启动。
        service.recover_at(started + 3 * 60 * 60_000);
        assert_eq!(
            service.sessions(0, i64::MAX),
            vec![PlaySession {
                instance: "生存档".into(),
                started_ms: started,
                ended_ms: last_beat,
            }]
        );
        assert!(service.companion().first_seen_ms > 0);

        // 再次恢复不重复结算。
        service.recover();
        assert_eq!(service.sessions(0, i64::MAX).len(), 1);
    }

    #[test]
    fn recover_drops_session_without_heartbeat() {
        let dir = temp_dir("noheartbeat");
        let service = PlaytimeService::new(&dir);
        let started = now_ms();

        service.begin_at("无心跳", started).expect("登记开始");
        // 心跳属于别的实例：不允许更新本会话。
        service.touch_at("另一个实例", started + 60_000);

        service.recover_at(started + 60 * 60_000);
        assert!(
            service.sessions(0, i64::MAX).is_empty(),
            "一次心跳都没写成功时必须丢弃而不是按整段时间计"
        );

        // 丢弃也要落盘：重新打开文件后 pending 不能复活。
        let reopened = PlaytimeService::new(&dir);
        assert!(reopened.sessions(0, i64::MAX).is_empty());
        assert_eq!(reopened.companion().first_seen_ms, service.companion().first_seen_ms);
    }

    #[test]
    fn begin_settles_previous_pending_instead_of_dropping_it() {
        let dir = temp_dir("pending");
        let service = PlaytimeService::new(&dir);
        let started = now_ms();

        service.begin_at("旧会话", started).expect("登记开始");
        service.touch_at("旧会话", started + 5 * 60_000);
        service
            .begin_at("新会话", started + 10 * 60_000)
            .expect("登记新的开始");

        let sessions = service.sessions(0, i64::MAX);
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].instance, "旧会话");
        assert_eq!(sessions[0].ended_ms, started + 5 * 60_000);

        service
            .end_at("新会话", started + 20 * 60_000)
            .expect("结束新会话");
        assert_eq!(service.sessions(0, i64::MAX).len(), 2);
    }

    #[test]
    fn write_prunes_sessions_older_than_retention() {
        let dir = temp_dir("prune");
        let service = PlaytimeService::new(&dir);
        let now = now_ms();
        let old_start = now - RETENTION_MS - 60_000;

        service.begin_at("很久以前", old_start).expect("登记开始");
        service
            .end_at("很久以前", old_start + 1_000)
            .expect("登记结束");
        assert_eq!(service.sessions(0, i64::MAX).len(), 1);

        // 新会话写入时顺带裁剪：730 天前的记录不应该再留在文件里。
        service.begin_at("现在", now).expect("登记开始");
        service.end_at("现在", now + 1_000).expect("登记结束");

        let sessions = service.sessions(0, i64::MAX);
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].instance, "现在");

        let reopened = PlaytimeService::new(&dir);
        assert_eq!(reopened.sessions(0, i64::MAX).len(), 1);
        assert_eq!(reopened.sessions(0, i64::MAX)[0].instance, "现在");
    }

    #[test]
    fn corrupt_file_is_kept_as_backup_and_rebuilt() {
        let dir = temp_dir("corrupt");
        let path = dir.join(FILE_NAME);
        std::fs::write(&path, b"{not json").expect("写入损坏文件");

        let service = PlaytimeService::new(&dir);
        assert!(service.companion().first_seen_ms > 0);

        // 原文件被改名保留，内容一字不改。
        let backup = std::fs::read_dir(&dir)
            .expect("读取目录")
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .find(|name| name.starts_with("playtime.json.corrupt-"))
            .expect("必须留下 .corrupt-<时间戳> 备份");
        assert_eq!(
            std::fs::read(dir.join(&backup)).expect("读取备份"),
            b"{not json"
        );

        // 重建后的文件可解析，陪伴起点在重启后保持不变。
        let reopened = PlaytimeService::new(&dir);
        assert_eq!(
            reopened.companion().first_seen_ms,
            service.companion().first_seen_ms
        );
        assert!(reopened.sessions(0, i64::MAX).is_empty());
    }

    #[test]
    fn concurrent_begin_end_never_yields_negative_duration() {
        let dir = temp_dir("concurrent");
        let service = Arc::new(PlaytimeService::new(&dir));

        let workers: Vec<_> = (0..4)
            .map(|worker| {
                let service = Arc::clone(&service);
                std::thread::spawn(move || {
                    for round in 0..25 {
                        let instance = format!("实例-{worker}-{round}");
                        service.begin(&instance).expect("登记开始");
                        std::thread::yield_now();
                        service.end(&instance).expect("登记结束");
                    }
                })
            })
            .collect();
        for worker in workers {
            worker.join().expect("工作线程不 panic");
        }

        let sessions = service.sessions(0, i64::MAX);
        assert!(!sessions.is_empty(), "并发结束后应至少留下一些会话");
        for session in &sessions {
            assert!(
                session.ended_ms >= session.started_ms,
                "会话 `{}` 出现负数时长：{}..{}",
                session.instance,
                session.started_ms,
                session.ended_ms
            );
        }
    }

    #[test]
    fn companion_keeps_first_seen_across_restarts() {
        let dir = temp_dir("companion");
        let service = PlaytimeService::new(&dir);
        let first_seen = service.companion().first_seen_ms;
        assert!(first_seen > 0);

        // 第二次初始化只读：文件里的陪伴起点不能被重写成当前时间。
        std::thread::sleep(std::time::Duration::from_millis(2));
        let reopened = PlaytimeService::new(&dir);
        assert_eq!(reopened.companion().first_seen_ms, first_seen);
    }
}
