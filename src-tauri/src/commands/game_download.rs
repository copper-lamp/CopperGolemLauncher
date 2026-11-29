//! 游戏下载模块命令：清单 / 加载器 / 实例安装 / APK 导入。
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering};
use tauri::State;
use crate::commands::into_command_error;
use crate::error::{CommandResult, KernelError};
use crate::modules::game_download::{apk, installer::{self, Ctx}};
use crate::modules::home::meta::{self, AndroidVersionMeta, VersionMeta};
use crate::modules::game_download::manifest::{self, ManifestView};
use crate::modules::content_download::loader_catalog;
use crate::state::KernelContext;

/// 版本清单（可选强制刷新源）+ 加载器可用性徽标 + 本地已下载徽标。
///
/// 加载器目录（lipr 索引）拉取失败**不影响**清单本身：徽标退化为「不显示」，
/// 而不是让整页因为一个可选装饰拉不到数据就空掉。
///
/// GDK 清单源（社区镜像）拉取失败同理：UWP 目录是**内嵌**的，离线也一定拿得到，
/// 因此这里降级成「只有 UWP 条目」而不是把整页打成错误态。真正需要报错的是
/// 「两个渠道都拿不到」——那种情况下页面确实没有任何可装内容。
#[tauri::command]
pub async fn game_download_manifest(kernel: State<'_, KernelContext>, refresh: Option<bool>) -> CommandResult<ManifestView> {
    #[cfg(target_os = "android")]
    { let _ = (kernel, refresh); return Ok(manifest::empty_view()); }
    #[cfg(not(target_os = "android"))]
    {
    let ctx = Ctx::from_kernel(&kernel);
    let versions = match manifest::load_manifest(&ctx, refresh.unwrap_or(false)).await {
        Ok(versions) => Some(versions),
        Err(error) => {
            log::warn!("[game-download] GDK 清单拉取失败（仍显示内嵌 UWP 版本）: {error}");
            None
        }
    };
    let catalog = match loader_catalog::LoaderCatalog::load(kernel.paths().cache_dir(), kernel.github_proxy()).await {
        Ok(catalog) => Some(catalog),
        Err(error) => {
            log::warn!("[game-download] 加载器目录拉取失败（加载器徽标不显示）: {error}");
            None
        }
    };
    // 「已下载」徽标扫版本安装目录得出（文件才是事实源，记录会与磁盘分叉）。
    let local_packages = installer::local_package_slugs(&ctx);
    let Some(versions) = versions else {
        // GDK 源挂了且连缓存都没有：只渲染 UWP 条目（内嵌目录不需要网络）。
        let empty = manifest::HistoricalVersions {
            file_version: 0,
            release_versions: Vec::new(),
            preview_versions: Vec::new(),
        };
        return Ok(manifest::build_view(&empty, catalog.as_ref(), &local_packages));
    };
    Ok(manifest::build_view(&versions, catalog.as_ref(), &local_packages))
    }
}

/// 某版本可选的加载器清单（详情页「加载器」下拉）。
#[tauri::command]
pub async fn game_download_loaders(kernel: State<'_, KernelContext>, id: String) -> CommandResult<installer::LoaderOptions> {
    #[cfg(target_os = "android")]
    { let _ = (kernel, id); return Err(into_command_error(KernelError::InvalidArgument("Android 当前没有可用的官方游戏安装源".into()))); }
    #[cfg(not(target_os = "android"))]
    { installer::loader_options(kernel.inner(), &id).await.map_err(into_command_error) }
}

/// 为该版本推荐一个可用实例名（安装确认弹窗的初值）。
///
/// `loader` 非空时默认名追加 `-LeviLamma`（见
/// [`installer::suggest_instance_name_with_loader`]）：实例名同时是目录名，
/// 带不带加载器必须是两个不同的目录，名字里必须看得出区别。
#[tauri::command]
pub fn game_download_instance_suggest(kernel: State<'_, KernelContext>, id: String, loader: Option<String>) -> CommandResult<String> {
    Ok(installer::suggest_instance_name_with_loader(
        &Ctx::from_kernel(&kernel),
        &id,
        loader.as_deref(),
    ))
}

/// 实例名可用性检查（弹窗输入即时反馈；`reason` 为原因码，文案在前端）。
#[tauri::command]
pub fn game_download_instance_check(kernel: State<'_, KernelContext>, name: String) -> CommandResult<installer::InstanceCheck> {
    Ok(installer::check_instance_name(&Ctx::from_kernel(&kernel), &name))
}

