//! Shared Bedrock content archive root identification and world-template validation.

use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::error::KernelError;

const MANIFEST_FILE: &str = "manifest.json";

/// addon 内层扫描的最大深度：真实包普遍是「顶层目录 / manifest」，少数会多套一层；
/// 再深就可能是包内资源目录，继续递归既慢又可能把子包误当独立包。
const ADDON_SCAN_DEPTH: usize = 4;

/// 在解包目录内递归定位所有包根（含 `manifest.json` 的目录）。
///
/// 命中后不再向下：一个包的资源目录里也可能出现同名的 `manifest.json` 副本，
/// 继续扫描会把同一个包当成多个。目录顺序排序后返回，保证多包同名时的序号稳定。
pub(crate) fn discover_addon_pack_roots(root: &Path) -> Vec<PathBuf> {
    discover_content_roots(root, MANIFEST_FILE)
}

fn discover_content_roots(root: &Path, marker: &str) -> Vec<PathBuf> {
    fn walk(dir: &Path, marker: &str, depth: usize, out: &mut Vec<PathBuf>) {
        if depth > ADDON_SCAN_DEPTH {
            return;
        }
        if dir.join(marker).is_file() {
            out.push(dir.to_path_buf());
            return;
        }
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        let mut dirs: Vec<PathBuf> = entries
            .flatten()
            .filter_map(|entry| {
                let path = entry.path();
                if !path.is_dir() {
                    return None;
                }
                let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
                if name.starts_with('.') || name == "__macosx" {
                    return None;
                }
                Some(path)
            })
            .collect();
        dirs.sort();
        for child in dirs {
            walk(&child, marker, depth + 1, out);
        }
    }

    let mut roots = Vec::new();
    walk(root, marker, 0, &mut roots);
    roots
}

pub(crate) fn find_world_root(extracted: &Path) -> Result<Option<PathBuf>, KernelError> {
    let mut roots = discover_content_roots(extracted, "level.dat").into_iter();
    let root = roots.next();
    if roots.next().is_some() {
        return Err(KernelError::InvalidArgument(
            "World archive must contain exactly one world root (level.dat)".into(),
        ));
    }
    Ok(root)
}

pub(crate) fn resolve_world_root(extracted: &Path) -> Result<PathBuf, KernelError> {
    find_world_root(extracted)?.ok_or_else(|| {
        KernelError::InvalidArgument(
            "World archive must contain exactly one world root (level.dat)".into(),
        )
    })
}

pub(crate) fn resolve_template_root(extracted: &Path) -> Result<PathBuf, KernelError> {
    let root = resolve_world_root(extracted)?;
    let manifest: Value = serde_json::from_reader(std::fs::File::open(root.join(MANIFEST_FILE))?)
        .map_err(|err| KernelError::InvalidArgument(format!("Invalid world template manifest: {err}")))?;
    if !has_template_module(&manifest) {
        return Err(KernelError::InvalidArgument("World template manifest must declare a world_template module".into()));
    }
    Ok(root)
}

pub(crate) fn has_template_module(manifest: &Value) -> bool {
    manifest
        .get("modules")
        .and_then(Value::as_array)
        .is_some_and(|modules| {
            modules.iter().any(|module| {
                module.get("type").and_then(Value::as_str) == Some("world_template")
            })
        })
}
