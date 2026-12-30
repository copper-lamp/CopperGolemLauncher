//! 版本元数据：`version.json` 读写、版本目录扫描、图标处理。
//!
//! 文件格式与 LeviLauncher 兼容（camelCase 字段），保证游戏下载模块
//! 安装的版本可被开始页直接识别；图标沿用 `LargeLogo.png` 约定。

use std::path::{Path, PathBuf};

use base64::Engine;
use serde::{Deserialize, Serialize};

use crate::error::KernelError;

/// 版本元数据文件名（与 LeviLauncher 一致）。
pub const META_FILE: &str = "version.json";
/// 版本图标文件名（与 LeviLauncher 一致，256×256 PNG）。
pub const LOGO_FILE: &str = "LargeLogo.png";

/// 实例名（= 版本目录名）允许出现的字符集。
///
/// 这套规则不是审美选择，而是**跨语言可移植性约束**：安卓宿主里存在
/// 同一条规则的 Kotlin 实现（`CopperGameLayout.instanceId`），用来按名字
/// 定位 `data/versions/<name>`。两侧只要不完全一致，带空格或非 ASCII 的
/// 实例名就会出现「列表里看得到、点启动却说实例不存在」。见
/// [安卓端能力差距与优先级](../../../../docs/安卓端能力差距与优先级.md) P0-2。
pub const INSTANCE_NAME_ALPHABET: &str = "A-Za-z0-9._-";

/// 实例名长度上限（按**字符**计）。
pub const INSTANCE_NAME_MAX_CHARS: usize = 96;

/// 把任意字符串规整为合法实例名（目录名）。
///
/// 与 Kotlin 侧 `CopperGameLayout.sanitizeInstance` 逐条对应，任一侧改动
/// 都必须同时改另一侧：
/// 1. 去掉首尾空白；
/// 2. 字符集外的字符替换为 `_`；
/// 3. 连续 `_` 折叠为一个；
/// 4. 去掉首尾的 `.`、`_`、`-`（Windows 不允许目录名以点结尾，`.` / `..` 更是路径逃逸）；
/// 5. 按字符截断到 [`INSTANCE_NAME_MAX_CHARS`]；
/// 6. 结果为空则回落 `instance`。
pub fn sanitize_instance_name(name: &str) -> String {
    let mut cleaned = String::with_capacity(name.len());
    let mut last_underscore = false;
    for ch in name.trim().chars() {
        let mapped = if ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-') {
            ch
        } else {
            '_'
        };
        if mapped == '_' {
            if last_underscore {
                continue;
            }
            last_underscore = true;
        } else {
            last_underscore = false;
        }
        cleaned.push(mapped);
    }
    let trimmed = cleaned.trim_matches(|c| c == '.' || c == '_' || c == '-');
    if trimmed.is_empty() {
        return "instance".to_string();
    }
    let take = trimmed.chars().count().min(INSTANCE_NAME_MAX_CHARS);
    trimmed.chars().take(take).collect()
}

/// 判断名字是否已是规整形态（规整后与自身一致）。
///
/// 导入与重命名用它做**自检**：只要提交的名字通过了，安卓宿主就一定
/// 能按同一个名字定位到目录，不需要宿主再猜一次。
pub fn is_instance_name_canonical(name: &str) -> bool {
    !name.trim().is_empty() && sanitize_instance_name(name) == name
}

/// Android APK 运行时元数据。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AndroidVersionMeta {
    pub package_name: String,
    /// 来自二进制 AndroidManifest 的 `versionCode`。
    pub version_code: u64,
    /// 来自二进制 AndroidManifest 的 `versionName`（例如 `1.21.130.20`）。
    ///
    /// 该值决定安卓运行时加载哪一套原生库，必须持久化：加载顺序
    /// 在 `CopperGameRuntimePreparer` 中按版本号分支。
    pub version_name: String,
    pub abi: String,
    pub package_dir: String,
    #[serde(default)]
    pub lib_cache_dir: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub show_mod_panel: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mod_panel_reset_id: Option<String>,
}

impl AndroidVersionMeta {
    pub fn shows_mod_panel(&self) -> bool {
        self.show_mod_panel.unwrap_or(true)
    }

    pub fn update_mod_panel(&mut self, visible: Option<bool>, reset: bool) {
        if reset {
            self.mod_panel_reset_id = Some(uuid::Uuid::new_v4().to_string());
            self.show_mod_panel = None;
        }
        if let Some(visible) = visible {
            self.show_mod_panel = Some(visible);
        }
    }
}

/// UWP 实例的包身份（松散注册与系统激活所需的全部信息）。
///
/// 这三个值全部来自实例目录里的 `AppxManifest.xml`，不是猜出来的：
/// - `identity_name`：`Microsoft.MinecraftUWP` / `Microsoft.MinecraftWindowsBeta`；
/// - `family_name`：`<identity>_8wekyb3d8bbwe`，包数据目录与激活 AUMID 都用它；
/// - `application_id`：`Application/@Id`，激活时拼 `族名!Id`。
///
/// 冗余落盘的意义：启动时不必再解析一遍清单（清单可能被用户或别的工具改过），
/// 而且「哪个包族属于哪个实例」必须跟实例目录走——它决定了数据隔离目录与注销目标。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UwpVersionMeta {
    pub identity_name: String,
    pub family_name: String,
    pub application_id: String,
    /// 包版本（`AppxManifest` 的 `Identity/@Version`，如 `1.21.11401.0`）。
    #[serde(default)]
    pub package_version: String,
}