/// 以指定实例名安装某版本，返回整包下载任务 id。
///
/// 返回 0 表示整包已在本地、无需下载（安装已经开始）；前端据此决定是否提示「开始下载」。
/// 同一个版本可以用不同的实例名安装任意多次，实例之间完全隔离。
#[tauri::command]
pub async fn game_download_install(
    kernel: State<'_, KernelContext>,
    id: String,
    instance: String,
    loader: Option<String>,
) -> CommandResult<u64> {
    #[cfg(target_os = "android")]
    { let _ = (kernel, id, instance, loader); return Err(into_command_error(KernelError::InvalidArgument("Android 当前只能通过 Google Play 或导入正版 APK 安装游戏".into()))); }
    #[cfg(not(target_os = "android"))]
    installer::enqueue(
        &Ctx::from_kernel(&kernel),
        &installer::install_lock(),
        &id,
        &instance,
        loader.as_deref(),
    )
    .await
    .map_err(into_command_error)
}

/// 实例级重试安装：整包在本地时**不重新下载**。
#[tauri::command]
pub fn game_download_retry(kernel: State<'_, KernelContext>, instance: String) -> CommandResult<()> {
    #[cfg(target_os = "android")]
    { let _ = (kernel, instance); return Err(into_command_error(KernelError::InvalidArgument("Android 不支持 Windows 游戏安装重试".into()))); }
    #[cfg(not(target_os = "android"))]
    installer::retry_instance(&Ctx::from_kernel(&kernel), &installer::install_lock(), &instance)
        .map_err(into_command_error)
}

/// 版本级重试安装：把该版本下所有未装好的实例重新排进安装（下载中心的「安装」入口）。
#[tauri::command]
pub fn game_download_retry_version(kernel: State<'_, KernelContext>, id: String) -> CommandResult<()> {
    #[cfg(target_os = "android")]
    { let _ = (kernel, id); return Err(into_command_error(KernelError::InvalidArgument("Android 不支持 Windows 游戏安装重试".into()))); }
    #[cfg(not(target_os = "android"))]
    installer::retry_version(&Ctx::from_kernel(&kernel), &installer::install_lock(), &id)
        .map_err(into_command_error)
}

/// 手动触发启动恢复（续传/续装）。启动时不再自动执行，避免 GB 级校验阻塞启动。
#[tauri::command]
pub fn game_download_resume_pending(kernel: State<'_, KernelContext>) -> CommandResult<()> {
    let ctx = Ctx::from_kernel(&kernel);
    installer::resume_pending(&ctx, &installer::install_lock());
    Ok(())
}

/// 取消一次实例安装（该版本再无待装实例时连整包下载一起放弃）。
#[tauri::command]
pub fn game_download_cancel(kernel: State<'_, KernelContext>, instance: String) -> CommandResult<()> {
    installer::cancel(&Ctx::from_kernel(&kernel), &instance).map_err(into_command_error)
}

/// 下载任务 → 游戏版本的绑定关系。
///
/// 下载中心按核心下载任务展示条目，而安装按版本取待装实例；这个映射由内核给出，
/// 前端不依据 dest / 文件名猜测，避免把安装指向另一个版本。
#[tauri::command]
pub fn game_download_task_bindings(
    kernel: State<'_, KernelContext>,
) -> CommandResult<Vec<installer::TaskBinding>> {
    installer::task_bindings(&Ctx::from_kernel(&kernel)).map_err(into_command_error)
}

/// 单飞守卫与进度：APK 导入是分钟级长任务，同时只允许一个。
///
/// 状态用原子量而不是 `Mutex`：进度回调跑在导入线程上、进度查询跑在命令
/// 线程上，`Mutex` 会让 UI 在回调密集时排队等锁；这里每个字段都能容忍
/// 读到上一拍的旧值，宽松一致就够。
static APK_IMPORT_ACTIVE: AtomicBool = AtomicBool::new(false);
static APK_IMPORT_CANCELLING: AtomicBool = AtomicBool::new(false);
static APK_IMPORT_STAGE: AtomicU8 = AtomicU8::new(STAGE_IDLE);
static APK_IMPORT_DONE: AtomicU64 = AtomicU64::new(0);
static APK_IMPORT_TOTAL: AtomicU64 = AtomicU64::new(0);

