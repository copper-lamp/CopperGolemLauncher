use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use futures_util::StreamExt;
use log::{debug, warn};
use parking_lot::Mutex;
use reqwest::header::{HeaderValue, RANGE};
use serde::Serialize;
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio_util::sync::CancellationToken;

use crate::error::{DownloadError, ExistingFilePolicy};
use crate::task::{DownloadStatus, TaskSnapshot};

const PROGRESS_EMIT_INTERVAL: Duration = Duration::from_millis(200);
/// 阶段细节文案的最短广播间隔（见 `report_phase`：细节比百分比走更快的车道，
/// 但同样必须有上限，否则逐段落上报会把 IPC 打满）。
const PHASE_DETAIL_EMIT_INTERVAL: Duration = Duration::from_millis(80);
const BACKOFF_BASE_MS: u64 = 500;
const BACKOFF_CAP_MS: u64 = 8_000;
/// 单次读超时（两次收到数据之间的最长等待），防止连接半开时任务永久卡在下载中。
const READ_TIMEOUT: Duration = Duration::from_secs(60);
/// 建立连接超时。
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
/// 速率统计的指数移动平均系数。
const SPEED_EMA_ALPHA: f64 = 0.3;

/// 下载任务的可配置选项。
///
/// 全字段可序列化：内核会把投递参数落库，使**历史任务在重启后仍可原样重投**
/// （见 `services::download::DownloadService::retry`）。因此新增字段必须给出
/// 合理默认值，`#[serde(default)]` 与 `Default` 实现需保持一致。
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct DownloadOptions {
    /// 是否断点续传（保留 `.part` 临时文件，恢复时以 Range 续传）。
    pub resume: bool,
    /// 取消时是否删除临时文件。
    pub remove_on_cancel: bool,
    /// 期望的 SHA-256 校验和（十六进制），下载完成后校验。
    pub expected_sha256: Option<String>,
    /// 瞬时性错误的最大重试次数。
    pub max_retries: u32,
    /// 附加请求头。
    pub headers: Vec<(String, String)>,
    /// 展示用文件名。
    pub filename: Option<String>,
    /// 目标已存在时的处理策略。
    pub existing_policy: ExistingFilePolicy,
    /// 备用地址（镜像候选链）。首次用任务 url，之后每次重试轮换到下一个，
    /// 用于某个镜像临时故障时自动换路。旧任务没有该字段，默认为空。
    pub alternate_urls: Vec<String>,
    /// Keep the request on its original URL instead of following redirects.
    pub no_redirect: bool,
    /// Internal transfer whose parent owns UI, retry and history.
    #[serde(skip)]
    pub internal: bool,
}

impl Default for DownloadOptions {
    fn default() -> Self {
        Self {
            resume: true,
            remove_on_cancel: true,
            expected_sha256: None,
            max_retries: 3,
            headers: Vec::new(),
            filename: None,
            existing_policy: ExistingFilePolicy::Overwrite,
            alternate_urls: Vec::new(),
            no_redirect: false,
            internal: false,
        }
    }
}

/// 下载引擎对外广播的事件（均携带任务快照）。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DownloadEvent {
    Created(TaskSnapshot),
    Progress(TaskSnapshot),
    StatusChanged(TaskSnapshot),
}

/// 单个任务的可变状态。计数用原子量，短临界区用互斥锁，避免长锁竞争。
struct TaskState {
    id: u64,
    url: String,
    dest: PathBuf,
    part_path: PathBuf,
    filename: Option<String>,
    options: DownloadOptions,
    status: Mutex<DownloadStatus>,
    total_bytes: AtomicU64,
    downloaded_bytes: AtomicU64,
    speed_bytes_per_sec: AtomicU64,
    error: Mutex<Option<String>>,
    retry_count: AtomicU32,
    /// 下一次下载尝试从候选链的哪个入口开始。传输失败与整包校验失败都会前移，
    /// 避免某个镜像持续返回旧内容时永远重试同一个地址。
    candidate_index: AtomicUsize,
    created_at_ms: u64,
    pause_requested: AtomicBool,
    cancel_token: Mutex<CancellationToken>,
    last_progress_emit: Mutex<Option<Instant>>,
    /// 阶段化进度（见 [`TaskSnapshot::phase_progress`]）。
    phase_progress: Mutex<Option<f64>>,
    /// 当前阶段 i18n 键。
    stage: Mutex<Option<String>>,
    /// 当前阶段动态细节。
    stage_detail: Mutex<Option<String>>,
}

impl TaskState {
    /// 构造任务状态。
    ///
    /// `created_at_ms` 由调用方给定而非内部取当前时间：复活持久化任务时需要
    /// 沿用原始创建时间，否则历史条目在列表里会跳到「刚刚下载」的位置。
    fn new(
        id: u64,
        url: String,
        dest: PathBuf,
        options: DownloadOptions,
        created_at_ms: u64,
    ) -> Self {
        let part_path = part_path_for(&dest);
        Self {
            id,
            url,
            dest,
            part_path,
            filename: options.filename.clone(),
            options,
            status: Mutex::new(DownloadStatus::Queued),
            total_bytes: AtomicU64::new(0),
            downloaded_bytes: AtomicU64::new(0),
            speed_bytes_per_sec: AtomicU64::new(0),
            error: Mutex::new(None),
            retry_count: AtomicU32::new(0),
            candidate_index: AtomicUsize::new(0),
            created_at_ms,
            pause_requested: AtomicBool::new(false),
            cancel_token: Mutex::new(CancellationToken::new()),
            last_progress_emit: Mutex::new(None),
            phase_progress: Mutex::new(None),
            stage: Mutex::new(None),
            stage_detail: Mutex::new(None),
        }
    }

    fn snapshot(&self) -> TaskSnapshot {
        TaskSnapshot {
            id: self.id,
            internal: self.options.internal,
            filename: self.filename.clone(),
            url: self.url.clone(),
            dest: self.dest.clone(),
            part_path: self.part_path.clone(),
            total_bytes: self.total_bytes.load(Ordering::Relaxed),
            downloaded_bytes: self.downloaded_bytes.load(Ordering::Relaxed),
            speed_bytes_per_sec: self.speed_bytes_per_sec.load(Ordering::Relaxed),
            status: *self.status.lock(),
            error: self.error.lock().clone(),
            retry_count: self.retry_count.load(Ordering::Relaxed),
            created_at_ms: self.created_at_ms,
            phase_progress: *self.phase_progress.lock(),
            stage: self.stage.lock().clone(),
            stage_detail: self.stage_detail.lock().clone(),
        }
    }

