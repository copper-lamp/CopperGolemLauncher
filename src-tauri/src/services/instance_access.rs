//! Shared instance content access, including write-side validation of external bindings.

use std::path::{Path, PathBuf};

use crate::error::KernelError;

use super::instance_compatibility as compatibility;
use super::instance_layout::{self as isolate, ContentRoots};
use super::instance_metadata::{resolve_version_dir, VersionMeta};

/// 解析版本内容根目录（读取侧口径）。
///
/// 目录规则全部委托给 [`isolate`]：隔离强制开启，没有「非隔离」分支，
/// 也不再需要 AppX 包族名查询（那条路径只在共享官方数据目录时才成立）。
pub fn content_roots(versions_root: &Path, name: &str) -> Result<ContentRoots, KernelError> {
    let dir = resolve_version_dir(versions_root, name)?;
    let meta = read_meta_for(&dir, name)?;
    if compatibility::is_bound(&dir) { return bound_content_roots(&dir); }
    Ok(isolate::content_roots_existing(&dir, &meta))
}

/// 解析版本内容根目录（写入侧口径：标准布局，并确保骨架存在）。
///
/// 内容删除 / 移动这类写操作必须落在标准布局上，不能因为读取侧探测到扁平
/// 布局就把内容写进另一个目录 —— 那样内容会出现在游戏读不到的地方。
pub fn content_roots_for_write(
    versions_root: &Path,
    name: &str,
) -> Result<ContentRoots, KernelError> {
    let dir = resolve_version_dir(versions_root, name)?;
    let meta = read_meta_for(&dir, name)?;
    if compatibility::is_bound(&dir) {
        // Sensitive writes revalidate the entire source binding before resolving the same shared roots.
        let _spec=compatibility::resolve(&dir)?;
        return bound_content_roots(&dir);
    }
    isolate::ensure_skeleton(&dir, &meta)?;
    Ok(isolate::content_roots(&dir, &meta))
}

fn bound_content_roots(control:&Path)->Result<ContentRoots,KernelError>{let shared=compatibility::shared_data(control)?;compatibility::require_unambiguous_player(&shared.users)?;Ok(ContentRoots{com_mojang:shared.shared,users_root:shared.users,worlds:None})}

/// 读取实例元数据，缺失即报错（带实例名，便于前端定位）。
fn read_meta_for(dir: &Path, name: &str) -> Result<VersionMeta, KernelError> {
    VersionMeta::read(dir)
        .ok_or_else(|| KernelError::InvalidArgument(format!("版本 `{name}` 元数据缺失")))
}

/// 游戏主程序路径：兼容绑定读取其真实目标，自有实例走平台规则。
pub fn game_exe_path(version_dir: &std::path::Path) -> PathBuf {
    if compatibility::is_bound(version_dir) { return compatibility::executable(version_dir); }
    crate::platform::game_process::owned_game_exe_path(version_dir)
}
