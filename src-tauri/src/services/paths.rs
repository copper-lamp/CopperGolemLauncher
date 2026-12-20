//! 文件系统抽象：集中管理应用路径，避免业务代码绑定 Windows，
//! 为安卓等平台适配留出边界（后续通过条件编译切换实现）。

use std::path::{Path, PathBuf};

use tauri::{AppHandle, Manager};

use super::settings::SettingsService;
use crate::error::KernelError;

/// 版本根目录的进程级覆盖环境变量（优先于设置项 `game.directory`）。
///
/// 与 `COPPER_DATA_DIR` 同一套约定：空串按「未设置」处理，**只影响本进程**，
/// 不会写回设置，因此可以安全地按单次运行/单台机器生效。
///
/// 存在的理由：受管环境（如开发期跑在仓库里的未签名构建）会拒绝进程写入用户选择的
/// 目录，此时既改不动设置（那是用户对正式版的正确配置），也无法下载。与其让整条下载
/// 链路反复以 `os error 5` 失败，不如给一个只在当前进程生效的逃生口。
pub const VERSIONS_DIR_ENV: &str = "COPPER_VERSIONS_DIR";

/// 路径体系。
///
/// 布局（以 Windows 为例，`<AppData>` 为 `%APPDATA%`）：
/// - data:      `<AppData>/copper-lamp/copper-golem`（持久数据）
/// - versions:  `data/versions`（已安装游戏版本）
/// - modules:   `data/modules`（附加模块）
/// - cache:     `<LocalAppData>/copper-lamp/copper-golem/cache`（下载缓存）
/// - logs:      `data/logs`（运行日志）
#[derive(Debug, Clone)]
pub struct Paths {
    root: PathBuf,
    locator_dir: PathBuf,
    game_override: Option<PathBuf>,
    data_dir: PathBuf,
    versions_dir: PathBuf,
    modules_dir: PathBuf,
    cache_dir: PathBuf,
    android_bridge_dir: PathBuf,
    update_packages_dir: PathBuf,
    logs_dir: PathBuf,
    db_file: PathBuf,
}

impl Paths {
    /// 依据**显式根目录**初始化路径体系（首选入口）。
    ///
    /// 根目录由宿主提供，而非在此处猜测：桌面端传 Tauri 的 app data 目录，
    /// 安卓端传应用私有 `filesDir`。这样 `Paths` 不依赖 `directories` 在
    /// 各平台的行为——`ProjectDirs::from` 在安卓无标准 XDG 目录、通常会返回
    /// `None`，若在此处硬依赖将直接中断启动（见 docs/平台适配.md 3.1 风险 2）。
    ///
    /// 布局：`<root>/data`（持久数据）、`<root>/cache`（下载缓存）。
    pub fn with_root(root: PathBuf) -> Self {
        let data_dir = root.join("data");
        let cache_dir = root.join("cache");
        let versions_dir = data_dir.join("versions");
        let modules_dir = data_dir.join("modules");
        let logs_dir = data_dir.join("logs");
        let db_file = data_dir.join("copper.db");
        Self {
            root: root.clone(),
            android_bridge_dir: root.join("copper-android-bridge"),
            update_packages_dir: root.join("copper-update-packages"),
            locator_dir: root.join("bootstrap"),
            game_override: None,
            data_dir,
            versions_dir,
            modules_dir,
            cache_dir,
            logs_dir,
            db_file,
        }
    }

