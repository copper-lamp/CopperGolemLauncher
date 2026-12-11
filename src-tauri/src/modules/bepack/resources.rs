use std::{collections::{HashMap, HashSet}, fs, path::{Path, PathBuf}, time::Duration};

use serde_json::Value;
use sha2::{Digest, Sha256};
use tokio::io::AsyncWriteExt;
use uuid::Uuid;

use crate::{error::KernelError, modules::{game_download::extractor::pe_machine, home::{isolate, launch, mods}}};
use super::{archive::{Archive, MAX_BYTES}, checked_path, invalid, manifest::{self, Kind, Manifest, Source}, path_key, portable};

const METADATA_LIMIT: u64 = 1024 * 1024;

type Identity = (Uuid, [u64; 3]);

struct PackMetadata {
    identity: Identity,
    dependencies: Vec<Identity>,
    warning: Option<String>,
}

pub struct Resource {
    pub index: usize,
    pub display_name: String,
    pub kind: Kind,
    pub name: String,
    pub source: PathBuf,
    native_machine: Option<u16>,
}

/// 单文件下载的字节回调：已下载、响应声明的总量。
pub type BytesCallback<'a> = dyn Fn(u64, Option<u64>) + Sync + 'a;

async fn fetch(url: &str, expected: &str, path: &Path, budget: &mut u64, progress: Option<&BytesCallback<'_>>) -> Result<(), KernelError> {
    let client = reqwest::Client::builder().https_only(true).timeout(Duration::from_secs(180))
        .connect_timeout(Duration::from_secs(15))
        .redirect(reqwest::redirect::Policy::custom(|attempt| {
            if attempt.previous().len() >= 5 || manifest::https(attempt.url().as_str()).is_err() {
                attempt.error("BePack redirect must be credential-free HTTPS and within redirect limit")
            } else { attempt.follow() }
        })).build().map_err(|e| invalid("download", e.without_url()))?;
    let mut response = client.get(manifest::https(url)?).send().await
        .and_then(reqwest::Response::error_for_status).map_err(|e| invalid("download", e.without_url()))?;
    let limit = MAX_BYTES.min(*budget);
    if response.content_length().is_some_and(|len| len > limit) { return Err(invalid("download", "size limit exceeded")); }
    let declared = response.content_length();
    let mut file = tokio::fs::OpenOptions::new().create_new(true).write(true).open(path).await?;
    let mut digest = Sha256::new();
    let mut length = 0;
    let mut reported = 0u64;
    while let Some(chunk) = response.chunk().await.map_err(|e| invalid("download", e.without_url()))? {
        length += chunk.len() as u64;
        if length > limit { return Err(invalid("download", "size limit exceeded")); }
        digest.update(&chunk);
        file.write_all(&chunk).await?;
        if let Some(progress) = progress {
            if length - reported >= 256 * 1024 {
                reported = length;
                progress(length, declared);
            }
        }
    }
    if let Some(progress) = progress {
        progress(length, declared);
    }
    file.sync_all().await?;
    if format!("{:x}", digest.finalize()) != expected { return Err(invalid("sha256", "download digest mismatch")); }
    *budget -= length;
    Ok(())
}

fn safe_filename(url: &str, digest: &str) -> String {
    manifest::https(url).ok().and_then(|url| {
        url.path_segments()?.next_back().filter(|name| portable(name) && !name.contains('/') && name.to_ascii_lowercase().ends_with(".zip")).map(str::to_owned)
    }).unwrap_or_else(|| format!("{digest}.zip"))
}

fn external_root(archive: &Archive) -> Result<(&str, String), KernelError> {
    // CurseForge and Lip can ship the one resource directly at archive root.
    if archive.files().any(|file| file == "manifest.json") { return Ok(("", String::new())); }
    let mut roots = archive.names().filter_map(|file| file.split('/').next());
    let root = roots.next().ok_or_else(|| invalid("ZIP", "missing resource directory"))?;
    if roots.any(|candidate| candidate != root) { return Err(invalid("ZIP", "expected one resource directory")); }
    Ok((root, root.into()))
}

