//! Shared Bedrock content archive root identification and world-template validation.

use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::error::KernelError;

/// Normalize archive paths and reject components unsafe on Windows.
pub(crate) fn sanitize_relative(rel: &str) -> Option<String> {
    let mut parts = Vec::new();
    for part in rel.split('/') {
        match part {
            "" | "." => continue,
            ".." => return None,
            p if p.contains(':') || p.ends_with('.') || p.ends_with(' ') || p.chars().any(|c| c.is_control() || matches!(c, '<'|'>'|'"'|'|'|'?'|'*')) => return None,
            p if { let base = p.split('.').next().unwrap_or("").to_ascii_uppercase(); matches!(base.as_str(), "CON"|"PRN"|"AUX"|"NUL") || (base.len() == 4 && (base.starts_with("COM") || base.starts_with("LPT")) && matches!(base.as_bytes()[3], b'1'..=b'9')) } => return None,
            p => parts.push(p),
        }
    }
    (!parts.is_empty()).then(|| parts.join("/"))
}

const MANIFEST_FILE: &str = "manifest.json";
const BEDROCK_MANIFEST_LIMIT: u64 = 4 * 1024 * 1024;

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

/// Bedrock accepts line comments in pack manifests. Mask them as whitespace so
/// strings (including URLs and escaped quotes) and JSON error locations survive.
pub(crate) fn parse_bedrock_manifest(bytes: &[u8]) -> serde_json::Result<Value> {
    let bytes = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes);
    let mut masked = None;
    let mut in_string = false;
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' if in_string => i += 1,
            b'"' => in_string = !in_string,
            b'/' if !in_string && bytes.get(i + 1) == Some(&b'/') => {
                let start = i;
                i += 2;
                while i < bytes.len() && !matches!(bytes[i], b'\r' | b'\n') {
                    i += 1;
                }
                masked.get_or_insert_with(|| bytes.to_vec())[start..i].fill(b' ');
                continue;
            }
            _ => {}
        }
        i += 1;
    }
    serde_json::from_slice(masked.as_deref().unwrap_or(bytes))
}

pub(crate) fn read_bedrock_manifest(reader: impl std::io::Read) -> Result<Value, KernelError> {
    use std::io::Read;
    let mut bytes = Vec::new();
    reader.take(BEDROCK_MANIFEST_LIMIT + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > BEDROCK_MANIFEST_LIMIT {
        return Err(KernelError::InvalidArgument("Resource manifest is too large".into()));
    }
    parse_bedrock_manifest(&bytes)
        .map_err(|err| KernelError::InvalidArgument(format!("Invalid manifest.json: {err}")))
}

pub(crate) fn resolve_template_root(extracted: &Path) -> Result<PathBuf, KernelError> {
    let root = resolve_world_root(extracted)?;
    let manifest = read_bedrock_manifest(std::fs::File::open(root.join(MANIFEST_FILE))?)?;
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

/// 归档是否是 Arke 光影包：根下 `shaders/` 有实际文件，或全部条目都在同一个
/// 顶层目录下且该目录有 `shaders/`。
///
/// 与 BePack 的 `archive::Archive::shader_layout` 同口径，但这里只读中央目录：
/// 导入预检只需要回答「这是不是光影包」，路径安全由落位函数负责。光影包同样以
/// zip 分发，没有 `manifest.json`；不先判定就会被当成坏资源包拒掉。
pub(crate) fn shader_pack_layout(archive: &Path) -> bool {
    let Ok(file) = std::fs::File::open(archive) else {
        return false;
    };
    let Ok(mut zip) = zip::ZipArchive::new(file) else {
        return false;
    };
    shader_index_layout(&mut zip)
}

pub(crate) fn shader_index_layout(zip: &mut zip::ZipArchive<std::fs::File>) -> bool {
    let mut files: Vec<String> = Vec::new();
    for index in 0..zip.len() {
        let Ok(entry) = zip.by_index_raw(index) else {
            return false;
        };
        if entry.is_dir() || entry.size() == 0 {
            continue;
        }
        files.push(entry.name().replace('\\', "/"));
    }
    if files.is_empty() {
        return false;
    }
    if files.iter().any(|name| name.starts_with("shaders/")) {
        return true;
    }
    let Some(root) = files.iter().filter_map(|name| name.split('/').next()).next() else {
        return false;
    };
    files.iter().all(|name| name.split('/').next() == Some(root))
        && files
            .iter()
            .any(|name| name.starts_with(&format!("{root}/shaders/")))
}

/// 解析 `manifest.json` 的显示名。
///
/// MCBE 官方字段 `header.name` 允许写成**本地化键**（如 `pack.name`），真实文字在
/// `texts/<locale>.lang`。直接拿键当包名，导入预览和安装目录都会变成 `pack.name`，
/// 一个 addon 里的多个包还会互相撞名。解析不出时返回 `None`，由调用方回退到归档名。
pub(crate) fn resolve_manifest_name(root: &Path, raw: &str) -> Option<String> {
    let key = raw.trim();
    if key.is_empty() {
        return None;
    }
    if !is_locale_key(key) {
        return Some(key.to_string());
    }
    for locale in ["zh_CN", "en_US"] {
        if let Some(value) = lookup_lang(&root.join("texts").join(format!("{locale}.lang")), key) {
            return Some(value);
        }
    }
    // 其它语言：任取一份命中的，至少比显示键名好。
    let entries = std::fs::read_dir(root.join("texts")).ok()?;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|value| value.to_str()) != Some("lang") {
            continue;
        }
        if let Some(value) = lookup_lang(&path, key) {
            return Some(value);
        }
    }
    None
}