    /// 依据宿主提供的根目录初始化路径体系（应用启动的**唯一**入口）。
    ///
    /// 解析顺序：
    /// 1. `COPPER_DATA_DIR`：开发调试整体重定向数据与缓存根（隔离目录运行）；
    /// 2. 宿主根目录：`app_data_dir()` —— 桌面端为标准用户数据目录，安卓端为
    ///    应用私有 `filesDir`（卸载即清除）。
    ///
    /// 之所以不在此处直接依赖 `directories`：安卓没有标准 XDG 目录，
    /// `ProjectDirs::from` 通常返回 `None`，硬依赖会直接中断启动
    /// （见 docs/平台适配.md 3.1 风险 2）。
    pub fn resolve(app: &AppHandle) -> Result<Self, KernelError> {
        let app_data = app.path().app_data_dir()
            .map_err(|e| KernelError::Config(format!("无法解析应用数据目录 app_data_dir: {e}")))?;
        #[cfg(all(debug_assertions, target_os = "android"))]
        if let Some(root) = crate::dev_module_deploy::root(app) {
            let mut paths = Self::with_root(root.clone());
            paths.android_bridge_dir = app_data.join("copper-android-bridge");
            paths.update_packages_dir = root.join("copper-update-packages");
            return Ok(paths);
        }
        #[cfg(target_os = "android")]
        let legacy = app_data.join("files");
        #[cfg(not(target_os = "android"))]
        let legacy = app_data.clone();
        let locator = legacy.join("bootstrap");
        #[cfg(not(target_os = "android"))]
        let default = app_data.clone();
        #[cfg(target_os = "android")]
        let default = {
            // 安卓默认根改到 `Android/data/<包名>/files`（应用外部存储）。路径由
            // Kotlin 在 `Application.onCreate` 写入提示文件——那时早于 Rust 内核
            // 启动，游戏进程也能独立读到同一份提示。
            //
            // 提示缺失（外部存储不可用 / 从未启动过）或目标不可写时回退内部存储：
            // 两端都遵守「没有提示 = 内部根」，不会一半走外部、一半走内部。
            match super::storage::android_external_root(&locator) {
                Some(target) if target != legacy => {
                    super::storage::adopt_android_root(&legacy, &target);
                    target
                }
                _ => legacy.clone(),
            }
        };
        let root = super::storage::bootstrap(&locator,&default,&legacy,non_empty_env("COPPER_DATA_DIR"))?;
        let mut paths = Self::with_root(root);
        #[cfg(target_os = "android")]
        {
            // Stable host IPC, outside both the legacy files/ tree and movable data.
            paths.android_bridge_dir = app_data.join("copper-android-bridge");
            paths.update_packages_dir = legacy.join("copper-update-packages");
        }
        if non_empty_env("COPPER_DATA_DIR").is_none() { paths.game_override = super::storage::game_override(&locator)?; }
        paths.locator_dir = if non_empty_env("COPPER_DATA_DIR").is_some() { paths.root.join("bootstrap") } else { locator };
        paths.logs_dir = Self::resolve_logs_dir_for(&paths.data_dir);
        Ok(paths)
    }

    /// 在**已知数据目录**下解析日志目录。
    ///
    /// 除 `COPPER_LOG_DIR` 覆盖外，日志固定落在 `<data_dir>/logs`。
    /// 该解析不依赖 `directories` 探测，也不依赖 [`Paths`] 实例本身：
    /// 日志后端必须在启动最早期（路径体系尚未建好时）就能确定落盘位置。
    pub fn resolve_logs_dir_for(data_dir: &Path) -> PathBuf {
        non_empty_env("COPPER_LOG_DIR").unwrap_or_else(|| data_dir.join("logs"))
    }

    /// 创建全部目录并**校验可写性**（幂等）。
    ///
    /// 这里解决两个此前一直靠猜的问题：
    ///
    /// 1. `create_dir_all` 对**已存在**的目录不做任何写权限校验就返回成功，
    ///    所以「目录存在」不等于「目录可写」。受限环境（安全软件、只读卷、
    ///    收紧的 ACL）下，真正的失败会被推迟到首次落盘那一刻——SQLite 建库、
    ///    写 WAL、写日志——才以裸 `os error 5` 暴露，且不带任何路径信息。
    ///    这里对每个目录补一次写探针，让问题在启动阶段就带着路径报出来。
    /// 2. 目录各有轻重，不该同罪同罚：数据/版本/模块缺失无法继续；日志不可写
    ///    只损失可观测性；下载缓存是可再生成的派生物，回退即可。
    pub fn prepare(&mut self) -> Result<(), KernelError> {
        for (label, dir) in [
            ("数据", &self.data_dir),
            ("版本", &self.versions_dir),
            ("模块", &self.modules_dir),
        ] {
            ensure_writable(dir, label)?;
        }

        // 日志目录不可写只影响可观测性：降级为本次运行不落盘，不中断启动。
        if let Err(e) = ensure_writable(&self.logs_dir, "日志") {
            log::warn!("[paths] 日志目录不可写，本次运行仅输出到 stdout: {e}");
        }

        // 下载缓存是可再生成的派生物：宿主给的缓存卷不可用时回退到数据目录下，
        // 保证下载功能仍然可用（代价是占用数据卷空间）。
        if let Err(e) = ensure_writable(&self.cache_dir, "下载缓存") {
            let fallback = self.data_dir.join("cache");
            log::warn!(
                "[paths] 下载缓存目录不可用，回退到 {}: {e}",
                fallback.display()
            );
            ensure_writable(&fallback, "下载缓存（回退）")?;
            self.cache_dir = fallback;
        }

        Ok(())
    }