fn native_root_doc(name: &str) -> bool {
    let (stem, extension) = name.split_once('.').map_or((name, None), |(stem, ext)| (stem, Some(ext)));
    ["README", "CHANGELOG", "LICENSE", "NOTICE"].iter().any(|doc| stem.eq_ignore_ascii_case(doc))
        && extension.is_none_or(|ext| ["md", "txt", "rst"].iter().any(|allowed| ext.eq_ignore_ascii_case(allowed)))
}

fn external_native_root(archive: &Archive) -> Result<(&str, String), KernelError> {
    if archive.files().any(|file| file == "manifest.json") { return Ok(("", String::new())); }
    let mut wrappers = archive.files().filter_map(|file| {
        let (root, name) = file.split_once('/')?;
        (name == "manifest.json").then_some(root)
    });
    let root = wrappers.next().ok_or_else(|| invalid("ZIP", "missing top-level native module directory"))?;
    let docs: HashSet<_> = archive.files().filter(|name| native_root_doc(name)).collect();
    if wrappers.next().is_some() || archive.names().any(|name| {
        name.split('/').next() != Some(root) && !docs.contains(name)
    }) {
        return Err(invalid("ZIP", "expected one native module directory with optional root documentation"));
    }
    Ok((root, root.into()))
}

fn module_type_matches(module: &Value, kind: Kind) -> bool {
    matches!((kind, module.get("type").and_then(Value::as_str)),
        (Kind::ResourcePack, Some("resources" | "client_data")) |
        (Kind::BehaviorPack, Some("data" | "script")) |
        (Kind::WorldTemplate, Some("world_template")))
}

fn external_tree(archive: &mut Archive, kind: Kind, dest: &Path) -> Result<String, KernelError> {
    let root = if kind == Kind::NativeMod { external_native_root(archive) } else { external_root(archive) };
    let (prefix, name) = match root {
        Ok((root, name)) => (if root.is_empty() { String::new() } else { format!("{root}/") }, name),
        Err(_) if matches!(kind, Kind::BehaviorPack | Kind::ResourcePack) => {
            // A combined add-on has sibling pack directories. Select only the requested
            // pack; the other declaration is staged and reported independently.
            let candidates: Vec<_> = archive.files().filter_map(|file| {
                let (root, filename) = file.split_once('/')?;
                (filename == "manifest.json").then(|| (root.to_owned(), file.to_owned()))
            }).collect();
            let mut matched = None;
            for (root, filename) in candidates {
                let bytes = archive.bytes(&filename, METADATA_LIMIT)?;
                let Ok(pack) = serde_json::from_slice::<Value>(&bytes) else { continue; };
                let matches_kind = pack.get("modules").and_then(Value::as_array).is_some_and(|modules| {
                    !modules.is_empty() && modules.iter().all(|module| module_type_matches(module, kind))
                });
                if matches_kind && matched.replace(root).is_some() {
                    return Err(invalid("ZIP", format!("multiple top-level {kind:?} pack roots")));
                }
            }
            let root = matched.ok_or_else(|| invalid("ZIP", format!("missing top-level {kind:?} pack root")))?;
            (format!("{root}/"), root)
        }
        Err(error) => return Err(error),
    };
    archive.tree(&prefix, dest)?;
    Ok(name)
}

fn json(path: &Path) -> Result<Value, KernelError> {
    use std::io::Read;
    let file = fs::File::open(path)?;
    if file.metadata()?.len() > METADATA_LIMIT { return Err(invalid("resource metadata", "size limit exceeded")); }
    serde_json::from_reader(file.take(METADATA_LIMIT + 1)).map_err(|e| invalid("resource metadata", e))
}

fn version(value: &Value) -> Option<[u64; 3]> {
    if let Some(numbers) = value.as_array() {
        if numbers.len() == 3 { return Some([numbers[0].as_u64()?, numbers[1].as_u64()?, numbers[2].as_u64()?]); }
        return None;
    }
    let v = semver::Version::parse(value.as_str()?).ok()?;
    (v.pre.is_empty() && v.build.is_empty()).then_some([v.major, v.minor, v.patch])
}

fn identity(value: &Value, key: &str) -> Option<Identity> {
    let id = Uuid::parse_str(value.get(key)?.as_str()?).ok()?;
    (!id.is_nil()).then_some((id, version(value.get("version")?)?))
}

