//! Instance list and display projection shared by commands and module capabilities.

use std::path::Path;

use serde::Serialize;

use crate::error::KernelError;

use super::instance_compatibility as compatibility;
use super::instance_layout as isolate;
use super::instance_metadata::{self as meta, VersionMeta};

/// 版本清单视图（供前端展示）。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "snake_case")]
pub struct VersionView {
    pub name: String,
    pub source: Option<String>,
    pub display_name: Option<String>,
    pub game_version: String,
    pub version_type: String,
    pub is_android: bool,
    pub show_mod_panel: bool,
    /// 恒为 `true`：隔离强制开启，没有关闭入口。仍然下发是为了让前端
    /// 能明确告诉用户「本实例的数据是独立的」，而不是让用户猜。
    pub enable_isolation: bool,
    pub enable_editor_mode: bool,
    /// 以控制台子系统启动（改写游戏 exe 的 PE Subsystem，启动链路消费）。
    pub enable_console: bool,
    pub use_copper_account: bool,
    pub copper_account_supported: bool,
    /// 该游戏版本是否支持编辑器模式。不支持时 `enable_editor_mode` 会被忽略，
    /// 前端据此禁用开关并说明原因，而不是给一个必然启动失败的 `-Editor true`。
    pub editor_supported: bool,
    pub registered: bool,
    /// 该实例已安装的加载器版本（`None` = 未装）。
    pub loader: Option<String>,
    /// 实例模式：`original` / `levi` / `client`（旧实例按 loader 推导）。
    pub mode: String,
    /// 实例创建时间（RFC3339，前端只取日期部分展示）。
    pub created_at: String,
    /// 客户端模式要注入的客户端库记录 id。
    pub client_id: Option<String>,
    /// 旧版客户端 DLL 路径（已弃用，仅兼容旧数据）。
    pub client_dll: Option<String>,
    pub logo_data_url: Option<String>,
    /// 版本目录绝对路径（前端打开文件夹用）。
    pub folder: String,
    pub compatibility: Option<compatibility::CompatibilityStatus>,
}

/// 版本清单（实时扫描；`version.installed` / `version.removed` 事件直达前端触发刷新）。
pub fn list_versions(root: &Path) -> Vec<VersionView> {
    let mut metas = meta::scan_versions(root);
    metas.sort_by(|a, b| {
        b.created_at
            .cmp(&a.created_at)
            .then_with(|| a.name.cmp(&b.name))
    });
    metas.into_iter().map(|m| to_view(root, m)).collect()
}

/// 单个版本视图。
pub fn get_version(root: &Path, name: &str) -> Result<VersionView, KernelError> {
    let dir = meta::resolve_version_dir(root, name)?;
    let meta = VersionMeta::read(&dir)
        .ok_or_else(|| KernelError::InvalidArgument(format!("版本 `{name}` 不存在")))?;
    Ok(to_view(root, meta))
}

/// 构建前端视图（附带图标 data URL、加载器与目录路径）。
/// 实例有效模式：显式字段优先，旧数据按是否装了加载器推导。
fn effective_mode(meta: &VersionMeta) -> String {
    if let Some(mode) = meta.mode.as_deref().filter(|m| !m.is_empty()) {
        return mode.to_string();
    }
    if meta.loader.is_some() {
        "levi".to_string()
    } else {
        "original".to_string()
    }
}

pub(crate) fn to_view(root: &std::path::Path, mut meta: VersionMeta) -> VersionView {
    let dir = root.join(&meta.name);
    if compatibility::is_automatic(&dir){meta.mode=Some("original".into());meta.loader=None;meta.client_id=None;meta.client_dll=None;meta.enable_console=false;meta.enable_editor_mode=false;}
    VersionView {
        editor_supported: !compatibility::is_automatic(&dir)&&isolate::supports_editor_mode(&meta.game_version, &meta.version_type),
        name: meta.name.clone(),
        source: None,
        display_name: None,
        game_version: meta.game_version.clone(),
        version_type: meta.version_type.clone(),
        is_android: meta.android.is_some(),
        show_mod_panel: meta.android.as_ref().is_none_or(|android| android.shows_mod_panel()),
        // 隔离强制开启：元数据里的 false 一律按 true 对外.
        enable_isolation: true,
        enable_editor_mode: meta.enable_editor_mode,
        enable_console: meta.enable_console,
        use_copper_account: meta.uses_copper_account(),
        copper_account_supported: meta.supports_copper_account(),
        registered: meta.registered,
        loader: meta.loader.clone(),
        mode: effective_mode(&meta),
        created_at: meta.created_at.clone(),
        client_id: meta.client_id.clone(),
        client_dll: meta.client_dll.clone(),
        logo_data_url: meta::logo_data_url(&dir),
        folder: dir.to_string_lossy().into_owned(),
        compatibility: compatibility::status(&dir),
    }
}