    pub fn launcher_root(&self) -> &PathBuf { &self.root }
    pub fn update_packages_dir(&self) -> &Path { &self.update_packages_dir }
    pub fn android_bridge_dir(&self) -> &Path { &self.android_bridge_dir }
    pub fn locator_dir(&self) -> &PathBuf { &self.locator_dir }
    pub fn game_root(&self, settings:&SettingsService) -> PathBuf {
        if let Some(versions)=non_empty_env(VERSIONS_DIR_ENV){return versions.parent().unwrap_or(&versions).to_owned();}
        if let Some(root)=self.game_override.clone().or_else(||settings.get::<String>("game.root").filter(|s|!s.trim().is_empty()).map(PathBuf::from)){return root;}
        let versions=self.versions_root(settings); versions.parent().unwrap_or(&versions).to_owned()
    }
    pub fn package_root(&self, settings:&SettingsService) -> PathBuf { self.game_root(settings).join(".download") }

    pub fn data_dir(&self) -> &PathBuf {
        &self.data_dir
    }

    /// 已安装游戏版本目录。
    pub fn versions_dir(&self) -> &PathBuf {
        &self.versions_dir
    }

    /// 解析版本来源：env > locator/game.root > game.directory > default。
    /// 1. `COPPER_VERSIONS_DIR`：进程级覆盖（调试 / 受限环境隔离用），空串按未设置处理；
    /// 2. `settings.game.directory`：用户在「设置 → 版本目录」选的路径；
    /// 3. 默认 `versions_dir`（`<data>/versions`）。
    ///
    /// 历史遗留键 `game.versions_selection`（引导页「从 Levi 导入」写入）**不再参与解析**：
    /// 它曾与 `game.directory` 同值写入，却排在设置项之前，导致用户之后在设置里改了游戏目录
    /// 也永远被旧值覆盖（表现为「设置了不生效」）。目录唯一事实源是 `game.directory`。
    ///
    /// 是版本根目录的**唯一**解析入口。
    ///
    /// 注意：这里只做**解析**，不做 `create_dir_all`——设置项随时可改，解析阶段创建目录
    /// 会把启动和用户意图绑死。调用方真正要落盘时必须走 [`Paths::ensure_versions_root`]，
    /// 否则目录不可写时会以裸 `os error 5` 冒泡（不带路径，等于没给任何线索）。
    pub fn versions_root(&self, settings: &SettingsService) -> PathBuf {
        if let Some(dir) = non_empty_env(VERSIONS_DIR_ENV) {
            return dir;
        }
        if let Some(root) = self.game_override.as_ref().cloned().or_else(||settings.get::<String>("game.root").filter(|s|!s.trim().is_empty()).map(PathBuf::from)) { return root.join("versions"); }
        settings
            .get::<String>("game.directory")
            .filter(|s| !s.trim().is_empty())
            .map(|s| PathBuf::from(s.trim()))
            .unwrap_or_else(|| self.versions_dir.clone())
    }

    /// 确保**生效中的**版本根目录存在且真的可写。
    ///
    /// [`Paths::prepare`] 的写探针只覆盖默认 `versions_dir`，但下载与安装真正写入的是
    /// [`Paths::versions_root`]（`COPPER_VERSIONS_DIR` 覆盖或 `game.directory` 自定义根）。
    /// 用户改过设置后，那条路径在启动期从未被创建、也从未被探测，于是首个触碰它的落盘
    /// 动作才失败，且失败表现为不带任何路径的 `os error 5`。
    ///
    /// 这里把该目录提前建好并探测，让不可用的自定义目录在触碰前就带着路径与
    /// 修复指引报错。
    pub fn ensure_versions_root(&self, settings: &SettingsService) -> Result<PathBuf, KernelError> {
        let root = self.versions_root(settings);
        if root == self.versions_dir {
            // 默认根已在 `prepare()` 里探测过，不重复写探针。
            return Ok(root);
        }
        ensure_writable(&root, "版本根").map_err(|e| self.annotate_versions_root(&root, e))?;
        Ok(root)
    }