fn pack_metadata(source: &Path, kind: Kind, game: &str) -> Result<PackMetadata, KernelError> {
    let pack = json(&source.join("manifest.json"))?;
    let header = pack.get("header").ok_or_else(|| invalid("manifest.json", "missing header"))?;
    let pack_id = identity(header, "uuid").ok_or_else(|| invalid("manifest.json", "invalid pack UUID or version"))?;
    let mut warning = None;
    if let Some(minimum) = header.get("min_engine_version") {
        let minimum = version(minimum).ok_or_else(|| invalid("manifest.json", "invalid minimum game version"))?;
        let game = isolate::parse_version(game).ok_or_else(|| invalid("/game_version", "invalid version"))?;
        if [game[0], game[1], game[2]] < minimum {
            warning = Some(format!("Minimum engine version {minimum:?} exceeds the target engine version {:?}", &game[..3]));
        }
    }
    let modules = pack.get("modules").and_then(Value::as_array).filter(|items| !items.is_empty())
        .ok_or_else(|| invalid("manifest.json", "missing modules"))?;
    let mut module_ids = HashSet::new();
    for module in modules {
        let module_id = identity(module, "uuid").ok_or_else(|| invalid("manifest.json", "invalid module identity"))?.0;
        if !module_type_matches(module, kind) || pack_id.0 == module_id || !module_ids.insert(module_id) {
            return Err(invalid("manifest.json", "invalid, duplicate or mismatched module type"));
        }
    }
    let mut dependencies = Vec::new();
    if let Some(declared) = pack.get("dependencies") {
        for dependency in declared.as_array().ok_or_else(|| invalid("manifest.json", "invalid dependencies"))? {
            if let Some(module) = dependency.get("module_name") {
                // Script APIs are provided by the game's runtime, not another installed pack.
                if !module.as_str().is_some_and(|name| name.starts_with("@minecraft/")) ||
                    !dependency.get("version").and_then(Value::as_str).is_some_and(|v| semver::Version::parse(v).is_ok()) {
                    return Err(invalid("manifest.json", "invalid built-in script API dependency"));
                }
                continue;
            }
            dependencies.push(identity(dependency, "uuid").ok_or_else(|| invalid("manifest.json", "invalid pack dependency"))?);
        }
    }
    Ok(PackMetadata { identity: pack_id, dependencies, warning })
}

fn verify_world(source: &Path, template: bool) -> Result<(), KernelError> {
    use crate::modules::content_download::install_target;
    use std::io::Read;
    let resolved = if template { install_target::resolve_template_root(source)? } else { install_target::resolve_world_root(source)? };
    if resolved != source || fs::read_dir(source.join("db"))?.next().transpose()?.is_none() { return Err(invalid("world", "expected one world with LevelDB data")); }
    let mut file = fs::File::open(source.join("level.dat"))?;
    let mut header = [0; 8];
    file.read_exact(&mut header)?;
    let storage_version = u32::from_le_bytes(header[..4].try_into().unwrap());
    let length = u32::from_le_bytes(header[4..].try_into().unwrap());
    if !(1..=10).contains(&storage_version) || length == 0 || u64::from(length) != file.metadata()?.len() - 8 {
        return Err(invalid("world/level.dat", "invalid Bedrock level header"));
    }
    Ok(())
}