impl UwpVersionMeta {
    /// 激活用的 AUMID（`族名!ApplicationId`）。
    pub fn app_user_model_id(&self) -> String {
        format!("{0}!{1}", self.family_name, self.application_id)
    }

    /// 三个必需字段是否齐全。
    pub fn is_complete(&self) -> bool {
        !self.identity_name.trim().is_empty()
            && !self.family_name.trim().is_empty()
            && !self.application_id.trim().is_empty()
    }
}

/// 整合包实例中的一个资源项。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BepackResourceState {
    pub index: u32,
    /// 资源落位后相对实例根的路径；升级用它判断"哪些旧资源不再被声明"。
    #[serde(default)]
    pub path: String,
    pub kind: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
    /// \`ok\` / \`disabled\`。
    pub state: String,
}

/// 安装时未成功的资源项。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BepackResourceFailure {
    pub field: String,
    pub reason: String,
}

/// 升级时被禁用（新版本不再声明）的旧资源。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BepackDisabledResource {
    pub name: String,
    pub path: String,
    pub disabled_at: String,
    pub reason: String,
}

fn content_installed() -> String {
    "installed".into()
}

/// 整合包实例元数据。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BepackInstanceMeta {
    pub pack_id: String,
    #[serde(default)]
    pub manifest_id: String,
    pub version: String,
    pub package_sha256: String,
    /// 固定为 \`pack\`：整合包实例只有这一种模式。
    #[serde(default)]
    pub mode: String,
    pub installed_at: String,
    /// 内容安装状态：`installing`（游戏已装好、内容未完成）或 `installed`。
    ///
    /// 游戏本体走内核安装队列，装完实例就已可启动；整合包内容在此之后落位。进程在这
    /// 中间中断会留下 `installing`，实例页据此提供补装入口，而不是把半个整合包
    /// 当成装好了。旧记录没有这个字段：它们按整包事务一次装完，视为 `installed`。
    #[serde(default = "content_installed")]
    pub content_state: String,
    #[serde(default)]
    pub resources: Vec<BepackResourceState>,
    #[serde(default)]
    pub failed: Vec<BepackResourceFailure>,
    #[serde(default)]
    pub warnings: Vec<BepackResourceFailure>,
    #[serde(default)]
    pub disabled: Vec<BepackDisabledResource>,
}

/// 版本元数据。
///
/// 字段与 LeviLauncher `versions.VersionMeta` 对应，`created_at` 以
/// RFC3339 字符串存储（兼容 Go `time.Time` 序列化）。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VersionMeta {
    pub name: String,
    pub game_version: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub notes: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub group: String,
    /// Android runtime metadata. Omitted on desktop versions for compatibility.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub android: Option<AndroidVersionMeta>,
    /// 包类型：`gdk`（缺省）/ `uwp`。
    ///
    /// 缺省即 GDK，旧 `version.json` 与 LeviLauncher 目录因此不受影响：它们全都是
    /// GDK 包（UWP 实例是本模块新装的，一定会写这个字段）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub package_type: Option<String>,
    /// UWP 包身份；仅 `package_type = "uwp"` 时存在。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uwp: Option<UwpVersionMeta>,
    #[serde(rename = "type")]
    pub version_type: String,
    #[serde(default)]
    pub enable_isolation: bool,
    /// 以控制台子系统启动（改写游戏 exe 的 PE Subsystem）。
    ///
    /// 字段自始就存在但长期没有消费方（只写盘不生效），2026-10-04 起由
    /// 启动链路真正实现，见 `docs/启动链路与实例隔离.md`。
    #[serde(default)]
    pub enable_console: bool,
    /// 使用铜傀儡账户登录；旧实例缺省启用。仅受支持的托管 GDK 实例消费此设置。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub use_copper_account: Option<bool>,
    #[serde(default)]
    pub enable_editor_mode: bool,
    #[serde(default)]
    pub launch_args: String,
    #[serde(default)]
    pub env_vars: String,
    /// 该实例已安装的加载器版本（如 LeviLamina `0.16.2`）；未装加载器为 `None`。
    ///
    /// 由游戏下载模块在装完游戏后写入，是「这个实例到底装没装加载器」的**落盘事实**：
    /// 数据库里的任务记录是过程状态，用户清一次下载记录就没了，而实例是否带加载器
    /// 必须跟着实例目录走。字段是可选的，旧 `version.json` 与 LeviLauncher 均不受影响。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub loader: Option<String>,
    /// 实例模式：`original`（原版，只保留 hook）/ `levi`（LeviLamina）/ `client`（注入指定 DLL）。
    ///
    /// 空串按旧数据推导：有 loader 视为 `levi`，否则 `original`。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
    /// 客户端模式要注入的客户端库记录 id；其它模式为空。
    ///
    /// 客户端文件由开始页模块的客户端库统一保管（见 `home::client`），实例只记 id，
    /// 不记路径：路径属于启动器的数据布局，写进实例元数据会在迁移 / 重装后失效。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_id: Option<String>,
    /// 旧版客户端 DLL 绝对路径（已弃用）。
    ///
    /// 仅用于兼容旧 `version.json`：启动链路不再消费它。保留字段是为了让旧文件
    /// 继续可解析，而不是让用户的实例凭空消失。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_dll: Option<String>,
    /// 整合包信息。仅由目录安装的整合包实例写入；普通实例保持缺省。
    ///
    /// 该字段是「这是整合包实例」的唯一判据：有它即锁定为整合包模式，
    /// 版本设置页不允许切换原版 / LeviLamina / 客户端注入。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bepack: Option<BepackInstanceMeta>,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub registered: bool,
}