    fn set_status(&self, status: DownloadStatus) {
        *self.status.lock() = status;
    }

    fn set_error(&self, error: impl Into<String>) {
        *self.error.lock() = Some(error.into());
    }
}

fn part_path_for(dest: &Path) -> PathBuf {
    let mut os = dest.as_os_str().to_owned();
    os.push(".part");
    PathBuf::from(os)
}

/// 当前 Unix 毫秒（系统时钟早于纪元时按 0 处理，不 panic）。
fn now_millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// 下载事件监听器。
type DownloadListener = Arc<dyn Fn(DownloadEvent) + Send + Sync>;

struct ManagerInner {
    tasks: Mutex<HashMap<u64, Arc<TaskState>>>,
    destinations: Mutex<HashMap<PathBuf, std::sync::Weak<tokio::sync::Mutex<()>>>>,
    /// 并发名额。调整并发数时整体替换（旧信号量的等待者会随旧信号量一起失效，
    /// 因此调整前必须先把排队任务唤回并重新派发，见 `set_concurrency`）。
    semaphore: Mutex<Arc<tokio::sync::Semaphore>>,
    /// 当前并发上限，与 `semaphore` 同步维护。
    concurrency: AtomicU64,
    next_id: AtomicU64,
    listeners: Mutex<Vec<DownloadListener>>,
    client: tokio::sync::OnceCell<reqwest::Client>,
    direct_url_client: tokio::sync::OnceCell<reqwest::Client>,
    proxy: Option<String>,
    runtime: tokio::runtime::Handle,
}

impl ManagerInner {
    async fn client(&self, no_redirect: bool) -> Result<&reqwest::Client, reqwest::Error> {
        let cell = if no_redirect { &self.direct_url_client } else { &self.client };
        cell.get_or_try_init(|| async { build_client(self.proxy.as_deref(), no_redirect) })
            .await
    }

    fn emit(&self, event: DownloadEvent) {
        let listeners = self.listeners.lock().clone();
        for l in listeners {
            l(event.clone());
        }
    }

    /// 取当前并发信号量（短锁，避免运行循环长时间持有）。
    fn semaphore(&self) -> Arc<tokio::sync::Semaphore> {
        self.semaphore.lock().clone()
    }

    fn emit_status(&self, state: &TaskState) {
        self.emit(DownloadEvent::StatusChanged(state.snapshot()));
    }

    /// 进度广播：节流到 ≥200ms 一次，保证 UI 不频繁重渲染。
    fn emit_progress(&self, state: &TaskState) {
        let mut last = state.last_progress_emit.lock();
        let now = Instant::now();
        let due = last
            .map(|t| now.duration_since(t) >= PROGRESS_EMIT_INTERVAL)
            .unwrap_or(true);
        if due {
            *last = Some(now);
            drop(last);
            self.emit(DownloadEvent::Progress(state.snapshot()));
        }
    }
}

/// 下载管理器：并发队列 + 任务生命周期控制 + 事件广播。
///
/// 线程安全，可跨任务共享。需在 tokio 运行时内创建（持有运行时句柄用于派生下载任务）。
#[derive(Clone)]
pub struct DownloadManager {
    inner: Arc<ManagerInner>,
}

impl DownloadManager {
    /// 创建下载管理器（直连）。
    ///
    /// `concurrency`：同时下载的任务数；`runtime`：用于派生下载任务的 tokio 运行时句柄。
    pub fn new(concurrency: usize, runtime: tokio::runtime::Handle) -> Self {
        Self::new_with_proxy(concurrency, runtime, None)
    }

    /// 创建下载管理器并应用代理。
    ///
    /// `proxy`：全协议代理地址（如 `http://127.0.0.1:7890`），`None` 表示直连。
    /// 本 crate 编译 reqwest 时关闭了默认特性，reqwest 不会自行读取系统/环境变量代理，
    /// 因此需要代理的网络必须由内核经此参数显式注入。
    pub fn new_with_proxy(
        concurrency: usize,
        runtime: tokio::runtime::Handle,
        proxy: Option<String>,
    ) -> Self {
        Self {
            inner: Arc::new(ManagerInner {
                tasks: Mutex::new(HashMap::new()),
                destinations: Mutex::new(HashMap::new()),
                semaphore: Mutex::new(Arc::new(tokio::sync::Semaphore::new(
                    concurrency.max(1),
                ))),
                concurrency: AtomicU64::new(concurrency.max(1) as u64),
                next_id: AtomicU64::new(1),
                listeners: Mutex::new(Vec::new()),
                client: tokio::sync::OnceCell::new(),
                direct_url_client: tokio::sync::OnceCell::new(),
                proxy,
                runtime,
            }),
        }
    }

    pub fn ensure_next_id(&self, next_id: u64) {
        let target = next_id.max(1);
        let mut current = self.inner.next_id.load(Ordering::Acquire);
        while current < target {
            match self.inner.next_id.compare_exchange_weak(
                current,
                target,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => break,
                Err(actual) => current = actual,
            }
        }
    }

    /// 当前并发上限（同时下载的任务数）。
    pub fn concurrency(&self) -> usize {
        self.inner.concurrency.load(Ordering::Relaxed) as usize
    }

    /// 调整并发上限。
    ///
    /// 信号量不可 resize，整体替换会让仍挂在旧信号量上排队的任务永远拿不到名额，
    /// 所以这里先把这些任务从「等待队列」唤回：置回 `Queued` 并按新信号量重新派发
    /// （`run_task` 开头看到 `pause_requested` / 取消标记才退出，普通等待者会重新
    /// 进入 `acquire`）。
    pub fn set_concurrency(&self, concurrency: usize) {
        let concurrency = concurrency.max(1);
        let previous = self.inner.concurrency.swap(concurrency as u64, Ordering::SeqCst) as usize;
        if previous == concurrency {
            return;
        }
        *self.inner.semaphore.lock() = Arc::new(tokio::sync::Semaphore::new(concurrency));

        let waiting: Vec<Arc<TaskState>> = self
            .inner
            .tasks
            .lock()
            .values()
            .filter(|s| *s.status.lock() == DownloadStatus::Queued)
            .cloned()
            .collect();
        for state in waiting {
            self.inner.emit_status(&state);
            self.spawn_run(state);
        }
    }

