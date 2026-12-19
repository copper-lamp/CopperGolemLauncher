//! 实例内的来源回执（单文件）。
//!
//! 历史实现把回执逐条写进内核数据库 `module_content_source_receipt`，带来两个问题：
//! 1. 只有部分安装路径写了回执（材质包 / 光影），行为包与 LeviLamina 模组从未写入，
//!    工坊因此解析不出它们的来源；
//! 2. 回执跟着数据库走，实例换机器、复制目录或清库后就丢失。
//!
//! 现在收敛为实例内的一个文件：`<实例>/.copper/receipts.json`。数据库仅作为旧数据的
//! 只读兜底，不再作为写入目标。

use std::collections::{BTreeMap, HashMap};

use copper_native_module_protocol::instance_source::RemoteSource;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::error::KernelError;

/// 文件位置：相对实例根。
pub const RELATIVE_PATH: &str = ".copper/receipts.json";
/// 允许的最大文件体积，避免异常文件把读取拖垮。
const MAX_BYTES: u64 = 4 * 1024 * 1024;
/// 条目上限。
const MAX_ENTRIES: usize = 4096;

/// 一条来源回执。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Receipt {
    /// 资源类型：`resource-pack` / `behavior-pack` / `world` / `shader-pack` / `native-mod`。
    #[serde(default)]
    pub kind: String,
    /// 可验证的外链（不可变 https 地址）；无外链时为空。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// 下载归档的 sha256。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archive_sha256: Option<String>,
    /// 落位后目录树的摘要。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tree_sha256: Option<String>,
    /// LIP 包引用（`github.com/owner/repo#client@1.2.3`），LeviLamina 模组用。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub package: Option<String>,
    /// 展示名。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// 写入时间（RFC3339）。
    pub installed_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Document {
    schema_version: u32,
    #[serde(default)]
    updated_at: String,
    /// 键：相对实例根、正斜杠分隔的路径。
    #[serde(default)]
    entries: BTreeMap<String, Receipt>,
}

impl Default for Document {
    fn default() -> Self {
        Self { schema_version: 1, updated_at: String::new(), entries: BTreeMap::new() }
    }
}

fn document_path(instance: &Path) -> PathBuf {
    instance.join(RELATIVE_PATH)
}

/// 规范化实例相对路径（正斜杠分隔），拒绝越界与空路径。
pub fn relative_key(instance: &Path, landed: &Path) -> Option<String> {
    let relative = landed.strip_prefix(instance).ok()?;
    let text = relative.to_string_lossy().replace('\\', "/");
    let text = text.trim_matches('/').to_owned();
    if text.is_empty() || text.split('/').any(|segment| segment.is_empty() || segment == "." || segment == "..") {
        return None;
    }
    Some(text)
}

/// 从任意落位路径反推实例根：向上找到含 `version.json` 的目录。
pub fn instance_root(landed: &Path) -> Option<PathBuf> {
    let mut current = landed;
    for _ in 0..8 {
        current = current.parent()?;
        if current.join(crate::services::instance_metadata::META_FILE).is_file() {
            return Some(current.to_path_buf());
        }
        if current.join(crate::services::instance_metadata::META_FILE).is_file() {
            return Some(current.to_path_buf());
        }
    }
    None
}

/// 读取实例回执；文件不存在或损坏时返回空表（不阻断扫描）。
pub fn read(instance: &Path) -> BTreeMap<String, Receipt> {
    let path = document_path(instance);
    let Ok(metadata) = std::fs::symlink_metadata(&path) else { return BTreeMap::new() };
    if !metadata.is_file() || metadata.len() > MAX_BYTES { return BTreeMap::new(); }
    let Ok(bytes) = std::fs::read(&path) else { return BTreeMap::new() };
    match serde_json::from_slice::<Document>(&bytes) {
        Ok(document) if document.schema_version == 1 => document.entries,
        _ => {
            log::warn!("[content-download] instance receipts are unreadable: {}", path.display());
            BTreeMap::new()
        }
    }
}

/// 写入或更新一条回执（读改写 + 原子替换）。
pub fn record(instance: &Path, key: &str, receipt: Receipt) -> Result<(), KernelError> {
    let path = document_path(instance);
    let mut document = {
        let bytes = std::fs::read(&path).ok();
        bytes.and_then(|bytes| serde_json::from_slice::<Document>(&bytes).ok())
            .filter(|document| document.schema_version == 1)
            .unwrap_or_default()
    };
    if document.entries.len() >= MAX_ENTRIES && !document.entries.contains_key(key) {
        return Err(KernelError::Module("instance receipts exceed the entry limit".into()));
    }
    document.entries.insert(key.to_owned(), receipt);
    document.updated_at = now();
    let write = || -> Result<(), KernelError> {
        let bytes = serde_json::to_vec(&document)?;
        if bytes.len() as u64 > MAX_BYTES {
            return Err(KernelError::Module("instance receipts exceed the size limit".into()));
        }
        let directory = path.parent().ok_or_else(|| KernelError::Module("receipt path has no parent".into()))?;
        std::fs::create_dir_all(directory)?;
        let temporary = directory.join(format!(".receipts-{}.tmp", std::process::id()));
        std::fs::write(&temporary, &bytes)?;
        std::fs::rename(&temporary, &path)?;
        Ok(())
    };
    write()
}

/// 移除一条回执（资源被卸载时调用）。
pub fn forget(instance: &Path, key: &str) {
    let path = document_path(instance);
    let Ok(bytes) = std::fs::read(&path) else { return };
    let Ok(mut document) = serde_json::from_slice::<Document>(&bytes) else { return };
    if document.entries.remove(key).is_none() { return; }
    document.updated_at = now();
    if let Ok(bytes) = serde_json::to_vec(&document) {
        let _ = std::fs::write(&path, bytes);
    }
}

fn now() -> String {
    crate::services::instance_metadata::now_rfc3339()
}

pub(crate) struct SourceReceipt {
    pub tree_sha256: String,
    /// 可验证外链；没有（例如 LeviLamina 包引用）时为 `None`，按随包处理。
    pub remote: Option<copper_native_module_protocol::instance_source::RemoteSource>,
}

pub(crate) fn read_source_receipts(instance: &Path) -> HashMap<PathBuf, SourceReceipt> {
    let mut receipts = HashMap::new();
    for (key, receipt) in read(instance) {
        let path = instance.join(key.replace('/', std::path::MAIN_SEPARATOR_STR));
        let Some(tree) = receipt.tree_sha256 else { continue };
        receipts.insert(path, SourceReceipt {
            tree_sha256: tree,
            remote: receipt.url.zip(receipt.archive_sha256).map(|(url, sha256)| RemoteSource { url, sha256 }),
        });
    }
    receipts
}

/// Use the receipt primary key for publish checks instead of walking the instance's receipts.
pub(crate) fn read_selected_source_receipts(paths: &[PathBuf]) -> HashMap<PathBuf, SourceReceipt> {
    let mut receipts = HashMap::new();
    if paths.is_empty() { return receipts; }
    let Some(instance) = paths.iter().find_map(|path| instance_root(path)) else { return receipts };
    let file = read(&instance);
    for path in paths {
        let Some(key) = relative_key(&instance, path) else { continue };
        let Some(receipt) = file.get(&key) else { continue };
        let Some(tree) = receipt.tree_sha256.clone() else { continue };
        receipts.insert(path.clone(), SourceReceipt {
            tree_sha256: tree,
            remote: receipt.url.clone().zip(receipt.archive_sha256.clone()).map(|(url, sha256)| RemoteSource { url, sha256 }),
        });
    }
    receipts
}

