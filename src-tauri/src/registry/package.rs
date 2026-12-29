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

use std::collections::{HashMap, HashSet};
use std::fs::{self, File, Metadata, OpenOptions};
use std::io::{self, BufReader, Read, Seek, SeekFrom, Write};
use std::path::{Component, Path, PathBuf};

use sha2::{Digest, Sha256};

use crate::error::KernelError;
use crate::registry::manifest::ModuleManifest;
use crate::services::registry::model::Platform;

/// 包内清单文件名。
pub const MANIFEST_FILE: &str = "module.json";
/// 包内逐文件校验清单文件名。
pub const CHECKSUM_FILE: &str = "manifest.sha256";
const MIB: u64 = 1024 * 1024;
pub(super) const MAX_WASM_IMAGE: u64 = 64 * MIB;
const MAX_ENTRIES: usize = 10_000;
const MAX_MANIFEST: u64 = MIB;
const MAX_CHECKSUMS: u64 = 4 * MIB;
const MAX_ENTRY: u64 = 512 * MIB;
const MAX_TOTAL: u64 = 1024 * MIB;
const MAX_NATIVE_PATH: usize = 240;
const MAX_CENTRAL_DIRECTORY: u64 = 16 * MIB;

/// 解包结果：目标目录内的清单。
#[derive(Debug)]
pub struct ExtractedPackage {
    /// 已解析并通过语义校验的容器根清单。
    pub manifest: ModuleManifest,
    /// 解包落点目录。
    pub dir: PathBuf,
    /// Digest from the verified archive, not a later read of the installed checksum file.
    pub native_executable_sha256: Option<String>,
}

#[derive(Debug)]
struct PackageEntry {
    name: String,
    relative: PathBuf,
    is_dir: bool,
    size: u64,
}

/// Preview metadata only. Complete archive and payload checks run during install.
pub(crate) fn inspect_manifest(archive: &Path) -> Result<ModuleManifest, KernelError> {
    let mut zip = zip::ZipArchive::new(BufReader::new(File::open(archive)?))
        .map_err(|e| KernelError::Module(format!("模块包不是合法的 zip 容器: {e}")))?;
    let manifest = read_root_manifest(&mut zip)?;
    super::modules::validate_host_schema(&manifest)?;
    Ok(manifest)
}

fn read_root_manifest(zip: &mut zip::ZipArchive<impl Read + Seek>) -> Result<ModuleManifest, KernelError> {
    let mut entry = zip.by_name(MANIFEST_FILE)
        .map_err(|e| KernelError::Module(format!("模块包缺少根清单: {e}")))?;
    if !entry.is_file() || entry.size() > MAX_MANIFEST {
        return Err(KernelError::Module("模块包根清单不是普通文件或超过 1 MiB".into()));
    }
    let mut raw = Vec::new();
    copy_bounded(&mut entry, &mut raw, MAX_MANIFEST)?;
    if raw.len() as u64 != entry.size() {
        return Err(KernelError::Module("模块包根清单实际大小与声明不一致".into()));
    }
    ModuleManifest::parse_and_validate(&raw)
}

/// 把 .cglm 解包到调用方提供的空暂存目录。失败时不留下解包内容。
pub fn extract_package(archive_path: &Path, dest: &Path) -> Result<ExtractedPackage, KernelError> {
    extract_archive(archive_path, dest, super::modules::validate_host_schema)
}

fn extract_archive(archive_path: &Path, dest: &Path, admit: impl FnOnce(&ModuleManifest) -> Result<(), KernelError>) -> Result<ExtractedPackage, KernelError> {
    let file = File::open(archive_path).map_err(|e| {
        KernelError::Module(format!("打开模块包失败 {}: {e}", archive_path.display()))
    })?;
    let mut reader = BufReader::new(file);
    let (central_offset, count) = preflight_zip(&mut reader)?;
    let mut zip = zip::ZipArchive::new(reader)
        .map_err(|e| KernelError::Module(format!("模块包不是合法的 zip 容器: {e}")))?;

    if zip.offset() != 0 || zip.central_directory_start() != central_offset || zip.len() != count {
        return Err(KernelError::Module("模块包 ZIP 中央目录不一致或包含重复路径".into()));
    }

    let manifest = read_root_manifest(&mut zip)?;

    admit(&manifest)?;
    let entries = inspect_entries(&mut zip, &manifest)?;
    match fs::symlink_metadata(dest) {
        Ok(meta) if meta.is_dir() && !is_link(&meta) && fs::read_dir(dest)?.next().is_none() => {}
        Ok(_) => return Err(KernelError::Module("解包目标必须是空的普通目录".into())),
        Err(e) if e.kind() == io::ErrorKind::NotFound => fs::create_dir_all(dest)?,
        Err(e) => return Err(e.into()),
    }
    let result = extract_entries(&mut zip, dest, &manifest, &entries);
    match result {
        Ok(native_executable_sha256) => Ok(ExtractedPackage {
            manifest,
            dir: dest.to_path_buf(),
            native_executable_sha256,
        }),
        Err(err) => {
            if let Err(cleanup) = fs::remove_dir_all(dest) {
                log::warn!("[package] failed to clear rejected staging directory: {cleanup}");
            }
            Err(err)
        }
    }
}

// Bound allocation before zip::ZipArchive indexes the central directory. Walk the
// physical records too: zip 2.x otherwise collapses exact duplicate names.
fn preflight_zip(reader: &mut (impl Read + Seek)) -> Result<(u64, usize), KernelError> {
    const END_LEN: usize = 22;
    const CENTRAL_LEN: usize = 46;
    let bad = || KernelError::Module("模块包 ZIP 中央目录格式无效或超限".into());
    let len = reader.seek(SeekFrom::End(0))?;
    if !(END_LEN as u64..=MAX_TOTAL + 32 * MIB).contains(&len) {
        return Err(bad());
    }
    let tail_len = (len as usize).min(END_LEN + u16::MAX as usize);
    let tail_start = len - tail_len as u64;
    reader.seek(SeekFrom::Start(tail_start))?;
    let mut tail = vec![0; tail_len];
    reader.read_exact(&mut tail)?;
    let eocd = (0..=tail_len - END_LEN).rev().find(|&i| {
        tail[i..i + 4] == *b"PK\x05\x06"
            && i + END_LEN + le16(&tail, i + 20) as usize == tail_len
    }).ok_or_else(bad)?;
    let end_offset = tail_start + eocd as u64;
    let end = &tail[eocd..];
    if le16(end, 4) != 0 || le16(end, 6) != 0 || le16(end, 8) != le16(end, 10) {
        return Err(bad());
    }
    let mut count = u64::from(le16(end, 10));
    let mut central_len = u64::from(le32(end, 12));
    let mut central_offset = u64::from(le32(end, 16));
    let mut central_end = end_offset;
    // A ZIP64 footer is optional for these bounded sizes; accept the standard
    // single-volume form (including writers that always emit it).
    if end_offset >= 20 {
        reader.seek(SeekFrom::Start(end_offset - 20))?;
        let mut locator = [0; 20];
        reader.read_exact(&mut locator)?;
        if locator[..4] == *b"PK\x06\x07" {
            let zip64_offset = le64(&locator, 8);
            if le32(&locator, 4) != 0 || le32(&locator, 16) != 1 || zip64_offset > end_offset.saturating_sub(76) {
                return Err(bad());
            }
            reader.seek(SeekFrom::Start(zip64_offset))?;
            let mut end64 = [0; 56];
            reader.read_exact(&mut end64)?;
            if end64[..4] != *b"PK\x06\x06" || le64(&end64, 4) < 44
                || zip64_offset.checked_add(12).and_then(|v| v.checked_add(le64(&end64, 4))) != Some(end_offset - 20)
                || le32(&end64, 16) != 0 || le32(&end64, 20) != 0 || le64(&end64, 24) != le64(&end64, 32)
            {
                return Err(bad());
            }
            count = le64(&end64, 32);
            central_len = le64(&end64, 40);
            central_offset = le64(&end64, 48);
            central_end = zip64_offset;
        }
    }
    if count > MAX_ENTRIES as u64 || central_len > MAX_CENTRAL_DIRECTORY
        || central_offset.checked_add(central_len) != Some(central_end)
    {
        return Err(bad());
    }
    reader.seek(SeekFrom::Start(central_offset))?;
    let mut offset = central_offset;
    let mut names = HashSet::new();
    for _ in 0..count {
        let mut entry = [0; CENTRAL_LEN];
        if central_end - offset < CENTRAL_LEN as u64 {
            return Err(bad());
        }
        reader.read_exact(&mut entry)?;
        if entry[..4] != *b"PK\x01\x02" || le16(&entry, 34) != 0 {
            return Err(bad());
        }
        let name_len = usize::from(le16(&entry, 28));
        let other_len = u64::from(le16(&entry, 30)) + u64::from(le16(&entry, 32));
        offset += CENTRAL_LEN as u64 + name_len as u64 + other_len;
        if offset > central_end || name_len == 0 {
            return Err(bad());
        }
        // FILE_ATTRIBUTE_REPARSE_POINT is not exposed by zip::ZipFile.
        if le32(&entry, 38) & 0x400 != 0 {
            return Err(KernelError::Module("模块包含重解析点，拒绝解包".into()));
        }
        let mut name = vec![0; name_len];
        reader.read_exact(&mut name)?;
        if !names.insert(name) {
            return Err(KernelError::Module("模块包含重复 ZIP 路径".into()));
        }
        reader.seek(SeekFrom::Start(offset))?;
    }
    if offset != central_end {
        return Err(bad());
    }
    reader.seek(SeekFrom::Start(0))?;
    Ok((central_offset, count as usize))
}