/// 本地化键的形态：短、带点、无空白（`pack.name` / `pack.description`）。
fn is_locale_key(value: &str) -> bool {
    value.len() <= 64
        && value.contains('.')
        && !value.contains(' ')
        && value
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-'))
}

fn lookup_lang(path: &Path, key: &str) -> Option<String> {
    let text = std::fs::read_to_string(path).ok()?;
    for line in text.lines() {
        let line = line.trim_start_matches('\u{feff}').trim();
        let Some((name, value)) = line.split_once('=') else {
            continue;
        };
        if name.trim() != key {
            continue;
        }
        let cleaned = strip_formatting(value).trim().to_string();
        if !cleaned.is_empty() {
            return Some(cleaned);
        }
    }
    None
}

/// 去掉 Minecraft 文本格式码（`§6` 这类）。
fn strip_formatting(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut chars = value.chars();
    while let Some(ch) = chars.next() {
        if ch == '§' {
            chars.next();
            continue;
        }
        out.push(ch);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn zip_with(path: &Path, entries: &[(&str, &[u8])]) {
        let mut zip = zip::ZipWriter::new(std::fs::File::create(path).unwrap());
        for (name, bytes) in entries {
            zip.start_file(*name, zip::write::SimpleFileOptions::default()).unwrap();
            zip.write_all(bytes).unwrap();
        }
        zip.finish().unwrap();
    }

    #[test]
    fn shader_layout_accepts_root_and_single_nested_root() {
        let root = std::env::temp_dir().join(format!("shader-layout-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        let flat = root.join("flat.zip");
        zip_with(&flat, &[("shaders/glsl/a.frag", b"x")]);
        assert!(shader_pack_layout(&flat));
        let nested = root.join("nested.zip");
        zip_with(&nested, &[("Pack/shaders/glsl/a.frag", b"x"), ("Pack/readme.txt", b"y")]);
        assert!(shader_pack_layout(&nested));
        let texture = root.join("texture.zip");
        zip_with(&texture, &[("textures/blocks/a.png", b"x"), ("manifest.json", b"{}")]);
        assert!(!shader_pack_layout(&texture));
        let empty_shaders = root.join("empty-shaders.zip");
        zip_with(&empty_shaders, &[("shaders/empty.txt", b"")]);
        assert!(!shader_pack_layout(&empty_shaders));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn localized_manifest_name_resolves_lang_key_and_strips_codes() {
        let root = std::env::temp_dir().join(format!("pack-name-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(root.join("texts")).unwrap();
        std::fs::write(root.join("texts/zh_CN.lang"), "pack.name=§6Alylica 的地下城\n").unwrap();
        assert_eq!(localized_or_raw(&root, "pack.name"), "Alylica 的地下城");
        assert_eq!(localized_or_raw(&root, "Real Name"), "Real Name");
        assert_eq!(localized_or_raw(&root, "missing.key"), "missing.key");
        std::fs::remove_dir_all(root).unwrap();
    }

    fn localized_or_raw(root: &Path, raw: &str) -> String {
        resolve_manifest_name(root, raw).unwrap_or_else(|| raw.to_string())
    }
}