fn native(source: &Path) -> Result<(String, u16), KernelError> {
    let manifest = json(&source.join("manifest.json"))?;
    let entry = manifest.get("entry").and_then(Value::as_str).filter(|entry| portable(entry) && entry.to_ascii_lowercase().ends_with(".dll"))
        .ok_or_else(|| invalid("native-mod/entry", "expected a portable DLL path"))?;
    if !matches!(manifest.get("type").and_then(Value::as_str), Some("native" | "preload-native")) ||
        manifest.get("platform").is_some_and(|platform| platform.as_str() != Some("client"))
    {
        return Err(invalid("native-mod", "expected a Windows client mod"));
    }
    let name = manifest.get("name").and_then(Value::as_str).filter(|name| portable(name) && !name.contains('/'))
        .ok_or_else(|| invalid("native-mod/name", "invalid mod name"))?;
    let binary = source.join(entry);
    use std::io::{Read, Seek, SeekFrom};
    let mut binary = fs::File::open(binary)?;
    let mut dos = [0; 64];
    binary.read_exact(&mut dos)?;
    binary.seek(SeekFrom::Start(u32::from_le_bytes(dos[60..64].try_into().unwrap()).into()))?;
    let mut pe = [0; 24];
    binary.read_exact(&mut pe)?;
    let machine = u16::from_le_bytes([pe[4], pe[5]]);
    let flags = u16::from_le_bytes([pe[22], pe[23]]);
    if &dos[..2] != b"MZ" || &pe[..4] != b"PE\0\0" || machine != 0x8664 || flags & 0x2000 == 0 {
        return Err(invalid("native-mod/entry", "expected a Windows x64 DLL"));
    }
    Ok((name.into(), machine))
}

fn debit_expanded_budget(archive: &Archive, budget: &mut u64) -> Result<(), KernelError> {
    *budget = budget.checked_sub(archive.expanded_size())
        .ok_or_else(|| invalid("ZIP", "aggregate expanded size exceeds limit"))?;
    Ok(())
}

fn verify_shader(path: &Path, budget: &mut u64) -> Result<(), KernelError> {
    let mut archive = Archive::open(path)?;
    debit_expanded_budget(&archive, budget)?;
    if !archive.shader_layout() {
        return Err(invalid("shader-pack", "archive has no shaders/ content"));
    }
    archive.verify()
}

/// 单项资源失败：字段路径（`/resources/<i>`）与原因。
#[derive(Debug, Clone)]
pub struct ResourceFailure {
    pub field: String,
    pub reason: String,
}

/// 严格模式：任一项失败即整体失败（本地导入沿用此语义）。
pub async fn prepare(manifest: &Manifest, bundle: &mut Archive, dir: &Path) -> Result<Vec<Resource>, KernelError> {
    let noop = |_: usize, _: usize, _: u64, _: Option<u64>| {};
    let (resources, failures, _) = prepare_tolerant(manifest, bundle, dir, &noop).await;
    match failures.into_iter().next() {
        Some(failure) => Err(invalid(&failure.field, failure.reason)),
        None => Ok(resources),
    }
}