impl VersionMeta {
    /// 旧实例缺省启用铜傀儡账户登录。
    pub fn uses_copper_account(&self) -> bool {
        self.use_copper_account.unwrap_or(true)
    }

    /// 使用安装或旧实例迁移时写入的包类型，不探测游戏文件。
    pub fn supports_copper_account(&self) -> bool {
        cfg!(all(target_os = "windows", target_arch = "x86_64"))
            && self.android.is_none()
            && self.package_type.as_deref().is_none_or(|v| v.eq_ignore_ascii_case("gdk"))
    }

    /// 读取版本目录下的元数据。目录不存在或解析失败返回 `None`（非致命）。
    pub fn read(dir: &Path) -> Option<Self> {
        let path = dir.join(META_FILE);
        let raw = std::fs::read(path).ok()?;
        let mut meta: Self = serde_json::from_slice(&raw).ok()?;
        meta.resolve_legacy_android_version(dir);
        Some(meta)
    }

    fn resolve_legacy_android_version(&mut self, dir: &Path) {
        use crate::services::android_package as apk;

        let Some(android) = self.android.as_mut() else { return };
        if android.package_name != apk::MCBE_PACKAGE {
            return;
        }
        let missing_display = apk::missing_version_name(&self.game_version);
        let missing_name = apk::missing_version_name(&android.version_name);
        if !missing_display && !missing_name && android.version_code != 0 {
            return;
        }
        // Recover during reads so listing never rewrites instance settings.
        let Ok(identity) = apk::read_base_identity(dir) else { return };
        if missing_display {
            self.game_version.clone_from(&identity.version_name);
        }
        if missing_name {
            android.version_name = identity.version_name;
        }
        if android.version_code == 0 {
            android.version_code = identity.version_code;
        }
    }

    /// 写入版本元数据（必要时创建目录）。
    pub fn write(dir: &Path, meta: &Self) -> Result<(), KernelError> {
        std::fs::create_dir_all(dir)?;
        let _guard = VERSION_META_WRITE.lock();
        let mut normalized = meta.clone();
        if cfg!(windows) && normalized.android.is_none() && normalized.package_type.is_none() {
            normalized.package_type = Some("gdk".into());
        }
        let raw = serde_json::to_vec_pretty(&normalized)?;
        std::fs::write(dir.join(META_FILE), raw)?;
        Ok(())
    }

    /// 目录是否存在（作为已安装版本判定）。
    pub fn dir_exists(dir: &Path) -> bool {
        dir.is_dir()
    }

    /// 是否为 UWP 实例（需要系统松散注册 + 激活启动）。
    pub fn is_uwp(&self) -> bool {
        self.package_type
            .as_deref()
            .map(|value| value.eq_ignore_ascii_case("uwp"))
            .unwrap_or(false)
    }

    /// UWP 包身份；非 UWP 实例或身份不完整时返回 `None`。
    pub fn uwp_identity(&self) -> Option<&UwpVersionMeta> {
        self.uwp.as_ref().filter(|identity| identity.is_complete())
    }
}

static VERSION_META_WRITE: parking_lot::Mutex<()> = parking_lot::Mutex::new(());

/// 为历史的自有实例补写既有的 GDK 缺省值，保留未知配置项。
#[cfg(windows)]
fn persist_legacy_gdk(dir: &Path) -> Result<(), KernelError> {
    use std::io::Write as _;
    let _guard = VERSION_META_WRITE.lock();
    let path = dir.join(META_FILE);
    if !path.symlink_metadata()?.file_type().is_file() { return Ok(()); }
    let mut raw: serde_json::Value = serde_json::from_slice(&std::fs::read(&path)?)?;
    let Some(object) = raw.as_object_mut() else { return Ok(()); };
    if object.get("packageType").is_some_and(|v| !v.is_null())
        || object.get("android").is_some_and(|v| !v.is_null()) { return Ok(()); }
    object.insert("packageType".into(), serde_json::Value::String("gdk".into()));
    let mut temporary = tempfile::NamedTempFile::new_in(dir)?;
    temporary.write_all(&serde_json::to_vec_pretty(&raw)?)?;
    temporary.persist(path).map_err(|error| error.error)?;
    Ok(())
}