const STAGE_IDLE: u8 = 0;
const STAGE_EXTRACTING: u8 = 1;
const STAGE_HASHING: u8 = 2;
const STAGE_INSTALLING: u8 = 3;

fn stage_label(stage: u8) -> &'static str {
    match stage {
        STAGE_EXTRACTING => "extracting",
        STAGE_HASHING => "hashing",
        STAGE_INSTALLING => "installing",
        _ => "idle",
    }
}

/// 导入进度视图（`game_download_import_progress` 的返回值）。
///
/// `total == 0` 表示当前阶段没有可用的总量（收尾阶段），前端画不确定进度。
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ApkImportProgressView {
    pub active: bool,
    pub cancelling: bool,
    pub stage: String,
    pub done: u64,
    pub total: u64,
}

/// 单飞闩：`acquire` 成功才允许开始一次导入，`Drop` 必然释放。
///
/// 用 `Drop` 而不是在每个返回点手写复位：导入有六七条提前返回的错误路径，
/// 漏一条就会永久卡在「已有导入进行中」。
struct ApkImportGuard;

impl ApkImportGuard {
    fn acquire() -> Result<Self, KernelError> {
        if APK_IMPORT_ACTIVE
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return Err(KernelError::Conflict("已有一次 APK 导入正在进行".into()));
        }
        APK_IMPORT_CANCELLING.store(false, Ordering::Release);
        APK_IMPORT_STAGE.store(STAGE_IDLE, Ordering::Release);
        APK_IMPORT_DONE.store(0, Ordering::Release);
        APK_IMPORT_TOTAL.store(0, Ordering::Release);
        Ok(Self)
    }
}

impl Drop for ApkImportGuard {
    fn drop(&mut self) {
        APK_IMPORT_STAGE.store(STAGE_IDLE, Ordering::Release);
        APK_IMPORT_DONE.store(0, Ordering::Release);
        APK_IMPORT_TOTAL.store(0, Ordering::Release);
        APK_IMPORT_CANCELLING.store(false, Ordering::Release);
        // 最后释放单飞闩：先复位进度再置 ACTIVE=false，下一次导入不会读到上一拍的 stage。
        APK_IMPORT_ACTIVE.store(false, Ordering::Release);
    }
}

fn report_import_progress(stage: apk::ImportStage, done: u64, total: u64) {
    let code = match stage {
        apk::ImportStage::Extracting => STAGE_EXTRACTING,
        apk::ImportStage::Hashing => STAGE_HASHING,
    };
    APK_IMPORT_STAGE.store(code, Ordering::Relaxed);
    APK_IMPORT_DONE.store(done, Ordering::Relaxed);
    APK_IMPORT_TOTAL.store(total, Ordering::Relaxed);
}

fn import_cancelled() -> bool {
    APK_IMPORT_CANCELLING.load(Ordering::Acquire)
}