fn inspect_entries<R: Read + Seek>(zip: &mut zip::ZipArchive<R>, manifest: &ModuleManifest) -> Result<Vec<PackageEntry>, KernelError> {
    let mut names = HashSet::new();
    let mut native_nodes = HashMap::new();
    let mut declared_total = 0u64;
    let mut entries = Vec::with_capacity(zip.len());
    for index in 0..zip.len() {
        let entry = zip.by_index(index).map_err(|e| KernelError::Module(format!("读取模块包条目失败: {e}")))?;
        let is_dir = entry.is_dir();
        let kind = entry.unix_mode().unwrap_or(0) & 0o170000;
        if entry.is_symlink() || (kind != 0 && kind != if is_dir { 0o040000 } else { 0o100000 }) {
            return Err(KernelError::Module("模块包含链接或非普通条目，拒绝解包".into()));
        }
        let raw = entry.name();
        let relative = safe_relative_path(raw).ok_or_else(|| KernelError::Module(format!("模块包内含非法路径: {raw:?}")))?;
        let name = relative.to_string_lossy().replace('\\', "/");
        if !names.insert(name.to_uppercase()) {
            return Err(KernelError::Module("模块包含重复或大小写冲突路径".into()));
        }
        if manifest.requires_strict_package() {
            let exact = if is_dir { raw.strip_suffix('/') } else { Some(raw) };
            if exact != Some(name.as_str()) || name.len() > MAX_NATIVE_PATH
                || entry.name_raw() != raw.as_bytes() || is_dir && entry.size() != 0
            {
                return Err(KernelError::Module(format!("原生模块包包含非规范路径或目录: {raw:?}")));
            }
            register_native_path(&mut native_nodes, &name, is_dir)?;
            if manifest.is_v5() && !is_dir {
                let lower = name.to_ascii_lowercase();
                let declared = manifest.native_backend().is_some_and(|b| manifest.platforms.iter().any(|p| b.entrypoint_for(p) == Some(name.as_str())));
                if [".so", ".dll", ".exe", ".dylib"].iter().any(|ext| lower.ends_with(*ext)) || ((lower.starts_with("backend/") || lower.ends_with(".wasm"))
                    && (!declared || entry.size() > MAX_WASM_IMAGE)) {
                    return Err(KernelError::Module("新版扩展只允许声明的 WASM 后端".into()));
                }
            }
        }
        let size = entry.size();
        declared_total = declared_total.checked_add(size).ok_or_else(|| KernelError::Module("模块包大小溢出".into()))?;
        if declared_total > MAX_TOTAL || size > entry_limit(&name, manifest.requires_strict_package()) {
            return Err(KernelError::Module("模块包解压大小超过上限".into()));
        }
        entries.push(PackageEntry { name, relative, is_dir, size });
    }
    Ok(entries)
}

fn register_native_path(nodes: &mut HashMap<String, (String, bool)>, name: &str, is_dir: bool) -> Result<(), KernelError> {
    for index in name.match_indices('/').map(|(index, _)| index).chain(std::iter::once(name.len())) {
        let prefix = &name[..index];
        let directory = index < name.len() || is_dir;
        let (existing, existing_directory) = nodes.entry(prefix.to_uppercase()).or_insert_with(|| (prefix.to_owned(), directory));
        if existing.as_str() != prefix || *existing_directory != directory {
            return Err(KernelError::Module(format!("原生模块包含冲突的目录或文件路径: {name:?}")));
        }
    }
    Ok(())
}

fn entry_limit(name: &str, native: bool) -> u64 {
    match name {
        MANIFEST_FILE => MAX_MANIFEST,
        CHECKSUM_FILE if native => MAX_CHECKSUMS,
        _ => MAX_ENTRY,
    }
}

fn extract_entries<R: Read + Seek>(zip: &mut zip::ZipArchive<R>, dest: &Path, manifest: &ModuleManifest, entries: &[PackageEntry]) -> Result<Option<String>, KernelError> {
    let root = manifest.requires_strict_package().then(|| fs::canonicalize(dest)).transpose()?;
    let mut actual_total = 0u64;
    let mut files = HashSet::new();
    for (index, item) in entries.iter().enumerate() {
        let path = dest.join(&item.relative);
        if item.is_dir {
            fs::create_dir_all(&path)?;
            if let Some(root) = root.as_deref() {
                check_extracted_path(root, &path, &item.relative)?;
            }
            continue;
        }
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut entry = zip.by_index(index).map_err(|e| KernelError::Module(format!("读取模块包条目失败: {e}")))?;
        let mut out = OpenOptions::new().write(true).create_new(true).open(&path)?;
        if let Some(root) = root.as_deref() {
            check_extracted_path(root, &path, &item.relative)?;
        }
        let actual = copy_bounded(&mut entry, &mut out, item.size.min(MAX_TOTAL - actual_total))?;
        if actual != item.size {
            return Err(KernelError::Module(format!("模块包条目实际大小与声明不一致: {:?}", item.name)));
        }
        actual_total += actual;
        files.insert(item.name.clone());
    }

    let native_entries: HashSet<_> = manifest.native_backend().into_iter().flat_map(|backend| {
        manifest.platforms.iter().filter_map(|platform| backend.entrypoint_for(platform))
    }).collect();
    let checksums = verify_inner_checksums(dest, manifest.uses_frontend_sdk().then_some(&files), manifest.requires_strict_package(), &native_entries)?;
    if manifest.uses_frontend_sdk() {
        let frontend = format!("frontend/{}", manifest.frontend.register);
        if manifest.requires_strict_package() && !files.contains(&frontend) {
            return Err(KernelError::Module(format!("缺少声明的模块前端入口: {frontend:?}")));
        }
        manifest.validate_frontend_files(dest)?;
    }
    let mut pin = None;
    let current = Platform::current();
    if let Some(backend) = manifest.native_backend() {
        let mut checked_wasm = HashSet::new();
        for platform in &manifest.platforms {
            let entry = backend.entrypoint_for(platform).ok_or_else(|| KernelError::Module(format!("缺少 {platform} 后端入口")))?;
            let expected = checksums.get(entry).ok_or_else(|| KernelError::Module(format!("模块包缺少后端入口或对应摘要: {entry:?}")))?;
            if manifest.is_v5() && !checked_wasm.insert(entry) {
                if current.as_ref().is_some_and(|p| p.as_str() == platform) { pin = Some(expected.clone()); }
                continue;
            }
            let verified = verify_native_image_for(dest, manifest, platform, expected)?;
            if current.as_ref().is_some_and(|current| current.as_str() == platform) {
                #[cfg(unix)]
                if platform == "linux-x86_64" {
                    use std::os::unix::fs::PermissionsExt;
                    verified._image.set_permissions(fs::Permissions::from_mode(0o755))?;
                }
                pin = Some(expected.clone());
            }
        }
    }
    Ok(pin)
}

fn check_extracted_path(root: &Path, path: &Path, relative: &Path) -> Result<(), KernelError> {
    if fs::canonicalize(path)?.strip_prefix(root).ok() != Some(relative) {
        return Err(KernelError::Module(format!("原生模块包条目产生文件系统别名: {}", relative.display())));
    }
    Ok(())
}