/// 扫描版本根目录，返回全部带元数据的版本（无 `version.json` 的目录跳过）。
pub fn scan_versions(versions_root: &Path) -> Vec<VersionMeta> {
    let mut out = Vec::new();
    let Ok(entries) = std::fs::read_dir(versions_root) else {
        return out;
    };
    for entry in entries.flatten() {
        if !entry.path().is_dir() {
            continue;
        }
        let path = entry.path();
        if let Some(meta) = VersionMeta::read(&path) {
            #[cfg(windows)]
            if meta.android.is_none() && meta.package_type.is_none()
                && entry.file_type().is_ok_and(|kind| kind.is_dir())
                && !is_automatic(&path) {
                if let Err(error) = persist_legacy_gdk(&path) {
                    log::debug!("[instance] could not persist legacy package type: {error}");
                }
            }
            out.push(meta);
        }
    }
    out
}

/// 解析版本目录：防路径逃逸。`name` 必须是版本根下的直接子目录名。
pub fn resolve_version_dir(versions_root: &Path, name: &str) -> Result<PathBuf, KernelError> {
    let name = name.trim();
    if name.is_empty() {
        return Err(KernelError::InvalidArgument("版本名不能为空".into()));
    }
    if name.contains('/') || name.contains('\\') || name == "." || name == ".." {
        return Err(KernelError::InvalidArgument("非法的版本名".into()));
    }
    let dir = versions_root.join(name);
    // 双重保险：确保解析结果仍在版本根内。
    let root_canon = versions_root.canonicalize().unwrap_or_else(|_| versions_root.to_path_buf());
    let dir_canon = dir.canonicalize().unwrap_or(dir.clone());
    if !dir_canon.starts_with(&root_canon) {
        return Err(KernelError::InvalidArgument("非法的版本路径".into()));
    }
    Ok(dir)
}

/// 版本名（实例名）被拒绝的原因。
///
/// 结构化而不是直接给中文句子：实例命名弹窗要**当场**告诉用户哪里不对，而文案
/// 属于前端 i18n 的职责。后端只负责判定，前端按码取词，两侧不会漂移。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum NameRejection {
    /// 空名（规整后为空也会落到这里）。
    Empty,
    /// 超过 [`INSTANCE_NAME_MAX_CHARS`] 字符。
    TooLong,
    /// 以点或空格结尾（Windows 无法创建这样的目录）。
    TrailingDotOrSpace,
    /// 含 Windows 非法字符。
    IllegalChar,
    /// 含控制字符。
    ControlChar,
    /// 与系统保留设备名冲突（`CON` / `NUL` / `COM1`…）。
    Reserved,
    /// 同名版本目录已存在。
    Taken,
}

impl NameRejection {
    /// 中文默认文案（后端日志、错误通道用；界面文案走前端 i18n）。
    pub fn message(self) -> &'static str {
        match self {
            Self::Empty => "版本名不能为空",
            Self::TooLong => "版本名过长（最多 64 字符）",
            Self::TrailingDotOrSpace => "版本名不能以点或空格结尾",
            Self::IllegalChar => "版本名含非法字符",
            Self::ControlChar => "版本名含控制字符",
            Self::Reserved => "版本名与系统保留名冲突",
            Self::Taken => "同名版本已存在",
        }
    }
}