/// 容错模式：逐项准备，失败项单独返回，成功项照常落地。
///
/// 整合包安装必须容忍单个外链资源失效：整包安装不应因为一个第三方站点
/// 挂掉而全部失败。最低引擎版本和依赖检查只提供提醒。
pub async fn prepare_tolerant(
    manifest: &Manifest,
    bundle: &mut Archive,
    dir: &Path,
    on_item: &(dyn Fn(usize, usize, u64, Option<u64>) + Sync),
) -> (Vec<Resource>, Vec<ResourceFailure>, Vec<ResourceFailure>) {
    let mut output: Vec<(usize, Resource)> = Vec::new();
    let mut failures = Vec::new();
    let mut packages = HashMap::new();
    let mut warnings = Vec::new();
    let mut dependencies = Vec::new();
    let mut budget = 2 * 1024 * 1024 * 1024;
    let mut expanded_budget = super::archive::MAX_EXPANDED.saturating_sub(bundle.expanded_size());
    for (index, item) in manifest.resources.iter().enumerate() {
        let field = format!("/resources/{index}");
        let result = async {
            let tree = dir.join(format!("tree-{index}"));
            let (mut name, source) = match item.source() {
                Source::Bundled(path) if item.kind == Kind::ShaderPack => {
                    let file = dir.join(format!("shader-{index}.zip"));
                    let output = fs::OpenOptions::new().write(true).create_new(true).open(&file)?;
                    bundle.stream(path, MAX_BYTES, output)?;
                    verify_shader(&file, &mut expanded_budget)?;
                    (path.rsplit('/').next().unwrap().to_owned(), file)
                }
                Source::Bundled(path) => {
                    bundle.tree(&format!("{path}/"), &tree)?;
                    (path.rsplit('/').next().unwrap().to_owned(), tree)
                }
                Source::External(url, digest) => {
                    let file = dir.join(format!("download-{index}.zip"));
                    let report = |done: u64, total: Option<u64>| on_item(index, manifest.resources.len(), done, total);
                    fetch(url, digest, &file, &mut budget, Some(&report)).await?;
                    if item.kind == Kind::ShaderPack {
                        verify_shader(&file, &mut expanded_budget)?;
                        (safe_filename(url, digest), file)
                    } else {
                        let mut zip = Archive::open(&file)?;
                        debit_expanded_budget(&zip, &mut expanded_budget)?;
                        let name = external_tree(&mut zip, item.kind, &tree)?;
                        (name, tree)
                    }
                },
            };
            let mut native_machine = None;
            let mut required = Vec::new();
            match item.kind {
                Kind::ResourcePack | Kind::BehaviorPack | Kind::WorldTemplate => {
                    if item.kind == Kind::WorldTemplate { verify_world(&source, true)?; }
                    let pack = pack_metadata(&source, item.kind, &manifest.game_version)?;
                    let identity = pack.identity;
                    if packages.contains_key(&identity.0) {
                        return Err(invalid("manifest.json", "duplicate pack identity"));
                    }
                    packages.insert(identity.0, (identity.1, item.kind));
                    required = pack.dependencies;
                    if let Some(reason) = pack.warning {
                        warnings.push(ResourceFailure { field: field.clone(), reason });
                    }
                    if name.is_empty() { name = identity.0.to_string(); }
                }
                Kind::World => verify_world(&source, false)?,
                Kind::NativeMod => {
                    let (mod_name, machine) = native(&source)?;
                    if name.is_empty() { name = mod_name; }
                    native_machine = Some(machine);
                }
                Kind::ShaderPack => {}
            }
            let display_name = crate::modules::home::content::metadata_name(&source, item.kind == Kind::World)
                .unwrap_or_else(|| name.clone());
            Ok((Resource { index, display_name, kind: item.kind, name, source, native_machine }, required))
        }.await;
        let result: Result<(Resource, _), KernelError> = result;
        match result {
            Ok((resource, required)) => {
                dependencies.push((index, required));
                output.push((index, resource));
            }
            Err(error) => failures.push(ResourceFailure { field, reason: error.to_string() }),
        }
    }
    for (index, required) in dependencies {
        for (id, version) in required {
            if !packages.get(&id).is_some_and(|(present, _)| *present == version) {
                warnings.push(ResourceFailure {
                    field: format!("/resources/{index}"),
                    reason: format!("Required pack {id} version {version:?}; found {:?}", packages.get(&id).map(|(present, _)| present)),
                });
            }
        }
    }
    for (index, item) in output.iter().filter(|(_, item)| matches!(item.kind, Kind::World | Kind::WorldTemplate)) {
        for (filename, local, kind) in [("world_resource_packs.json", "resource_packs", Kind::ResourcePack), ("world_behavior_packs.json", "behavior_packs", Kind::BehaviorPack)] {
            let path = item.source.join(filename);
            if !path.exists() { continue; }
            let mut available = packages.clone();
            let field = format!("/resources/{index}");
            let local_root = item.source.join(local);
            if local_root.is_dir() {
                match fs::read_dir(local_root) {
                    Ok(entries) => {
                        for entry in entries.flatten() {
                            if !entry.file_type().is_ok_and(|kind| kind.is_dir()) { continue; }
                            match pack_metadata(&entry.path(), kind, &manifest.game_version) {
                                Ok(pack) => {
                                    let (id, version) = pack.identity;
                                    available.insert(id, (version, kind));
                                    if let Some(reason) = pack.warning {
                                        warnings.push(ResourceFailure { field: field.clone(), reason: format!("{}: {reason}", item.display_name) });
                                    }
                                }
                                Err(error) => warnings.push(ResourceFailure { field: field.clone(), reason: format!("Embedded pack: {error}") }),
                            }
                        }
                    }
                    Err(error) => warnings.push(ResourceFailure { field: field.clone(), reason: format!("Embedded packs: {error}") }),
                }
            }
            let refs = match json(&path) {
                Ok(value) => value,
                Err(error) => { warnings.push(ResourceFailure { field, reason: format!("{filename}: {error}") }); continue; }
            };
            let Some(refs) = refs.as_array() else {
                warnings.push(ResourceFailure { field, reason: format!("{filename}: expected array of pack references") });
                continue;
            };
            for reference in refs {
                let Some((id, version)) = identity(reference, "pack_id") else {
                    warnings.push(ResourceFailure { field: field.clone(), reason: format!("{filename}: invalid pack reference") });
                    continue;
                };
                let present = available.get(&id).filter(|(_, present_kind)| *present_kind == kind).map(|(present, _)| *present);
                if present != Some(version) {
                    warnings.push(ResourceFailure { field: field.clone(), reason: format!("World {:?} requires {id} version {version:?}; found {present:?}", item.display_name) });
                }
            }
        }
    }
    (output.into_iter().map(|(_, resource)| resource).collect(), failures, warnings)
}