    /// 注册全局事件监听器。内核用它把事件转发到事件总线与前端。
    pub fn add_listener<F>(&self, f: F)
    where
        F: Fn(DownloadEvent) + Send + Sync + 'static,
    {
        self.inner.listeners.lock().push(Arc::new(f));
    }

    /// 清空全部监听器（重配置场景）。
    pub fn clear_listeners(&self) {
        self.inner.listeners.lock().clear();
    }

    /// 投递下载任务。目标已存在且校验通过时（`SkipIfValid`）直接返回完成态任务。
    pub fn enqueue(
        &self,
        url: impl Into<String>,
        dest: impl Into<PathBuf>,
        options: DownloadOptions,
    ) -> Result<u64, DownloadError> {
        self.enqueue_after_persist(url, dest, options, |_| Ok(()))
    }

    /// Persist a new task before exposing it to listeners or starting its transfer.
    /// A failed persistence callback leaves no queued task. The allocated ID is not reused.
    pub fn enqueue_after_persist<E: From<DownloadError>>(
        &self,
        url: impl Into<String>,
        dest: impl Into<PathBuf>,
        options: DownloadOptions,
        persist: impl FnOnce(&TaskSnapshot) -> Result<(), E>,
    ) -> Result<u64, E> {
        let id = self.inner.next_id.fetch_add(1, Ordering::Relaxed);
        self.install_task(id, url.into(), dest.into(), options, None, persist)?;
        Ok(id)
    }

    /// 以**指定 id** 投递任务。
    ///
    /// 供「复活持久化任务」使用：内核的下载历史落库后，重启即从内存消失；
    /// 用户对历史记录点重试/继续时，需要把这条任务放回队列而**不改变它的
    /// 身份**。id 是持久化表主键，也是前端列表的键——换新 id 会让界面出现
    /// 「新增一行 + 旧行原地不动」的错位。
    ///
    /// 调用方须保证 `id` 大于已分配过的所有 id（内核用 `ensure_next_id` 在启动
    /// 时把 `next_id` 顶到持久化最大 id 之后，故 `enqueue` 不会撞上被复用的 id）。
    /// 复用同一 id 时若已有活跃任务在跑，返回 `InvalidArgument` 而不覆盖——
    /// 覆盖会让在途任务的 `Arc` 被静默踢出表，表现为进度条凭空停止。
    ///
    /// `created_at_ms` 传 `None` 表示「当作新建」（用当前时间）；复活历史任务时
    /// 应传原始创建时间，否则条目会在列表里跳到最新位置。
    #[allow(clippy::too_many_arguments)]
    pub fn enqueue_with_created_at(
        &self,
        id: u64,
        url: impl Into<String>,
        dest: impl Into<PathBuf>,
        options: DownloadOptions,
        created_at_ms: Option<u64>,
    ) -> Result<(), DownloadError> {
        self.install_task(id, url.into(), dest.into(), options, created_at_ms, |_| Ok(()))
    }

    fn install_task<E: From<DownloadError>>(
        &self,
        id: u64,
        url: String,
        dest: PathBuf,
        options: DownloadOptions,
        created_at_ms: Option<u64>,
        persist: impl FnOnce(&TaskSnapshot) -> Result<(), E>,
    ) -> Result<(), E> {
        if url.trim().is_empty() || reqwest::Url::parse(&url).is_err() {
            return Err(DownloadError::InvalidArgument(format!("url: {url}")).into());
        }
        if dest.as_os_str().is_empty() {
            return Err(DownloadError::InvalidArgument(
                "empty destination path".into(),
            ).into());
        }
        if let Some(existing) = self.inner.tasks.lock().get(&id) {
            if existing.status.lock().is_active() {
                return Err(DownloadError::InvalidArgument(format!(
                    "任务 {id} 正在下载，无法以同一 id 重新投递"
                )).into());
            }
        }

        let state = Arc::new(TaskState::new(
            id,
            url,
            dest,
            options,
            created_at_ms.unwrap_or_else(now_millis),
        ));
        let snapshot = state.snapshot();
        persist(&snapshot)?;
        self.inner.tasks.lock().insert(id, state.clone());
        self.inner.emit(DownloadEvent::Created(snapshot));
        self.spawn_run(state);
        Ok(())
    }

    /// 以指定 id 投递（创建时间取当前，等价于「当作新建」）。
    pub fn enqueue_with_id(
        &self,
        id: u64,
        url: impl Into<String>,
        dest: impl Into<PathBuf>,
        options: DownloadOptions,
    ) -> Result<(), DownloadError> {
        self.enqueue_with_created_at(id, url, dest, options, None)
    }

    /// 暂停单个任务（保留临时文件）。等待中的任务立即进入暂停态。
    pub fn pause(&self, id: u64) -> Result<(), DownloadError> {
        let state = self.require_task(id)?;
        if state.status.lock().is_active() {
            state.pause_requested.store(true, Ordering::SeqCst);
        }
        Ok(())
    }

    /// 暂停全部活跃任务。
    pub fn pause_all(&self) {
        let tasks: Vec<Arc<TaskState>> = self
            .inner
            .tasks
            .lock()
            .values()
            .filter(|s| !s.options.internal && s.status.lock().is_active())
            .cloned()
            .collect();
        for t in tasks {
            t.pause_requested.store(true, Ordering::SeqCst);
        }
    }

    /// 恢复单个任务。
    pub fn resume(&self, id: u64) -> Result<(), DownloadError> {
        let state = self.require_task(id)?;
        if *state.status.lock() == DownloadStatus::Paused {
            state.pause_requested.store(false, Ordering::SeqCst);
            state.set_status(DownloadStatus::Queued);
            self.inner.emit_status(&state);
            self.spawn_run(state);
        }
        Ok(())
    }

