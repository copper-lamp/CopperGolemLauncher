//! 内核统一错误类型：所有服务 / 注册表 / 模块错误在此收敛，
//! 通过 Tauri 命令层序列化后交由前端反馈。

use serde::Serialize;
pub mod errtips;

/// 内核统一错误。
#[derive(Debug, thiserror::Error)]
pub enum KernelError {
    #[error("无效参数: {0}")]
    InvalidArgument(String),

    #[error("冲突: {0}")]
    Conflict(String),

    /// 用户主动取消的长任务（文件选取 / APK 导入）。
    ///
    /// 单独成一个变体而不是复用 `Conflict`：前端要按 `kind` 把「用户取消」
    /// 与「失败」分成两种反馈——取消是预期结局，只淡出卡片、不弹错误；
    /// 失败则保留卡片并给出原因。
    #[error("已取消: {0}")]
    Cancelled(String),

    #[error("IO 错误: {0}")]
    Io(#[from] std::io::Error),

    #[error("数据库错误: {0}")]
    Database(#[from] rusqlite::Error),

    #[error("序列化错误: {0}")]
    Serde(#[from] serde_json::Error),

    #[error("网络请求失败: {0}")]
    Http(#[from] reqwest::Error),

    #[error("下载错误: {0}")]
    Download(#[from] copper_downloader::DownloadError),

    #[error("密钥存储错误: {0}")]
    Secret(String),

    #[error("事件总线错误: {0}")]
    EventBus(String),

    #[error("意图错误: {0}")]
    Intent(String),

    #[error("模块错误: {0}")]
    Module(String),

    #[error("账户错误: {0}")]
    Account(String),

    #[error("更新错误: {0}")]
    Updater(String),

    #[error("配置错误: {0}")]
    Config(String),

    /// Stable diagnostic metadata that survives message redaction.
    #[error("{source}")]
    Coded {
        code: &'static str,
        domain: &'static str,
        source: Box<KernelError>,
    },

    #[error("商店授权验证失败: {0}")]
    StoreEntitlement(#[from] crate::services::store_entitlement::StoreEntitlementError),

    /// 启动装配失败：`step` 标出失败的步骤，`source` 保留底层原因。
    ///
    /// setup 阶段此前一律用 `?` 冒泡，最终被 Tauri 压成一句
    /// `Failed to setup app: ...`，既看不出是哪一步，也看不出涉及哪个路径。
    /// 包一层步骤名后，启动失败一次就能定位。
    #[error("启动失败于「{step}」: {source}")]
    Startup {
        step: String,
        source: Box<KernelError>,
    },
}

impl KernelError {
    /// 为启动装配步骤附加步骤名（保留底层原因）。
    pub fn startup(step: impl Into<String>, source: KernelError) -> Self {
        Self::Startup {
            step: step.into(),
            source: Box::new(source),
        }
    }

    pub fn with_code(self, domain: &'static str, code: &'static str) -> Self {
        Self::Coded { code, domain, source: Box::new(self) }
    }

    fn command_kind(&self) -> &'static str {
        match self {
            Self::Coded { source, .. } => source.command_kind(),
            Self::InvalidArgument(_) => "invalid_argument",
            Self::Conflict(_) => "conflict",
            Self::Cancelled(_) => "cancelled",
            Self::Io(_) => "io",
            Self::Database(_) => "database",
            Self::Serde(_) => "serde",
            Self::Http(_) => "http",
            Self::Download(_) => "download",
            Self::Secret(_) => "keyring",
            Self::EventBus(_) => "event_bus",
            Self::Intent(_) => "intent",
            Self::Module(_) => "module",
            Self::Account(_) => "account",
            Self::Updater(_) => "updater",
            Self::Config(_) => "config",
            Self::StoreEntitlement(_) => "store_entitlement",
            Self::Startup { .. } => "startup",
        }
    }

    /// 人类可读的短消息（去掉内部技术细节，仅保留首句）。
    pub fn friendly(&self) -> String {
        self.to_string()
    }

    /// 错误**载荷**消息：剥掉 `IO 错误:` / `无效参数:` 这类变体前缀，只留正文。
    ///
    /// 二次包装错误时若直接 `format!("{error}…")`，前缀会被套两遍，实测日志里
    /// 出现过 `IO 错误: IO 错误: 版本根目录 … 不可用`。包装方应改用本方法，
    /// 由**外层**变体提供唯一前缀。
    pub fn payload(&self) -> String {
        match self {
            Self::InvalidArgument(m)
            | Self::Conflict(m)
            | Self::Cancelled(m)
            | Self::Secret(m)
            | Self::Module(m)
            | Self::Account(m)
            | Self::Updater(m)
            | Self::Config(m) => m.clone(),
            Self::Coded { source, .. } => source.payload(),
            Self::Io(e) => e.to_string(),
            Self::Startup { step, source } => {
                format!("启动失败于「{step}」: {}", source.payload())
            }
            Self::Database(e) => e.to_string(),
            Self::Serde(e) => e.to_string(),
            Self::Http(e) => e.to_string(),
            Self::Download(e) => e.to_string(),
            Self::StoreEntitlement(e) => e.to_string(),
            Self::EventBus(m) | Self::Intent(m) => m.clone(),
        }
    }
}

/// 命令层返回的错误结构（供前端统一 Toast / 弹窗反馈）。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "snake_case")]
pub struct CommandError {
    pub kind: String,
    pub message: String,
    pub context: errtips::ErrorContext,
}

impl CommandError {
    /// 可预期的导入失败：固定错误码 + 已翻译的安全短句。
    pub fn import_failure(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            kind: "import".into(),
            message: message.into(),
            context: errtips::ErrorContext::import(code),
        }
    }

    /// 模块失败：稳定错误码 + 已翻译的安全短句，供前端按码决定是否提示重启。
    pub fn module_failure(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            kind: "module".into(),
            message: message.into(),
            context: errtips::ErrorContext::coded(code, "module"),
        }
    }

    pub fn from_kernel(e: &KernelError) -> Self {
        Self {
            kind: e.command_kind().to_string(),
            message: errtips::redact_message(&e.friendly()),
            context: errtips::ErrorContext::from_kernel(e),
        }
    }
}

/// 便于命令函数统一返回。
pub type CommandResult<T> = Result<T, CommandError>;

#[cfg(test)]
mod tests {
    use super::*;

    /// 回归：二次包装错误时直接用 `{error}` 会把变体前缀套两遍。`payload` 必须只给正文。
    #[test]
    fn payload_strips_variant_prefix() {
        let io = KernelError::Io(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "拒绝访问。 (os error 5)",
        ));
        assert_eq!(io.payload(), "拒绝访问。 (os error 5)");
        assert_eq!(
            KernelError::InvalidArgument("版本已安装".into()).payload(),
            "版本已安装"
        );

        let wrapped = KernelError::Io(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            format!("{}（该路径由设置项控制）", io.payload()),
        ));
        assert_eq!(
            wrapped.to_string().matches("IO 错误:").count(),
            1,
            "包装后前缀只应出现一次: {wrapped}"
        );
    }

    #[test]
    fn coded_play_error_keeps_kind_and_code_when_message_is_redacted() {
        let error = KernelError::Account("https://example.invalid/?token=private".into());
        let original = CommandError::from_kernel(&error);
        let wrapped = CommandError::from_kernel(&error.with_code("play", "play_unauthorized"));
        assert_eq!(wrapped.kind, original.kind);
        assert_eq!(wrapped.context.code, "play_unauthorized");
        assert_eq!(wrapped.context.source, "play");
        assert_eq!(wrapped.message, original.message);
        let serialized = serde_json::to_string(&wrapped).unwrap();
        assert!(!serialized.contains("example.invalid"));
        assert!(!serialized.contains("token=private"));
    }

    /// `Startup` 是唯一带 step 的变体，`payload` 展开后不应丢步骤名，也不应重复前缀。
    #[test]
    fn payload_keeps_startup_step() {
        let e = KernelError::startup(
            "准备数据目录",
            KernelError::Io(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "拒绝访问。 (os error 5)",
            )),
        );
        assert_eq!(
            e.payload(),
            "启动失败于「准备数据目录」: 拒绝访问。 (os error 5)"
        );
    }
}
