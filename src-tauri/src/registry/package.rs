//! `.cglm` 模块包（zip 容器）的解析与安全解包。
//!
//! 包布局（冻结契约，见 `CopperModles/scripts/package-module.mjs` 头注释）：
//!
//! ```text
//! module.json          清单（容器根，唯一数据源）
//! manifest.sha256      包内逐文件 sha256（`<hex>  <相对路径>`，不含自身）
//! <icon>               图标（从清单 icon 复制到包根）
//! backend/<产物>       旧版模块后端动态库（v3 不允许）
//! frontend/**          前端产物
//! LICENSE              许可
//! ```
//!
//! 安全边界（与 `modules::normalize_path` / `home::mods` 的解包同类）：
//! - 拒绝符号链接；
//! - 拒绝绝对路径、盘符、`..` 穿越、Windows 保留名；
//! - 解包到**临时目录**后由安装链路原子 `rename` 到目标，避免半成品目录被注册表当成可用模块。
//!
//! 本文件只负责「解包 + 清单解析 + 包内校验」，不负责下载与落位（见 [`crate::registry::install`]）。

use std::path::{Component, Path, PathBuf};

use sha2::{Digest, Sha256};

use crate::error::KernelError;
use crate::registry::manifest::ModuleManifest;

/// 包内清单文件名。
pub const MANIFEST_FILE: &str = "module.json";
/// 包内逐文件校验清单文件名。
pub const CHECKSUM_FILE: &str = "manifest.sha256";

/// 解包结果：目标目录内的清单。
#[derive(Debug)]
pub struct ExtractedPackage {
    /// 已解析并通过语义校验的容器根清单。
    pub manifest: ModuleManifest,
    /// 解包落点目录。
    pub dir: PathBuf,
}

/// 把 `.cglm` 解包到 `dest`（调用方应传一个**空临时目录**）。
///
/// 成功返回容器根清单。任一条目非法即整包拒绝，不留半成品。
pub fn extract_package(archive_path: &Path, dest: &Path) -> Result<ExtractedPackage, KernelError> {
    let file = std::fs::File::open(archive_path).map_err(|e| {
        KernelError::Module(format!("打开模块包失败 {}: {e}", archive_path.display()))
    })?;
    let mut zip = zip::ZipArchive::new(std::io::BufReader::new(file))
        .map_err(|e| KernelError::Module(format!("模块包不是合法的 zip 容器: {e}")))?;

    // Read and validate the root manifest before allocating an extraction directory
    // or touching payload files. A retired runtime is never unpacked.
    use std::io::Read;
    let manifest = {
        let entry = zip.by_name(MANIFEST_FILE)
            .map_err(|e| KernelError::Module(format!("模块包缺少根清单: {e}")))?;
        if !entry.is_file() || entry.size() > 1024 * 1024 {
            return Err(KernelError::Module("模块包根清单不是普通文件或超过 1 MiB".into()));
        }
        let mut raw = Vec::new();
        entry.take(1024 * 1024 + 1).read_to_end(&mut raw)?;
        if raw.len() > 1024 * 1024 {
            return Err(KernelError::Module("模块包根清单超过 1 MiB".into()));
        }
        ModuleManifest::parse_and_validate(&raw)?
    };

    std::fs::create_dir_all(dest)
        .map_err(|e| KernelError::Module(format!("创建解包临时目录失败: {e}")))?;

    if zip.len() > 10_000 { return Err(KernelError::Module("模块包条目超过上限".into())); }
    let mut names = std::collections::HashSet::new();
    let mut unpacked = 0u64;
    let mut extracted_files = std::collections::HashSet::new();
    // 逐条目解包并做路径安全校验。
    for index in 0..zip.len() {
        let mut entry = zip
            .by_index(index)
            .map_err(|e| KernelError::Module(format!("读取模块包条目失败: {e}")))?;

        if entry.is_symlink() {
            return Err(KernelError::Module("模块包内含符号链接，拒绝解包".into()));
        }
        let raw_name = entry.name().to_string();
        let relative = safe_relative_path(&raw_name).ok_or_else(|| {
            KernelError::Module(format!("模块包内含非法路径: {raw_name}"))
        })?;
        let key = relative.to_string_lossy().replace('\\', "/").to_ascii_lowercase();
        if !names.insert(key) { return Err(KernelError::Module("模块包含重复或大小写冲突路径".into())); }
        unpacked = unpacked.checked_add(entry.size()).ok_or_else(|| KernelError::Module("模块包大小溢出".into()))?;
        if unpacked > 1024 * 1024 * 1024 || entry.size() > 512 * 1024 * 1024 {
            return Err(KernelError::Module("模块包解压大小超过上限".into()));
        }
        if entry.is_dir() {
            std::fs::create_dir_all(dest.join(relative))
                .map_err(|e| KernelError::Module(format!("创建解包目录失败: {e}")))?;
            continue;
        }

        extracted_files.insert(relative.to_string_lossy().replace('\\', "/"));
        let out_path = dest.join(&relative);
        if let Some(parent) = out_path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| KernelError::Module(format!("创建解包子目录失败: {e}")))?;
        }
        let mut out = std::fs::File::create(&out_path)
            .map_err(|e| KernelError::Module(format!("写出解包文件失败: {e}")))?;
        std::io::copy(&mut entry, &mut out)
            .map_err(|e| KernelError::Module(format!("解包写入失败: {e}")))?;
    }

    verify_inner_checksums(dest, manifest.is_frontend_only().then_some(&extracted_files))?;
    if manifest.is_frontend_only() {
        manifest.validate_frontend_files(dest)?;
    }

    Ok(ExtractedPackage {
        manifest,
        dir: dest.to_path_buf(),
    })
}