    /// 恢复全部暂停任务。
    pub fn resume_all(&self) {
        let tasks: Vec<Arc<TaskState>> = self
            .inner
            .tasks
            .lock()
            .values()
            .filter(|s| !s.options.internal && *s.status.lock() == DownloadStatus::Paused)
            .cloned()
            .collect();
        for t in tasks {
            t.pause_requested.store(false, Ordering::SeqCst);
            t.set_status(DownloadStatus::Queued);
            self.inner.emit_status(&t);
            self.spawn_run(t);
        }
    }

    /// 取消单个任务。`remove_on_cancel` 为真时删除临时文件。
    pub fn cancel(&self, id: u64) -> Result<(), DownloadError> {
        let state = self.require_task(id)?;
        self.cancel_state(state);
        Ok(())
    }

    /// 取消全部任务。
    pub fn cancel_all(&self) {
        let tasks: Vec<Arc<TaskState>> = self.inner.tasks.lock().values().cloned().collect();
        for t in tasks {
            self.cancel_state(t);
        }
    }

    fn cancel_state(&self, state: Arc<TaskState>) {
        if matches!(
            *state.status.lock(),
            DownloadStatus::Done | DownloadStatus::Cancelled
        ) {
            return;
        }
        state.cancel_token.lock().cancel();
        state.pause_requested.store(false, Ordering::SeqCst);
        state.set_status(DownloadStatus::Cancelled);
        self.clear_phase(&state);
        if state.options.remove_on_cancel {
            let _ = std::fs::remove_file(&state.part_path);
            state.downloaded_bytes.store(0, Ordering::Relaxed);
        }
        self.inner.emit_status(&state);
    }

    /// 失败 / 取消任务重试（保留已下载字节，从断点续传）。
    pub fn retry(&self, id: u64) -> Result<(), DownloadError> {
        let state = self.require_task(id)?;
        if !matches!(
            *state.status.lock(),
            DownloadStatus::Failed | DownloadStatus::Cancelled
        ) {
            return Ok(());
        }
        state.error.lock().take();
        *state.cancel_token.lock() = CancellationToken::new();
        if state.options.remove_on_cancel {
            let _ = std::fs::remove_file(&state.part_path);
            state.downloaded_bytes.store(0, Ordering::Relaxed);
        }
        state.speed_bytes_per_sec.store(0, Ordering::Relaxed);
        state.pause_requested.store(false, Ordering::SeqCst);
        self.clear_phase(&state);
        state.set_status(DownloadStatus::Queued);
        self.spawn_run(state);
        Ok(())
    }

    /// 移除任务记录（已完成 / 已取消 / 已失败的任务）。
    pub fn remove(&self, id: u64) -> Result<(), DownloadError> {
        let state = self.require_task(id)?;
        if state.status.lock().is_active() {
            return Err(DownloadError::ActiveTaskNotRemovable(id));
        }
        self.inner.tasks.lock().remove(&id);
        Ok(())
    }

    /// 移除全部**已收工**的任务（完成 / 失败 / 取消），返回被移除的条数。
    ///
    /// 「清空下载记录」用。两类任务刻意不动：
    /// - `Installing` 后面还会转成终态，此时把它从内存里抹掉会让正在安装的条目
    ///   在界面上凭空消失（进度条消失、随后 Done 事件也找不到行）；
    /// - `Paused` 是**可继续**的未完成任务，见 [`DownloadStatus::is_finished`]。
    pub fn clear_finished(&self) -> usize {
        let mut tasks = self.inner.tasks.lock();
        let before = tasks.len();
        tasks.retain(|_, state| state.options.internal || !state.status.lock().is_finished());
        before - tasks.len()
    }

    // ------------------------------------------------------------ 阶段化进度
    //
    // 下载完成之后还有一段与字节无关的工作（安装 / 解包 / 依赖解析）。这类工作
    // 的调用方是模块，不是引擎，因此引擎只提供**进度上报口**：模块按阶段推进，
    // 引擎负责把状态、进度与文案广播出去。全部接口在任务不存在时返回
    // `TaskNotFound`——调用方应当忽略它（重启后引擎内存为空，历史任务没有进度
    // 可报），绝不能因为上报失败而让安装本身失败。

    /// 进入后处理阶段：把任务从 `Done` 切到 `Installing` 并广播。
    ///
    /// 状态不符（不在内存 / 仍在下载 / 已取消）时返回 `InvalidArgument`，
    /// 由调用方忽略。
    ///
    /// `Failed` 也允许进入：下载完成后进入安装阶段（授权 / 校验 / 解包）失败时，
    /// 任务已被 [`Self::finish_phase`] 落成 `Failed`；「重试安装」不需要重新下载，
    /// 不放行就会让重试期间这条记录既没有进度、也永远回不到 `Done`。调用方必须自己
    /// 确认本地包仍然完整（见 `game_download::installer::retry_instance`），
    /// 阶段上报本身不改变任何字节状态。
    pub fn begin_phase(
        &self,
        id: u64,
        stage: &str,
        detail: Option<String>,
    ) -> Result<(), DownloadError> {
        let state = self.require_task(id)?;
        let current = *state.status.lock();
        if !matches!(
            current,
            DownloadStatus::Done | DownloadStatus::Installing | DownloadStatus::Failed
        ) {
            return Err(DownloadError::InvalidArgument(format!(
                "任务 {id} 不处于可进入安装阶段的状态（当前 {current:?}）"
            )));
        }
        state.error.lock().take();
        *state.phase_progress.lock() = Some(0.0);
        *state.stage.lock() = Some(stage.to_string());
        *state.stage_detail.lock() = detail;
        // 阶段切换必须立刻可见：清掉进度节流窗口。
        *state.last_progress_emit.lock() = None;
        state.set_status(DownloadStatus::Installing);
        self.inner.emit_status(&state);
        Ok(())
    }

