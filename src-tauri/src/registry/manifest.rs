//! 附加模块包内 `module.json` 的反序列化与校验（内核侧契约）。
//!
//! 附加模块以 `.cglm`（zip 容器）分发，容器根含一份 `module.json`。本文件是
//! 该清单在内核侧的 Rust 表达，字段与模板仓库 `CopperModles/module.schema.json`
//! 逐字对齐（snake_case，不改名）：清单是跨仓库契约，改名只会制造第二套命名。
//!
//! 分工：本文件只负责「读得出来 + 语义合规」；是否装载由
//! [`crate::registry::loader`] 决策；部署使用 [`crate::registry::helper_backend`]，
//! 新原生模块的运行由 [`crate::registry::native_backend`] 管理。
//!
//! 与 `registry/modules.rs` 的关系：模块 **id** 形态（两段式 `author.module`）
//! 复用同一套校验（[`crate::registry::modules::is_valid_module_id`]），避免两处
//! 判定漂移导致「清单合法但目录名被拒」这类不一致。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::KernelError;
use crate::registry::modules::is_valid_module_id;
use crate::services::registry::model;

/// 清单格式版本 v1：`runtime` 之前的基础形态。
pub const SCHEMA_VERSION_V1: &str = "1";

/// 清单格式版本 v2：保留旧版 DLL 模块支持。
pub const SCHEMA_VERSION_V2: &str = "2";
/// 清单格式版本 v3：仅前端模块。
pub const SCHEMA_VERSION_V3: &str = "3";
/// 清单格式版本 v4：前端 SDK 与由宿主管理的原生子进程。
pub const SCHEMA_VERSION_V4: &str = "4";
/// 清单格式版本 v5：可终止 Worker 与独立 Android 后端服务。
pub const SCHEMA_VERSION_V5: &str = "5";
pub const SUPPORTED_SCHEMA_VERSIONS: &[&str] = &[
    SCHEMA_VERSION_V1, SCHEMA_VERSION_V2, SCHEMA_VERSION_V3, SCHEMA_VERSION_V4, SCHEMA_VERSION_V5,
];

pub const NATIVE_IPC_VERSION_V1: u32 = 1;
/// First native-capable core. Keep fixed when the core advances to newer versions.
pub const NATIVE_MIN_LAUNCHER: &str = "0.0.6";
/// First core that can host an in-process Android native backend. A manifest that
/// declares an `android-arm64` entrypoint must not claim compatibility with an
/// older core, because those cores reject the declaration outright.
pub const NATIVE_ANDROID_MIN_LAUNCHER: &str = "0.0.9";
/// The only in-process (dlopen) ABI a module may declare. It is versioned apart
/// from `ipc_version`: the frame protocol is shared with desktop child processes,
/// while this ABI describes the function table the host hands to the library.
pub const NATIVE_INPROCESS_ABI_V1: u32 = 1;
pub const NATIVE_CAPABILITIES: &[&str] = &[
    "filesystem:select",
    "browser:open",
    "credentials:manage",
    "game:inject",
    super::native_grants::ANDROID_VPN,
    "network:tls",
    super::native_grants::ANDROID_MICROPHONE,
    copper_native_module_protocol::core_services::SETTINGS_READ,
    copper_native_module_protocol::core_services::SETTINGS_WRITE,
    copper_native_module_protocol::core_services::LOCALE_READ,
    copper_native_module_protocol::core_services::LOCALE_WRITE,
    copper_native_module_protocol::core_services::NETWORK,
    copper_native_module_protocol::core_services::OBSERVE,
    copper_native_module_protocol::core_services::LOG_CAPABILITY,
    copper_native_module_protocol::core_services::NOTICE_CAPABILITY,
    copper_native_module_protocol::providers::CALL_CAPABILITY,
    copper_native_module_protocol::downloads::READ_CAPABILITY,
    copper_native_module_protocol::downloads::SUBMIT_CAPABILITY,
    copper_native_module_protocol::downloads::SUBMIT_NETWORK_CAPABILITY,
    copper_native_module_protocol::downloads::CONTROL_CAPABILITY,
    copper_native_module_protocol::downloads::INSTALL_CONTENT_CAPABILITY,
    copper_native_module_protocol::downloads::RESTORE_BACKUP,
    copper_native_module_protocol::instance_source::CAPABILITY,
    copper_native_module_protocol::instance_source::SELECT_CAPABILITY,
    copper_native_module_protocol::instance_source::GAME_LAUNCH_CAPABILITY,
    copper_native_module_protocol::instance_source::GAME_STATUS,
    copper_native_module_protocol::instance_source::GAME_STOP,
    copper_native_module_protocol::instance_source::WORLDS_EXPORT,
    copper_native_module_protocol::instance_source::BACKUP_EXPORT,
    copper_native_module_protocol::instance_source::RECORDS_READ_CAPABILITY,
    copper_native_module_protocol::instance_source::RECORDS_WRITE_CAPABILITY,
    copper_native_module_protocol::instance_source::LOCATION_PATH_CAPABILITY,
    copper_native_module_protocol::instance_source::LOCATION_READ_CAPABILITY,
    copper_native_module_protocol::instance_source::INSTANCE_TREE_READ,
    super::theme_host::THEME_READ_CAPABILITY,
    super::workshop_host::OPEN_PROJECT_CAPABILITY,
    super::workshop_host::ACCOUNT_DISPLAY_CAPABILITY,
];
const MAX_NATIVE_METHODS: usize = 256;
const MAX_NATIVE_ENTRYPOINT_LEN: usize = 240;
pub const API_VERSION_V1: u32 = 1;
pub const API_VERSION_V2: u32 = 2;
pub const SUPPORTED_API_VERSIONS: &[u32] = &[API_VERSION_V1, API_VERSION_V2];
pub const FRONTEND_SDK_VERSION_V1: u32 = 1;
pub const FRONTEND_SDK_VERSION_V2: u32 = 2;
pub const FRONTEND_SDK_VERSION_IN_WINDOW: u32 = 3;
pub const WASM_EXTENSION_IPC_VERSION: u32 = 2;
pub const WASM_EXTENSION_ABI: u32 = 1;
/// Extension points an installed frontend SDK module may claim.
pub const EXTENSION_GAME_VERSION_SOURCE: &str = "game.version-source";
pub const EXTENSION_POINTS: &[&str] = &[EXTENSION_GAME_VERSION_SOURCE];
pub const NODE_BACKEND_REMOVED: &str = "node_backend_removed";
pub const NODE_MIGRATION_MESSAGE: &str =
    "此模块使用已移除的 Node 后端。请安装基于前端 SDK 的新版；现有模块及其数据已保留。";

/// 事件模式 / 意图名的最大长度（点分段名的总长）。
///
/// 有界是必要的：这些名字会进事件名、命令名与日志，超长名字没有任何合法用途。
const MAX_DOTTED_NAME_LEN: usize = 128;

/// `platforms` 权威枚举（与 cgl-libs / 模板 schema 逐字一致）。
pub const SUPPORTED_PLATFORMS: &[&str] = &[
    "windows-x86_64",
    "windows-aarch64",
    "android-arm64",
    "linux-x86_64",
];