/// 导入一个 APK / APKS。
///
/// `source_path` 必须是当前导入事务目录内的文件。命令会将所选文件接管到
/// `.import/<request-id>/`，且不接受任意外部路径，避免把「用户选了一个文件」
/// 变成「内核可以读设备上任意文件」。
///
/// `name` 会被 [`meta::sanitize_instance_name`] 规整成**唯一权威**的实例名，
/// 并以 `instance_name` 原样回传：安卓宿主按同一个名字定位
/// `data/versions/<name>`，前端不许再自己推导一遍（两侧推导不一致就会出现
/// 「列表里看得到、点启动却说实例不存在」）。
///
/// 包名与版本号由 [`apk::import_file`] 从二进制 `AndroidManifest.xml` 中
/// 解码，前端不参与、也不允许覆盖：这些值决定安卓运行时加载哪一套
/// 原生库。
#[tauri::command]
pub async fn game_download_import_apk(
    kernel: State<'_, KernelContext>,
    source_path: String,
    name: String,
) -> CommandResult<apk::ApkImportResult> {
    // 单飞：导入会写 `.import/<uuid>` 与最终实例目录，两个并发导入会互相踩目录。
    let _guard = ApkImportGuard::acquire().map_err(into_command_error)?;
    let ctx = Ctx::from_kernel(&kernel);
    let root = ctx.versions_root();
    // 先规整再校验：调用方给的名字带空格 / 中文时在这里统一收敛，而不是
    // 让安卓宿主在定位目录时再改一次名字。
    let name = meta::sanitize_instance_name(&name);

    let source = PathBuf::from(source_path);
    let import_root = root.join(".import");
    if !source.is_file() {
        return Err(into_command_error(KernelError::InvalidArgument(
            "APK 导入源文件不存在".into(),
        )));
    }
    std::fs::create_dir_all(&import_root).map_err(|error| {
        into_command_error(KernelError::Io(error))
    })?;
    let source = source.canonicalize().map_err(|error| {
        into_command_error(KernelError::Io(error))
    })?;
    let import_root_canonical = import_root.canonicalize().map_err(|error| {
        into_command_error(KernelError::Io(error))
    })?;
    let transaction_dir = source.parent().ok_or_else(|| {
        into_command_error(KernelError::InvalidArgument("APK 导入路径无效".into()))
    })?;
    if transaction_dir.parent() != Some(import_root_canonical.as_path()) {
        return Err(into_command_error(KernelError::InvalidArgument(
            "APK 导入源不在有效事务目录内".into(),
        )));
    }
    let staging = transaction_dir.to_path_buf();
    let transaction_id = transaction_dir
        .file_name()
        .and_then(|id| id.to_str())
        .unwrap_or_default();
    if transaction_id.len() != 36
        || !transaction_id
            .chars()
            .all(|character| character.is_ascii_hexdigit() || character == '-')
    {
        return Err(into_command_error(KernelError::InvalidArgument(
            "APK 导入事务 ID 无效".into(),
        )));
    }
    if !source.starts_with(&staging) {
        return Err(into_command_error(KernelError::InvalidArgument(
            "APK 导入源路径无效".into(),
        )));
    }
    if let Err(error) = meta::validate_version_name(&root, &name) {
        let _ = std::fs::remove_dir_all(&staging);
        return Err(into_command_error(error));
    }

    let imported = match apk::import_file_with_progress(
        &source,
        &staging,
        &|stage, done, total| report_import_progress(stage, done, total),
        &|| import_cancelled(),
    ) {
        Ok(info) => info,
        Err(error) => {
            let _ = std::fs::remove_dir_all(&staging);
            return Err(into_command_error(error));
        }
    };

    let instance_dir = root.join(&name);
    if instance_dir.exists() {
        let _ = std::fs::remove_dir_all(&staging);
        return Err(into_command_error(KernelError::Conflict(format!(
            "实例 `{name}` 已存在，请先删除或重命名"
        ))));
    }
    // 落位前切到收尾阶段：此后没有字节进度，前端画不确定进度条。
    APK_IMPORT_STAGE.store(STAGE_INSTALLING, Ordering::Release);
    APK_IMPORT_DONE.store(0, Ordering::Release);
    APK_IMPORT_TOTAL.store(0, Ordering::Release);
    // 原子落位：先 rename 再写元数据，中断时不会留下「有目录无元数据」的
    // 半成品实例（`scan_versions` 只认带 version.json 的目录）。
    std::fs::rename(&staging, &instance_dir).map_err(|error| {
        let _ = std::fs::remove_dir_all(&staging);
        into_command_error(KernelError::Io(error))
    })?;

    let meta = VersionMeta {
        name: name.clone(),
        game_version: imported.version_name.clone(),
        version_type: "release".into(),
        enable_isolation: true,
        created_at: meta::now_rfc3339(),
        android: Some(AndroidVersionMeta {
            package_name: imported.package_name.clone(),
            version_code: imported.version_code,
            version_name: imported.version_name.clone(),
            abi: imported.abi.clone(),
            package_dir: name.clone(),
            lib_cache_dir: format!("runtime_libs/{name}"),
        }),
        ..Default::default()
    };
    if let Err(error) = VersionMeta::write(&instance_dir, &meta) {
        // 元数据写失败即视为导入失败：没有 version.json 的目录不会被识别为实例。
        let _ = std::fs::remove_dir_all(&instance_dir);
        return Err(into_command_error(error));
    }

    // 导入后自检：目录名 / 元数据 / 安卓宿主定位规则三者必须一致。
    // 这一步失败必须回滚——留着它只会让实例在列表里可见却永远起不来。
    if let Err(error) = verify_imported_instance(&instance_dir, &name) {
        let _ = std::fs::remove_dir_all(&instance_dir);
        return Err(into_command_error(error));
    }

    kernel.events().publish(
        "version.installed",
        serde_json::json!({ "name": name, "platform": "android" }),
    );
    Ok(apk::ApkImportResult {
        instance_name: name,
        package_info: imported,
    })
}