    /// 上报后处理阶段进度（0.0~1.0）与当前阶段文案。
    ///
    /// 阶段键变化时立刻广播（不受 200ms 节流限制），同一阶段内按节流广播。
    /// 任务已不在 `Installing`（被取消 / 已结束）时静默忽略。
    pub fn report_phase(
        &self,
        id: u64,
        progress: f64,
        stage: &str,
        detail: Option<String>,
    ) -> Result<(), DownloadError> {
        let state = self.require_task(id)?;
        if *state.status.lock() != DownloadStatus::Installing {
            return Ok(());
        }
        let clamped = if progress.is_finite() {
            progress.clamp(0.0, 1.0)
        } else {
            0.0
        };
        let now = Instant::now();
        *state.phase_progress.lock() = Some(clamped);
        let stage_changed = {
            let mut current = state.stage.lock();
            let changed = current.as_deref() != Some(stage);
            if changed {
                *current = Some(stage.to_string());
            }
            changed
        };
        let detail_changed = {
            let mut current = state.stage_detail.lock();
            let changed = current.as_deref() != detail.as_deref();
            if changed {
                *current = detail;
            }
            changed
        };
        if stage_changed {
            *state.last_progress_emit.lock() = None;
        }
        // 细节变化（如「正在解包 a.exe → b.exe」）值得比百分比更快地可见，
        // 否则细粒度文案会被 200ms 节流吞掉，界面看起来像卡住了。
        // 但**不能完全绕过节流**：解包回调按段落触发，一个 GB 级包有上千到上万个
        // 段落，每个段落的文件名都不同，逐条广播等于把 IPC 打满。
        // 折中是给细节变化一条更短（80ms ≈ 12 次/秒）的快车道。
        let fast_due = {
            let last = *state.last_progress_emit.lock();
            last.map(|t| now.duration_since(t) >= PHASE_DETAIL_EMIT_INTERVAL)
                .unwrap_or(true)
        };
        if stage_changed || (detail_changed && fast_due) {
            self.inner.emit(DownloadEvent::Progress(state.snapshot()));
            *state.last_progress_emit.lock() = Some(now);
        } else {
            self.inner.emit_progress(&state);
        }
        Ok(())
    }

    /// 结束后处理阶段：`error` 为空落 `Done`，否则落 `Failed`。
    ///
    /// 幂等：任务已不在 `Installing` 时直接返回（取消后安装仍会跑完，
    /// 此时不应把用户取消掉的任务再改成完成）。
    pub fn finish_phase(&self, id: u64, error: Option<String>) -> Result<(), DownloadError> {
        let state = self.require_task(id)?;
        if *state.status.lock() != DownloadStatus::Installing {
            return Ok(());
        }
        match error {
            Some(message) => {
                state.set_error(message);
                state.set_status(DownloadStatus::Failed);
            }
            None => state.set_status(DownloadStatus::Done),
        }
        *state.phase_progress.lock() = None;
        *state.stage.lock() = None;
        *state.stage_detail.lock() = None;
        self.inner.emit_status(&state);
        Ok(())
    }

    /// 清掉阶段化进度字段（重新下载 / 取消 / 重试时必须调用）。
    fn clear_phase(&self, state: &TaskState) {
        *state.phase_progress.lock() = None;
        *state.stage.lock() = None;
        *state.stage_detail.lock() = None;
    }

    /// 查询单个任务快照。
    pub fn snapshot(&self, id: u64) -> Result<TaskSnapshot, DownloadError> {
        Ok(self.require_task(id)?.snapshot())
    }

    /// 查询全部任务快照（按创建时间排序）。
    pub fn snapshots(&self) -> Vec<TaskSnapshot> {
        let mut list: Vec<TaskSnapshot> = self
            .inner
            .tasks
            .lock()
            .values()
            .map(|s| s.snapshot())
            .collect();
        list.sort_by_key(|s| s.created_at_ms);
        list
    }

    fn require_task(&self, id: u64) -> Result<Arc<TaskState>, DownloadError> {
        self.inner
            .tasks
            .lock()
            .get(&id)
            .cloned()
            .ok_or(DownloadError::TaskNotFound(id))
    }

    /// 派生单个任务的运行循环。
    fn spawn_run(&self, state: Arc<TaskState>) {
        let inner = self.inner.clone();
        let destination = {
            let mut destinations = inner.destinations.lock();
            destinations.retain(|_, lock| lock.strong_count() > 0);
            destinations.get(&state.dest).and_then(std::sync::Weak::upgrade).unwrap_or_else(|| {
                let lock = Arc::new(tokio::sync::Mutex::new(()));
                destinations.insert(state.dest.clone(), Arc::downgrade(&lock));
                lock
            })
        };
        self.inner.runtime.spawn(async move {
            let _writer = destination.lock().await;
            if let Err(e) = run_task(inner, state.clone()).await {
                warn!("download task {} exited with error: {e}", state.id);
            }
        });
    }
}