    /// 给版本根相关的失败补上「这个路径是被什么控制的」这层定位信息。
    ///
    /// 裸 `os error 5` 只有一个错误码，用户既不知道是哪个目录，也不知道该去哪里改。
    fn annotate_versions_root(&self, root: &Path, error: KernelError) -> KernelError {
        annotate_versions_root_error(root, error)
    }

    /// 附加模块目录。
    pub fn modules_dir(&self) -> &PathBuf {
        &self.modules_dir
    }

    /// 下载缓存目录。
    pub fn cache_dir(&self) -> &PathBuf {
        &self.cache_dir
    }

    /// 日志目录。
    pub fn logs_dir(&self) -> &PathBuf {
        &self.logs_dir
    }

    /// 主数据库文件路径。
    pub fn db_file(&self) -> &PathBuf {
        &self.db_file
    }

    /// 供前端展示 / 调试用的路径快照。
    pub fn snapshot(&self) -> serde_json::Value {
        serde_json::json!({
            "data": self.data_dir,
            "versions": self.versions_dir,
            "modules": self.modules_dir,
            "cache": self.cache_dir,
            "logs": self.logs_dir,
            "database": self.db_file,
        })
    }
}

/// 读取非空环境变量：空串视为未设置。
///
/// 不这么处理的话，`COPPER_DATA_DIR=`（空值）会被当成有效路径，把数据目录
/// 静默解析成当前工作目录——这类"看起来生效了"的错误最难排查。
fn non_empty_env(key: &str) -> Option<PathBuf> {
    std::env::var_os(key)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

/// 创建目录并确认它**真的**可写。
///
/// `create_dir_all` 只保证目录存在，不校验写权限；这里补一次写探针，把
/// 「目录存在但不可写」这种延迟故障提前到启动阶段，并且错误信息里带上路径。
fn ensure_writable(dir: &Path, label: &str) -> Result<(), KernelError> {
    std::fs::create_dir_all(dir)
        .map_err(|e| dir_failure(label, dir, &e))?;

    let probe = dir.join(format!(".write-probe-{}", std::process::id()));
    std::fs::write(&probe, b"").map_err(|e| dir_failure(label, dir, &e))?;
    // 探针清理失败不影响可用性（下次启动会被覆盖写），但值得留痕。
    if let Err(e) = std::fs::remove_file(&probe) {
        log::debug!("[paths] 清理写探针失败 {}: {e}", probe.display());
    }
    Ok(())
}

/// 把裸 `io::Error` 包装成带目录与用途的错误。
///
/// `os error 5` 本身不携带任何位置信息，只能靠人工逐一试路径；这里把
/// 「哪个目录、用来干什么」写进错误消息，让启动失败一次就能定位。
fn dir_failure(label: &str, dir: &Path, e: &std::io::Error) -> KernelError {
    KernelError::Io(std::io::Error::new(
        e.kind(),
        format!("{label}目录 {} 不可用: {e}", dir.display()),
    ))
}

/// 确保目录存在且**真的**可写，供模块在内核目录之外（如自定义版本根）落盘前复用。
///
/// 与 [`ensure_writable`] 同源，公开出来是为了让「目录存在但不可写」这类延迟故障
/// 在**触碰该目录的那个功能**里就暴露，而不是退化成裸 `os error 5`。
pub fn ensure_writable_dir(dir: &Path, label: &str) -> Result<(), KernelError> {
    ensure_writable(dir, label)
}

/// 给「版本根」相关的 IO 失败补上路径与控制来源，供内核与游戏下载模块共用。
///
/// 载荷用 [`KernelError::payload`]（已剥变体前缀）拼接，再统一套一层 `KernelError::Io`，
/// 保证 `IO 错误:` 前缀只出现一次——此前两处包装各写一份，直接 `format!("{error}")`
/// 导致日志里出现 `IO 错误: IO 错误: 版本根目录 … 不可用`。
///
/// 提示语按**实际生效的控制来源**给出：环境变量覆盖生效时不提设置项，反之亦然，
/// 否则用户会去改一个根本不起作用的设置。
pub fn annotate_versions_root_error(root: &Path, error: KernelError) -> KernelError {
    let hint = if non_empty_env(VERSIONS_DIR_ENV).is_some() {
        format!(
            "版本根目录 {dir} 由环境变量 `{VERSIONS_DIR_ENV}` 覆盖控制（优先于设置项），\
             请修正该环境变量或将其清空以回到设置项",
            dir = root.display()
        )
    } else {
        format!(
            "版本根目录 {dir}，由设置项 `game.directory` 控制，可在「设置 → 版本目录」改为可写路径",
            dir = root.display()
        )
    };
    KernelError::Io(std::io::Error::new(
        error_io_kind(&error),
        format!("{}（{hint}）", error.payload()),
    ))
}

/// 取出 `KernelError` 里携带的 `io::ErrorKind`，非 IO 错误回退为 `Other`。
///
/// 仅用于**保留原始 kind** 给二次包装（`is_fatal_io_kind` / 重试判定依赖 kind，
/// 一旦退化成 `Other`，`PermissionDenied` 会被误判成可重试）。
fn error_io_kind(error: &KernelError) -> std::io::ErrorKind {
    match error {
        KernelError::Io(e) => e.kind(),
        _ => std::io::ErrorKind::Other,
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::Arc;

    use super::*;

    /// 造一个互不干扰的临时根目录（并行测试下也不互相踩）。
    fn temp_root(tag: &str) -> PathBuf {
        static SEQ: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let n = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!("copper-paths-{tag}-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("创建临时根目录");
        root
    }

    #[test]
    fn prepare_creates_all_dirs_and_leaves_no_probe() {
        let root = temp_root("ok");
        let mut paths = Paths::with_root(root.clone());
        paths.prepare().expect("prepare 应当成功");

        for dir in [
            paths.data_dir(),
            paths.versions_dir(),
            paths.modules_dir(),
            paths.cache_dir(),
            paths.logs_dir(),
        ] {
            assert!(dir.is_dir(), "目录应已创建: {}", dir.display());
        }

        let leftovers = std::fs::read_dir(paths.data_dir())
            .expect("读取数据目录")
            .filter_map(Result::ok)
            .filter(|e| e.file_name().to_string_lossy().starts_with(".write-probe-"))
            .count();
        assert_eq!(leftovers, 0, "写探针应被清理，不应留下残渣");

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn prepare_falls_back_when_cache_dir_is_unusable() {
        let root = temp_root("fallback");
        // 用一个**文件**占住缓存卷的位置，使其下任何子目录都无法创建。
        let blocker = root.join("blocker");
        std::fs::write(&blocker, b"").expect("创建占位文件");

        let mut paths = Paths::with_root(root.join("data-root"));
        paths.cache_dir = blocker.join("cache");
        paths
            .prepare()
            .expect("缓存不可用时应降级而非中断启动");

        assert!(paths.cache_dir().is_dir(), "回退目录应可用");
        assert_eq!(
            paths.cache_dir().as_path(),
            paths.data_dir().join("cache").as_path()
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn blank_env_var_is_treated_as_unset() {
        assert!(non_empty_env("COPPER_PATHS_DEFINITALLY_UNSET_VAR").is_none());
    }

    /// 造一个只带 `game.directory` 设置项的 SettingsService。
    fn settings_with_dir(root: &Path) -> SettingsService {
        let db = crate::services::database::DatabaseService::open(&root.join("t.db"))
            .expect("打开临时数据库");
        db.migrate_scope("core", crate::services::database::CORE_MIGRATIONS)
            .expect("执行核心迁移");
        SettingsService::new(
            Arc::new(db),
            Arc::new(crate::registry::events::EventBus::new()),
            HashMap::new(),
        )
        .expect("创建设置服务")
    }

    /// 回归：`game.directory` 自定义根此前完全不被校验，下载首次落盘时才以裸
    /// `os error 5` 失败。这里确保它在 `ensure_versions_root` 阶段就被建好。
    #[test]
    fn ensure_versions_root_creates_custom_root() {
        let _guard = env_lock();
        let root = temp_root("custom-root");
        std::fs::create_dir_all(root.join("data")).expect("创建数据目录");
        let paths = Paths::with_root(root.clone());
        let custom = root.join("elsewhere").join("versions");
        let settings = settings_with_dir(&root);
        settings
            .set("game.directory", &custom.to_string_lossy().to_string())
            .expect("写入设置");

        let resolved = paths.ensure_versions_root(&settings).expect("自定义根应被创建");
        assert_eq!(resolved, custom);
        assert!(custom.is_dir(), "自定义版本根应已创建: {}", custom.display());

        let _ = std::fs::remove_dir_all(&root);
    }

    /// 回归：自定义根不可用时，错误必须带路径与设置项线索，而不是裸 `os error 5`。
    #[test]
    fn ensure_versions_root_error_names_path_and_setting() {
        let _guard = env_lock();
        let root = temp_root("custom-root-blocked");
        std::fs::create_dir_all(root.join("data")).expect("创建数据目录");
        // 用一个**文件**占住自定义根的位置，使其无法被创建为目录。
        let blocker = root.join("blocker");
        std::fs::write(&blocker, b"").expect("创建占位文件");
        let custom = blocker.join("versions");

        let paths = Paths::with_root(root.clone());
        let settings = settings_with_dir(&root);
        settings
            .set("game.directory", &custom.to_string_lossy().to_string())
            .expect("写入设置");

        let error = paths
            .ensure_versions_root(&settings)
            .expect_err("占位文件挡住了自定义根，应当失败");
        let text = error.to_string();
        assert!(text.contains("game.directory"), "错误应指向设置项: {text}");
        assert!(
            text.contains(&custom.display().to_string()),
            "错误应包含路径: {text}"
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    /// 默认根已在 `prepare()` 探测过，`ensure_versions_root` 不应重复建目录语义。
    #[test]
    fn ensure_versions_root_returns_default_when_unset() {
        let _guard = env_lock();
        let root = temp_root("default-root");
        std::fs::create_dir_all(root.join("data")).expect("创建数据目录");
        let paths = Paths::with_root(root.clone());
        let settings = settings_with_dir(&root);

        assert_eq!(
            paths.ensure_versions_root(&settings).expect("默认根"),
            paths.versions_dir().clone()
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    /// 环境变量是**进程级**状态，并行测试会互相踩。用同一把锁把改环境变量的用例串起来，
    /// 并在锁内保存 / 恢复原值，避免污染同进程内其它用例。
    fn env_lock() -> std::sync::MutexGuard<'static, ()> {
        static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        LOCK.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// 回归：受管环境（如仓库内 dev 构建）无法写入用户选择的版本根。进程级覆盖必须
    /// 压过设置项，且**不写回设置**——用户对正式版的配置要保持原样。
    #[test]
    fn versions_root_env_overrides_setting_without_touching_it() {
        let _guard = env_lock();
        let root = temp_root("versions-env");
        std::fs::create_dir_all(root.join("data")).expect("创建数据目录");
        let paths = Paths::with_root(root.clone());
        let settings = settings_with_dir(&root);
        let from_setting = root.join("from-setting");
        settings
            .set("game.directory", &from_setting.to_string_lossy().to_string())
            .expect("写入设置");
        let from_env = root.join("from-env");

        unsafe { std::env::set_var(VERSIONS_DIR_ENV, &from_env) };
        let resolved = paths.versions_root(&settings);
        assert_eq!(resolved, from_env, "环境变量应压过设置项");
        assert_eq!(
            settings.get::<String>("game.directory").as_deref(),
            Some(from_setting.to_string_lossy().as_ref()),
            "覆盖不得写回设置项"
        );

        // 空串按未设置处理，否则会被解析成当前工作目录。
        unsafe { std::env::set_var(VERSIONS_DIR_ENV, "") };
        assert_eq!(paths.versions_root(&settings), from_setting);

        unsafe { std::env::remove_var(VERSIONS_DIR_ENV) };
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 回归：引导页「从 Levi 导入」写入的 `game.versions_selection` 曾排在
    /// `game.directory` 之前，用户在设置里改游戏目录后仍被旧值覆盖，
    /// 表现为「设置了游戏目录但不生效」。目录唯一事实源必须是 `game.directory`。
    #[test]
    fn stale_versions_selection_never_overrides_directory_setting() {
        let _guard = env_lock();
        let root = temp_root("versions-selection");
        std::fs::create_dir_all(root.join("data")).expect("创建数据目录");
        let paths = Paths::with_root(root.clone());
        let settings = settings_with_dir(&root);
        let legacy = root.join("levi-import/versions");
        let chosen = root.join("games/versions");
        settings
            .set("game.versions_selection", &legacy.to_string_lossy().to_string())
            .expect("写入遗留键");
        settings
            .set("game.directory", &chosen.to_string_lossy().to_string())
            .expect("写入设置");
        assert_eq!(paths.versions_root(&settings), chosen, "设置项必须压过遗留键");
        assert_eq!(paths.game_root(&settings), root.join("games"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn game_and_package_roots_follow_versions_env_over_persistent_game_root() {
        let _guard = env_lock();
        struct RestoreEnv(Option<std::ffi::OsString>);
        impl Drop for RestoreEnv {
            fn drop(&mut self) {
                unsafe {
                    match self.0.take() {
                        Some(value) => std::env::set_var(VERSIONS_DIR_ENV, value),
                        None => std::env::remove_var(VERSIONS_DIR_ENV),
                    }
                }
            }
        }
        let _restore = RestoreEnv(std::env::var_os(VERSIONS_DIR_ENV));
        let root = temp_root("game-env-layout");
        let paths = Paths::with_root(root.clone());
        let settings = settings_with_dir(&root);
        let persisted = root.join("persistent-game");
        settings.set("game.root", &persisted.to_string_lossy().to_string()).unwrap();
        let environment_game = root.join("environment-game");
        unsafe { std::env::set_var(VERSIONS_DIR_ENV, environment_game.join("versions")) };
        assert_eq!(paths.versions_root(&settings), environment_game.join("versions"));
        assert_eq!(paths.game_root(&settings), environment_game);
        assert_eq!(paths.package_root(&settings), environment_game.join(".download"));
        assert_eq!(settings.get::<String>("game.root").as_deref(), Some(persisted.to_string_lossy().as_ref()));
        drop(settings);
        let _ = std::fs::remove_dir_all(root);
    }

    /// 覆盖生效时，失败提示必须指向环境变量。指向设置项会让用户去改一个被绕过、
    /// 完全不起作用的配置。
    #[test]
    fn versions_root_error_points_at_env_when_overridden() {
        let _guard = env_lock();
        let root = temp_root("versions-env-err");
        std::fs::create_dir_all(root.join("data")).expect("创建数据目录");
        let blocker = root.join("blocker");
        std::fs::write(&blocker, b"").expect("创建占位文件");
        let blocked = blocker.join("versions");

        let paths = Paths::with_root(root.clone());
        let settings = settings_with_dir(&root);
        settings
            .set("game.directory", &root.join("unused").to_string_lossy().to_string())
            .expect("写入设置");
        unsafe { std::env::set_var(VERSIONS_DIR_ENV, &blocked) };

        let error = paths
            .ensure_versions_root(&settings)
            .expect_err("占位文件挡住了覆盖根，应当失败");
        let text = error.to_string();
        assert!(text.contains(VERSIONS_DIR_ENV), "错误应指向环境变量: {text}");
        assert!(
            !text.contains("设置 → 版本目录"),
            "覆盖生效时不应让用户去改设置项: {text}"
        );
        assert!(text.contains(&blocked.display().to_string()), "错误应包含路径: {text}");

        unsafe { std::env::remove_var(VERSIONS_DIR_ENV) };
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 回归：二次包装曾把 `IO 错误:` 套两遍，日志里出现
    /// `IO 错误: IO 错误: 版本根目录 … 不可用`。前缀必须只出现一次。
    #[test]
    fn versions_root_error_has_single_io_prefix() {
        let _guard = env_lock();
        let root = temp_root("versions-prefix");
        let blocked = root.join("blocker").join("versions");
        let inner = KernelError::Io(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            format!("版本根目录 {} 不可用: 拒绝访问。 (os error 5)", blocked.display()),
        ));

        let text = annotate_versions_root_error(&blocked, inner).to_string();
        assert_eq!(
            text.matches("IO 错误:").count(),
            1,
            "IO 前缀只应出现一次: {text}"
        );
        assert!(text.contains("拒绝访问"), "应保留底层原因: {text}");

        let _ = std::fs::remove_dir_all(&root);
    }
}