/// 把解包产出的目录**原子**提升为目标模块目录 `<modules_dir>/<id>`。
///
/// 同卷 `rename` 是原子的：一旦目标出现，它就是完整的。为避免「目标已存在」
/// （更新场景）导致 rename 失败，先把旧目录挪到旁路，失败可回滚。
pub fn promote_extracted(tmp_dir: &Path, modules_dir: &Path, id: &str) -> Result<PathBuf, KernelError> {
    let target = modules_dir.join(id);
    let backup = modules_dir.join(format!(".old-{id}"));

    let had_previous = target.exists();
    if had_previous {
        // 清掉可能残留的旧备份，再挪走当前版本。
        let _ = std::fs::remove_dir_all(&backup);
        std::fs::rename(&target, &backup).map_err(|e| {
            KernelError::Module(format!("暂存旧版本目录失败 {}: {e}", target.display()))
        })?;
    }

    match std::fs::rename(tmp_dir, &target) {
        Ok(()) => {
            if had_previous {
                let _ = std::fs::remove_dir_all(&backup);
            }
            Ok(target)
        }
        Err(e) => {
            // 回滚：把旧版本挪回原位，尽量不留破损状态。
            if had_previous {
                let _ = std::fs::rename(&backup, &target);
            }
            Err(KernelError::Module(format!(
                "安装模块落位失败 {}: {e}",
                target.display()
            )))
        }
    }
}