/// 任务运行：单次执行直到完成 / 暂停 / 取消 / 失败（暂停或取消后由上层重新派发）。
async fn run_task(inner: Arc<ManagerInner>, state: Arc<TaskState>) -> Result<(), DownloadError> {
    // 处理用户中断：暂停 / 取消优先于开始或重试。
    if state.pause_requested.load(Ordering::SeqCst) {
        state.set_status(DownloadStatus::Paused);
        inner.emit_status(&state);
        return Ok(());
    }
    if state.cancel_token.lock().is_cancelled() {
        state.set_status(DownloadStatus::Cancelled);
        inner.emit_status(&state);
        return Ok(());
    }

    // 目标已存在且校验通过（幂等策略）→ 直接完成。
    if matches!(
        state.options.existing_policy,
        ExistingFilePolicy::SkipIfValid
    ) && state.dest.exists()
    {
        let valid = match &state.options.expected_sha256 {
            Some(expected) => hash_file(&state.dest)
                .await
                .map(|h| h.eq_ignore_ascii_case(expected))
                .unwrap_or(false),
            None => true,
        };
        if valid {
            state.set_status(DownloadStatus::Done);
            inner.emit_status(&state);
            return Ok(());
        }
    }

    // 等待并发名额，期间可响应暂停 / 取消。
    let permit = {
        let acquire = inner.semaphore().acquire_owned();
        let cancel_token = state.cancel_token.lock().clone();
        tokio::pin!(acquire);
        tokio::select! {
            permit = &mut acquire => permit.expect("semaphore closed"),
            _ = cancel_token.cancelled() => {
                state.set_status(DownloadStatus::Cancelled);
                inner.emit_status(&state);
                return Ok(());
            }
            _ = wait_pause(&state) => {
                state.set_status(DownloadStatus::Paused);
                inner.emit_status(&state);
                return Ok(());
            }
        }
    };

    state.set_status(DownloadStatus::Downloading);
    // 真正开始传输 = 上一轮的后处理阶段作废（重试 / 续传都会走到这里）。
    *state.phase_progress.lock() = None;
    *state.stage.lock() = None;
    *state.stage_detail.lock() = None;
    *state.last_progress_emit.lock() = None;
    inner.emit_status(&state);

    let attempts = state.options.max_retries;
    let mut attempt = 0u32;
    // 候选链：任务 url 在前，备用镜像在后。每次重试换一个入口，
    // 避免第一条路被墙/挂掉后所有重试都撞同一堵墙。
    let mut candidates = Vec::with_capacity(1 + state.options.alternate_urls.len());
    candidates.push(state.url.clone());
    for url in &state.options.alternate_urls {
        if !candidates.iter().any(|existing| existing == url) {
            candidates.push(url.clone());
        }
    }
    // 记录上一次尝试的候选下标。换到不同入口时必须丢弃已下载的 .part：
    // 断点续传的 Range 只对同一份内容有效，而不同镜像可能缓存了不同版本。
    // 同一入口的连续重试仍保留断点能力。
    let mut last_candidate: Option<usize> = None;
    // 从上次失败停下的入口继续；新任务是 0。手动重试、整包校验失败重试都会
    // 从这里开始轮换，不会因为重开 run_task 又回到同一条坏镜像。
    let mut index = state.candidate_index.load(Ordering::Relaxed) % candidates.len();
    let outcome = loop {
        let current = index;
        if last_candidate.is_some_and(|previous| previous != current) {
            let _ = tokio::fs::remove_file(&state.part_path).await;
            state.downloaded_bytes.store(0, Ordering::Relaxed);
        }
        last_candidate = Some(current);
        let url = &candidates[current];
        let client = match inner.client(state.options.no_redirect).await {
            Ok(client) => client,
            Err(error) => break Err(DownloadError::Http(error)),
        };
        match download_once(client, url, &state, inner.as_ref()).await {
            Ok(total) => {
                state.total_bytes.store(total, Ordering::Relaxed);
                break Ok(());
            }
            Err(e) if e.is_user_interrupt() => break Err(e),
            Err(e) if e.is_transient() && attempt < attempts => {
                if matches!(e, DownloadError::ChecksumMismatch { .. }) {
                    let _ = tokio::fs::remove_file(&state.part_path).await;
                    state.downloaded_bytes.store(0, Ordering::Relaxed);
                }
                attempt += 1;
                state.retry_count.store(attempt, Ordering::Relaxed);
                // 下一个入口。候选链最后是直连，轮完一圈再从头开始。
                index = (current + 1) % candidates.len();
                state.candidate_index.store(index, Ordering::Relaxed);
                state.set_error(format!("{e}（第 {attempt} 次重试）"));
                inner.emit_status(&state);
                let delay = Duration::from_millis(
                    (BACKOFF_BASE_MS * 2u64.pow(attempt.saturating_sub(1)))
                        .min(BACKOFF_CAP_MS),
                );
                debug!(
                    "download {} attempt {}/{} failed: {e}, backing off {delay:?}",
                    state.id, attempt, attempts
                );
                let cancel_token = state.cancel_token.lock().clone();
                tokio::select! {
                    _ = tokio::time::sleep(delay) => {}
                    _ = cancel_token.cancelled() => {
                        state.set_status(DownloadStatus::Cancelled);
                        inner.emit_status(&state);
                        return Ok(());
                    }
                    _ = wait_pause(&state) => {
                        state.set_status(DownloadStatus::Paused);
                        inner.emit_status(&state);
                        return Ok(());
                    }
                }
                continue;
            }
            Err(e) => break Err(e),
        }
    };
    drop(permit);

    match outcome {
        Ok(_) => {
            if let Some(expected) = &state.options.expected_sha256 {
                match hash_file(&state.part_path).await {
                    Ok(actual) if actual.eq_ignore_ascii_case(expected) => {}
                    Ok(actual) => {
                        let err = DownloadError::ChecksumMismatch {
                            expected: expected.clone(),
                            actual,
                        };
                        // 累计重试次数必须以 `state.retry_count` 为准，不能用本层的
                        // 局部 `attempt`：后者只统计「传输失败」，整包校验失败走的是
                        // 这条独立分支。一旦只用 `attempt` 判定，每次递归都会把计数
                        // 重置为 0，任务将无限重试——既不 `Failed` 也不 `Done`，
                        // 界面永远停在「下载中」（`checksum_mismatch_fails` 曾稳定挂死）。
                        let retried = state.retry_count.load(Ordering::Relaxed);
                        if retried < attempts {
                            let _ = tokio::fs::remove_file(&state.part_path).await;
                            state.downloaded_bytes.store(0, Ordering::Relaxed);
                            state.retry_count.store(retried + 1, Ordering::Relaxed);
                            // 校验失败也可能意味着镜像缓存了旧包：换下一个入口，
                            // 否则递归重跑仍会命中同一份坏内容。
                            let next = (state.candidate_index.load(Ordering::Relaxed) + 1)
                                % candidates.len();
                            state.candidate_index.store(next, Ordering::Relaxed);
                            state.set_error(format!("{err}（第 {} 次重试）", retried + 1));
                            inner.emit_status(&state);
                            let delay = Duration::from_millis(
                                (BACKOFF_BASE_MS * 2u64.pow(retried)).min(BACKOFF_CAP_MS),
                            );
                            // 名额已在进入本 `match` 前释放，这里不能重复释放。
                            tokio::select! {
                                _ = tokio::time::sleep(delay) => {}
                                _ = wait_pause(&state) => {
                                    state.set_status(DownloadStatus::Paused);
                                    inner.emit_status(&state);
                                    return Ok(());
                                }
                            }
                            return Box::pin(run_task(inner, state)).await;
                        }
                        state.set_error(err.to_string());
                        state.set_status(DownloadStatus::Failed);
                        inner.emit_status(&state);
                        return Ok(());
                    }
                    Err(e) => {
                        state.set_error(e.to_string());
                        state.set_status(DownloadStatus::Failed);
                        inner.emit_status(&state);
                        return Ok(());
                    }
                }
            }
            // 落位。
            if let Err(e) = finalize(&state.part_path, &state.dest).await {
                state.set_error(e.to_string());
                state.set_status(DownloadStatus::Failed);
                inner.emit_status(&state);
                return Ok(());
            }
            state.set_status(DownloadStatus::Done);
            inner.emit_status(&state);
            Ok(())
        }
        Err(e) if e.is_user_interrupt() => {
            if e.is_paused() {
                state.set_status(DownloadStatus::Paused);
            } else {
                state.set_status(DownloadStatus::Cancelled);
            }
            inner.emit_status(&state);
            Ok(())
        }
        Err(e) => {
            state.set_error(e.to_string());
            state.set_status(DownloadStatus::Failed);
            inner.emit_status(&state);
            Ok(())
        }
    }
}