// Share the fields between the public view and the wire view while preserving the
// DLL-facing Rust field. Both backend kinds use the same JSON key.
macro_rules! module_manifest {
    ($($(#[$meta:meta])* $vis:vis $name:ident: $ty:ty,)*) => {
        /// 模块清单（`module.json` 的唯一内核侧表达）。
        #[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
        #[serde(from = "ModuleManifestWire", into = "ModuleManifestWire")]
        pub struct ModuleManifest {
            $($vis $name: $ty,)*
            /// DLL backend for v1/v2. Use native_backend() for v4.
            pub backend: Option<BackendSpec>,
            native: Option<NativeBackendManifest>,
        }

        #[derive(Serialize, Deserialize)]
        struct ModuleManifestWire {
            $($(#[$meta])* $name: $ty,)*
            #[serde(default, deserialize_with = "present_field", skip_serializing_if = "Option::is_none")]
            backend: Option<BackendWire>,
        }

        impl From<ModuleManifest> for ModuleManifestWire {
            fn from(manifest: ModuleManifest) -> Self {
                let backend = manifest.native.map(BackendWire::Native).or_else(|| manifest.backend.map(BackendWire::Dll));
                Self { $($name: manifest.$name,)* backend }
            }
        }

        impl From<ModuleManifestWire> for ModuleManifest {
            fn from(wire: ModuleManifestWire) -> Self {
                let (backend, native) = match wire.backend {
                    Some(BackendWire::Dll(spec)) => (Some(spec), None),
                    Some(BackendWire::Native(spec)) => (None, Some(spec)),
                    None => (None, None),
                };
                Self { $($name: wire.$name,)* backend, native }
            }
        }
    }
}

module_manifest! {
    pub schema_version: String,
    /// 全局唯一模块标识（两段式 `author.module`）。
    pub id: String,
    /// i18n 命名空间（单段）。语言包与 `t()` 键一律用它，**不用 `id`**。
    pub i18n_namespace: String,
    pub display_name: String,
    pub description: String,
    /// 本地化覆盖：`locale -> { display_name, description }`。
    #[serde(default)]
    pub i18n: BTreeMap<String, LocalizedText>,
    pub author: Author,
    /// SPDX 许可标识。
    pub license: String,
    /// 模块版本（semver）。
    pub version: String,
    /// 适配平台（权威枚举）。
    pub platforms: Vec<String>,
    /// 内核兼容区间。
    pub launcher: LauncherRange,
    /// 模块 API 版本。
    pub api_version: u32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub worker_capabilities: Vec<String>,
    pub frontend: FrontendSpec,
    #[serde(default, skip_serializing_if = "AddonContributions::is_empty")]
    pub contributions: AddonContributions,
    /// 只识别已退役的运行时声明，永不解释或启动其内容。
    #[serde(default, deserialize_with = "present_field", skip_serializing_if = "Option::is_none")]
    runtime: Option<serde_json::Value>,
    /// 权限声明（授权上界，可为空）。注意枚举取值见 [`declared_permissions`] 的说明。
    #[serde(default)]
    pub permissions: Vec<String>,
    /// 事件声明（**订阅与发布的各自上界**，可为空）。
    ///
    /// 宿主只按 `subscribe` 订阅、只放行 `publish` 里的事件名——运行期动态订阅 / 发布
    /// 会让模块绕过权限模型去订阅 `account.changed` 或冒充内核事件名对外发布，
    /// 因此不提供该入口。两个列表都为空表示既不收也不发（口径与 `permissions`
    /// 一致：声明即上界，空 = 不许）。
    #[serde(default)]
    pub events: EventDeclarations,
    /// 声明的意图处理器（**上界**，可为空）。
    ///
    /// 宿主在模块 `start` 成功后按本列表登记转发处理器；空数组表示不处理任何意图。
    /// 另外，插件**发起**意图请求需要 `permissions` 含 `intents:request`——声明处理器
    /// 与发起请求是两个方向，各有各的上界。
    #[serde(default)]
    pub intents: Vec<String>,
    /// 模块声明接管的扩展点；同一扩展点只允许一个已启用的模块接管。
    #[serde(default)]
    pub extensions: Vec<String>,
    /// 图标相对路径。
    #[serde(default)]
    pub icon: String,
    #[serde(default)]
    pub category: String,
    #[serde(default)]
    pub keywords: Vec<String>,
    #[serde(default)]
    pub homepage: Option<String>,
    #[serde(default)]
    pub donation: Option<String>,
    #[serde(default)]
    pub changelog: Option<String>,
}

/// 事件声明：订阅上界与发布上界。
///
/// 两个方向分开声明是必要的：能**收**某事件不代表能**发**它。合成一个列表会让
/// "订阅 download.status"顺带获得"以 download.status 名义发布"的权力，那等于
/// 允许模块冒充内核事件源。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct EventDeclarations {
    /// 订阅上界：支持 `*`、`<点分段名>.*` 与精确名。
    #[serde(default)]
    pub subscribe: Vec<String>,
    /// 发布上界：模块可发布的事件名（同样支持通配）。
    #[serde(default)]
    pub publish: Vec<String>,
}

impl EventDeclarations {
    /// 是否声明了任一方向（用于判定要不要授予 `events` 能力）。
    pub fn is_empty(&self) -> bool {
        self.subscribe.is_empty() && self.publish.is_empty()
    }
}

/// 单个 locale 的本地化文案。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LocalizedText {
    #[serde(default)]
    pub display_name: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
}

/// 作者信息。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Author {
    pub name: String,
    #[serde(default)]
    pub email: Option<String>,
    #[serde(default)]
    pub url: Option<String>,
}

/// 内核兼容区间。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LauncherRange {
    pub min: String,
    #[serde(default)]
    pub max: Option<String>,
}

/// 后端产物声明。
///
/// 清单字段名为 `crate`（Rust 关键字），故用 `#[serde(rename)]` 映射到
/// `crate_name`——`rename` 只改序列化名、不改标识符，不会与关键字冲突。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BackendSpec {
    #[serde(rename = "crate")]
    pub crate_name: String,
    /// 模块类型全路径（如 `copper_module_demo::DemoModule`）。
    pub entry: String,
    /// 打包时匹配后端产物的 glob。
    pub artifact_glob: String,
}

#[derive(Serialize, Deserialize)]
#[serde(untagged)]
enum BackendWire {
    Native(NativeBackendManifest),
    Dll(BackendSpec),
}

/// Backend declaration. The launcher, not the module, chooses a target.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NativeBackendManifest {
    kind: NativeKind,
    pub ipc_version: u32,
    /// Required by, and only by, an `android-arm64` entrypoint: Android backends
    /// run inside the host process, so the function table version must be pinned.
    #[serde(default, deserialize_with = "present_field", skip_serializing_if = "Option::is_none")]
    pub inprocess_abi: Option<u32>,
    #[serde(default, deserialize_with = "present_field", skip_serializing_if = "Option::is_none")]
    pub service_abi: Option<u32>,
    #[serde(default, deserialize_with = "present_field", skip_serializing_if = "Option::is_none")]
    pub wasm_abi: Option<u32>,
    entrypoints: NativeEntrypoints,
    pub methods: Vec<String>,
    #[serde(default)]
    pub capabilities: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
enum NativeKind {
    #[serde(rename = "native")]
    Native,
    #[serde(rename = "android-service")]
    AndroidService, // retained only for inspection and uninstall
    #[serde(rename = "wasm")]
    Wasm,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct NativeEntrypoints {
    #[serde(rename = "windows-x86_64", default, deserialize_with = "present_field", skip_serializing_if = "Option::is_none")]
    windows_x86_64: Option<String>,
    #[serde(rename = "windows-aarch64", default, deserialize_with = "present_field", skip_serializing_if = "Option::is_none")]
    windows_aarch64: Option<String>,
    #[serde(rename = "linux-x86_64", default, deserialize_with = "present_field", skip_serializing_if = "Option::is_none")]
    linux_x86_64: Option<String>,
    #[serde(rename = "android-arm64", default, deserialize_with = "present_field", skip_serializing_if = "Option::is_none")]
    android_arm64: Option<String>,
}

impl NativeBackendManifest {
    /// Exact ZIP member name for the current build target, if declared.
    pub fn entrypoint(&self) -> Option<&str> {
        self.entrypoint_for(model::Platform::current()?.as_str())
    }

    /// Exact ZIP member name and install-relative path for a named platform.
    pub fn entrypoint_for(&self, platform: &str) -> Option<&str> {
        match platform {
            "windows-x86_64" => self.entrypoints.windows_x86_64.as_deref(),
            "windows-aarch64" => self.entrypoints.windows_aarch64.as_deref(),
            "linux-x86_64" => self.entrypoints.linux_x86_64.as_deref(),
            "android-arm64" => self.entrypoints.android_arm64.as_deref(),
            _ => None,
        }
    }

    /// Whether this backend is hosted inside the launcher process rather than in
    /// a supervised child process.
    pub fn is_inprocess(&self, platform: &str) -> bool {
        self.kind == NativeKind::Native && platform == "android-arm64"
    }

    pub(crate) fn entrypoint_path(&self, platform: &str) -> Result<PathBuf, KernelError> {
        let raw = self.entrypoint_for(platform).ok_or_else(|| {
            KernelError::Module(format!("backend.entrypoints 缺少 {platform}"))
        })?;
        if raw.len() <= MAX_NATIVE_ENTRYPOINT_LEN && raw.starts_with("backend/") {
            if let Some(path) = portable_path(raw) {
                let filename = path.file_name().and_then(|name| name.to_str()).unwrap_or_default();
                let extension = path.extension().and_then(|ext| ext.to_str());
                let valid_extension = match platform {
                    _ if self.kind == NativeKind::Wasm => extension == Some("wasm") && !filename.starts_with('.'),
                    "windows-x86_64" | "windows-aarch64" => extension == Some("exe"),
                    "linux-x86_64" => {
                        !filename.starts_with('.') && matches!(extension, None | Some("elf"))
                    }
                    "android-arm64" => extension == Some("so") && !filename.starts_with('.'),
                    _ => false,
                };
                if valid_extension {
                    return Ok(path);
                }
            }
        }
        Err(KernelError::Module(format!(
            "backend.entrypoints.{platform} 必须是 backend/ 下的规范平台入口: {raw:?}"
        )))
    }