/// 导入落位后的自检：目录名与 `version.json` 必须互相印证。
///
/// 覆盖三类真实故障：
/// - 元数据里的 `name` / `packageDir` 与目录名不一致：安卓宿主按目录名
///   定位、内核按元数据展示，两者一旦分叉就会指向不同实例；
/// - 原生库缓存路径不按 `runtime_libs/<实例名>` 约定：宿主下一次启动
///   会另建一份缓存目录，等于白解压一遍；
/// - 缺 `android.versionName` / `packageName`：安卓运行时靠版本号决定
///   原生库加载顺序、靠包名校验游戏包身份，缺了只能静默降级。
fn verify_imported_instance(instance_dir: &std::path::Path, name: &str) -> Result<(), KernelError> {
    let meta = VersionMeta::read(instance_dir).ok_or_else(|| {
        KernelError::InvalidArgument(format!("实例 `{name}` 的 version.json 无法读取"))
    })?;
    if meta.name != name {
        return Err(KernelError::InvalidArgument(format!(
            "实例元数据名 `{}` 与目录名 `{name}` 不一致",
            meta.name
        )));
    }
    let android = meta.android.ok_or_else(|| {
        KernelError::InvalidArgument(format!("实例 `{name}` 缺少安卓元数据，无法作为安卓实例启动"))
    })?;
    if android.package_dir != name {
        return Err(KernelError::InvalidArgument(format!(
            "实例 `{name}` 的 packageDir `{}` 与目录名不一致",
            android.package_dir
        )));
    }
    if android.lib_cache_dir != format!("runtime_libs/{name}") {
        return Err(KernelError::InvalidArgument(format!(
            "实例 `{name}` 的原生库缓存路径 `{}` 不符合 runtime_libs/<实例名> 约定",
            android.lib_cache_dir
        )));
    }
    if apk::missing_version_name(&android.version_name) {
        return Err(KernelError::InvalidArgument(format!(
            "实例 `{name}` 缺少版本号，无法确定原生库加载顺序"
        )));
    }
    if android.package_name.trim().is_empty() {
        return Err(KernelError::InvalidArgument(format!(
            "实例 `{name}` 缺少包名，无法校验游戏包身份"
        )));
    }
    Ok(())
}

/// 取走安卓游戏退出记录（文件信箱，take 语义）。
///
/// 桌面端没有游戏宿主，恒返回 `None`；命令在所有平台都注册，
/// 查询当前 APK 导入进度（前端按固定间隔轮询）。
///
/// 走轮询而不是事件总线：导入进度 4 次/秒，事件总线会把每秒几次的噪声
/// 广播给所有订阅者；轮询只有当前打开的下载页在问，天然按需。
#[tauri::command]
pub async fn game_download_import_progress() -> CommandResult<ApkImportProgressView> {
    Ok(ApkImportProgressView {
        active: APK_IMPORT_ACTIVE.load(Ordering::Acquire),
        cancelling: APK_IMPORT_CANCELLING.load(Ordering::Acquire),
        stage: stage_label(APK_IMPORT_STAGE.load(Ordering::Acquire)).to_string(),
        done: APK_IMPORT_DONE.load(Ordering::Acquire),
        total: APK_IMPORT_TOTAL.load(Ordering::Acquire),
    })
}

/// 请求取消当前 APK 导入；没有导入在跑时是空操作。
///
/// 只是置旗标：真正的中止发生在导入线程下一个分块边界，命令本身立即返回，
/// 前端据 `cancelling` 把按钮切成「正在取消」。
#[tauri::command]
pub async fn game_download_cancel_apk_import() -> CommandResult<()> {
    if APK_IMPORT_ACTIVE.load(Ordering::Acquire) {
        APK_IMPORT_CANCELLING.store(true, Ordering::Release);
    }
    Ok(())
}

/// 读取一次 SAF 文件选择的复制进度（非 take，可反复读）。
#[tauri::command]
pub async fn android_apk_pick_progress(
    kernel: State<'_, KernelContext>,
    request_id: String,
) -> CommandResult<Option<crate::platform::android::ApkPickProgress>> {
    crate::platform::android::read_apk_pick_progress(&data_root(&kernel), &request_id)
        .map_err(into_command_error)
}

/// 请求 Java 宿主中止 SAF 复制（用户在系统选择器之后的复制阶段点了取消）。
#[tauri::command]
pub async fn android_apk_cancel_pick(
    kernel: State<'_, KernelContext>,
    request_id: String,
) -> CommandResult<()> {
    crate::platform::android::request_apk_pick_cancel(&data_root(&kernel), &request_id)
        .map_err(into_command_error)
}