/// 校验包内 `manifest.sha256` 列出的每个文件（存在则校验）。
fn verify_inner_checksums(
    dest: &Path,
    required_files: Option<&std::collections::HashSet<String>>,
) -> Result<(), KernelError> {
    let checksum_path = dest.join(CHECKSUM_FILE);
    if !checksum_path.is_file() {
        if required_files.is_some() {
            return Err(KernelError::Module("纯前端模块包缺少 manifest.sha256".into()));
        }
        log::warn!("[package] no inner checksums; outer digest is identity, not publisher authentication");
        return Ok(());
    }
    let text = std::fs::read_to_string(checksum_path)?;
    let mut seen = std::collections::HashSet::new();
    let mut covered = std::collections::HashSet::new();
    for line in text.lines().filter(|v| !v.trim().is_empty()) {
        let (expected, rel) = line.split_once("  ").ok_or_else(|| KernelError::Module("模块包校验清单格式错误".into()))?;
        if expected.len() != 64 || !expected.bytes().all(|v| v.is_ascii_hexdigit()) || rel == CHECKSUM_FILE || !seen.insert(rel.to_ascii_lowercase()) {
            return Err(KernelError::Module("模块包校验清单摘要或重复条目错误".into()));
        }
        let relative = safe_relative_path(rel).ok_or_else(|| KernelError::Module("模块包校验清单含非法路径".into()))?;
        let canonical = relative.to_string_lossy().replace('\\', "/");
        if required_files.is_some() && (canonical != rel || rel.eq_ignore_ascii_case(CHECKSUM_FILE)) {
            return Err(KernelError::Module("模块包校验清单含非规范路径".into()));
        }
        covered.insert(canonical);
        let file = std::fs::File::open(dest.join(relative))?;
        let mut reader = std::io::BufReader::new(file);
        let mut hash = Sha256::new();
        std::io::copy(&mut reader, &mut hash)?;
        if !format!("{:x}", hash.finalize()).eq_ignore_ascii_case(expected) { return Err(KernelError::Module(format!("模块包文件校验失败: {rel}"))); }
    }
    if required_files.is_some_and(|files| {
        covered.len() + 1 != files.len() || !covered.iter().all(|path| files.contains(path))
    }) {
        return Err(KernelError::Module("纯前端模块包校验清单必须覆盖全部文件".into()));
    }
    Ok(())
}