/// 严格模式：任一项落位失败即整体失败。
pub fn place(stage: &Path, roots: &isolate::ContentRoots, xuid: Option<&str>, items: &[Resource]) -> Result<(), KernelError> {
    let (_, failures, _) = place_tolerant(stage, roots, xuid, items, &HashSet::new());
    match failures.into_iter().next() {
        Some(failure) => Err(invalid(&failure.field, failure.reason)),
        None => Ok(()),
    }
}

/// 资源在实例内的目标绝对路径。安装、升级与元数据记录共用同一份推导。
fn target_path(stage: &Path, roots: &isolate::ContentRoots, xuid: Option<&str>, item: &Resource) -> PathBuf {
    let root = match item.kind {
        Kind::ResourcePack => roots.com_mojang.join(isolate::RESOURCE_PACKS_DIR),
        Kind::BehaviorPack => roots.com_mojang.join(isolate::BEHAVIOR_PACKS_DIR),
        Kind::WorldTemplate => roots.com_mojang.join(isolate::TEMPLATES_DIR),
        Kind::World => roots.worlds.clone().unwrap_or_else(|| match xuid {
            Some(id) => roots.users_root.join(id).join(isolate::SHARED_GAME_DIR).join(isolate::WORLDS_DIR),
            None => roots.com_mojang.join(isolate::WORLDS_DIR),
        }),
        Kind::NativeMod => mods::mods_dir_at(stage),
        Kind::ShaderPack => mods::mods_dir_at(stage).join("arke/shaderpacks"),
    };
    root.join(&item.name)
}

/// 资源相对实例根的路径（反斜杠归一为正斜杠），用于元数据与升级比对。
pub fn target_relative(stage: &Path, roots: &isolate::ContentRoots, xuid: Option<&str>, item: &Resource) -> Option<String> {
    let target = target_path(stage, roots, xuid, item);
    let relative = target.strip_prefix(stage).ok()?;
    Some(relative.to_string_lossy().replace(char::from(92), "/"))
}