/// 前端因此无需按平台分支判断命令是否存在。
#[tauri::command]
pub async fn android_game_take_exit(
    kernel: State<'_, KernelContext>,
) -> CommandResult<Option<crate::platform::android::ExitRecord>> {
    crate::platform::android::take_exit_record(&data_root(&kernel)).map_err(into_command_error)
}

/// 取走一次 SAF 文件选择的落盘结果（take 语义）。
///
/// 返回 `None` 表示 Java 宿主尚未写回结果（仍在选择或复制中），
/// 前端按固定间隔轮询；`error` 非空表示用户在系统选择器里取消或授权失败。
#[tauri::command]
pub async fn android_apk_pick_result(
    kernel: State<'_, KernelContext>,
    request_id: String,
) -> CommandResult<Option<crate::platform::android::ApkPickResult>> {
    crate::platform::android::take_apk_pick_result(&data_root(&kernel), &request_id)
        .map_err(into_command_error)
}

/// 为 Android 宿主登记本次导入事务的目标目录。
#[tauri::command]
pub async fn game_download_prepare_apk_import(
    kernel: State<'_, KernelContext>,
    request_id: String,
) -> CommandResult<()> {
    if !valid_apk_request_id(&request_id) {
        return Err(into_command_error(KernelError::InvalidArgument(
            "APK 导入请求 ID 无效".into(),
        )));
    }
    // 上一次导入可能留下进度 / 取消标记；取消标记若残留会让本次复制首块即中止。
    crate::platform::android::clear_apk_pick_markers(&data_root(&kernel));
    let transaction = kernel.versions_root().join(".import").join(&request_id);
    if transaction.exists() {
        return Err(into_command_error(KernelError::Conflict(
            "APK 导入请求目录已存在".into(),
        )));
    }
    std::fs::create_dir_all(&transaction)
        .map_err(|error| into_command_error(KernelError::Io(error)))?;
    let request_file = data_root(&kernel).join("apk_import_requests").join(format!("{request_id}.json"));
    if let Some(parent) = request_file.parent() {
        std::fs::create_dir_all(parent).map_err(|error| into_command_error(KernelError::Io(error)))?;
    }
    let record = serde_json::json!({"requestId": request_id, "transactionPath": transaction});
    let bytes = serde_json::to_vec(&record)
        .map_err(|error| into_command_error(KernelError::Serde(serde_json::Error::io(std::io::Error::new(std::io::ErrorKind::Other, error.to_string())))))?;
    if let Err(error) = std::fs::write(request_file, bytes) {
        let _ = std::fs::remove_dir_all(&transaction);
        return Err(into_command_error(KernelError::Io(error)));
    }
    Ok(())
}

fn valid_apk_request_id(request_id: &str) -> bool {
    let bytes = request_id.as_bytes();
    bytes.len() == 36
        && [8, 13, 18, 23].iter().all(|index| bytes[*index] == b'-')
        && bytes.iter().enumerate().all(|(index, byte)| {
            [8, 13, 18, 23].contains(&index) || byte.is_ascii_hexdigit()
        })
}

/// 删除未完成的 APK 导入事务，仅接受 UUID 请求 ID。
#[tauri::command]
pub async fn game_download_discard_apk_import(
    kernel: State<'_, KernelContext>,
    request_id: String,
) -> CommandResult<()> {
    if !valid_apk_request_id(&request_id) {
        return Err(into_command_error(KernelError::InvalidArgument(
            "APK 导入请求 ID 无效".into(),
        )));
    }
    let transaction = Ctx::from_kernel(&kernel)
        .versions_root()
        .join(".import")
        .join(&request_id);
    match std::fs::remove_dir_all(&transaction) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(into_command_error(KernelError::Io(error))),
    }?;
    let request_file = data_root(&kernel).join("apk_import_requests").join(format!("{request_id}.json"));
    match std::fs::remove_file(request_file) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(into_command_error(KernelError::Io(error))),
    }
}

/// 数据根目录：`<root>/data`（`Paths::with_root` 布局）。
fn data_root(kernel: &State<'_, KernelContext>) -> PathBuf {
    kernel
        .paths()
        .versions_dir()
        .parent()
        .map(|p| p.to_path_buf())
        .unwrap_or_else(|| kernel.paths().versions_dir().clone())
}