/// 等待暂停请求被置位（轻量轮询，仅用于队列等待与退避期间）。
async fn wait_pause(state: &TaskState) {
    loop {
        if state.pause_requested.load(Ordering::SeqCst) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

fn build_client(proxy: Option<&str>, no_redirect: bool) -> Result<reqwest::Client, reqwest::Error> {
    let mut builder = reqwest::Client::builder()
        .connect_timeout(CONNECT_TIMEOUT)
        // 只设读空闲超时：`.timeout()` 是「整个请求（含响应体）」的总超时，
        // 会把 GB 级安装包下载拦腰掐断，这里改用逐次读超时防止连接半开挂死。
        .read_timeout(READ_TIMEOUT)
        .user_agent(concat!("copper-downloader/", env!("CARGO_PKG_VERSION")))
        .redirect(if no_redirect { reqwest::redirect::Policy::none() } else { reqwest::redirect::Policy::limited(10) });
    if let Some(url) = proxy.map(str::trim).filter(|s| !s.is_empty()) {
        match reqwest::Proxy::all(url) {
            Ok(p) => builder = builder.proxy(p),
            Err(e) => warn!("代理地址无效，将直连（{e}）"),
        }
    }
    builder.build()
}

/// 单次下载尝试：断点续传、流式写入、进度与速率统计。
///
/// 返回响应提供的总字节数（0 表示未知）。
async fn download_once(
    client: &reqwest::Client,
    url: &str,
    state: &TaskState,
    inner: &ManagerInner,
) -> Result<u64, DownloadError> {
    let start = if state.options.resume {
        match tokio::fs::metadata(&state.part_path).await {
            Ok(m) => m.len(),
            Err(_) => 0,
        }
    } else {
        0
    };

    let mut builder = client.get(url);
    if start > 0 {
        builder =
            builder.header(RANGE, HeaderValue::from_str(&format!("bytes={start}-")).unwrap());
    }
    for (k, v) in &state.options.headers {
        builder = builder.header(k, v);
    }

    let resp = builder.send().await?;

    // 总大小：优先 Content-Range 的 total，其次 Content-Length。
    let total = resp
        .headers()
        .get(reqwest::header::CONTENT_RANGE)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.rsplit('/').next())
        .and_then(|v| v.trim().parse::<u64>().ok())
        .or_else(|| resp.content_length())
        .unwrap_or(0);
    state.total_bytes.store(total, Ordering::Relaxed);

    // 写入前先确保临时文件父目录存在：引擎此前只在 finalize 阶段建目录，
    // 若调用方未预建 `dest` 的父目录，这里会以 `io::Error`（系统找不到指定的路径）
    // 抛出，被显示成「网络错误」，与真实原因（本地目录缺失）不符。
    ensure_parent_dir(&state.part_path)
        .await
        .map_err(|e| local_io_error("创建下载目录", &state.part_path, e))?;

    let status = resp.status().as_u16();
    if matches!(status, 200 | 206) {
        clear_readonly_part(&state.part_path)
            .await
            .map_err(|e| local_io_error("清除下载临时文件只读属性", &state.part_path, e))?;
    }

    let (stream, mut file, mut downloaded) = match status {
        200 => {
            match tokio::fs::remove_file(&state.part_path).await {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => {
                    return Err(local_io_error(
                        "移除旧下载临时文件",
                        &state.part_path,
                        error,
                    ));
                }
            }
            let file = tokio::fs::File::create(&state.part_path)
                .await
                .map_err(|e| local_io_error("创建下载临时文件", &state.part_path, e))?;
            state.downloaded_bytes.store(0, Ordering::Relaxed);
            (resp.bytes_stream(), file, 0u64)
        }
        206 => {
            let file = tokio::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&state.part_path)
                .await
                .map_err(|e| local_io_error("打开续传临时文件", &state.part_path, e))?;
            (resp.bytes_stream(), file, start)
        }
        code => return Err(DownloadError::HttpStatus(code)),
    };

    state.downloaded_bytes.store(downloaded, Ordering::Relaxed);

    let mut ema_speed: f64 = 0.0;
    let mut last_tick = Instant::now();
    let mut last_bytes = downloaded as f64;

    futures_util::pin_mut!(stream);
    while let Some(chunk) = stream.next().await {
        // 暂停 / 取消响应（每次收到数据块时检查）。
        if state.pause_requested.load(Ordering::SeqCst) {
            return Err(DownloadError::Paused);
        }
        if state.cancel_token.lock().is_cancelled() {
            return Err(DownloadError::Cancelled);
        }

        let chunk = chunk?;
        file.write_all(&chunk)
            .await
            .map_err(|e| local_io_error("写入下载文件", &state.part_path, e))?;
        downloaded += chunk.len() as u64;
        state.downloaded_bytes.store(downloaded, Ordering::Relaxed);

        let now = Instant::now();
        let elapsed = now.duration_since(last_tick);
        if elapsed >= PROGRESS_EMIT_INTERVAL {
            let dt = elapsed.as_secs_f64().max(0.001);
            let inst = (downloaded as f64 - last_bytes) / dt;
            ema_speed = if ema_speed == 0.0 {
                inst
            } else {
                SPEED_EMA_ALPHA * inst + (1.0 - SPEED_EMA_ALPHA) * ema_speed
            };
            state
                .speed_bytes_per_sec
                .store(ema_speed.max(0.0) as u64, Ordering::Relaxed);
            last_tick = now;
            last_bytes = downloaded as f64;
            inner.emit_progress(state);
        }
    }
    file.flush()
        .await
        .map_err(|e| local_io_error("刷新下载文件", &state.part_path, e))?;

    // 收尾：速率归零，强制发一次进度，确保 UI 到 100%。
    state.speed_bytes_per_sec.store(0, Ordering::Relaxed);
    *state.last_progress_emit.lock() = None;
    inner.emit_progress(state);

    Ok(total)
}