/// 计算字节的 sha256 十六进制串。
#[cfg(test)]
fn hex_digest(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    let digest = hasher.finalize();
    let mut out = String::with_capacity(digest.len() * 2);
    for b in digest {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

/// 把 zip 条目名规范化为安全的相对路径；非法即返回 `None`。
///
/// 拒绝：绝对路径、盘符前缀、`..` 穿越、空 / `.` 组件、Windows 保留名。
///
/// 除解包外，[`crate::registry::frontend`] 的自定义协议也复用它，保证「包内路径」
/// 与「运行时取文件」两处用同一套安全规则。
pub(crate) fn safe_relative_path(raw: &str) -> Option<PathBuf> {
    // zip 规范用 `/` 分隔；Windows 上也可能出现 `\`，统一处理。
    let normalized = raw.replace('\\', "/");
    if normalized.starts_with('/') {
        return None;
    }
    if normalized.is_empty() {
        return None;
    }

    let mut out = PathBuf::new();
    for part in normalized.split('/') {
        if part.is_empty() || part == "." {
            continue;
        }
        if part == ".." {
            return None;
        }
        // 盘符形态（`C:`）或含冒号的组件一律拒绝（Windows ADS / 盘符）。
        if part.ends_with('.') || part.ends_with(' ') || part.chars().any(|c| c.is_control()) { return None; }
        if part.contains(':') {
            return None;
        }
        if is_reserved_name(part) {
            return None;
        }
        out.push(part);
    }

    if out.as_os_str().is_empty() {
        return None;
    }
    // 兜底：规范化后仍须为纯相对路径。
    if out.components().any(|c| !matches!(c, Component::Normal(_))) {
        return None;
    }
    Some(out)
}

/// Windows 保留设备名（大小写不敏感，含带扩展名形态如 `CON.txt`）。
fn is_reserved_name(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or(name).to_ascii_uppercase();
    matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL"
            | "COM1" | "COM2" | "COM3" | "COM4" | "COM5" | "COM6" | "COM7" | "COM8" | "COM9"
            | "LPT1" | "LPT2" | "LPT3" | "LPT4" | "LPT5" | "LPT6" | "LPT7" | "LPT8" | "LPT9"
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    /// 用 zip 写入器造一个模块包到临时文件。
    fn build_package(tag: &str, files: &[(&str, &[u8])]) -> PathBuf {
        static SEQ: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let n = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("cgl-pkg-{tag}-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("pkg.cglm");

        let file = std::fs::File::create(&path).unwrap();
        let mut zip = zip::ZipWriter::new(file);
        let opts: zip::write::SimpleFileOptions = zip::write::SimpleFileOptions::default();
        for (name, data) in files {
            zip.start_file(*name, opts).unwrap();
            zip.write_all(data).unwrap();
        }
        zip.finish().unwrap();
        path
    }

    const MANIFEST: &str = r#"{
      "schema_version": "1",
      "id": "copper-lamp.demo-tools",
      "i18n_namespace": "demo-tools",
      "display_name": "示例工具",
      "description": "示例模块",
      "author": { "name": "copper-lamp", "url": "https://github.com/copper-lamp" },
      "license": "MIT",
      "version": "0.1.0",
      "platforms": ["windows-x86_64", "android-arm64", "linux-x86_64", "windows-aarch64"],
      "launcher": { "min": "0.1.0", "max": null },
      "api_version": 1,
      "backend": { "crate": "copper-module-demo", "entry": "e", "artifact_glob": "target/release/copper_module_demo.dll" },
      "frontend": { "dist": "frontend/dist", "register": "register.js" },
      "permissions": [],
      "icon": "assets/icon.svg",
      "category": "utility"
    }"#;

    fn temp_dest(tag: &str) -> PathBuf {
        static SEQ: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let n = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("cgl-pkgout-{tag}-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn extracts_valid_package_and_reads_manifest() {
        let pkg = build_package(
            "ok",
            &[
                ("module.json", MANIFEST.as_bytes()),
                ("backend/copper_module_demo.so", b"dylib"),
                ("frontend/register.js", b"js"),
            ],
        );
        let dest = temp_dest("ok");
        let out = extract_package(&pkg, &dest).unwrap();
        assert_eq!(out.manifest.id, "copper-lamp.demo-tools");
        assert!(dest.join("backend/copper_module_demo.so").is_file());
        assert!(dest.join("frontend/register.js").is_file());

        let _ = std::fs::remove_dir_all(pkg.parent().unwrap());
        let _ = std::fs::remove_dir_all(&dest);
    }

    fn schema_three_manifest() -> Vec<u8> {
        let mut manifest: serde_json::Value = serde_json::from_str(MANIFEST).unwrap();
        manifest["schema_version"] = "3".into();
        manifest["frontend"]["sdk_version"] = 1.into();
        manifest.as_object_mut().unwrap().remove("backend");
        serde_json::to_vec(&manifest).unwrap()
    }

    #[test]
    fn frontend_package_requires_a_complete_checksum_manifest_and_entry() {
        let manifest = schema_three_manifest();
        let entry = b"export {};";
        let manifest_sum = format!("{}  module.json\n", hex_digest(&manifest));
        let all_sums = format!("{manifest_sum}{}  frontend/register.js\n", hex_digest(entry));
        for (tag, files, expected) in [
            ("valid", vec![(MANIFEST_FILE, manifest.as_slice()), ("frontend/register.js", entry.as_slice()), (CHECKSUM_FILE, all_sums.as_bytes())], true),
            ("missing-sums", vec![(MANIFEST_FILE, manifest.as_slice()), ("frontend/register.js", entry.as_slice())], false),
            ("incomplete-sums", vec![(MANIFEST_FILE, manifest.as_slice()), ("frontend/register.js", entry.as_slice()), (CHECKSUM_FILE, manifest_sum.as_bytes())], false),
            ("missing-entry", vec![(MANIFEST_FILE, manifest.as_slice()), (CHECKSUM_FILE, manifest_sum.as_bytes())], false),
            ("changed-entry", vec![(MANIFEST_FILE, manifest.as_slice()), ("frontend/register.js", b"changed".as_slice()), (CHECKSUM_FILE, all_sums.as_bytes())], false),
        ] {
            let archive = build_package(tag, &files);
            let dest = temp_dest(tag);
            let result = extract_package(&archive, &dest);
            assert_eq!(result.is_ok(), expected, "{tag}: {result:?}");
            let _ = std::fs::remove_dir_all(archive.parent().unwrap());
            let _ = std::fs::remove_dir_all(&dest);
        }
    }

    #[test]
    fn retired_node_package_is_rejected_before_extraction() {
        let mut manifest: serde_json::Value = serde_json::from_str(MANIFEST).unwrap();
        manifest["schema_version"] = "2".into();
        manifest["api_version"] = 2.into();
        manifest["runtime"] = serde_json::json!({"kind": "node", "entry": "runtime/run.mjs"});
        let manifest = serde_json::to_vec(&manifest).unwrap();
        let archive = build_package("retired-node", &[(MANIFEST_FILE, &manifest), ("runtime/run.mjs", b"payload")]);
        let dest = temp_dest("retired-node");
        let error = extract_package(&archive, &dest).unwrap_err();
        assert!(error.friendly().contains(super::super::manifest::NODE_MIGRATION_MESSAGE));
        assert!(!dest.exists());
        let _ = std::fs::remove_dir_all(archive.parent().unwrap());
    }

    #[test]
    fn rejects_traversal_and_absolute_entries() {
        for bad in ["../evil.txt", "a/../../evil.txt", "/abs.txt", "C:/win.txt", "CON"] {
            let pkg = build_package("bad", &[("module.json", MANIFEST.as_bytes()), (bad, b"x")]);
            let dest = temp_dest("bad");
            let err = extract_package(&pkg, &dest);
            assert!(err.is_err(), "条目 `{bad}` 必须被拒绝");
            assert!(!dest.join("evil.txt").exists());
            let _ = std::fs::remove_dir_all(pkg.parent().unwrap());
            let _ = std::fs::remove_dir_all(&dest);
        }
    }

    #[test]
    fn rejects_missing_manifest() {
        let pkg = build_package("nomani", &[("frontend/register.js", b"js")]);
        let dest = temp_dest("nomani");
        assert!(extract_package(&pkg, &dest).is_err());
        let _ = std::fs::remove_dir_all(pkg.parent().unwrap());
        let _ = std::fs::remove_dir_all(&dest);
    }

    #[test]
    fn promote_swaps_and_backs_up_existing() {
        let modules = temp_dest("promote");
        std::fs::create_dir_all(&modules).unwrap();
        // 已存在旧版本
        std::fs::create_dir_all(modules.join("copper-lamp.demo-tools")).unwrap();
        std::fs::write(modules.join("copper-lamp.demo-tools/old.txt"), b"old").unwrap();
        // 新解包临时目录
        let tmp = modules.join(".tmp-new");
        std::fs::create_dir_all(&tmp).unwrap();
        std::fs::write(tmp.join("new.txt"), b"new").unwrap();

        let target = promote_extracted(&tmp, &modules, "copper-lamp.demo-tools").unwrap();
        assert!(target.join("new.txt").is_file());
        assert!(!target.join("old.txt").exists(), "旧版本应被替换");
        assert!(!modules.join(".old-copper-lamp.demo-tools").exists(), "备份应被清理");

        let _ = std::fs::remove_dir_all(&modules);
    }

    #[test]
    fn rejects_duplicate_paths_and_wrong_inner_hash() {
        let pkg = build_package("duplicate", &[("module.json", MANIFEST.as_bytes()), ("MODULE.JSON", MANIFEST.as_bytes())]);
        let dest = temp_dest("duplicate");
        assert!(extract_package(&pkg, &dest).is_err());
        let _ = std::fs::remove_dir_all(pkg.parent().unwrap()); let _ = std::fs::remove_dir_all(dest);
        let hashline = format!("{}  module.json\n", "0".repeat(64));
        let pkg = build_package("hash", &[("module.json", MANIFEST.as_bytes()), ("manifest.sha256", hashline.as_bytes())]);
        let dest = temp_dest("hash"); assert!(extract_package(&pkg, &dest).is_err());
        let _ = std::fs::remove_dir_all(pkg.parent().unwrap()); let _ = std::fs::remove_dir_all(dest);
    }

    #[test]
    fn safe_relative_path_rules() {
        assert!(safe_relative_path("file.").is_none());
        assert!(safe_relative_path("file ").is_none());
        assert!(safe_relative_path("frontend/register.js").is_some());
        assert!(safe_relative_path("a\\b.js").is_some());
        assert!(safe_relative_path("../x").is_none());
        assert!(safe_relative_path("/x").is_none());
        assert!(safe_relative_path("C:/x").is_none());
        assert!(safe_relative_path("COM1").is_none());
        assert!(safe_relative_path("con.txt").is_none());
    }
}