fn copy_bounded(reader: &mut impl Read, writer: &mut impl Write, limit: u64) -> Result<u64, KernelError> {
    let mut bounded = reader.take(limit);
    let actual = io::copy(&mut bounded, writer)?;
    let mut extra = [0];
    if bounded.into_inner().read(&mut extra)? != 0 {
        return Err(KernelError::Module("模块包实际解压大小超过上限".into()));
    }
    Ok(actual)
}

fn le16(bytes: &[u8], offset: usize) -> u16 {
    u16::from_le_bytes(bytes[offset..offset + 2].try_into().expect("fixed-length header"))
}

fn le32(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(bytes[offset..offset + 4].try_into().expect("fixed-length header"))
}

fn le64(bytes: &[u8], offset: usize) -> u64 {
    u64::from_le_bytes(bytes[offset..offset + 8].try_into().expect("fixed-length header"))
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

/// Verify each listed file; require complete and case-exact coverage for SDK modules.
fn verify_inner_checksums(
    dest: &Path,
    required_files: Option<&HashSet<String>>,
    strict: bool,
    native_entries: &HashSet<&str>,
) -> Result<HashMap<String, String>, KernelError> {
    let checksum_path = dest.join(CHECKSUM_FILE);
    if !checksum_path.is_file() || (strict && required_files.is_none_or(|files| !files.contains(CHECKSUM_FILE))) {
        if required_files.is_some() {
            return Err(KernelError::Module("模块包缺少根校验清单 manifest.sha256".into()));
        }
        log::warn!("[package] no inner checksums; outer digest is identity, not publisher authentication");
        return Ok(HashMap::new());
    }
    let mut reader = BufReader::new(File::open(checksum_path)?);
    let mut text = String::new();
    if strict {
        reader.by_ref().take(MAX_CHECKSUMS + 1).read_to_string(&mut text)?;
        if text.len() as u64 > MAX_CHECKSUMS {
            return Err(KernelError::Module("模块包校验清单超过 4 MiB".into()));
        }
    } else {
        reader.read_to_string(&mut text)?;
    }
    let mut seen = HashSet::new();
    let mut covered = HashSet::new();
    let mut native_digests = HashMap::new();
    for line in text.lines().filter(|v| strict || !v.trim().is_empty()) {
        let (expected, rel) = line.split_once("  ").ok_or_else(|| KernelError::Module("模块包校验清单格式错误".into()))?;
        if !is_sha256(expected) || rel == CHECKSUM_FILE || !seen.insert(rel.to_uppercase()) {
            return Err(KernelError::Module("模块包校验清单摘要或重复条目错误".into()));
        }
        let relative = safe_relative_path(rel).ok_or_else(|| KernelError::Module("模块包校验清单含非法路径".into()))?;
        let canonical = relative.to_string_lossy().replace('\\', "/");
        if required_files.is_some_and(|files| canonical != rel || rel.eq_ignore_ascii_case(CHECKSUM_FILE) || !files.contains(rel)) {
            return Err(KernelError::Module("模块包校验清单含非规范路径或引用包外文件".into()));
        }
        covered.insert(canonical);
        if native_entries.contains(rel) {
            // Each native checksum and executable format are checked on the same handle.
            native_digests.insert(rel.to_owned(), expected.to_ascii_lowercase());
            continue;
        }
        let mut file = BufReader::new(File::open(dest.join(relative))?);
        if !digest_file(&mut file)?.eq_ignore_ascii_case(expected) {
            return Err(KernelError::Module(format!("模块包文件校验失败: {rel:?}")));
        }
    }
    if required_files.is_some_and(|files| !covered.contains(MANIFEST_FILE) || covered.len() + 1 != files.len()) {
        return Err(KernelError::Module("模块包校验清单必须覆盖全部文件（不含自身）".into()));
    }
    Ok(native_digests)
}

fn is_sha256(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn digest_file(reader: &mut impl Read) -> Result<String, KernelError> {
    let mut hash = Sha256::new();
    copy_bounded(reader, &mut hash, MAX_ENTRY)?;
    Ok(format!("{:x}", hash.finalize()))
}

/// Keep this guard alive until process creation returns. On Windows, the open
/// handles deny writes/deletion of the verified image and its parent directories.
/// The caller must supply the trusted module install root, not an arbitrary path.
#[derive(Debug)]
pub struct VerifiedNativeExecutable {
    path: PathBuf,
    _image: File,
    #[cfg(windows)]
    _directories: Vec<File>,
}

impl VerifiedNativeExecutable {
    pub fn path(&self) -> &Path {
        &self.path
    }

    #[cfg(windows)]
    pub(crate) fn wasm_bytes(&mut self) -> io::Result<Vec<u8>> {
        self._image.rewind()?;
        let len = self._image.metadata()?.len();
        if !(8..=MAX_WASM_IMAGE).contains(&len) { return Err(io::ErrorKind::InvalidData.into()); }
        let mut bytes = vec![0; len as usize];
        self._image.read_exact(&mut bytes)?;
        Ok(bytes)
    }

    /// Stage the exact receipt-pinned bytes into a freshly created app-internal
    /// image. External storage is not a valid Android linker source.
    #[cfg(all(target_os = "android", target_arch = "aarch64"))]
    pub(crate) fn stage_android_image(&mut self, root: &Path, session: uuid::Uuid, expected_sha256: &str) -> Result<PathBuf, KernelError> {
        use std::os::unix::fs::PermissionsExt;
        fs::create_dir_all(root)?;
        let root = fs::canonicalize(root)?;
        if !root.is_dir() {
            return Err(KernelError::Module("Android 扩展镜像目录不可用".into()));
        }
        let mut staged = tempfile::NamedTempFile::new_in(&root)?;
        // Android 14 requires a dynamic image to be marked read-only before
        // writing through the already-open descriptor. Never chmod the source.
        staged.as_file().set_permissions(fs::Permissions::from_mode(0o400))?;
        self._image.rewind()?;
        copy_bounded(&mut self._image, staged.as_file_mut(), MAX_WASM_IMAGE)?;
        // Already validated on the pinned descriptor. Recheck the staged digest, not a second instance.
        staged.as_file_mut().rewind()?;
        if !digest_file(staged.as_file_mut())?.eq_ignore_ascii_case(expected_sha256) {
            return Err(KernelError::Module("Android 扩展镜像暂存摘要不匹配".into()));
        }
        staged.as_file().sync_all()?;
        let target = root.join(format!("{session}.wasm"));
        drop(staged.persist_noclobber(&target).map_err(|e| e.error)?);
        Ok(target)
    }
}

/// Capture the SHA-256 of a staged native image. Prefer the digest already
/// returned by extract_package when persisting installation metadata.
pub fn native_entrypoint_sha256(install_root: &Path, manifest: &ModuleManifest) -> Result<String, KernelError> {
    let platform = current_native_platform()?;
    let (_, digest) = inspect_native_image_for(install_root, manifest, platform.as_str())?;
    Ok(digest)
}

/// Revalidate the native binary immediately before spawning. expected_sha256 must
/// be a trusted digest captured at install, not read from the installed package.
pub fn verify_native_executable(
    install_root: &Path,
    manifest: &ModuleManifest,
    expected_sha256: &str,
) -> Result<VerifiedNativeExecutable, KernelError> {
    let platform = current_native_platform()?;
    verify_native_image_for(install_root, manifest, platform.as_str(), expected_sha256)
}

fn current_native_platform() -> Result<Platform, KernelError> {
    Platform::current().ok_or_else(|| KernelError::Module("当前平台不支持原生模块后端".into()))
}

fn verify_native_image_for(
    install_root: &Path,
    manifest: &ModuleManifest,
    platform: &str,
    expected_sha256: &str,
) -> Result<VerifiedNativeExecutable, KernelError> {
    if !is_sha256(expected_sha256) {
        return Err(KernelError::Module("原生模块安装摘要无效".into()));
    }
    let (verified, digest) = inspect_native_image_for(install_root, manifest, platform)?;
    if !digest.eq_ignore_ascii_case(expected_sha256) {
        return Err(KernelError::Module("原生模块可执行文件 SHA-256 与安装摘要不符".into()));
    }
    // Android refuses to map a writable file into a process. Seal the verified
    // image before anything can dlopen it, and never fall back to writable.
    #[cfg(target_os = "android")]
    if platform == "android-arm64" && !manifest.is_v5() {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&verified.path, fs::Permissions::from_mode(0o444))
            .map_err(|_| KernelError::Module("无法把原生模块镜像置为只读，拒绝装载".into()))?;
    }
    Ok(verified)
}

fn inspect_native_image_for(
    install_root: &Path,
    manifest: &ModuleManifest,
    platform: &str,
) -> Result<(VerifiedNativeExecutable, String), KernelError> {
    let bad_path = || KernelError::Module("原生模块路径不能越过安装目录或包含链接".into());
    let backend = manifest.native_backend().ok_or_else(|| KernelError::Module("模块没有原生后端".into()))?;
    let relative = backend.entrypoint_path(platform)?;
    let meta = fs::symlink_metadata(install_root)?;
    if !meta.is_dir() || is_link(&meta) {
        return Err(bad_path());
    }
    let root = fs::canonicalize(install_root)?;
    #[cfg(windows)]
    let mut directories = vec![lock_directory(&root)?];
    let mut path = root.clone();
    let mut components = relative.components().peekable();
    while let Some(part) = components.next() {
        path.push(part.as_os_str());
        let meta = fs::symlink_metadata(&path)?;
        if is_link(&meta) {
            return Err(bad_path());
        }
        if components.peek().is_some() {
            if !meta.is_dir() {
                return Err(bad_path());
            }
            #[cfg(windows)]
            directories.push(lock_directory(&path)?);
        } else if !meta.is_file() {
            return Err(bad_path());
        }
    }
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.share_mode(0x1).custom_flags(0x0020_0000); // FILE_SHARE_READ, FILE_FLAG_OPEN_REPARSE_POINT
    }
    let mut image = options.open(&path)?;
    let meta = image.metadata()?;
    let canonical = fs::canonicalize(&path)?;
    if !meta.is_file() || is_link(&meta)
        || canonical.strip_prefix(&root).ok() != Some(relative.as_path())
    {
        return Err(bad_path());
    }
    if meta.len() > MAX_ENTRY {
        return Err(KernelError::Module("原生模块可执行文件超过大小上限".into()));
    }
    match platform {
        _ if manifest.is_v5() => validate_wasm(&mut image, meta.len())?,
        "windows-x86_64" => validate_windows_pe(&mut image, meta.len(), 0x8664)?,
        "windows-aarch64" => validate_windows_pe(&mut image, meta.len(), 0xaa64)?,
        "linux-x86_64" => validate_linux_x64_elf(&mut image, meta.len())?,
        "android-arm64" => validate_android_arm64_elf(&mut image, meta.len())?,
        _ => return Err(KernelError::Module(format!("不支持的原生模块平台: {platform}"))),
    }
    image.rewind()?;
    let digest = digest_file(&mut BufReader::new(&mut image))?;
    Ok((VerifiedNativeExecutable {
        path: canonical,
        _image: image,
        #[cfg(windows)]
        _directories: directories,
    }, digest))
}