/// 校验文件 SHA-256。
async fn hash_file(path: &Path) -> std::io::Result<String> {
    let mut file = tokio::fs::File::open(path).await?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf).await?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    let digest = hasher.finalize();
    Ok(hex(&digest))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// 确保路径的父目录存在（幂等）。
async fn ensure_parent_dir(path: &Path) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            tokio::fs::create_dir_all(parent).await?;
        }
    }
    Ok(())
}

async fn clear_readonly_part(path: &Path) -> std::io::Result<()> {
    let metadata = match tokio::fs::metadata(path).await {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    if metadata.permissions().readonly() {
        #[cfg(windows)]
        {
            use std::os::windows::ffi::OsStrExt;
            let path = path
                .as_os_str()
                .encode_wide()
                .chain(std::iter::once(0))
                .collect::<Vec<_>>();
            let attributes = unsafe {
                windows::Win32::Storage::FileSystem::GetFileAttributesW(
                    windows::core::PCWSTR(path.as_ptr()),
                )
            };
            if attributes == u32::MAX {
                return Err(std::io::Error::last_os_error());
            }
            let writable = windows::Win32::Storage::FileSystem::FILE_FLAGS_AND_ATTRIBUTES(
                attributes
                    & !windows::Win32::Storage::FileSystem::FILE_ATTRIBUTE_READONLY.0,
            );
            unsafe {
                windows::Win32::Storage::FileSystem::SetFileAttributesW(
                    windows::core::PCWSTR(path.as_ptr()),
                    writable,
                )
            }
            .map_err(|error| std::io::Error::other(error.to_string()))?;
        }
        #[cfg(not(windows))]
        {
            return Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "下载临时文件为只读文件",
            ));
        }
    }
    Ok(())
}

/// 给本地文件系统错误补上「动作 + 路径」上下文。
///
/// 裸 `io::Error` 在 Windows 上常常只剩一句 `拒绝访问。 (os error 5)`，既没有
/// 出错的路径，也无法区分是权限、占用还是只读属性。补上这两个字段后，前端
/// 报错和日志都能直接定位到具体文件。
fn local_io_error(action: &str, path: &Path, e: std::io::Error) -> DownloadError {
    DownloadError::Io(std::io::Error::new(
        e.kind(),
        format!("{action} {} 失败: {e}", path.display()),
    ))
}

/// 临时文件落位：Windows 下先移除目标再重命名。
async fn finalize(part: &Path, dest: &Path) -> std::io::Result<()> {
    ensure_parent_dir(dest).await?;
    if let Err(e) = tokio::fs::remove_file(dest).await {
        // 目标不存在是正常情况（首次下载）；其余错误（多为 `os error 5`：
        // 文件被占用或只读）必须上报，否则问题会推迟到 rename 时才暴露。
        if e.kind() != std::io::ErrorKind::NotFound {
            return Err(local_io_error("覆盖已存在的目标文件", dest, e).into_io());
        }
    }
    tokio::fs::rename(part, dest)
        .await
        .map_err(|e| local_io_error("落位下载文件到", dest, e).into_io())
}

#[cfg(test)]
mod tests {
    use super::DownloadManager;

    #[tokio::test]
    async fn failed_persist_does_not_publish_or_queue_download() {
        use crate::{DownloadError, DownloadOptions};
        let manager = DownloadManager::new(1, tokio::runtime::Handle::current());
        manager.add_listener(|_| panic!("unpersisted task was published"));
        let result = manager.enqueue_after_persist(
            "https://example.invalid/download", "unused.zip", DownloadOptions::default(),
            |snapshot| {
                assert!(snapshot.id > 0);
                Err(DownloadError::InvalidArgument("persistence failed".into()))
            },
        );
        assert!(result.is_err());
        assert!(manager.snapshots().is_empty());
    }

    #[tokio::test]
    async fn no_redirect_client_preserves_redirect_response() {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream.set_read_timeout(Some(std::time::Duration::from_secs(2))).unwrap();
            let mut request = [0; 4096];
            assert!(stream.read(&mut request).unwrap() > 0);
            stream.write_all(b"HTTP/1.1 302 Found\r\nLocation: /elsewhere\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
        });
        let manager = DownloadManager::new_with_proxy(1, tokio::runtime::Handle::current(), None);
        let response = manager.inner.client(true).await.unwrap()
            .get(format!("http://{address}/file")).send().await.unwrap();
        server.join().unwrap();
        assert_eq!(response.status(), reqwest::StatusCode::FOUND);
        assert!(manager.inner.client.get().is_none());
        let old: crate::DownloadOptions = serde_json::from_str("{}").unwrap();
        assert!(!old.no_redirect);
        let encoded = serde_json::to_string(&crate::DownloadOptions { no_redirect: true, ..old }).unwrap();
        assert!(serde_json::from_str::<crate::DownloadOptions>(&encoded).unwrap().no_redirect);
    }

    #[tokio::test]
    async fn http_client_is_initialized_on_first_use_and_shared() {
        let manager = DownloadManager::new(2, tokio::runtime::Handle::current());
        let other = manager.clone();
        assert!(manager.inner.client.get().is_none());

        let (first, second) = tokio::join!(manager.inner.client(false), other.inner.client(false));
        let first = first.expect("first access should initialize the client");
        let second = second.expect("second access should reuse the client");
        assert!(std::ptr::eq(first, second));
        assert!(std::ptr::eq(first, manager.inner.client.get().unwrap()));
    }
}