/// 校验版本名，失败时给出结构化原因。
///
/// 与 [`validate_version_name`] 共用同一套规则——后者只是把原因翻成
/// [`KernelError`]。判定逻辑只写在这里一份。
pub fn validate_version_name_reason(
    versions_root: &Path,
    name: &str,
) -> Result<(), NameRejection> {
    let n = name.trim();
    if n.is_empty() {
        return Err(NameRejection::Empty);
    }
    if n.len() > 64 {
        return Err(NameRejection::TooLong);
    }
    if n.ends_with('.') || n.ends_with(' ') {
        return Err(NameRejection::TrailingDotOrSpace);
    }
    if n.chars()
        .any(|c| matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*'))
    {
        return Err(NameRejection::IllegalChar);
    }
    if n.chars().any(|c| c.is_control()) {
        return Err(NameRejection::ControlChar);
    }
    let lower = n.to_lowercase();
    const RESERVED: &[&str] = &[
        "con", "prn", "aux", "nul", "com1", "com2", "com3", "com4", "com5", "com6", "com7",
        "com8", "com9", "lpt1", "lpt2", "lpt3", "lpt4", "lpt5", "lpt6", "lpt7", "lpt8", "lpt9",
    ];
    if RESERVED.contains(&lower.as_str()) {
        return Err(NameRejection::Reserved);
    }
    if versions_root.join(n).exists() {
        return Err(NameRejection::Taken);
    }
    Ok(())
}

/// 校验版本名合法性（Windows 文件命名规则 + 保留名 + 冲突检查）。
pub fn validate_version_name(versions_root: &Path, name: &str) -> Result<(), KernelError> {
    validate_version_name_reason(versions_root, name)
        .map_err(|reason| KernelError::InvalidArgument(reason.message().into()))
}

/// 读取版本图标为 data URL（`data:image/png;base64,...`），无图标返回 `None`。
pub fn logo_data_url(dir: &Path) -> Option<String> {
    let path = dir.join(LOGO_FILE);
    let raw = std::fs::read(path).ok()?;
    let b64 = base64::engine::general_purpose::STANDARD.encode(raw);
    Some(format!("data:image/png;base64,{b64}"))
}

/// 解析并校验 PNG 尺寸（读 IHDR 头），避免引入完整图像解码依赖。
fn png_dimensions(raw: &[u8]) -> Option<(u32, u32)> {
    // PNG 签名 + IHDR：宽高位于偏移 16 / 20。
    const SIGNATURE: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
    if raw.len() < 24 || raw[..8] != SIGNATURE || &raw[12..16] != b"IHDR" {
        return None;
    }
    let width = u32::from_be_bytes([raw[16], raw[17], raw[18], raw[19]]);
    let height = u32::from_be_bytes([raw[20], raw[21], raw[22], raw[23]]);
    Some((width, height))
}

/// 保存版本图标：接受 `data:image/png;base64,...`，校验方形 PNG 后写入 `LargeLogo.png`。
///
/// 裁剪到 256×256 由前端 canvas 完成，后端只做形状与大小校验（≤4096，防超大文件）。
pub fn save_logo(dir: &Path, data_url: &str) -> Result<(), KernelError> {
    let lower = data_url.to_ascii_lowercase();
    let (prefix, b64) = data_url
        .split_once(',')
        .ok_or_else(|| KernelError::InvalidArgument("图标数据格式错误".into()))?;
    if !prefix.starts_with("data:image/") || !lower.contains(";base64") {
        return Err(KernelError::InvalidArgument("图标数据格式错误".into()));
    }
    let raw = base64::engine::general_purpose::STANDARD
        .decode(b64)
        .map_err(|_| KernelError::InvalidArgument("图标 base64 解码失败".into()))?;
    if raw.len() > 8 * 1024 * 1024 {
        return Err(KernelError::InvalidArgument("图标文件过大".into()));
    }
    let (w, h) = png_dimensions(&raw)
        .ok_or_else(|| KernelError::InvalidArgument("图标必须是 PNG 图片".into()))?;
    if w == 0 || h == 0 || w != h {
        return Err(KernelError::InvalidArgument("图标必须是正方形图片".into()));
    }
    if w > 4096 {
        return Err(KernelError::InvalidArgument("图标尺寸过大".into()));
    }
    std::fs::write(dir.join(LOGO_FILE), raw)?;
    Ok(())
}

/// 移除版本图标。
pub fn remove_logo(dir: &Path) -> Result<(), KernelError> {
    let path = dir.join(LOGO_FILE);
    if path.exists() {
        std::fs::remove_file(path)?;
    }
    Ok(())
}

/// 生成 RFC3339 时间字符串（UTC，版本创建时间，与 LeviLauncher `time.Time` 兼容）。
///
/// 手写 UTC 日期换算（civil-from-days 算法）避免引入 chrono 依赖。
pub fn now_rfc3339() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let days = secs.div_euclid(86_400) as i64;
    let rem = secs.rem_euclid(86_400);
    let (hour, min, sec) = (rem / 3600, (rem % 3600) / 60, rem % 60);
    // civil_from_days: 天数 → 公历日期。
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u64;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u64;
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z",
        year, month, day, hour, min, sec
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn android_mod_panel_defaults_on_and_reset_only_updates_panel_options() {
        let mut android = AndroidVersionMeta { package_name: "test.game".into(), ..Default::default() };
        assert!(android.shows_mod_panel());
        android.update_mod_panel(Some(false), false);
        let saved = serde_json::to_value(&android).unwrap();
        assert_eq!(saved["showModPanel"], false);
        assert!(saved.get("modPanelResetId").is_none());
        let mut android: AndroidVersionMeta = serde_json::from_value(saved).unwrap();
        assert!(!android.shows_mod_panel());
        android.update_mod_panel(None, true);
        assert!(android.shows_mod_panel());
        assert_eq!(android.package_name, "test.game");
        let first_reset = android.mod_panel_reset_id.clone().unwrap();
        android.update_mod_panel(Some(false), false);
        assert_eq!(android.mod_panel_reset_id.as_deref(), Some(first_reset.as_str()));
        android.update_mod_panel(None, true);
        assert_ne!(android.mod_panel_reset_id.as_deref(), Some(first_reset.as_str()));
    }

    #[test]
    fn legacy_android_version_is_recovered_when_listed() {
        use crate::services::android_package as apk;

        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("my-custom-instance");
        let legacy = VersionMeta {
            name: "my-custom-instance".into(),
            game_version: "0".into(),
            android: Some(AndroidVersionMeta {
                package_name: apk::MCBE_PACKAGE.into(),
                version_name: "0".into(),
                version_code: 0,
                abi: "arm64-v8a".into(),
                package_dir: "my-custom-instance".into(),
                lib_cache_dir: "runtime_libs/my-custom-instance".into(),
                show_mod_panel: None,
                mod_panel_reset_id: None,
            }),
            ..Default::default()
        };
        VersionMeta::write(&dir, &legacy).unwrap();
        let original = std::fs::read(dir.join(META_FILE)).unwrap();
        let base = apk::base_apk_path(&dir);
        apk::write_test_apk(&base, "com.example.other", "1.26.52.3");
        assert_eq!(VersionMeta::read(&dir).unwrap().game_version, "0");
        apk::write_test_apk(&base, apk::MCBE_PACKAGE, "1.26.52.3");
        let list = scan_versions(root.path());
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].name, legacy.name);
        assert_eq!(list[0].game_version, "1.26.52.3");
        let android = list[0].android.as_ref().unwrap();
        assert_eq!(android.version_name, "1.26.52.3");
        assert_eq!(android.version_code, 982_605_203);
        assert_eq!(std::fs::read(dir.join(META_FILE)).unwrap(), original);
    }
    use std::fs;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("copper_home_meta_{tag}_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn instance_name_sanitizer_is_canonical() {
        // 空格、中文、路径分隔符、通配符全部收敛为下划线。
        assert_eq!(sanitize_instance_name("Minecraft 1.21.130"), "Minecraft_1.21.130");
        assert_eq!(sanitize_instance_name("我的世界"), "instance");
        assert_eq!(sanitize_instance_name("a/b\\c"), "a_b_c");
        assert_eq!(sanitize_instance_name("a??b"), "a_b");
        // 连续下划线折叠，首尾不留下划线 / 点 / 横线。
        assert_eq!(sanitize_instance_name("a   b"), "a_b");
        assert_eq!(sanitize_instance_name("__a__"), "a");
        assert_eq!(sanitize_instance_name("..a.."), "a");
        assert_eq!(sanitize_instance_name("-1.21.0-"), "1.21.0");
        // 空 / 纯非法字符回落，绝不允许产出空目录名或 `.` / `..`。
        assert_eq!(sanitize_instance_name(""), "instance");
        assert_eq!(sanitize_instance_name("   "), "instance");
        assert_eq!(sanitize_instance_name("..."), "instance");
        assert_eq!(sanitize_instance_name("中"), "instance");
        // 长度按字符截断。
        let long = "a".repeat(200);
        assert_eq!(sanitize_instance_name(&long).chars().count(), INSTANCE_NAME_MAX_CHARS);
    }

    #[test]
    fn canonical_check_rejects_what_the_android_host_cannot_resolve() {
        assert!(is_instance_name_canonical("MC_1.21.130-preview"));
        assert!(is_instance_name_canonical("instance"));
        assert!(!is_instance_name_canonical("Minecraft 1.21"));
        assert!(!is_instance_name_canonical("我的世界"));
        assert!(!is_instance_name_canonical(""));
        assert!(!is_instance_name_canonical(".."));
        // 规整结果必须能通过自检：导入写目录名与宿主定位目录名因此必然一致。
        for raw in ["Minecraft 1.21", "我的世界", "a//b", "___", "x y z"] {
            assert!(is_instance_name_canonical(&sanitize_instance_name(raw)), "{raw}");
        }
    }

    #[test]
    fn meta_roundtrip() {
        let dir = temp_dir("roundtrip");
        let meta = VersionMeta {
            name: "1.21.0".into(),
            game_version: "1.21.0.28".into(),
            version_type: "release".into(),
            enable_console: true,
            ..Default::default()
        };
        VersionMeta::write(&dir, &meta).unwrap();
        let read = VersionMeta::read(&dir).expect("meta readable");
        assert_eq!(read.name, "1.21.0");
        assert_eq!(read.game_version, "1.21.0.28");
        assert!(read.enable_console);
        assert!(!read.enable_editor_mode);
    }

    #[test]
    fn copper_account_defaults_on_and_opt_out_roundtrips() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join(META_FILE), br#"{"name":"demo","gameVersion":"1.26","type":"release"}"#).unwrap();
        let mut meta = VersionMeta::read(dir.path()).unwrap();
        assert_eq!(meta.use_copper_account, None);
        assert!(meta.uses_copper_account());
        assert!(VersionMeta::default().uses_copper_account());
        meta.use_copper_account = Some(false);
        VersionMeta::write(dir.path(), &meta).unwrap();
        let json: serde_json::Value = serde_json::from_slice(&fs::read(dir.path().join(META_FILE)).unwrap()).unwrap();
        assert_eq!(json["useCopperAccount"], serde_json::json!(false));
        assert!(!VersionMeta::read(dir.path()).unwrap().uses_copper_account());
    }

    #[cfg(windows)]
    #[test]
    fn legacy_package_type_migration_preserves_other_settings() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("legacy");
        fs::create_dir(&dir).unwrap();
        let config = dir.join(META_FILE);
        fs::write(&config, br#"{"name":"legacy","gameVersion":"1.26","type":"release","custom":{"keep":true}}"#).unwrap();
        persist_legacy_gdk(&dir).unwrap();
        let migrated = fs::read(&config).unwrap();
        let value: serde_json::Value = serde_json::from_slice(&migrated).unwrap();
        assert_eq!(value["packageType"], "gdk");
        assert_eq!(value["custom"]["keep"], true);
        persist_legacy_gdk(&dir).unwrap();
        assert_eq!(fs::read(&config).unwrap(), migrated);
    }

    #[test]
    fn copper_account_support_tracks_package_type_and_allows_bound_gdk() {
        let dir = tempfile::tempdir().unwrap();
        let mut meta = VersionMeta::default();
        assert_eq!(meta.supports_copper_account(), cfg!(all(target_os = "windows", target_arch = "x86_64")));
        meta.package_type = Some("uwp".into());
        assert!(!meta.supports_copper_account());
        meta.package_type = Some("gdk".into());
        meta.android = Some(AndroidVersionMeta {
            package_name: "com.mojang.minecraftpe".into(),
            version_code: 1,
            version_name: "1.26".into(),
            abi: "x86_64".into(),
            package_dir: "demo".into(),
            lib_cache_dir: String::new(),
            show_mod_panel: None,
            mod_panel_reset_id: None,
        });
        assert!(!meta.supports_copper_account());
        meta.android = None;
        fs::write(dir.path().join(EXTERNAL_BINDING_FILE), b"{}").unwrap();
        assert_eq!(meta.supports_copper_account(), cfg!(all(target_os = "windows", target_arch = "x86_64")));
        meta.package_type = Some("uwp".into());
        assert!(!meta.supports_copper_account());
    }

    /// 回归：`enableRenderDragon` / `enableCtrlRReloadResources` 已从元数据移除
    /// （只写盘不生效的假开关）。旧 `version.json` 里若仍有这些键，读的时候
    /// 必须被忽略而不是让整个元数据解析失败 —— 否则用户的版本会凭空消失。
    #[test]
    fn legacy_dead_switches_are_ignored_not_fatal() {
        let dir = temp_dir("legacy_switches");
        std::fs::write(
            dir.join(META_FILE),
            br#"{"name":"demo","gameVersion":"1.21.0.28","type":"release",
                "enableRenderDragon":true,"enableCtrlRReloadResources":true,
                "enableIsolation":true}"#,
        )
        .unwrap();
        let meta = VersionMeta::read(&dir).expect("旧文件仍可解析");
        assert_eq!(meta.name, "demo");
        assert!(meta.enable_isolation);
    }

    #[test]
    fn scan_skips_dir_without_meta() {
        let root = temp_dir("scan");
        let a = root.join("with-meta");
        let b = root.join("no-meta");
        fs::create_dir_all(&a).unwrap();
        fs::create_dir_all(&b).unwrap();
        VersionMeta::write(&a, &VersionMeta { name: "A".into(), ..Default::default() }).unwrap();
        let metas = scan_versions(&root);
        assert_eq!(metas.len(), 1);
        assert_eq!(metas[0].name, "A");
    }

    #[test]
    fn resolve_blocks_path_escape() {
        let root = temp_dir("escape");
        assert!(resolve_version_dir(&root, "..").is_err());
        assert!(resolve_version_dir(&root, "a/b").is_err());
        assert!(resolve_version_dir(&root, "").is_err());
        fs::create_dir_all(root.join("ok")).unwrap();
        assert!(resolve_version_dir(&root, "ok").is_ok());
    }

    #[test]
    fn validate_name_rules() {
        let root = temp_dir("name");
        assert!(validate_version_name(&root, "good-name").is_ok());
        assert!(validate_version_name(&root, "a<b").is_err());
        assert!(validate_version_name(&root, "con").is_err());
        assert!(validate_version_name(&root, "ends.").is_err());
    }

    /// 结构化拒绝原因必须与旧的中文错误一一对应（前端按码取词，判定只有一份）。
    #[test]
    fn name_rejection_is_structured() {
        let root = temp_dir("name_reason");
        assert_eq!(validate_version_name_reason(&root, "  "), Err(NameRejection::Empty));
        assert_eq!(
            validate_version_name_reason(&root, "a<b"),
            Err(NameRejection::IllegalChar)
        );
        assert_eq!(
            validate_version_name_reason(&root, "con"),
            Err(NameRejection::Reserved)
        );
        assert_eq!(
            validate_version_name_reason(&root, "ends."),
            Err(NameRejection::TrailingDotOrSpace)
        );
        assert_eq!(
            validate_version_name_reason(&root, &"a".repeat(65)),
            Err(NameRejection::TooLong)
        );
        fs::create_dir_all(root.join("taken")).unwrap();
        assert_eq!(
            validate_version_name_reason(&root, "taken"),
            Err(NameRejection::Taken)
        );
        // 中文错误消息与结构化原因来自同一处判定。
        assert!(validate_version_name(&root, "taken")
            .unwrap_err()
            .to_string()
            .contains("同名版本"));
        assert!(validate_version_name_reason(&root, "free").is_ok());
    }

    /// 加载器字段必须可选：旧 `version.json`（无该字段）要能读，读出来是 `None`。
    #[test]
    fn loader_field_is_backward_compatible() {
        let dir = temp_dir("loader");
        let legacy = r#"{"name":"1.21.130.22","gameVersion":"1.21.130.22","type":"release"}"#;
        fs::write(dir.join(META_FILE), legacy).unwrap();
        let meta = VersionMeta::read(&dir).expect("旧元数据必须可读");
        assert!(meta.loader.is_none());

        let with_loader = VersionMeta {
            name: "1.21.130.22".into(),
            loader: Some("0.16.2".into()),
            ..Default::default()
        };
        VersionMeta::write(&dir, &with_loader).unwrap();
        assert_eq!(
            VersionMeta::read(&dir).unwrap().loader.as_deref(),
            Some("0.16.2")
        );
    }

    #[test]
    fn logo_validation() {
        let dir = temp_dir("logo");
        // 非法：非 PNG
        assert!(save_logo(&dir, "data:image/png;base64,AAAA").is_err());
        // 非方形 PNG：1×1 像素 PNG 手工构造
        let png = [
            0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, // 签名
            0, 0, 0, 13, b'I', b'H', b'D', b'R', // IHDR 长度 + 类型
            0, 0, 0, 2, 0, 0, 0, 1, // 宽2 高1（非方形）
            8, 6, 0, 0, 0, 0, 0, 0, 0, // 位深/颜色等
        ];
        let b64 = base64::engine::general_purpose::STANDARD.encode(png);
        assert!(save_logo(&dir, &format!("data:image/png;base64,{b64}")).is_err());
        // 方形：1×1
        let square = [
            0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A,
            0, 0, 0, 13, b'I', b'H', b'D', b'R',
            0, 0, 0, 1, 0, 0, 0, 1,
            8, 6, 0, 0, 0, 0, 0, 0, 0,
        ];
        let b64 = base64::engine::general_purpose::STANDARD.encode(square);
        assert!(save_logo(&dir, &format!("data:image/png;base64,{b64}")).is_ok());
        assert!(dir.join(LOGO_FILE).exists());
        assert!(logo_data_url(&dir).unwrap().starts_with("data:image/png;base64,"));
        remove_logo(&dir).unwrap();
        assert!(!dir.join(LOGO_FILE).exists());
    }
}
pub(crate) const EXTERNAL_BINDING_FILE:&str="copper-external-binding.json";
/// 发布版整体停用「自动识别外部 Levi/GDK 实例」这条兼容分支：识别到也不绑定，
/// 实例一律按自有模式（隔离数据目录 + 铜内核启动链）管理。显式绑定（私有控制目录里
/// 已有 BINDING）仍然保留，避免老绑定实例变成无法解绑的孤儿。
const AUTO_BINDING_ENABLED:bool=false;
pub fn is_automatic(source:&Path)->bool{AUTO_BINDING_ENABLED&&(source.join(".copper-compat").exists()||(source.join("MicrosoftGame.config").is_file()&&(source.join("Minecraft.Windows.exe.orig").is_file()||source.join("LeviLauncher.dll").is_file())))}
pub fn is_bound(control:&Path)->bool{is_automatic(control)||control.join(EXTERNAL_BINDING_FILE).exists()}