/// 容错模式：逐项落位，失败项单独返回。
///
/// 与 [`prepare_tolerant`] 配套：整合包安装把失败项汇总给用户，实例照常提交。
pub fn place_tolerant(stage: &Path, roots: &isolate::ContentRoots, xuid: Option<&str>, items: &[Resource], retained: &HashSet<String>) -> (HashSet<usize>, Vec<ResourceFailure>, Vec<ResourceFailure>) {
    let mut failures = Vec::new();
    let mut targets = HashSet::new();
    let mut installed = HashSet::new();
    let mut warnings = Vec::new();
    for item in items.iter().filter(|item| item.kind != Kind::ShaderPack)
        .chain(items.iter().filter(|item| item.kind == Kind::ShaderPack))
    {
        let field = format!("/resources/{}", item.index);
        let result = (|| -> Result<(), KernelError> {
            let target = target_path(stage, roots, xuid, item);
            let relative = target.strip_prefix(stage).map_err(|_| invalid(&field, "destination is outside the instance"))?;
            if !targets.insert(path_key(&relative.to_string_lossy().replace('\\', "/"))) {
                return Err(invalid(&field, "resource placement collision"));
            }
            if let Some(machine) = item.native_machine {
                if Some(machine) != pe_machine(&launch::game_exe_path(stage)) {
                    warnings.push(ResourceFailure { field: field.clone(), reason: "Native mod architecture differs from the runtime".into() });
                }
            }
            let parent = relative.parent().ok_or_else(|| invalid(&field, "missing parent directory"))?;
            let parent = checked_path(stage, parent, false)?;
            fs::create_dir_all(&parent)?;
            let target = checked_path(stage, relative, item.kind == Kind::ShaderPack)?;
            if target.exists() {
                let recorded = relative.to_string_lossy().replace(char::from(92), "/");
                if retained.contains(&recorded) && fs::symlink_metadata(&target)?.file_type().is_dir() == item.source.is_dir() { return Ok(()); }
                return Err(invalid(&field, "resource placement conflicts with an existing path"));
            }
            fs::rename(&item.source, &target).map_err(|e| invalid(&field, e))?;
            Ok(())
        })();
        match result {
            Ok(()) => { installed.insert(item.index); }
            Err(error) => failures.push(ResourceFailure { field, reason: error.to_string() }),
        }
    }
    if items.iter().any(|item| item.kind == Kind::ShaderPack && installed.contains(&item.index)) {
        let arke = mods::mods_dir_at(stage).join("arke");
        if !(arke.join("arke.dll").is_file() || arke.join("manifest.json").is_file()) {
            warnings.push(ResourceFailure { field: "shader-pack".into(), reason: "Shader files were installed, but Arke is missing".into() });
        }
    }
    (installed, failures, warnings)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn write_zip(path: &Path, files: &[(&str, &[u8])]) {
        let mut zip = zip::ZipWriter::new(fs::File::create(path).unwrap());
        for &(name, bytes) in files {
            zip.start_file(name, zip::write::SimpleFileOptions::default()).unwrap();
            zip.write_all(bytes).unwrap();
        }
        zip.finish().unwrap();
    }

    #[test]
    fn external_native_wrapper_allows_only_root_documentation_and_optional_client_platform() {
        let workspace = tempfile::tempdir().unwrap();
        let manifest = br#"{"name":"example","type":"native","entry":"bin/example.dll"}"#;
        let mut dll = [0_u8; 88];
        dll[..2].copy_from_slice(b"MZ");
        dll[60..64].copy_from_slice(&64_u32.to_le_bytes());
        dll[64..68].copy_from_slice(b"PE\0\0");
        dll[68..70].copy_from_slice(&0x8664_u16.to_le_bytes());
        dll[86..88].copy_from_slice(&0x2000_u16.to_le_bytes());
        let path = workspace.path().join("native.zip");
        let entries: [(&str, &[u8]); 2] = [("wrapper/manifest.json", manifest), ("wrapper/bin/example.dll", &dll)];
        let docs = ["rEaDmE.Md", "CHANGELOG", "license.TXT", "NOTICE.rst"];
        let mut files = entries.to_vec();
        files.extend(docs.map(|name| (name, b"doc".as_slice())));
        write_zip(&path, &files);
        let dest = workspace.path().join("staged");
        let mut archive = Archive::open(&path).unwrap();
        assert_eq!(external_tree(&mut archive, Kind::NativeMod, &dest).unwrap(), "wrapper");
        assert_eq!(native(&dest).unwrap(), ("example".to_owned(), 0x8664));
        for doc in docs { assert!(!dest.join(doc).exists()); }
        assert!(!dest.join("wrapper").exists());
        drop(archive);

        for extra in ["README.md.txt", "README-extra.md", "NOTICE.exe", "LICENSE/contents.txt", "extra.txt", "other/manifest.json"] {
            write_zip(&path, &[entries[0], entries[1], (extra, manifest)]);
            let mut archive = Archive::open(&path).unwrap();
            let rejected = workspace.path().join("not-staged");
            assert!(external_tree(&mut archive, Kind::NativeMod, &rejected).is_err(), "accepted {extra}");
            assert!(!rejected.exists());
        }

        let mut metadata: Value = serde_json::from_slice(manifest).unwrap();
        for platform in [serde_json::json!("client"), serde_json::json!("server"), Value::Null] {
            let allowed = platform.as_str() == Some("client");
            metadata["platform"] = platform;
            fs::write(dest.join("manifest.json"), serde_json::to_vec(&metadata).unwrap()).unwrap();
            assert_eq!(native(&dest).is_ok(), allowed);
        }
    }

    #[test]
    fn external_mcaddon_selects_the_unique_root_for_each_declared_kind() {
        let workspace = tempfile::tempdir().unwrap();
        let behavior = br#"{"header":{"uuid":"00000000-0000-4000-8000-000000000001","version":[1,0,0]},"modules":[{"type":"data","uuid":"00000000-0000-4000-8000-000000000002","version":[1,0,0]}]}"#;
        let resource = br#"{"header":{"uuid":"00000000-0000-4000-8000-000000000003","version":[1,0,0]},"modules":[{"type":"resources","uuid":"00000000-0000-4000-8000-000000000004","version":[1,0,0]}]}"#;
        let addon_path = workspace.path().join("combo.mcaddon");
        write_zip(&addon_path, &[
            ("First/manifest.json", resource),
            ("First/textures/example.png", b"resource"),
            ("Second/manifest.json", behavior),
            ("Second/entities/example.json", b"behavior"),
            ("nested/ignored/manifest.json", behavior),
            ("README.txt", b"not part of either pack"),
        ]);
        let digest = format!("{:x}", Sha256::digest(fs::read(&addon_path).unwrap()));
        let url = "https://example.com/combo.mcaddon";
        let bundle = serde_json::json!({
            "schema_version": 2, "id": "example.test", "name": "Example", "author": {"name": "Example"},
            "description": "", "version": "1.0.0", "license": "MIT", "mode": "standard", "target": "windows",
            "game_version": "1.26.51.01", "resources": [
                {"type": "behavior-pack", "url": url, "sha256": &digest},
                {"type": "resource-pack", "url": url, "sha256": &digest},
            ],
        });
        let bundle_path = workspace.path().join("test.bepack");
        write_zip(&bundle_path, &[("bepack.json", &serde_json::to_vec(&bundle).unwrap())]);
        let (manifest, _) = manifest::read(&bundle_path).unwrap();
        let mut addon = Archive::open(&addon_path).unwrap();
        for (index, (item, (root, included, excluded, expected))) in manifest.resources.iter().zip([
            ("Second", "entities/example.json", "textures", b"behavior".as_slice()),
            ("First", "textures/example.png", "entities", b"resource".as_slice()),
        ]).enumerate() {
            assert!(matches!(item.source(), Source::External(u, d) if u == url && d == digest.as_str()));
            let dest = workspace.path().join(format!("tree-{index}"));
            assert_eq!(external_tree(&mut addon, item.kind, &dest).unwrap(), root);
            assert_eq!(fs::read(dest.join(included)).unwrap().as_slice(), expected);
            assert!(!dest.join(excluded).exists());
            assert!(!dest.join("README.txt").exists());
            assert!(pack_metadata(&dest, item.kind, &manifest.game_version).is_ok());
        }

        let ambiguous_path = workspace.path().join("ambiguous.mcaddon");
        write_zip(&ambiguous_path, &[
            ("One/manifest.json", behavior),
            ("Two/manifest.json", behavior),
            ("Three/manifest.json", resource),
        ]);
        let mut ambiguous = Archive::open(&ambiguous_path).unwrap();
        let rejected = workspace.path().join("not-staged");
        let error = external_tree(&mut ambiguous, Kind::BehaviorPack, &rejected).unwrap_err();
        assert!(error.to_string().contains("multiple top-level BehaviorPack pack roots"));
        assert!(!rejected.exists());
        assert_eq!(external_tree(&mut ambiguous, Kind::ResourcePack, &workspace.path().join("staged")).unwrap(), "Three");

        let nested_path = workspace.path().join("nested.mcaddon");
        write_zip(&nested_path, &[("One/nested/manifest.json", behavior), ("Two/manifest.json", resource)]);
        let mut nested = Archive::open(&nested_path).unwrap();
        let error = external_tree(&mut nested, Kind::BehaviorPack, &rejected).unwrap_err();
        assert!(error.to_string().contains("missing top-level BehaviorPack pack root"));
        assert!(!rejected.exists());
    }
}