fn is_link(meta: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 { // FILE_ATTRIBUTE_REPARSE_POINT (incl. junctions)
            return true;
        }
    }
    meta.file_type().is_symlink()
}

#[cfg(windows)]
fn lock_directory(path: &Path) -> Result<File, KernelError> {
    use std::os::windows::fs::OpenOptionsExt;
    // FILE_FLAG_BACKUP_SEMANTICS allows a directory handle; OPEN_REPARSE_POINT
    // means a concurrent link substitution is detected by the handle itself.
    let handle = OpenOptions::new().read(true).share_mode(0x1).custom_flags(0x0220_0000).open(path)?;
    let meta = handle.metadata()?;
    if !meta.is_dir() || is_link(&meta) {
        return Err(KernelError::Module("原生模块安装目录包含链接或不是普通目录".into()));
    }
    Ok(handle)
}

/// Check the PE/COFF image headers and section bounds, not merely the filename or
/// the DOS magic. The Windows loader remains responsible for loading the image.
fn validate_windows_pe(reader: &mut (impl Read + Seek), len: u64, machine: u16) -> Result<(), KernelError> {
    let bad = || KernelError::Module("原生模块入口必须是匹配目标架构的 Windows PE32+ 可执行文件（非 DLL）".into());
    let mut dos = [0; 64];
    reader.read_exact(&mut dos).map_err(|_| bad())?;
    let pe_offset = u64::from(le32(&dos, 0x3c));
    if &dos[..2] != b"MZ" || pe_offset < dos.len() as u64 || pe_offset + 24 > len {
        return Err(bad());
    }
    reader.seek(SeekFrom::Start(pe_offset))?;
    let mut coff = [0; 24];
    reader.read_exact(&mut coff).map_err(|_| bad())?;
    let sections = u64::from(le16(&coff, 6));
    let optional_size = u64::from(le16(&coff, 20));
    let flags = le16(&coff, 22);
    let table_end = pe_offset + 24 + optional_size + sections * 40;
    if &coff[..4] != b"PE\0\0" || le16(&coff, 4) != machine
        || !(1..=96).contains(&sections) || optional_size < 112 || table_end > len
        || flags & 0x0002 == 0 || flags & 0x3000 != 0
    {
        return Err(bad());
    }
    let mut optional = [0; 112];
    reader.read_exact(&mut optional).map_err(|_| bad())?;
    let entry_rva = u64::from(le32(&optional, 16));
    let image_size = u64::from(le32(&optional, 56));
    let headers_size = u64::from(le32(&optional, 60));
    let directories = u64::from(le32(&optional, 108));
    if le16(&optional, 0) != 0x20b || !matches!(le16(&optional, 68), 2 | 3)
        || entry_rva == 0 || entry_rva >= image_size || headers_size < table_end || headers_size > len
        || 112 + directories * 8 > optional_size
    {
        return Err(bad());
    }
    reader.seek(SeekFrom::Start(pe_offset + 24 + optional_size))?;
    let mut found_entry = false;
    for _ in 0..sections {
        let mut section = [0; 40];
        reader.read_exact(&mut section).map_err(|_| bad())?;
        let address = u64::from(le32(&section, 12));
        let data_size = u64::from(le32(&section, 16));
        let data_offset = u64::from(le32(&section, 20));
        let executable = le32(&section, 36) & 0x2000_0000 != 0;
        if data_size > 0 && (data_offset < headers_size || data_offset + data_size > len) {
            return Err(bad());
        }
        if executable && (address..address + data_size).contains(&entry_rva) {
            found_entry = true;
        }
    }
    if !found_entry {
        return Err(bad());
    }
    Ok(())
}

// ELF64 little-endian image classification. A dynamic ELF executable has an
// interpreter or DT_FLAGS_1/DF_1_PIE (including static PIE); ET_DYN alone is
// not sufficient to distinguish a process image from a shared library.
fn validate_linux_x64_elf(reader: &mut (impl Read + Seek), len: u64) -> Result<(), KernelError> {
    const ET_EXEC: u16 = 2;
    const ET_DYN: u16 = 3;
    const PT_LOAD: u32 = 1;
    const PT_DYNAMIC: u32 = 2;
    const PT_INTERP: u32 = 3;
    const PF_X: u32 = 1;
    let bad = || KernelError::Module("原生模块入口不是匹配目标架构及类型的 ELF64 文件".into());
    let mut header = [0; 64];
    reader.read_exact(&mut header).map_err(|_| bad())?;
    let file_type = le16(&header, 16);
    let entry = le64(&header, 24);
    let phoff = le64(&header, 32);
    let phnum = u64::from(le16(&header, 56));
    if &header[..4] != b"\x7fELF" || header[4..7] != [2, 1, 1]
        || le16(&header, 18) != 62 || le32(&header, 20) != 1
        || le16(&header, 52) != 64 || le16(&header, 54) != 56
        || !(1..=1024).contains(&phnum) || phoff < 64
        || phoff.checked_add(phnum * 56).is_none_or(|end| end > len)
        || !matches!(file_type, ET_EXEC | ET_DYN)
    {
        return Err(bad());
    }
    let mut entry_executable = false;
    let mut interpreter = false;
    let mut dynamic = None;
    for n in 0..phnum {
        reader.seek(SeekFrom::Start(phoff + n * 56))?;
        let mut ph = [0; 56];
        reader.read_exact(&mut ph).map_err(|_| bad())?;
        let ty = le32(&ph, 0);
        let flags = le32(&ph, 4);
        let offset = le64(&ph, 8);
        let address = le64(&ph, 16);
        let size = le64(&ph, 32);
        let mem_size = le64(&ph, 40);
        if size > 0 && offset.checked_add(size).is_none_or(|end| end > len) {
            return Err(bad());
        }
        match ty {
            PT_LOAD => {
                if size > mem_size || address.checked_add(mem_size).is_none() {
                    return Err(bad());
                }
                entry_executable |= flags & PF_X != 0 && entry >= address && entry - address < size;
            }
            PT_DYNAMIC => {
                if dynamic.replace((offset, size)).is_some() || size < 16 || size % 16 != 0 {
                    return Err(bad());
                }
            }
            PT_INTERP => {
                if interpreter || !(2..=4096).contains(&size) {
                    return Err(bad());
                }
                reader.seek(SeekFrom::Start(offset))?;
                let mut name = vec![0; size as usize];
                reader.read_exact(&mut name).map_err(|_| bad())?;
                if name[..name.len() - 1].contains(&0) || name[0] != b'/' || name.last() != Some(&0) {
                    return Err(bad());
                }
                interpreter = true;
            }
            _ => {}
        }
    }
    if entry == 0 || !entry_executable {
        return Err(bad());
    }
    if file_type == ET_DYN && !interpreter {
        let (offset, size) = dynamic.ok_or_else(bad)?;
        if !elf_dynamic_has_pie(reader, offset, size)? {
            return Err(bad());
        }
    }
    Ok(())
}