    fn validate(&self, platforms: &[String], launcher_min: &str, v5: bool) -> Result<(), KernelError> {
        if v5 {
            if self.kind != NativeKind::Wasm || self.service_abi.is_some() || self.ipc_version != WASM_EXTENSION_IPC_VERSION
                || self.wasm_abi != Some(WASM_EXTENSION_ABI) || self.inprocess_abi.is_some()
            {
                return Err(KernelError::Module("新版扩展后端须使用 wasm、IPC 2 与 WASM ABI 1，不允许 inprocess_abi".into()));
            }
        } else if self.wasm_abi.is_some() || self.kind != NativeKind::Native || self.ipc_version != NATIVE_IPC_VERSION_V1 || self.service_abi.is_some() {
            return Err(KernelError::Module("旧版原生 backend 必须使用 native、IPC 1，不允许 service_abi".into()));
        }
        for &platform in SUPPORTED_PLATFORMS {
            let declared = platforms.iter().any(|value| value == platform);
            if self.entrypoint_for(platform).is_some() != declared {
                return Err(KernelError::Module(format!("backend.entrypoints 与 platforms 不匹配: {platform}")));
            }
            if declared {
                self.entrypoint_path(platform)?;
            }
        }
        // The in-process ABI is not optional metadata: an Android library is
        // dlopen'ed into the launcher, so an unpinned function table would let a
        // manifest decide which host symbols it receives.
        let android = self.entrypoint_for("android-arm64").is_some();
        if android && !v5 {
            if self.inprocess_abi != Some(NATIVE_INPROCESS_ABI_V1) {
                return Err(KernelError::Module(format!(
                    "声明 android-arm64 原生后端时 backend.inprocess_abi 必须为 {NATIVE_INPROCESS_ABI_V1}"
                )));
            }
            if model::launcher_range_covers(launcher_min, NATIVE_ANDROID_MIN_LAUNCHER, None) != Some(true) {
                return Err(KernelError::Module(format!(
                    "声明 android-arm64 原生后端时 launcher.min 不得低于 {NATIVE_ANDROID_MIN_LAUNCHER}"
                )));
            }
        } else if self.inprocess_abi.is_some() {
            return Err(KernelError::Module("backend.inprocess_abi 只允许与 android-arm64 入口一起声明".into()));
        }
        if self.methods.is_empty() || self.methods.len() > MAX_NATIVE_METHODS {
            return Err(KernelError::Module(format!("backend.methods 必须声明 1 至 {MAX_NATIVE_METHODS} 项")));
        }
        for method in &self.methods {
            if !is_native_method(method) {
                return Err(KernelError::Module(format!("backend.methods 含非法方法名 {method:?}")));
            }
        }
        if let Some(duplicate) = first_duplicate(&self.methods) {
            return Err(KernelError::Module(format!("backend.methods 含重复方法名 {duplicate:?}")));
        }
        for capability in &self.capabilities {
            if !NATIVE_CAPABILITIES.contains(&capability.as_str()) {
                return Err(KernelError::Module(format!("backend.capabilities 含未知能力 {capability:?}")));
            }
        }
        if let Some(duplicate) = first_duplicate(&self.capabilities) {
            return Err(KernelError::Module(format!("backend.capabilities 含重复能力 {duplicate:?}")));
        }
        Ok(())
    }
}

fn is_native_method(name: &str) -> bool {
    !name.is_empty() && name.len() <= MAX_DOTTED_NAME_LEN && name.split('.').all(|segment| {
        !segment.is_empty() && segment.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
    })
}

fn portable_path(raw: &str) -> Option<PathBuf> {
    crate::registry::package::safe_relative_path(raw).filter(|_| {
        raw.split('/').all(|part| {
            !part.is_empty() && part != "." && part.bytes().all(|b| {
                b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_')
            })
        })
    })
}

/// 前端产物声明。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FrontendSpec {
    pub dist: String,
    pub register: String,
    #[serde(default, deserialize_with = "present_field", skip_serializing_if = "Option::is_none")]
    pub sdk_version: Option<u32>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AddonContributions {
    #[serde(default)]
    pub routes: Vec<AddonRoute>,
    #[serde(default)]
    pub widgets: Vec<AddonWidget>,
    #[serde(default)]
    pub ui_contract: Option<u32>,
    #[serde(default)]
    pub views: BTreeMap<String, AddonView>,
    #[serde(default)]
    pub settings: Vec<AddonWidget>,
    #[serde(default)]
    pub commands: Vec<AddonCommand>,
    #[serde(default)]
    pub actions: Vec<AddonAction>,
    #[serde(default)]
    pub titles: BTreeMap<String, BTreeMap<String, String>>,
    #[serde(default)]
    pub version_source: Option<String>,
    #[serde(default)]
    pub hooks: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AddonView {
    pub renderer: String,
    #[serde(default)]
    pub entry: Option<String>,
    #[serde(default)]
    pub commands: Vec<String>,
    #[serde(default)]
    pub topics: Vec<String>,
    #[serde(default)]
    pub requires: Vec<String>,
    #[serde(default)]
    pub optional: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AddonCommand {
    pub id: String,
    pub title_key: String,
    #[serde(default)]
    pub dangerous: bool,
    #[serde(default)]
    pub allow_suspended: bool,
    #[serde(default)]
    pub input: Option<BTreeMap<String, String>>,
    #[serde(default)]
    pub output: Option<BTreeMap<String, String>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AddonAction {
    pub slot: String,
    pub command: String,
    #[serde(default)]
    pub route: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AddonRoute {
    pub id: String,
    pub path: String,
    pub title_key: String,
    #[serde(default)]
    pub view: Option<String>,
    #[serde(default)]
    pub fallback_view: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AddonWidget {
    pub id: String,
    pub title_key: String,
    #[serde(default)]
    pub view: Option<String>,
}

impl AddonContributions {
    fn is_empty(&self) -> bool { self == &Self::default() }

    fn validate(&self, addon_id: &str) -> Result<(), KernelError> {
        let mut routes = std::collections::HashSet::new();
        let mut paths = std::collections::HashSet::new();
        let mut widgets = std::collections::HashSet::new();
        let segment = |s: &str| !s.is_empty() && s.len() <= 64 && s.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
        let key = |s: &str| s.len() <= 128 && s.split('.').all(segment);
        let bad = || KernelError::Module("扩展视图、命令、插槽或回退声明不合法".into());
        let advanced = !self.hooks.is_empty() || self.version_source.is_some() || !self.views.is_empty() || !self.commands.is_empty() || !self.settings.is_empty()
            || !self.actions.is_empty() || !self.titles.is_empty() || self.routes.iter().any(|r| r.view.is_some() || r.fallback_view.is_some())
            || self.widgets.iter().any(|w| w.view.is_some());
        if !matches!(self.ui_contract, None | Some(2)) || (advanced && self.ui_contract != Some(2)) { return Err(bad()); }
        if self.ui_contract == Some(2) {
            let mut commands = std::collections::HashSet::new();
            let mut settings = std::collections::HashSet::new();
            let mut slots = std::collections::HashSet::new();
            let host = |id: &str| self.views.get(id).is_some_and(|v| v.renderer == "host");
            if self.views.len() > 48 || self.settings.len() > 16 || self.commands.len() > 128 || self.actions.len() > 128
                || self.commands.iter().any(|c| !segment(&c.id) || !key(&c.title_key) || (c.dangerous && c.allow_suspended) || !commands.insert(c.id.as_str()))
                || self.titles.len() > 32 || self.titles.iter().any(|(locale, pack)| locale.len() > 48 || pack.len() > 256
                    || pack.iter().any(|(k, text)| !key(k) || text.is_empty() || text.len() > 512)) { return Err(bad()); }
            for command in &self.commands {
                for shape in [&command.input, &command.output].into_iter().flatten() {
                    if shape.len() > 32 || shape.iter().any(|(field, ty)| {
                        field.is_empty() || field.len() > 64 || matches!(field.as_str(), "__proto__" | "prototype" | "constructor")
                            || !field.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
                            || !matches!(ty.strip_suffix('?').unwrap_or(ty), "string" | "integer" | "boolean" | "number" | "object" | "array" | "null")
                    }) { return Err(bad()); }
                }
            }
            if self.version_source.as_ref().is_some_and(|id| !self.commands.iter().any(|cmd| cmd.id == *id && !cmd.dangerous)) { return Err(bad()); }
            for (topic, command) in &self.hooks {
                if !matches!(topic.as_str(), "game.before-launch" | "game.launch-accepted" | "game.launch-failed" | "game.exited")
                    || !self.commands.iter().any(|cmd| cmd.id == *command && !cmd.dangerous) { return Err(bad()); }
            }
            for (id, view) in &self.views {
                if !segment(id) || view.commands.len() > 128 || view.topics.len() > 64 || view.requires.len() > 32
                    || view.commands.iter().any(|c| !commands.contains(c.as_str())) || view.topics.iter().any(|t| !key(t))
                    || view.optional.len() > 32 || first_duplicate(&view.optional).is_some()
                    || view.optional.iter().any(|c| !is_native_method(c) || view.requires.contains(c))
                    || view.requires.iter().any(|c| !is_native_method(c)) || first_duplicate(&view.commands).is_some()
                    || first_duplicate(&view.topics).is_some() || first_duplicate(&view.requires).is_some() { return Err(bad()); }
                match (view.renderer.as_str(), view.entry.as_deref()) {
                    ("host", None) => (),
                    ("custom", Some(path)) if path.starts_with("views/") && path.ends_with(".html")
                        && path.len() <= 220 && portable_path(path).is_some() => (),
                    _ => return Err(bad()),
                }
            }
            for route in &self.routes {
                let view = route.view.as_ref().and_then(|id| self.views.get(id)).ok_or_else(bad)?;
                if route.fallback_view.as_ref().is_some_and(|id| view.renderer != "custom" || !host(id)) { return Err(bad()); }
            }
            if self.widgets.iter().chain(&self.settings).any(|w| !w.view.as_deref().is_some_and(host))
                || self.settings.iter().any(|s| !segment(&s.id) || !key(&s.title_key) || !settings.insert(&s.id)) { return Err(bad()); }
            for action in &self.actions {
                if !commands.contains(action.command.as_str()) || !slots.insert((&action.slot, &action.route, &action.command))
                    || !matches!(action.slot.as_str(), "route.toolbar" | "route.menu" | "status" | "palette" | "context")
                    || action.slot.starts_with("route.") != action.route.is_some()
                    || action.route.as_ref().is_some_and(|id| !self.routes.iter().any(|r| r.id == *id)) { return Err(bad()); }
            }
        }
        let namespace = format!("/modules/{addon_id}");
        let prefix = format!("{namespace}/");
        if self.routes.len() > 16 || self.widgets.len() > 16
            || self.routes.iter().any(|r| !segment(&r.id) || !key(&r.title_key)
                || (r.path != namespace && !r.path.strip_prefix(&prefix).is_some_and(|p| p.split('/').all(segment)))
                || !routes.insert(&r.id) || !paths.insert(&r.path))
            || self.widgets.iter().any(|w| !segment(&w.id) || !key(&w.title_key) || !widgets.insert(&w.id))
        {
            return Err(KernelError::Module("新版扩展的声明式路由或组件格式不合法".into()));
        }
        Ok(())
    }
}

// Missing fields use None. Explicit null is rejected by typed fields and is
// still considered present by the retired runtime marker.
fn present_field<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    T::deserialize(deserializer).map(Some)
}

impl BackendSpec {
    /// 产物文件名主干（去掉文件名中最后一个扩展名）。
    ///
    /// 用于在当前平台上定位动态库：清单的 `artifact_glob` 通常声明 Windows 的
    /// `.dll`，而同一份源码在 Linux/macOS 上产出 `.so`/`.dylib`。按**主干**而不是
    /// 完整文件名匹配，才能跨平台命中同一模块的产物。
    pub fn artifact_stem(&self) -> Option<String> {
        let base = self
            .artifact_glob
            .rsplit(['/', '\\'])
            .next()
            .unwrap_or(self.artifact_glob.as_str());
        let stem = base.rsplit_once('.').map(|(s, _)| s).unwrap_or(base);
        if stem.is_empty() {
            None
        } else {
            Some(stem.to_string())
        }
    }
}

impl ModuleManifest {
    pub fn is_frontend_only(&self) -> bool {
        self.uses_frontend_sdk() && !self.is_native()
    }

    pub fn is_v4(&self) -> bool {
        self.schema_version == SCHEMA_VERSION_V4
    }

    pub fn is_v5(&self) -> bool {
        self.schema_version == SCHEMA_VERSION_V5
    }

    pub(crate) fn requires_strict_package(&self) -> bool {
        self.is_v4() || self.is_v5()
    }

    pub fn is_native(&self) -> bool {
        self.native_backend().is_some()
    }

    pub fn uses_frontend_sdk(&self) -> bool {
        self.schema_version == SCHEMA_VERSION_V3 || self.requires_strict_package()
    }

    pub fn native_backend(&self) -> Option<&NativeBackendManifest> {
        self.native.as_ref().filter(|_| self.requires_strict_package())
    }

    pub fn is_retired_node(&self) -> bool {
        self.schema_version == SCHEMA_VERSION_V2
            && self.runtime.as_ref().and_then(|v| v.get("kind")).and_then(serde_json::Value::as_str) == Some("node")
    }

    /// The packed entry is a URL-safe path relative to frontend/.
    pub fn frontend_entry(&self) -> Result<PathBuf, KernelError> {
        let raw = &self.frontend.register;
        let relative = portable_path(raw).filter(|path| {
            matches!(path.extension().and_then(|extension| extension.to_str()), Some("js" | "mjs"))
        });
        relative.ok_or_else(|| KernelError::Module(format!(
            "frontend.register 必须是前端目录内的 JavaScript 相对路径，实际为 {raw:?}"
        )))
    }

    pub fn validate_frontend_files(&self, dir: &Path) -> Result<(), KernelError> {
        let entry = self.frontend_entry()?;
        crate::registry::frontend::resolve_asset(dir, &entry).ok_or_else(|| {
            KernelError::Module(format!("缺少模块前端入口或路径越界: {}", entry.display()))
        })?;
        for entry in self.contributions.views.values().filter_map(|view| view.entry.as_deref()) {
            let path = crate::registry::frontend::resolve_asset(dir, Path::new(entry))
                .ok_or_else(|| KernelError::Module(format!("自绘入口缺失或越界: {entry}")))?;
            let bytes = super::native_install::read_bounded(&path, 4 * 1024 * 1024)?;
            if bytes.is_empty() || std::str::from_utf8(&bytes).is_err() {
                return Err(KernelError::Module(format!("自绘文档不是有效 UTF-8: {entry}")));
            }
        }
        if self.is_frontend_only() {
            for name in ["backend", "runtime"] {
                if std::fs::symlink_metadata(dir.join(name)).is_ok() {
                    return Err(KernelError::Module(format!("纯前端模块不能包含 {name}/ 目录或文件")));
                }
            }
        }
        Ok(())
    }

    /// 解析清单字节（不做语义校验）。
    pub fn parse(raw: &[u8]) -> Result<Self, KernelError> {
        serde_json::from_slice(raw).map_err(|e| {
            KernelError::Module(format!(
                "模块清单解析失败（第 {} 行第 {} 列）: {e}",
                e.line(),
                e.column()
            ))
        })
    }

    /// 解析并校验。
    pub fn parse_and_validate(raw: &[u8]) -> Result<Self, KernelError> {
        let manifest = Self::parse(raw)?;
        manifest.validate()?;
        Ok(manifest)
    }

    /// 语义校验：枚举、区间、跨字段一致性。
    ///
    /// 每条规则都给出「字段 + 实际值 + 期望」，因为模块作者拿到的是启动日志里的
    /// 一行文本，说不出「哪个字段、错在哪」就等于没报错。
    pub fn validate(&self) -> Result<(), KernelError> {
        if self.is_retired_node() {
            return Err(KernelError::Module(NODE_MIGRATION_MESSAGE.into()));
        }
        if self.runtime.as_ref().is_some_and(|runtime| self.uses_frontend_sdk() || !runtime.is_null()) {
            return Err(KernelError::Module("模块清单不能声明 runtime".into()));
        }
        if !SUPPORTED_SCHEMA_VERSIONS.contains(&self.schema_version.as_str()) {
            return Err(KernelError::Module(format!(
                "schema_version 必须为 {}，实际为 `{}`",
                SUPPORTED_SCHEMA_VERSIONS
                    .iter()
                    .map(|version| format!("`{version}`"))
                    .collect::<Vec<_>>()
                    .join(" 或 "),
                self.schema_version
            )));
        }

        // id 形态与注册表目录名共用同一套校验：两处判定必须一致，
        // 否则会出现「清单合法但 resolve_module_dir 拒绝」的矛盾。
        if !is_valid_module_id(&self.id) {
            return Err(KernelError::Module(format!(
                "id `{}` 不合规：必须是两段式 `author.module`，两段均只含小写字母、数字与连字符",
                self.id
            )));
        }

        if !is_i18n_namespace(&self.i18n_namespace) {
            return Err(KernelError::Module(format!(
                "i18n_namespace `{}` 不合规：必须是单段、以字母开头、仅含小写字母/数字/连字符、长度 3~32 且不含点号",
                self.i18n_namespace
            )));
        }

        // id 第二段必须等于命名空间：一旦漂移，前端拼键与后端注册会指向两个
        // 命名空间，表现为文案整体回退键名（历史同类 bug 的高发点）。
        if let Some((_, tail)) = self.id.rsplit_once('.') {
            if tail != self.i18n_namespace {
                return Err(KernelError::Module(format!(
                    "id 的第二段（`{tail}`）必须与 i18n_namespace（`{}`）一致",
                    self.i18n_namespace
                )));
            }
        }

        if self.display_name.trim().is_empty() {
            return Err(KernelError::Module("display_name 不能为空".into()));
        }

        // 版本必须是可解析 semver：装载器的「更高版本胜出」与区域区间判定都依赖它。
        if semver::Version::parse(&self.version).is_err() {
            return Err(KernelError::Module(format!(
                "version `{}` 不是 MAJOR.MINOR.PATCH 形式的 semver",
                self.version
            )));
        }

        if !SUPPORTED_API_VERSIONS.contains(&self.api_version) {
            return Err(KernelError::Module(format!(
                "api_version 必须为 {}，实际为 {}",
                SUPPORTED_API_VERSIONS
                    .iter()
                    .map(u32::to_string)
                    .collect::<Vec<_>>()
                    .join(" 或 "),
                self.api_version
            )));
        }

        if self.platforms.is_empty() {
            return Err(KernelError::Module("platforms 不能为空".into()));
        }
        for platform in &self.platforms {
            if !SUPPORTED_PLATFORMS.contains(&platform.as_str()) {
                return Err(KernelError::Module(format!(
                    "platforms 含未知取值 `{platform}`，合法取值：{}",
                    SUPPORTED_PLATFORMS.join(" / ")
                )));
            }
        }

        if self.is_v5() && self.platforms.iter().any(|p| !matches!(p.as_str(), "android-arm64" | "windows-x86_64" | "windows-aarch64")) {
            return Err(KernelError::Module("新版扩展仅支持 Windows x64、ARM64 和 Android ARM64".into()));
        }
        if !self.worker_capabilities.is_empty() && (!self.is_v5() || self.worker_capabilities.len() > 64 || first_duplicate(&self.worker_capabilities).is_some()
            || self.worker_capabilities.iter().any(|c| !NATIVE_CAPABILITIES.contains(&c.as_str()) || c == "game:inject")) {
            return Err(KernelError::Module("worker_capabilities 包含重复、未知或不允许的能力".into()));
        }
        if self.is_v5() {
            self.contributions.validate(&self.id)?;
            if self.frontend.sdk_version == Some(FRONTEND_SDK_VERSION_IN_WINDOW)
                && (self.contributions.ui_contract.is_some() || (self.contributions.routes.is_empty() && self.contributions.widgets.is_empty()))
            {
                return Err(KernelError::Module("同窗 SDK 只接受普通路由和首页组件声明，且至少声明一项".into()));
            }
            if !self.contributions.hooks.is_empty() && !self.worker_capabilities.iter().any(|c| c == "events.observe") && !self.native_backend().is_some_and(|b| b.capabilities.iter().any(|cap| cap == "events.observe")) {
                return Err(KernelError::Module("游戏生命周期钩子需要 events.observe".into()));
            }
            if !self.permissions.is_empty() || !self.events.subscribe.is_empty() || !self.events.publish.is_empty()
                || !self.intents.is_empty() || !self.extensions.is_empty()
            {
                return Err(KernelError::Module("新版扩展不接受旧版权限、事件、意图或扩展点".into()));
            }
        } else if !self.contributions.is_empty() {
            return Err(KernelError::Module("旧版扩展不能声明新版 contributions".into()));
        }
        if self.native.is_some() && !self.requires_strict_package() {
            return Err(KernelError::Module("原生 backend 只允许在 schema_version 4 或 5 中声明".into()));
        }
        if self.uses_frontend_sdk() {
            let (api, sdk) = if self.is_v5() {
                (API_VERSION_V2, FRONTEND_SDK_VERSION_V2)
            } else {
                (API_VERSION_V1, FRONTEND_SDK_VERSION_V1)
            };
            if self.api_version != api {
                return Err(KernelError::Module(format!("schema_version {} 的 api_version 必须为 {api}", self.schema_version)));
            }
            if self.backend.is_some() {
                return Err(KernelError::Module(format!("schema_version {} 不能声明 DLL backend", self.schema_version)));
            }
            if self.frontend.sdk_version != Some(sdk)
                && !(self.is_v5() && self.frontend.sdk_version == Some(FRONTEND_SDK_VERSION_IN_WINDOW))
            {
                return Err(KernelError::Module(format!("schema_version {} 的 frontend.sdk_version 必须为 {sdk}", self.schema_version)));
            }
            if self.frontend.dist.trim().is_empty() {
                return Err(KernelError::Module("frontend.dist 不能为空".into()));
            }
            self.frontend_entry()?;
            if self.requires_strict_package() {
                if let Some(duplicate) = first_duplicate(&self.platforms) {
                    return Err(KernelError::Module(format!("platforms 含重复平台 {duplicate:?}")));
                }
                if let Some(backend) = self.native_backend() {
                    backend.validate(&self.platforms, &self.launcher.min, self.is_v5())?;
                }
                if semver::Version::parse(&self.launcher.min).is_err()
                    || self.launcher.max.as_ref().is_some_and(|max| semver::Version::parse(max).is_err())
                    || !model::is_valid_launcher_range(&self.launcher.min, self.launcher.max.as_deref())
                    || model::launcher_range_covers(&self.launcher.min, NATIVE_MIN_LAUNCHER, None) != Some(true)
                {
                    return Err(KernelError::Module(format!("schema_version {} 的 launcher 兼容区间无效，min 不得低于 {NATIVE_MIN_LAUNCHER}", self.schema_version)));
                }
            }
        } else {
            let backend = self.backend.as_ref().ok_or_else(|| {
                KernelError::Module("旧版 DLL 模块清单必须声明 backend".into())
            })?;
            if backend.crate_name.trim().is_empty() || backend.entry.trim().is_empty() {
                return Err(KernelError::Module("backend.crate 与 backend.entry 不能为空".into()));
            }
            if self.frontend.sdk_version.is_some() {
                return Err(KernelError::Module("旧版 DLL 模块清单不能声明 frontend.sdk_version".into()));
            }
        }

        // 事件模式 / 意图名的形态在装载期就判定：宿主会把这些字符串拼进事件名与
        // 插件命令名（`event.<名>` / `intent.<名>`），形态失控等于让清单决定命令空间。
        // 订阅与发布两个方向分别校验：同一个模式出现在哪一侧，权限含义完全不同。
        for (label, patterns, allow_all) in [
            ("events.subscribe", &self.events.subscribe, true),
            ("events.publish", &self.events.publish, false),
        ] {
            for pattern in patterns {
                // 发布上界**不容许裸 `*`**：那等于允许模块以任意名字发布，包括冒充内核
                // 事件名——而内核事件会被桥接到前端监听器，冒充会直接污染界面状态。
                // `<自己的域名>.*` 属自证域名，风险可接受，故只禁裸通配。
                if !is_event_pattern(pattern) || (!allow_all && pattern == "*") {
                    return Err(KernelError::Module(format!(
                        "{label} 含非法事件模式 `{pattern}`：只允许 `*`（仅订阅侧）、\
                         `<点分段名>.*` 或 `<点分段名>`，且每段只含小写字母、数字与连字符\
                         （总长 ≤ {MAX_DOTTED_NAME_LEN}）"
                    )));
                }
            }
            if let Some(duplicate) = first_duplicate(patterns) {
                return Err(KernelError::Module(format!(
                    "{label} 含重复模式 `{duplicate}`"
                )));
            }
        }
        for intent in &self.intents {
            if !is_dotted_name(intent) {
                return Err(KernelError::Module(format!(
                    "intents 含非法意图名 `{intent}`：必须是由点分隔的小写字母/数字/连字符 \
                     分段名（总长 ≤ {MAX_DOTTED_NAME_LEN}），且不允许通配"
                )));
            }
        }
        if let Some(duplicate) = first_duplicate(&self.intents) {
            return Err(KernelError::Module(format!(
                "intents 含重复意图名 `{duplicate}`"
            )));
        }
        if !self.extensions.is_empty() && !self.uses_frontend_sdk() {
            return Err(KernelError::Module("extensions 只允许前端 SDK 模块声明".into()));
        }
        for point in &self.extensions {
            if !EXTENSION_POINTS.contains(&point.as_str()) {
                return Err(KernelError::Module(format!(
                    "extensions 含未知扩展点 `{point}`，合法取值：{}",
                    EXTENSION_POINTS.join(" / ")
                )));
            }
        }
        if let Some(duplicate) = first_duplicate(&self.extensions) {
            return Err(KernelError::Module(format!(
                "extensions 含重复扩展点 `{duplicate}`"
            )));
        }

        Ok(())
    }

    /// 清单是否声明支持当前运行平台。
    pub fn supports_current_platform(&self) -> bool {
        match model::Platform::current() {
            Some(current) => {
                let current = current.as_str();
                self.platforms.iter().any(|p| p == current)
            }
            // 平台无法识别时不据此拒绝（交由动态库加载阶段的扩展名匹配兜底）。
            None => !self.requires_strict_package(),
        }
    }

    /// 当前内核版本是否落在清单声明的兼容区间内。
    pub fn accepts_launcher(&self, launcher_version: &str) -> bool {
        model::launcher_range_covers(
            launcher_version,
            &self.launcher.min,
            self.launcher.max.as_deref(),
        )
        .unwrap_or(false)
    }
}

/// 事件模式：`*`、`<点分段名>.*`，或 `<点分段名>` 本身。
fn is_event_pattern(pattern: &str) -> bool {
    if pattern == "*" {
        return true;
    }
    is_dotted_name(pattern.strip_suffix(".*").unwrap_or(pattern))
}

/// 点分段名：由 `.` 分隔的若干段，每段非空且只含小写字母 / 数字 / 连字符。
///
/// 不允许通配：本函数用于意图名与事件模式的主体部分。`*` 不是合法字符，因此
/// `a.*.*`、`*.download` 这类"通配出现在段里"的形态会被如实拒绝。
fn is_dotted_name(name: &str) -> bool {
    if name.is_empty() || name.len() > MAX_DOTTED_NAME_LEN {
        return false;
    }
    name.split('.').all(|segment| {
        !segment.is_empty()
            && segment
                .bytes()
                .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
    })
}

/// 返回第一个重复出现的条目（没有则 `None`）。
fn first_duplicate(entries: &[String]) -> Option<&str> {
    let mut seen: std::collections::HashSet<&str> = std::collections::HashSet::new();
    for entry in entries {
        if !seen.insert(entry.as_str()) {
            return Some(entry.as_str());
        }
    }
    None
}

/// i18n 命名空间：单段、以字母开头、仅含小写字母/数字/连字符、长度 3~32。
fn is_i18n_namespace(ns: &str) -> bool {
    if ns.len() < 3 || ns.len() > 32 {
        return false;
    }
    if ns.contains('.') {
        return false;
    }
    let mut chars = ns.chars();
    match chars.next() {
        Some(c) if c.is_ascii_lowercase() => {}
        _ => return false,
    }
    ns.bytes()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 模板仓库的真实清单（与 CopperModles/module.json 同形）。
    const SAMPLE: &str = r#"{
      "schema_version": "1",
      "id": "copper-lamp.demo-tools",
      "i18n_namespace": "demo-tools",
      "display_name": "示例工具",
      "description": "示例模块",
      "author": { "name": "copper-lamp", "url": "https://github.com/copper-lamp" },
      "license": "MIT",
      "version": "0.1.0",
      "platforms": ["windows-x86_64", "android-arm64", "linux-x86_64"],
      "launcher": { "min": "0.1.0", "max": null },
      "api_version": 1,
      "backend": {
        "crate": "copper-module-demo",
        "entry": "copper_module_demo::DemoModule",
        "artifact_glob": "target/release/copper_module_demo.dll"
      },
      "frontend": { "dist": "frontend/dist", "register": "register.js" },
      "permissions": [],
      "icon": "assets/icon.svg",
      "category": "utility"
    }"#;

    #[test]
    fn sample_manifest_parses_and_validates() {
        let m = ModuleManifest::parse_and_validate(SAMPLE.as_bytes()).expect("模板清单必须合法");
        assert_eq!(m.id, "copper-lamp.demo-tools");
        assert_eq!(m.i18n_namespace, "demo-tools");
        assert_eq!(m.backend.as_ref().unwrap().crate_name, "copper-module-demo");
        // `crate` 关键字映射到 crate_name，且能回写同名。
        let round = serde_json::to_string(&m.backend).unwrap();
        assert!(round.contains("\"crate\":\"copper-module-demo\""), "got: {round}");
    }

    #[test]
    fn artifact_stem_is_platform_independent() {
        let spec = BackendSpec {
            crate_name: "c".into(),
            entry: "e".into(),
            artifact_glob: "target/release/copper_module_demo.dll".into(),
        };
        assert_eq!(spec.artifact_stem().as_deref(), Some("copper_module_demo"));

        // 反斜杠路径（Windows 风格）同样按主干解析。
        let win = BackendSpec {
            artifact_glob: "target\\release\\foo.so".into(),
            ..spec
        };
        assert_eq!(win.artifact_stem().as_deref(), Some("foo"));
    }

    #[test]
    fn validation_rejects_bad_fields() {
        let base: ModuleManifest = ModuleManifest::parse(SAMPLE.as_bytes()).unwrap();

        // schema_version 只接受受支持集合内的取值：未知版本必须拒绝（v2 本身已受支持）。
        let mut m = base.clone();
        m.schema_version = "5".into();
        assert!(m.validate().is_err(), "未知 schema_version 必须拒绝");

        let mut m = base.clone();
        m.id = "single".into();
        assert!(m.validate().is_err(), "单段 id 必须拒绝");

        let mut m = base.clone();
        m.i18n_namespace = "renamed".into();
        assert!(m.validate().is_err(), "命名空间与 id 第二段不一致必须拒绝");

        let mut m = base.clone();
        m.version = "1.0".into();
        assert!(m.validate().is_err(), "非三段 semver 必须拒绝");

        // api_version 同理：受支持的是 {1, 2}，未知值必须拒绝。
        let mut m = base.clone();
        m.api_version = 3;
        assert!(m.validate().is_err(), "未知 api_version 必须拒绝");

        // 不声明 runtime 时，v2 清单格式与 api_version 1 的组合仍合法（格式升版
        // 不等于强制模块升 API）。
        let mut m = base.clone();
        m.schema_version = SCHEMA_VERSION_V2.into();
        assert!(m.validate().is_ok(), "v2 格式 + api 1 必须合法");
        let mut m = base.clone();
        m.api_version = API_VERSION_V2;
        assert!(m.validate().is_ok(), "api 2 必须合法");

        let mut m = base.clone();
        m.platforms = vec!["windows-x64".into()];
        assert!(m.validate().is_err(), "未知平台必须拒绝");

        let mut m = base.clone();
        m.platforms = vec![];
        assert!(m.validate().is_err());

        let mut m = base.clone();
        m.backend.as_mut().unwrap().entry = "  ".into();
        assert!(m.validate().is_err());

        // 合法基准不得误判。
        assert!(base.validate().is_ok());
    }

    #[test]
    fn i18n_namespace_rules_are_explicit() {
        assert!(is_i18n_namespace("demo-tools"));
        assert!(is_i18n_namespace("abc"));
        assert!(!is_i18n_namespace("ab")); // 过短
        assert!(!is_i18n_namespace("Demo")); // 含大写
        assert!(!is_i18n_namespace("1demo")); // 数字开头
        assert!(!is_i18n_namespace("a.b")); // 含点号
        assert!(!is_i18n_namespace(&"a".repeat(33))); // 过长
    }

    #[test]
    fn platform_support_matches_current_target() {
        let base: ModuleManifest = ModuleManifest::parse(SAMPLE.as_bytes()).unwrap();
        // 样例声明了 windows-x86_64；当前平台是否命中取决于构建目标，
        // 这里只断言判定函数与 model::Platform::current() 口径一致。
        match model::Platform::current() {
            Some(p) => assert_eq!(base.supports_current_platform(), base.platforms.iter().any(|x| x == p.as_str())),
            None => assert!(base.supports_current_platform()),
        }
    }

    #[test]
    fn launcher_range_is_enforced() {
        let base: ModuleManifest = ModuleManifest::parse(SAMPLE.as_bytes()).unwrap();
        assert!(base.accepts_launcher("0.1.0"));
        assert!(base.accepts_launcher("9.9.9"));
        assert!(!base.accepts_launcher("0.0.1"));

        let mut bounded = base.clone();
        bounded.launcher.max = Some("0.5.0".into());
        assert!(bounded.accepts_launcher("0.4.0"));
        assert!(!bounded.accepts_launcher("0.6.0"));
    }

    #[test]
    fn events_and_intents_default_to_empty() {
        // 缺省即"什么都不收、什么都不发、什么都不处理"，与 permissions 的空数组口径一致。
        let m = ModuleManifest::parse(SAMPLE.as_bytes()).unwrap();
        assert!(m.events.is_empty());
        assert!(m.events.subscribe.is_empty());
        assert!(m.events.publish.is_empty());
        assert!(m.intents.is_empty());
        assert!(m.validate().is_ok());
    }

    #[test]
    fn event_patterns_and_intent_names_are_validated() {
        // 合法形态。
        assert!(is_event_pattern("*"));
        assert!(is_event_pattern("download.*"));
        assert!(is_event_pattern("download.created"));
        assert!(is_event_pattern("game-download.installed"));
        assert!(is_dotted_name("game.list"));
        assert!(is_dotted_name("a"));

        // 通配只允许整段出现：出现在段里会让"上界"失去意义。
        assert!(!is_event_pattern("*.download"));
        assert!(!is_event_pattern("a.*.*"));
        assert!(!is_event_pattern("Download.*"));
        assert!(!is_event_pattern("download..created"));
        assert!(!is_event_pattern(".download"));
        assert!(!is_event_pattern("download."));
        assert!(!is_event_pattern("download.*.created"));
        assert!(!is_event_pattern(""));
        assert!(!is_event_pattern(&format!("a.{}", "b".repeat(200))));
        // 意图名不允许通配（is_dotted_name 对 `*` 一律拒绝）。
        assert!(!is_dotted_name("game.*"));
    }

    #[test]
    fn manifest_rejects_malformed_events_and_intents() {
        let base: ModuleManifest = ModuleManifest::parse(SAMPLE.as_bytes()).unwrap();

        let mut m = base.clone();
        m.events.subscribe = vec!["download.*".into(), "*.created".into()];
        assert!(m.validate().is_err(), "段内通配必须拒绝");

        let mut m = base.clone();
        m.events.subscribe = vec!["download.created".into(), "download.created".into()];
        assert!(m.validate().is_err(), "重复模式必须拒绝");

        // 订阅侧允许裸 `*`，发布侧不允许：后者等于允许冒充任意事件名。
        let mut m = base.clone();
        m.events.subscribe = vec!["*".into()];
        assert!(m.validate().is_ok(), "订阅侧的通配是合法上界");

        let mut m = base.clone();
        m.events.publish = vec!["*".into()];
        assert!(m.validate().is_err(), "发布侧的裸通配必须拒绝");

        let mut m = base.clone();
        m.events.publish = vec!["game-download.*".into()];
        assert!(m.validate().is_ok(), "发布侧的自证域名前缀是合法上界");

        let mut m = base.clone();
        m.intents = vec!["Game.List".into()];
        assert!(m.validate().is_err(), "大写意图名必须拒绝");

        let mut m = base.clone();
        m.intents = vec!["game.list".into(), "game.list".into()];
        assert!(m.validate().is_err(), "重复意图名必须拒绝");
    }

    #[test]
    fn manifest_accepts_declared_events_and_intents() {
        let mut m: ModuleManifest = ModuleManifest::parse(SAMPLE.as_bytes()).unwrap();
        m.events.subscribe = vec!["download.*".into(), "version.installed".into()];
        m.events.publish = vec!["demo-tools.*".into()];
        m.intents = vec!["game.list".into()];

        m.validate().expect("合法的事件与意图声明必须通过校验");
        assert_eq!(m.events.subscribe.len(), 2);
        assert_eq!(m.events.publish.len(), 1);
        assert_eq!(m.intents.len(), 1);

        // 回写再解析：新字段必须能往返（模板 schema 与内核表达要能对齐）。
        let round = serde_json::to_vec(&m).unwrap();
        let parsed = ModuleManifest::parse_and_validate(&round).unwrap();
        assert_eq!(parsed.events, m.events);
        assert_eq!(parsed.intents, m.intents);
    }

    #[test]
    fn retired_node_is_detected_without_parsing_runtime_configuration() {
        let mut raw: serde_json::Value = serde_json::from_str(SAMPLE).unwrap();
        raw["schema_version"] = serde_json::json!("2");
        raw["api_version"] = serde_json::json!(2);
        raw["runtime"] = serde_json::json!({"kind": "node"});
        let raw = serde_json::to_vec(&raw).unwrap();
        assert!(ModuleManifest::parse(&raw).unwrap().is_retired_node());
        assert!(ModuleManifest::parse_and_validate(&raw).unwrap_err().friendly().contains(NODE_MIGRATION_MESSAGE));
    }

    #[test]
    fn worker_and_wasm_admission_are_independent() {
        use serde_json::json;
        let mut raw = v4_schema()["examples"][1].clone();
        raw["schema_version"] = json!("5"); raw["api_version"] = json!(2);
        raw["frontend"]["sdk_version"] = json!(2); raw["platforms"] = json!(["windows-x86_64", "android-arm64"]);
        let parse = |x: &serde_json::Value| ModuleManifest::parse_and_validate(&serde_json::to_vec(x).unwrap());
        assert!(parse(&raw).is_ok());
        raw["backend"] = json!({"kind":"wasm","ipc_version":2,"wasm_abi":1,"methods":["example.read"],
            "entrypoints":{"windows-x86_64":"backend/guest.wasm","android-arm64":"backend/guest.wasm"}});
        assert!(parse(&raw).is_ok());
        for path in ["backend/old.so", "backend/old.exe", "backend/../guest.wasm"] {
            let mut bad = raw.clone(); bad["backend"]["entrypoints"]["android-arm64"] = json!(path); assert!(parse(&bad).is_err());
        }
        raw["backend"]["kind"] = json!("android-service"); assert!(parse(&raw).is_err());
        raw.as_object_mut().unwrap().remove("backend");
        raw["contributions"] = json!({"ui_contract":2, "views":{"editor":{"renderer":"custom","entry":"views/editor.html"}},
            "widgets":[{"id":"card","title_key":"title","view":"editor"}]});
        assert!(parse(&raw).is_err());
        raw["contributions"]["views"]["editor"] = json!({"renderer":"host"}); assert!(parse(&raw).is_ok());
    }

    fn v4_schema() -> serde_json::Value {
        serde_json::from_str(include_str!("../../../schemas/cglm-manifest-v4.schema.json")).unwrap()
    }

    #[test]
    fn native_schema_example_round_trips_without_changing_the_dll_api() {
        let schema = v4_schema();
        let mut raw = schema["examples"][0].clone();
        let m = ModuleManifest::parse_and_validate(&serde_json::to_vec(&raw).unwrap()).unwrap();
        assert!(m.is_native() && m.uses_frontend_sdk() && !m.is_frontend_only());
        assert!(m.backend.is_none());
        let native = m.native_backend().unwrap();
        assert_eq!(native.entrypoint_for("windows-x86_64"), Some("backend/native-demo.exe"));
        assert_eq!(native.entrypoint().is_some(), cfg!(all(windows, target_arch = "x86_64")));
        assert_eq!(native.methods, ["demo.echo"]);
        assert_eq!(native.ipc_version, 1);
        assert!(native.capabilities.is_empty());
        assert!(m.accepts_launcher(NATIVE_MIN_LAUNCHER));
        assert!(!m.accepts_launcher("0.0.5"));
        assert_eq!(m.supports_current_platform(), cfg!(all(windows, target_arch = "x86_64")));
        assert_eq!(serde_json::to_value(&m).unwrap()["backend"], raw["backend"]);
        assert_eq!(ModuleManifest::parse_and_validate(&serde_json::to_vec(&m).unwrap()).unwrap(), m);
        raw["backend"].as_object_mut().unwrap().remove("capabilities");
        assert_eq!(ModuleManifest::parse_and_validate(&serde_json::to_vec(&raw).unwrap()).unwrap(), m);
    }

    #[test]
    fn v4_allows_frontend_only_and_exact_desktop_native_platform_sets() {
        use serde_json::json;
        let schema = v4_schema();
        let frontend = ModuleManifest::parse_and_validate(&serde_json::to_vec(&schema["examples"][1]).unwrap()).unwrap();
        assert!(frontend.is_v4() && frontend.is_frontend_only() && frontend.uses_frontend_sdk());
        assert!(!frontend.is_native());
        assert!(frontend.native_backend().is_none());
        assert!(serde_json::to_value(frontend).unwrap().get("backend").is_none());

        let mut mixed = schema["examples"][0].clone();
        mixed["platforms"] = json!(["windows-x86_64", "windows-aarch64", "linux-x86_64"]);
        mixed["backend"]["entrypoints"] = json!({
            "windows-x86_64": "backend/demo-x64.exe",
            "windows-aarch64": "backend/demo-arm64.exe",
            "linux-x86_64": "backend/demo-linux.elf"
        });
        let parse = |raw: &serde_json::Value| ModuleManifest::parse_and_validate(&serde_json::to_vec(raw).unwrap());
        let parsed = parse(&mixed).unwrap();
        let native = parsed.native_backend().unwrap();
        assert_eq!(native.entrypoint_for("windows-aarch64"), Some("backend/demo-arm64.exe"));
        assert_eq!(native.entrypoint_for("linux-x86_64"), Some("backend/demo-linux.elf"));
        assert!(native.entrypoint_for("android-arm64").is_none());
        match model::Platform::current() {
            Some(platform) => assert_eq!(native.entrypoint(), native.entrypoint_for(platform.as_str())),
            None => assert!(native.entrypoint().is_none()),
        }
        let mut invalid = mixed.clone();
        invalid["platforms"] = json!(["windows-x86_64", "windows-aarch64", "linux-x86_64", "android-arm64"]);
        assert!(parse(&invalid).unwrap_err().friendly().contains("android-arm64"));
        let mut invalid = mixed.clone();
        invalid["platforms"] = json!(["windows-x86_64"]);
        assert!(parse(&invalid).is_err());
        let mut invalid = mixed.clone();
        invalid["backend"]["entrypoints"].as_object_mut().unwrap().remove("windows-aarch64");
        assert!(parse(&invalid).is_err());
        for path in ["backend/demo-linux.so", "backend/demo-linux.exe", "backend/.hidden", "backend/demo-linux.ELF"] {
            let mut invalid = mixed.clone();
            invalid["backend"]["entrypoints"]["linux-x86_64"] = json!(path);
            assert!(parse(&invalid).is_err(), "{path}");
        }
        mixed["backend"]["entrypoints"]["linux-x86_64"] = json!("backend/demo-linux");
        assert!(parse(&mixed).is_ok());
    }

    #[test]
    fn android_native_requires_the_inprocess_abi_and_a_recent_core() {
        use serde_json::json;
        let schema = v4_schema();
        let parse = |raw: &serde_json::Value| ModuleManifest::parse_and_validate(&serde_json::to_vec(raw).unwrap());

        let mut android = schema["examples"][0].clone();
        android["platforms"] = json!(["android-arm64"]);
        android["launcher"]["min"] = json!(NATIVE_ANDROID_MIN_LAUNCHER);
        android["backend"]["entrypoints"] = json!({ "android-arm64": "backend/demo-android.so" });
        android["backend"]["inprocess_abi"] = json!(NATIVE_INPROCESS_ABI_V1);
        let parsed = parse(&android).unwrap();
        let native = parsed.native_backend().unwrap();
        assert_eq!(native.entrypoint_for("android-arm64"), Some("backend/demo-android.so"));
        assert_eq!(native.entrypoint_path("android-arm64").unwrap(), PathBuf::from("backend/demo-android.so"));
        assert_eq!(native.inprocess_abi, Some(NATIVE_INPROCESS_ABI_V1));
        assert!(native.is_inprocess("android-arm64"));
        assert!(!native.is_inprocess("windows-x86_64"));
        // The declaration must survive a round trip, so an installed receipt can
        // be re-read from the same bytes it was pinned from.
        assert_eq!(parse(&serde_json::to_value(&parsed).unwrap()).unwrap(), parsed);

        // Missing, wrong or misplaced ABI declarations are all rejected.
        for (pointer, value) in [
            ("/backend/inprocess_abi", json!(null)),
            ("/backend/inprocess_abi", json!(2)),
        ] {
            let mut invalid = android.clone();
            *invalid.pointer_mut(pointer).unwrap() = value.clone();
            assert!(parse(&invalid).is_err(), "{pointer}: {value}");
        }
        let mut missing = android.clone();
        missing["backend"].as_object_mut().unwrap().remove("inprocess_abi");
        assert!(parse(&missing).unwrap_err().friendly().contains("inprocess_abi"));

        let mut desktop = schema["examples"][0].clone();
        desktop["backend"]["inprocess_abi"] = json!(NATIVE_INPROCESS_ABI_V1);
        assert!(parse(&desktop).unwrap_err().friendly().contains("inprocess_abi"));

        // A core that predates in-process hosting must not accept the declaration.
        let mut old = android.clone();
        old["launcher"]["min"] = json!(NATIVE_MIN_LAUNCHER);
        assert!(parse(&old).unwrap_err().friendly().contains(NATIVE_ANDROID_MIN_LAUNCHER));

        for path in ["backend/demo-android.elf", "backend/demo-android", "backend/demo-android.SO", "backend/.so", "frontend/demo.so"] {
            let mut invalid = android.clone();
            invalid["backend"]["entrypoints"]["android-arm64"] = json!(path);
            assert!(parse(&invalid).is_err(), "{path}");
        }

        // The running core must itself be new enough to host such a module.
        assert_eq!(
            model::launcher_range_covers(env!("CARGO_PKG_VERSION"), NATIVE_ANDROID_MIN_LAUNCHER, None),
            Some(true),
            "this core version cannot host an android-arm64 native backend"
        );
    }

    #[test]
    fn native_manifest_rejects_unsupported_contracts_and_unsafe_entrypoints() {
        use serde_json::json;
        let schema = v4_schema();
        let sample = &schema["examples"][0];
        for (pointer, value) in [
            ("/schema_version", json!("3")),
            ("/api_version", json!(2)),
            ("/frontend/sdk_version", json!(2)),
            ("/platforms", json!(["windows-aarch64"])),
            ("/platforms", json!(["windows-x86_64", "windows-x86_64"])),
            ("/launcher/min", json!("0.0.5")),
            ("/launcher/min", json!("0.0.6-alpha")),
            ("/launcher/min", json!("not-a-version")),
            ("/launcher/max", json!("0.0.5")),
            ("/backend", json!(null)),
            ("/backend", json!({"crate":"old", "entry":"e", "artifact_glob":"old.dll"})),
            ("/backend/kind", json!("dll")),
            ("/backend/ipc_version", json!(2)),
            ("/backend/entrypoints", json!({"windows-aarch64":"backend/native-demo.exe"})),
            ("/backend/methods", json!([])),
            ("/backend/methods", json!(["demo.echo", "demo.echo"])),
            ("/backend/methods", json!(["demo..echo"])),
            ("/backend/methods", json!(["x".repeat(129)])),
            ("/backend/capabilities", json!(["network:all"])),
            ("/backend/capabilities", json!(["browser:open", "browser:open"])),
            ("/backend/capabilities", json!(null)),
        ] {
            let mut m = sample.clone();
            *m.pointer_mut(pointer).unwrap() = value;
            assert!(ModuleManifest::parse_and_validate(&serde_json::to_vec(&m).unwrap()).is_err(), "{pointer}: {m}");
        }
        for path in ["/backend/a.exe", "backend/../a.exe", "backend/./a.exe", "backend//a.exe", "backend\\a.exe", "backend/a.exe:alternate", "backend/CON.exe", "backend/.exe", "backend/a.dll", "backend/a.EXE", "frontend/a.exe"] {
            let mut m = sample.clone();
            m["backend"]["entrypoints"]["windows-x86_64"] = json!(path);
            assert!(ModuleManifest::parse_and_validate(&serde_json::to_vec(&m).unwrap()).is_err(), "{path}");
        }
        let mut m = sample.clone();
        m["runtime"] = json!(null);
        assert!(ModuleManifest::parse_and_validate(&serde_json::to_vec(&m).unwrap()).is_err());
        let json = serde_json::to_string(sample).unwrap().replace(
            "\"windows-x86_64\":\"backend/native-demo.exe\"",
            "\"windows-x86_64\":\"backend/native-demo.exe\",\"windows-x86_64\":\"backend/other.exe\"",
        );
        assert!(ModuleManifest::parse_and_validate(json.as_bytes()).is_err());
    }

    #[test]
    fn extension_point_declarations_are_validated_for_sdk_modules() {
        let raw: serde_json::Value = serde_json::from_str(SAMPLE).unwrap();
        let validate = |value: &serde_json::Value| ModuleManifest::parse_and_validate(&serde_json::to_vec(value).unwrap());
        let mut m = raw.clone();
        m["schema_version"] = serde_json::json!("3");
        m.as_object_mut().unwrap().remove("backend");
        m["frontend"]["sdk_version"] = serde_json::json!(1);
        m["extensions"] = serde_json::json!(["game.version-source"]);
        assert!(validate(&m).unwrap().extensions == vec!["game.version-source"]);
        m["extensions"] = serde_json::json!(["game.version-source", "game.version-source"]);
        assert!(validate(&m).is_err());
        m["extensions"] = serde_json::json!(["unknown.extension"]);
        assert!(validate(&m).is_err());
        let mut legacy = raw.clone();
        legacy["extensions"] = serde_json::json!(["game.version-source"]);
        assert!(validate(&legacy).is_err());
    }

    #[test]
    fn frontend_manifest_requires_sdk_one_and_no_runtime_or_backend() {
        let mut raw: serde_json::Value = serde_json::from_str(SAMPLE).unwrap();
        raw["schema_version"] = serde_json::json!("3");
        let backend = raw.as_object_mut().unwrap().remove("backend").unwrap();
        let validate = |value: &serde_json::Value| ModuleManifest::parse_and_validate(&serde_json::to_vec(value).unwrap());
        assert!(validate(&raw).is_err());
        raw["frontend"]["sdk_version"] = serde_json::json!(1);
        assert!(validate(&raw).unwrap().is_frontend_only());
        for (field, invalid) in [("backend", backend), ("backend", serde_json::Value::Null), ("runtime", serde_json::Value::Null), ("api_version", serde_json::json!(2))] {
            let mut m = raw.clone();
            m[field] = invalid;
            assert!(validate(&m).is_err(), "{field}");
        }
        for path in ["../register.js", "nested/%2e%2e/register.js", "register.css", "register.js#bad", "nested//register.js"] {
            let mut m = raw.clone();
            m["frontend"]["register"] = serde_json::json!(path);
            assert!(validate(&m).is_err(), "{path}");
        }
    }
}