/// Instance-local native mod directory.
const MODS_DIR: &str = "mods";

pub(crate) fn mods_dir_at(version_dir: &Path) -> PathBuf {
    version_dir.join(MODS_DIR)
}

pub(crate) fn ensure_mod_management_allowed(version_dir: &Path) -> Result<(), KernelError> {
    if is_bound(version_dir) {
        return Err(KernelError::InvalidArgument("compat_mode_unsupported".into()));
    }
    Ok(())
}

pub(crate) fn mods_dir(versions_root: &Path, name: &str, create: bool) -> Result<PathBuf, KernelError> {
    let version_dir = resolve_version_dir(versions_root, name)?;
    ensure_mod_management_allowed(&version_dir)?;
    if !version_dir.is_dir() {
        return Err(KernelError::InvalidArgument(format!("版本 `{name}` 不存在")));
    }
    let dir = mods_dir_at(&version_dir);
    if create {
        std::fs::create_dir_all(&dir)?;
    }
    Ok(dir)
}

#[cfg(test)]
#[test]
fn bound_mod_management_rejected_without_creating_private_mods(){let root=std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());std::fs::create_dir_all(&root).unwrap();std::fs::write(root.join("copper-external-binding.json"),b"{}").unwrap();assert!(ensure_mod_management_allowed(&root).unwrap_err().to_string().contains("compat_mode_unsupported"));assert!(!root.join(MODS_DIR).exists());std::fs::remove_dir_all(root).unwrap();}