fn elf_dynamic_has_pie(reader: &mut (impl Read + Seek), offset: u64, size: u64) -> Result<bool, KernelError> {
    const DT_NULL: u64 = 0;
    const DT_FLAGS_1: u64 = 0x6fff_fffb;
    const DF_1_PIE: u64 = 0x0800_0000;
    reader.seek(SeekFrom::Start(offset))?;
    let mut pie = false;
    for _ in 0..(size / 16).min(4096) {
        let mut entry = [0; 16];
        reader.read_exact(&mut entry)?;
        match le64(&entry, 0) {
            DT_NULL => return Ok(pie),
            DT_FLAGS_1 => pie |= le64(&entry, 8) & DF_1_PIE != 0,
            _ => {}
        }
    }
    Ok(false)
}

fn validate_wasm(reader: &mut (impl Read + Seek), len: u64) -> Result<(), KernelError> {
    let bad = || KernelError::Module("无效的 WASM 后端、资源超限或 ABI 不匹配".into());
    if !(8..=MAX_WASM_IMAGE).contains(&len) { return Err(KernelError::Module("WASM 镜像大小须在 8 字节至 64 MiB 之间".into())); }
    reader.rewind()?;
    let mut bytes = vec![0; len as usize];
    reader.read_exact(&mut bytes)?;
    if !bytes.starts_with(b"\0asm\x01\0\0\0") { return Err(bad()); }
    #[cfg(any(windows, target_os = "android"))]
    super::wasm::validate(&bytes).map_err(|err| KernelError::Module(format!("WASM 校验失败: {err}")))?;
    Ok(())
}

// Android arm64 in-process backend. The host dlopen()s this image into its own
// process, so classification is stricter than for a supervised executable: it
// must be an ET_DYN shared object without an interpreter, every loadable segment
// must be 16 KB page aligned (16 KB page devices refuse smaller alignment), and
// its DT_NEEDED set must stay inside the platform libraries the linker namespace
// can always resolve. Anything else would fail at load time, or worse, pull in a
// library the module author does not control.
fn validate_android_arm64_elf(reader: &mut (impl Read + Seek), len: u64) -> Result<(), KernelError> {
    const ET_DYN: u16 = 3;
    const EM_AARCH64: u16 = 183;
    const PT_LOAD: u32 = 1;
    const PT_DYNAMIC: u32 = 2;
    const PT_INTERP: u32 = 3;
    const DT_NULL: u64 = 0;
    const DT_NEEDED: u64 = 1;
    const DT_STRTAB: u64 = 5;
    const PAGE: u64 = 16 * 1024;
    const MAX_NAME: usize = 256;
    const ALLOWED: &[&str] = &["libc.so", "libm.so", "libdl.so", "liblog.so", "libandroid.so"];
    let bad = || KernelError::Module("原生模块入口不是自包含的 Android ARM64 ELF64 共享库".into());
    let mut header = [0; 64];
    reader.read_exact(&mut header).map_err(|_| bad())?;
    let file_type = le16(&header, 16);
    let phoff = le64(&header, 32);
    let phnum = u64::from(le16(&header, 56));
    if &header[..4] != b"\x7fELF" || header[4..7] != [2, 1, 1]
        || le16(&header, 18) != EM_AARCH64 || le32(&header, 20) != 1
        || le16(&header, 52) != 64 || le16(&header, 54) != 56
        || !(1..=1024).contains(&phnum) || phoff < 64
        || phoff.checked_add(phnum * 56).is_none_or(|end| end > len)
        || file_type != ET_DYN
    {
        return Err(bad());
    }
    // (file offset, virtual address, file size) of every loadable segment.
    let mut loads: Vec<(u64, u64, u64)> = Vec::new();
    let mut dynamic = None;
    for n in 0..phnum {
        reader.seek(SeekFrom::Start(phoff + n * 56))?;
        let mut ph = [0; 56];
        reader.read_exact(&mut ph).map_err(|_| bad())?;
        let ty = le32(&ph, 0);
        let offset = le64(&ph, 8);
        let address = le64(&ph, 16);
        let size = le64(&ph, 32);
        let mem_size = le64(&ph, 40);
        let align = le64(&ph, 48);
        if size > 0 && offset.checked_add(size).is_none_or(|end| end > len) {
            return Err(bad());
        }
        match ty {
            PT_LOAD => {
                if size > mem_size || address.checked_add(mem_size).is_none()
                    || align < PAGE || !align.is_power_of_two()
                    || offset % align != address % align
                {
                    return Err(bad());
                }
                loads.push((offset, address, size));
            }
            PT_DYNAMIC => {
                if dynamic.replace((offset, size)).is_some() || size < 16 || size % 16 != 0 {
                    return Err(bad());
                }
            }
            // An interpreter makes the image a PIE executable, not a library.
            PT_INTERP => return Err(bad()),
            _ => {}
        }
    }
    if loads.is_empty() {
        return Err(bad());
    }
    let (dynamic_offset, dynamic_size) = dynamic.ok_or_else(bad)?;
    let mut strtab = None;
    let mut needed = Vec::new();
    reader.seek(SeekFrom::Start(dynamic_offset))?;
    for _ in 0..(dynamic_size / 16).min(4096) {
        let mut entry = [0; 16];
        reader.read_exact(&mut entry).map_err(|_| bad())?;
        match le64(&entry, 0) {
            DT_NULL => break,
            DT_STRTAB => {
                if strtab.replace(le64(&entry, 8)).is_some() {
                    return Err(bad());
                }
            }
            DT_NEEDED => needed.push(le64(&entry, 8)),
            _ => {}
        }
    }
    if needed.is_empty() {
        return Ok(());
    }
    let strtab = strtab.ok_or_else(bad)?;
    let strtab_offset = loads.iter().find_map(|&(offset, address, size)| {
        strtab.checked_sub(address).filter(|delta| *delta < size).map(|delta| offset + delta)
    }).ok_or_else(bad)?;
    for value in needed {
        let start = strtab_offset.checked_add(value).filter(|start| *start < len).ok_or_else(bad)?;
        reader.seek(SeekFrom::Start(start))?;
        let mut name = Vec::new();
        let mut byte = [0; 1];
        while name.len() < MAX_NAME {
            reader.read_exact(&mut byte).map_err(|_| bad())?;
            if byte[0] == 0 {
                break;
            }
            name.push(byte[0]);
        }
        let name = std::str::from_utf8(&name).map_err(|_| bad())?;
        if !ALLOWED.contains(&name) {
            return Err(bad());
        }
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
        if part.contains(['<', '>', ':', '"', '|', '?', '*']) {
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
    let stem = name.split('.').next().unwrap_or(name).trim_end_matches(' ').to_ascii_uppercase();
    matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
            | "COM1" | "COM2" | "COM3" | "COM4" | "COM5" | "COM6" | "COM7" | "COM8" | "COM9"
            | "LPT1" | "LPT2" | "LPT3" | "LPT4" | "LPT5" | "LPT6" | "LPT7" | "LPT8" | "LPT9"
            | "COM¹" | "COM²" | "COM³" | "LPT¹" | "LPT²" | "LPT³"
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
        let manifest = in_window_manifest(3);
        let entry = b"export function initialize() {}";
        let style = b".demo { color: var(--copper-text-primary); }";
        let sums = format!("{}  module.json\n{}  frontend/register.js\n{}  frontend/demo.css\n",
            hex_digest(&manifest), hex_digest(entry), hex_digest(style));
        let pkg = build_package(
            "ok",
            &[
                (MANIFEST_FILE, &manifest),
                ("frontend/register.js", entry),
                ("frontend/demo.css", style),
                (CHECKSUM_FILE, sums.as_bytes()),
            ],
        );
        let dest = temp_dest("ok");
        let out = extract_package(&pkg, &dest).unwrap();
        assert_eq!(out.manifest.id, "copper-lamp.demo-tools");
        assert_eq!(fs::read(dest.join("frontend/register.js")).unwrap(), entry);
        assert_eq!(fs::read(dest.join("frontend/demo.css")).unwrap(), style);

        let _ = std::fs::remove_dir_all(pkg.parent().unwrap());
        let _ = std::fs::remove_dir_all(&dest);
    }

    fn in_window_manifest(sdk: u32) -> Vec<u8> {
        let mut manifest: serde_json::Value = serde_json::from_str(MANIFEST).unwrap();
        manifest["schema_version"] = "5".into();
        manifest["api_version"] = 2.into();
        manifest["frontend"]["sdk_version"] = sdk.into();
        manifest["platforms"] = serde_json::json!(["windows-x86_64", "android-arm64", "windows-aarch64"]);
        manifest["contributions"] = serde_json::json!({"routes": [{
            "id": "main", "path": "/modules/copper-lamp.demo-tools", "title_key": "title"
        }]});
        manifest.as_object_mut().unwrap().remove("backend");
        serde_json::to_vec(&manifest).unwrap()
    }

    #[test]
    fn retired_worker_manifest_is_readable_but_not_admitted() {
        let raw = in_window_manifest(2);
        assert_eq!(ModuleManifest::parse_and_validate(&raw).unwrap().frontend.sdk_version, Some(2));
        let pkg = build_package("retired-worker", &[(MANIFEST_FILE, &raw)]);
        let dest = temp_dest("retired-worker");
        for error in [inspect_manifest(&pkg).unwrap_err(), extract_package(&pkg, &dest).unwrap_err()] {
            assert!(matches!(error, KernelError::Coded { domain: "module", code: "android_legacy_schema", .. }));
        }
        assert!(!dest.exists());
        fs::remove_dir_all(pkg.parent().unwrap()).unwrap();
    }

    #[test]
    #[ignore = "requires COPPER_CGLM_SMOKE_PACKAGE pointing to a built Copper Wire CGLM"]
    fn copper_wire_artifact_passes_kernel_package_validation() {
        let archive = PathBuf::from(std::env::var_os("COPPER_CGLM_SMOKE_PACKAGE").unwrap());
        let root = tempfile::tempdir().unwrap();
        let out = extract_package(&archive, root.path()).unwrap();
        assert_eq!(out.manifest.id, "community.vnt-lan");
        assert_eq!(out.manifest.frontend.sdk_version, Some(3));
        assert!(out.manifest.native_backend().is_some());
        assert!(out.dir.join("frontend/in-window.js").is_file());
        assert!(out.dir.join("frontend/assets/copper-wire.css").is_file());
    }

    #[test]
    fn module_preview_needs_only_manifest_but_install_checks_payload() {
        let raw = in_window_manifest(3);
        let archive = build_package("manifest-preview", &[(MANIFEST_FILE, &raw)]);
        let dest = temp_dest("manifest-preview");
        assert!(inspect_manifest(&archive).is_ok());
        assert!(extract_package(&archive, &dest).is_err());
        let _ = fs::remove_dir_all(dest);
        let _ = fs::remove_file(archive);
    }

    #[test]
    fn frontend_package_requires_a_complete_checksum_manifest_and_entry() {
        let manifest = in_window_manifest(3);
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

    fn native_manifest() -> Vec<u8> {
        let schema: serde_json::Value = serde_json::from_str(include_str!("../../../schemas/cglm-manifest-v4.schema.json")).unwrap();
        serde_json::to_vec(&schema["examples"][0]).unwrap()
    }

    // Synthetic headers to exercise image classification only; never executed.
    fn pe_headers() -> Vec<u8> {
        let mut image = vec![0; 1024];
        let mut set = |offset, data: &[u8]| image[offset..offset + data.len()].copy_from_slice(data);
        set(0, b"MZ");
        set(0x3c, &64u32.to_le_bytes());
        set(64, b"PE\0\0");
        set(68, &0x8664u16.to_le_bytes());
        set(70, &1u16.to_le_bytes());
        set(84, &112u16.to_le_bytes());
        set(86, &2u16.to_le_bytes());
        set(88, &0x20bu16.to_le_bytes());
        set(104, &4096u32.to_le_bytes());
        set(144, &8192u32.to_le_bytes());
        set(148, &512u32.to_le_bytes());
        set(156, &3u16.to_le_bytes());
        set(212, &4096u32.to_le_bytes());
        set(216, &512u32.to_le_bytes());
        set(220, &512u32.to_le_bytes());
        set(236, &0x6000_0020u32.to_le_bytes());
        image
    }

    const NATIVE_EXE: &str = "backend/native-demo.exe";
    const FRONTEND: &str = "frontend/register.js";

    // Keep testing legacy payload validators independently of platform admission.
    fn extract_legacy_fixture(archive: &Path, dest: &Path) -> Result<ExtractedPackage, KernelError> {
        extract_archive(archive, dest, |manifest| {
            assert!(manifest.is_v4());
            #[cfg(any(windows, target_os = "android"))]
            assert!(super::super::modules::validate_host_schema(manifest).is_err());
            Ok(())
        })
    }

    fn sums(files: &[(&str, &[u8])]) -> String {
        files.iter().map(|(name, data)| format!("{}  {name}\n", hex_digest(data))).collect()
    }

    fn native_archive_with_extras(tag: &str, exe: &[u8], extras: &[(&str, &[u8])]) -> PathBuf {
        let manifest = native_manifest();
        let mut files = vec![(MANIFEST_FILE, manifest.as_slice()), (FRONTEND, b"export {};".as_slice()), (NATIVE_EXE, exe)];
        files.extend_from_slice(extras);
        let checksums = sums(&files);
        files.push((CHECKSUM_FILE, checksums.as_bytes()));
        build_package(tag, &files)
    }

    #[test]
    fn native_package_captures_digest_and_rejects_on_disk_tampering() {
        let image = pe_headers();
        let archive = native_archive_with_extras("native-valid", &image, &[("LICENSE", b"MIT")]);
        let dest = temp_dest("native-valid");
        let extracted = extract_legacy_fixture(&archive, &dest).unwrap();
        let expected = hex_digest(&image);
        let pin = expected.as_str();
        let is_host = cfg!(all(windows, target_arch = "x86_64"));
        assert_eq!(extracted.native_executable_sha256.as_deref(), is_host.then_some(pin));
        let verify = |pin| verify_native_image_for(&dest, &extracted.manifest, "windows-x86_64", pin);
        let verified = verify(pin).unwrap();
        assert_eq!(verified.path(), fs::canonicalize(dest.join(NATIVE_EXE)).unwrap());
        #[cfg(windows)]
        assert!(OpenOptions::new().write(true).open(verified.path()).is_err());
        drop(verified);
        if is_host {
            assert_eq!(native_entrypoint_sha256(&dest, &extracted.manifest).unwrap(), pin);
            assert!(verify_native_executable(&dest, &extracted.manifest, pin).is_ok());
        }

        let mut modified = image;
        *modified.last_mut().unwrap() ^= 1;
        fs::write(dest.join(NATIVE_EXE), &modified).unwrap();
        // Changes to the on-disk checksum list do not change the trusted pin.
        fs::write(dest.join(CHECKSUM_FILE), sums(&[(NATIVE_EXE, &modified)])).unwrap();
        assert!(verify(pin).unwrap_err().friendly().contains("SHA-256"));
        assert!(verify("bad").is_err());
        let _ = fs::remove_dir_all(archive.parent().unwrap());
        let _ = fs::remove_dir_all(dest);
    }

    fn elf_headers(kind: u16, pie: bool) -> Vec<u8> {
        let mut image = vec![0; 768];
        let mut set = |offset, data: &[u8]| image[offset..offset + data.len()].copy_from_slice(data);
        set(0, b"\x7fELF\x02\x01\x01");
        set(16, &kind.to_le_bytes());
        set(18, &62u16.to_le_bytes());
        set(20, &1u32.to_le_bytes());
        set(24, &0x401000u64.to_le_bytes());
        set(32, &64u64.to_le_bytes());
        set(52, &64u16.to_le_bytes());
        set(54, &56u16.to_le_bytes());
        set(56, &2u16.to_le_bytes());
        set(64, &1u32.to_le_bytes()); // PT_LOAD
        set(68, &5u32.to_le_bytes()); // PF_R | PF_X
        set(72, &512u64.to_le_bytes());
        set(80, &0x401000u64.to_le_bytes());
        set(96, &256u64.to_le_bytes());
        set(104, &256u64.to_le_bytes());
        set(120, &2u32.to_le_bytes()); // PT_DYNAMIC
        set(128, &512u64.to_le_bytes());
        set(152, &32u64.to_le_bytes());
        if pie {
            set(512, &0x6fff_fffbu64.to_le_bytes());
            set(520, &0x0800_0000u64.to_le_bytes());
        }
        image
    }

    /// Synthetic Android shared object: never loaded, only classified.
    fn android_so(needed: &[&str], align: u64, machine: u16, kind: u16, with_interp: bool) -> Vec<u8> {
        const DYNAMIC: usize = 1024;
        const STRTAB: usize = 2048;
        let mut image = vec![0u8; 4096];
        let mut set = |offset: usize, data: &[u8]| image[offset..offset + data.len()].copy_from_slice(data);
        set(0, b"\x7fELF\x02\x01\x01");
        set(16, &kind.to_le_bytes());
        set(18, &machine.to_le_bytes());
        set(20, &1u32.to_le_bytes());
        set(32, &64u64.to_le_bytes());
        set(52, &64u16.to_le_bytes());
        set(54, &56u16.to_le_bytes());
        set(56, &(if with_interp { 3u16 } else { 2u16 }).to_le_bytes());
        // PT_LOAD covering the whole image.
        set(64, &1u32.to_le_bytes());
        set(68, &5u32.to_le_bytes());
        set(72, &0u64.to_le_bytes());
        set(80, &0u64.to_le_bytes());
        set(96, &4096u64.to_le_bytes());
        set(104, &4096u64.to_le_bytes());
        set(112, &align.to_le_bytes());
        // PT_DYNAMIC.
        let entries = needed.len() + 2;
        set(120, &2u32.to_le_bytes());
        set(128, &(DYNAMIC as u64).to_le_bytes());
        set(152, &((entries * 16) as u64).to_le_bytes());
        if with_interp {
            set(176, &3u32.to_le_bytes());
            set(184, &3072u64.to_le_bytes());
            set(208, &16u64.to_le_bytes());
            set(3072, b"/system/bin/linker\0");
        }
        let mut cursor = STRTAB;
        let mut offsets = Vec::new();
        for name in needed {
            offsets.push((cursor - STRTAB) as u64);
            let mut bytes = name.as_bytes().to_vec();
            bytes.push(0);
            set(cursor, &bytes);
            cursor += bytes.len();
        }
        let mut entry = DYNAMIC;
        for offset in offsets {
            set(entry, &1u64.to_le_bytes());
            set(entry + 8, &offset.to_le_bytes());
            entry += 16;
        }
        set(entry, &5u64.to_le_bytes());
        set(entry + 8, &(STRTAB as u64).to_le_bytes());
        set(entry + 16, &0u64.to_le_bytes());
        image
    }

    #[test]
    fn android_shared_object_must_be_aarch64_dyn_aligned_and_self_contained() {
        let valid = android_so(&["libc.so", "liblog.so"], 16384, 183, 3, false);
        assert!(validate_android_arm64_elf(&mut io::Cursor::new(&valid), valid.len() as u64).is_ok());
        assert!(validate_android_arm64_elf(&mut io::Cursor::new(&android_so(&[], 16384, 183, 3, false)), 4096).is_ok());

        let mut missing_dynamic = android_so(&[], 16384, 183, 3, false);
        missing_dynamic[120..124].copy_from_slice(&4u32.to_le_bytes());
        let mut misaligned = android_so(&[], 16384, 183, 3, false);
        misaligned[80..88].copy_from_slice(&4096u64.to_le_bytes());
        for (tag, image) in [
            ("wrong-machine", android_so(&[], 16384, 62, 3, false)),
            ("executable", android_so(&[], 16384, 183, 2, false)),
            ("interpreter", android_so(&[], 16384, 183, 3, true)),
            ("small-alignment", android_so(&[], 4096, 183, 3, false)),
            ("foreign-dependency", android_so(&["libcurl.so"], 16384, 183, 3, false)),
            ("missing-dynamic", missing_dynamic),
            ("misaligned", misaligned),
        ] {
            assert!(
                validate_android_arm64_elf(&mut io::Cursor::new(&image), image.len() as u64).is_err(),
                "{tag}"
            );
        }
        // A truncated image must be rejected rather than read past its end.
        assert!(validate_android_arm64_elf(&mut io::Cursor::new(&valid[..512]), 512).is_err());
    }

    #[test]
    fn android_native_package_is_validated_on_every_host_and_pinned_only_on_android() {
        let schema: serde_json::Value = serde_json::from_str(include_str!("../../../schemas/cglm-manifest-v4.schema.json")).unwrap();
        let manifest = serde_json::to_vec(&schema["examples"][2]).unwrap();
        let entry = "backend/android-native-demo.so";
        for (tag, image, valid) in [
            ("android-valid", android_so(&["libc.so"], 16384, 183, 3, false), true),
            ("android-foreign", android_so(&["libcurl.so"], 16384, 183, 3, false), false),
            ("android-executable", android_so(&[], 16384, 183, 2, false), false),
        ] {
            let files = [(MANIFEST_FILE, manifest.as_slice()), (FRONTEND, b"export {};".as_slice()), (entry, image.as_slice())];
            let checksums = sums(&files);
            let mut files = files.to_vec();
            files.push((CHECKSUM_FILE, checksums.as_bytes()));
            let archive = build_package(tag, &files);
            let dest = temp_dest(tag);
            let result = extract_legacy_fixture(&archive, &dest);
            if valid {
                let extracted = result.unwrap_or_else(|error| panic!("{tag}: {}", error.friendly()));
                let is_android = cfg!(all(target_os = "android", target_arch = "aarch64"));
                assert_eq!(extracted.native_executable_sha256, is_android.then(|| hex_digest(&image)));
                // The pinned digest must re-verify through the load path too.
                assert!(verify_native_image_for(&dest, &extracted.manifest, "android-arm64", &hex_digest(&image)).is_ok());
                assert!(verify_native_image_for(&dest, &extracted.manifest, "android-arm64", "bad").is_err());
            } else {
                assert!(result.is_err(), "{tag}");
                assert!(!dest.exists());
            }
            let _ = fs::remove_dir_all(archive.parent().unwrap());
            let _ = fs::remove_dir_all(dest);
        }
        // A manifest that declares android-arm64 without the in-process ABI never
        // reaches extraction.
        let mut invalid: serde_json::Value = serde_json::from_slice(&manifest).unwrap();
        invalid["backend"].as_object_mut().unwrap().remove("inprocess_abi");
        assert!(ModuleManifest::parse_and_validate(&serde_json::to_vec(&invalid).unwrap()).is_err());
    }

    #[test]
    fn linux_elf_requires_the_correct_machine_and_executable_type() {
        let mut wrong_machine = elf_headers(2, false);
        wrong_machine[18..20].copy_from_slice(&183u16.to_le_bytes());
        let mut not_executable = elf_headers(2, false);
        not_executable[68..72].copy_from_slice(&4u32.to_le_bytes());
        let mut bad_bounds = elf_headers(2, false);
        bad_bounds[72..80].copy_from_slice(&u64::MAX.to_le_bytes());
        for (image, expected) in [
            (elf_headers(2, false), true),
            (elf_headers(3, true), true),
            (elf_headers(3, false), false),
            (elf_headers(1, false), false),
            (wrong_machine, false),
            (not_executable, false),
            (bad_bounds, false),
        ] {
            assert_eq!(validate_linux_x64_elf(&mut io::Cursor::new(&image), image.len() as u64).is_ok(), expected);
        }
    }

    #[test]
    fn package_checks_every_native_target_and_pins_only_the_current_one() {
        use serde_json::json;
        let mut manifest: serde_json::Value = serde_json::from_slice(&native_manifest()).unwrap();
        manifest["platforms"] = json!(["windows-x86_64", "windows-aarch64", "linux-x86_64"]);
        manifest["backend"]["entrypoints"]["windows-aarch64"] = json!("backend/arm64.exe");
        manifest["backend"]["entrypoints"]["linux-x86_64"] = json!("backend/linux.elf");
        let manifest = serde_json::to_vec(&manifest).unwrap();
        let x64 = pe_headers();
        let mut arm64 = pe_headers();
        arm64[68..70].copy_from_slice(&0xaa64u16.to_le_bytes());
        let linux = elf_headers(3, true);
        for (tag, valid, arm, linux) in [
            ("mixed-valid", true, arm64.as_slice(), linux.as_slice()),
            ("mixed-wrong-arm", false, x64.as_slice(), linux.as_slice()),
            ("mixed-wrong-linux", false, arm64.as_slice(), x64.as_slice()),
        ] {
            let mut files = vec![
                (MANIFEST_FILE, manifest.as_slice()), (FRONTEND, b"export {};".as_slice()), (NATIVE_EXE, x64.as_slice()),
                ("backend/arm64.exe", arm), ("backend/linux.elf", linux),
            ];
            let checksums = sums(&files);
            files.push((CHECKSUM_FILE, checksums.as_bytes()));
            let archive = build_package(tag, &files);
            let dest = temp_dest(tag);
            let result = extract_legacy_fixture(&archive, &dest);
            if valid {
                let expected = Platform::current().and_then(|platform| match platform {
                    Platform::WindowsX86_64 => Some(hex_digest(&x64)),
                    Platform::WindowsAarch64 => Some(hex_digest(arm)),
                    Platform::LinuxX86_64 => Some(hex_digest(linux)),
                    _ => None,
                });
                assert_eq!(result.unwrap().native_executable_sha256, expected);
                #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
                {
                    use std::os::unix::fs::PermissionsExt;
                    assert_eq!(fs::metadata(dest.join("backend/linux.elf")).unwrap().permissions().mode() & 0o777, 0o755);
                }
            } else {
                assert!(result.is_err(), "{tag}");
                assert!(!dest.exists());
            }
            let _ = fs::remove_dir_all(archive.parent().unwrap());
            let _ = fs::remove_dir_all(dest);
        }
    }

    #[test]
    fn frontend_only_v4_requires_the_same_checksum_coverage() {
        let schema: serde_json::Value = serde_json::from_str(include_str!("../../../schemas/cglm-manifest-v4.schema.json")).unwrap();
        let manifest = serde_json::to_vec(&schema["examples"][1]).unwrap();
        for (tag, checksummed, extra_backend) in [("frontend-v4", true, false), ("frontend-v4-no-sums", false, false), ("frontend-v4-backend-dir", true, true)] {
            let mut files = vec![(MANIFEST_FILE, manifest.as_slice()), (FRONTEND, b"export {};".as_slice())];
            if extra_backend {
                files.push(("backend/undeclared", b"asset"));
            }
            let checksums = sums(&files);
            if checksummed {
                files.push((CHECKSUM_FILE, checksums.as_bytes()));
            }
            let archive = build_package(tag, &files);
            let dest = temp_dest(tag);
            let result = extract_legacy_fixture(&archive, &dest);
            if checksummed && !extra_backend {
                assert!(result.unwrap().native_executable_sha256.is_none());
            } else {
                assert!(result.is_err(), "{tag}");
            }
            let _ = fs::remove_dir_all(archive.parent().unwrap());
            let _ = fs::remove_dir_all(dest);
        }
    }

    #[test]
    fn native_package_rejects_missing_extra_or_mismatched_checksum_entries() {
        let manifest = native_manifest();
        let binary = pe_headers();
        let files = [(MANIFEST_FILE, manifest.as_slice()), (FRONTEND, b"export {};".as_slice()), (NATIVE_EXE, binary.as_slice())];
        let complete = sums(&files);
        for (tag, checksum) in [
            ("missing-list", None),
            ("missing-manifest", Some(sums(&files[1..]))),
            ("missing-exe", Some(sums(&files[..2]))),
            ("extra-file", Some(format!("{complete}{}  missing.txt\n", "0".repeat(64)))),
            ("self-entry", Some(format!("{complete}{}  manifest.sha256\n", "0".repeat(64)))),
            ("duplicate-entry", Some(format!("{complete}{}", sums(&files[..1])))),
            ("wrong-case", Some(complete.replace(NATIVE_EXE, "backend/Native-Demo.exe"))),
            ("wrong-hash", Some(complete.replace(&hex_digest(&binary), &"0".repeat(64)))),
        ] {
            let mut contents = files.to_vec();
            if let Some(checksum) = checksum.as_deref() {
                contents.push((CHECKSUM_FILE, checksum.as_bytes()));
            }
            let archive = build_package(tag, &contents);
            let dest = temp_dest(tag);
            assert!(extract_legacy_fixture(&archive, &dest).is_err(), "{tag}");
            assert!(!dest.exists(), "rejected staging directory still present: {tag}");
            let _ = fs::remove_dir_all(archive.parent().unwrap());
        }
    }

    #[test]
    fn native_package_rejects_bad_paths_and_non_x64_exe_files() {
        let image = pe_headers();
        for path in ["frontend/Register.js", "Frontend/nested.js", "backend/native-demo.exe/child", "backend/./other", "assets/CON.txt", "assets/report."] {
            let archive = native_archive_with_extras("native-path", &image, &[(path, b"data")]);
            let dest = temp_dest("native-path");
            assert!(extract_legacy_fixture(&archive, &dest).is_err(), "{path}");
            assert!(!dest.exists());
            let _ = fs::remove_dir_all(archive.parent().unwrap());
        }
        let mut dll = pe_headers();
        dll[86..88].copy_from_slice(&0x2002u16.to_le_bytes());
        let mut arm = pe_headers();
        arm[68..70].copy_from_slice(&0xaa64u16.to_le_bytes());
        let mut x86 = pe_headers();
        x86[68..70].copy_from_slice(&0x014cu16.to_le_bytes());
        let mut pe32 = pe_headers();
        pe32[88..90].copy_from_slice(&0x10bu16.to_le_bytes());
        let mut broken = pe_headers();
        broken[220..224].copy_from_slice(&1024u32.to_le_bytes());
        for exe in [b"not an executable".as_slice(), &image[..100], &dll, &arm, &x86, &pe32, &broken] {
            let archive = native_archive_with_extras("native-pe", exe, &[]);
            let dest = temp_dest("native-pe");
            assert!(extract_legacy_fixture(&archive, &dest).unwrap_err().friendly().contains("PE32+"));
            assert!(!dest.exists());
            let _ = fs::remove_dir_all(archive.parent().unwrap());
        }
    }

    #[test]
    fn native_package_rejects_links_and_overlong_paths() {
        let image = pe_headers();
        let overlong = format!("resource/{}.txt", "a".repeat(240));
        let archive = native_archive_with_extras("native-long", &image, &[(overlong.as_str(), b"text")]);
        let dest = temp_dest("native-long");
        assert!(extract_legacy_fixture(&archive, &dest).is_err());
        assert!(!dest.exists());
        let _ = fs::remove_dir_all(archive.parent().unwrap());

        let archive = build_package("native-link", &[(MANIFEST_FILE, native_manifest().as_slice())]);
        let file = OpenOptions::new().read(true).write(true).open(&archive).unwrap();
        let mut zip = zip::ZipWriter::new_append(file).unwrap();
        zip.add_symlink("backend/link.exe", "other.exe", zip::write::SimpleFileOptions::default()).unwrap();
        drop(zip.finish().unwrap());
        let dest = temp_dest("native-link");
        assert!(extract_legacy_fixture(&archive, &dest).unwrap_err().friendly().contains("链接"));
        assert!(!dest.exists());
        let _ = fs::remove_dir_all(archive.parent().unwrap());
    }

    #[cfg(all(windows, target_arch = "x86_64"))]
    #[test]
    fn real_windows_test_executable_passes_native_pe_validation() {
        let mut image = File::open(std::env::current_exe().unwrap()).unwrap();
        let len = image.metadata().unwrap().len();
        validate_windows_pe(&mut image, len, 0x8664).unwrap();
    }

    #[test]
    fn bounded_copy_never_writes_past_its_limit() {
        let mut target = Vec::new();
        assert_eq!(copy_bounded(&mut &b"123"[..], &mut target, 3).unwrap(), 3);
        target.clear();
        assert!(copy_bounded(&mut &b"1234"[..], &mut target, 3).is_err());
        assert_eq!(&target, b"123");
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
