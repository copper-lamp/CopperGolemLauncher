//! Standard BePack installation. The complete instance lives in a private sibling
//! transaction until a single rename makes it visible to the launcher.
pub mod archive;
pub mod manifest;
pub mod market;
pub mod resources;

use std::{fs, io, path::{Path, PathBuf}};
use serde::Serialize;

use crate::{error::KernelError, modules::{game_download::installer, home::{isolate, meta}}, state::KernelContext};
use archive::Archive;
use manifest::Manifest;

const OVERRIDE_LIMIT: u64 = 64 * 1024 * 1024;

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Preview {
    pub name: String,
    pub version: String,
    pub game_version: String,
    pub loader_version: Option<String>,
    pub resources: usize,
    pub overrides: usize,
    pub runs_code: bool,
}

pub fn inspect(path: &Path) -> Result<Preview, KernelError> {
    if !cfg!(target_os = "windows") {
        return Err(invalid("/target", "this host does not support standard Windows BePack installation"));
    }
    let (manifest, _) = manifest::read(path)?;
    Ok(Preview {
        runs_code: manifest.runs_code(),
        name: manifest.name,
        version: manifest.version,
        game_version: manifest.game_version,
        loader_version: manifest.loader.map(|loader| loader.version),
        resources: manifest.resources.len(),
        overrides: manifest.overrides.len(),
    })
}

fn invalid(field: &str, reason: impl std::fmt::Display) -> KernelError {
    KernelError::InvalidArgument(format!("BePack {field}: {reason}"))
}

fn portable(path: &str) -> bool {
    use copper_native_module_protocol::instance_source::portable_segment;
    use unicode_normalization::UnicodeNormalization;
    path.len() <= 1024 && path.split('/').count() <= 32 && path.nfc().eq(path.chars()) &&
        path.split('/').all(|part| part.len() <= 255 && portable_segment(part))
}

fn path_key(path: &str) -> String {
    use unicode_normalization::UnicodeNormalization;
    path.chars().flat_map(char::to_uppercase).flat_map(char::to_lowercase).nfc().collect()
}

pub(crate) fn no_link(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 { return false; }
    }
    !meta.file_type().is_symlink()
}

fn checked_path(root: &Path, relative: &Path, regular_file: bool) -> Result<PathBuf, KernelError> {
    let root_meta = fs::symlink_metadata(root)?;
    if !no_link(&root_meta) || !root_meta.is_dir() {
        return Err(invalid("destination", "instance root must be a real directory"));
    }
    let mut current = root.to_path_buf();
    let mut parts = relative.components().peekable();
    while let Some(part) = parts.next() {
        let std::path::Component::Normal(part) = part else { return Err(invalid("destination", "invalid relative path")); };
        let mut exact_entry = false;
        if current.is_dir() {
            let text = part.to_string_lossy();
            let key = path_key(&text);
            for existing in fs::read_dir(&current)? {
                let existing = existing?.file_name();
                if existing == part {
                    exact_entry = true;
                } else if path_key(&existing.to_string_lossy()) == key {
                    return Err(invalid("destination", format!("case collision for {text:?}")));
                }
            }
        }
        current.push(part);
        match fs::symlink_metadata(&current) {
            Ok(_) if !exact_entry => return Err(invalid("destination", "path resolves through a filesystem alias")),
            Ok(meta) if no_link(&meta) && if parts.peek().is_none() && regular_file { meta.is_file() } else { meta.is_dir() } => {}
            Ok(_) => return Err(invalid("destination", format!("unexpected file type at {}", current.display()))),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {},
            Err(e) => return Err(e.into()),
        }
    }
    Ok(current)
}

// Keep directories open without delete sharing on Windows while replacing a file.
// This prevents rename/reparse substitution after the path checks, including at the stage root.
#[cfg(windows)]
fn lock_override_parents(root: &Path, relative: &Path) -> Result<Vec<fs::File>, KernelError> {
    use std::os::windows::fs::OpenOptionsExt;
    let mut current = root.to_path_buf();
    let mut handles = Vec::new();
    let mut lock = |path: &Path| -> Result<(), KernelError> {
        let handle = fs::OpenOptions::new().read(true).share_mode(0x1 | 0x2)
            .custom_flags(0x0200_0000 | 0x0020_0000).open(path)?;
        let meta = handle.metadata()?;
        if !no_link(&meta) || !meta.is_dir() {
            return Err(invalid("destination", "override parent is not a real directory"));
        }
        handles.push(handle);
        Ok(())
    };
    lock(root)?;
    for part in relative.parent().into_iter().flat_map(Path::components) {
        let std::path::Component::Normal(part) = part else { return Err(invalid("destination", "invalid override path")); };
        current.push(part);
        match fs::create_dir(&current) {
            Ok(()) => {},
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {},
            Err(error) => return Err(error.into()),
        }
        lock(&current)?;
    }
    Ok(handles)
}

pub(crate) fn apply_overrides(root: &Path, manifest: &Manifest, archive: &mut Archive) -> Result<(), KernelError> {
    for (i, entry) in manifest.overrides.iter().enumerate() {
        let field = format!("/overrides/{i}");
        let relative = Path::new(&entry.target);
        let target = checked_path(root, relative, true).map_err(|e| invalid(&field, e))?;
        let parent = target.parent().ok_or_else(|| invalid(&field, "missing parent"))?;
        #[cfg(windows)]
        let _parents = lock_override_parents(root, relative).map_err(|e| invalid(&field, e))?;
        #[cfg(not(windows))]
        fs::create_dir_all(parent).map_err(|e| invalid(&field, e))?;
        let target = checked_path(root, relative, true).map_err(|e| invalid(&field, e))?;
        let bytes = archive.bytes(&entry.path, OVERRIDE_LIMIT).map_err(|e| invalid(&field, e))?;
        let mut staged = tempfile::NamedTempFile::new_in(parent).map_err(|e| invalid(&field, e))?;
        use std::io::Write;
        staged.write_all(&bytes).and_then(|()| staged.as_file().sync_all()).map_err(|e| invalid(&field, e))?;
        // Replace the directory entry instead of writing through an existing hard link.
        staged.persist(target).map_err(|e| invalid(&field, e))?;
    }
    Ok(())
}

pub async fn install(kernel: &KernelContext, path: &Path, snapshot_sha256: &str, raw_name: &str, acknowledge: bool) -> Result<(), KernelError> {
    use sha2::{Digest, Sha256};
    if !cfg!(target_os = "windows") { return Err(invalid("/target", "Windows GDK runtime unavailable on this host")); }
    let mut snapshot_options = fs::OpenOptions::new();
    snapshot_options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        snapshot_options.share_mode(1); // FILE_SHARE_READ, no replacement or modification.
    }
    let mut snapshot = snapshot_options.open(path)?;
    if !no_link(&fs::symlink_metadata(path)?) || !snapshot.metadata()?.is_file() {
        return Err(invalid("snapshot", "expected a regular file"));
    }
    use io::Read;
    let mut digest = Sha256::new();
    let mut buffer = [0_u8; 65_536];
    loop {
        let count = snapshot.read(&mut buffer)?;
        if count == 0 { break; }
        digest.update(&buffer[..count]);
    }
    if format!("{:x}", digest.finalize()) != snapshot_sha256 { return Err(invalid("snapshot", "changed since preview")); }
    let (manifest, mut archive) = manifest::read(path)?;
    if manifest.runs_code() && !acknowledge { return Err(invalid("confirmation", "code execution acknowledgement required")); }
    if let Some(loader) = &manifest.loader {
        let catalog = crate::modules::content_download::loader_catalog::LoaderCatalog::load(&kernel.paths().cache_dir(), kernel.github_proxy()).await?;
        if !catalog.options_for(&manifest.game_version).iter().any(|candidate| candidate.version == loader.version) {
            return Err(invalid("/loader/version", "no compatible exact LeviLamina release"));
        }
    }
    let ctx = installer::Ctx::from_kernel(kernel);
    let check = installer::check_instance_name(&ctx, raw_name);
    if raw_name != check.name || !check.available { return Err(invalid("instance", "choose an available portable instance name")); }
    let versions = kernel.versions_root();
    fs::create_dir_all(&versions)?;
    if !no_link(&fs::symlink_metadata(&versions)?) { return Err(invalid("destination", "versions root is a link or reparse point")); }
    let version_path = versions.canonicalize()?;
    let parent = checked_path(&version_path, Path::new(".bepack"), false)?;
    match fs::create_dir(&parent) {
        Ok(()) => {},
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {},
        Err(e) => return Err(e.into()),
    }
    checked_path(&version_path, Path::new(".bepack"), false)?;
    let transaction = tempfile::Builder::new().prefix("install-").tempdir_in(&parent)?;
    let stage = transaction.path().join("instance");
    let payload = transaction.path().join("resources");
    fs::create_dir(&payload)?;
    let resources = resources::prepare(&manifest, &mut archive, &payload).await?;
    installer::stage_bepack_runtime(&ctx, transaction.path(), &stage, &check.name, &manifest.game_version, manifest.loader.as_ref().map(|l| l.version.as_str()))
        .await.map_err(|e| invalid("runtime", e))?;
    let meta = meta::VersionMeta::read(&stage).ok_or_else(|| invalid("runtime", "missing instance metadata"))?;
    let roots = isolate::content_roots(&stage, &meta);
    let account = kernel.account().current();
    let xuid = account.as_ref().and_then(|account| account.xuid.as_deref())
        .filter(|id| !id.is_empty() && id.bytes().all(|byte| byte.is_ascii_digit()));
    resources::place(&stage, &roots, xuid, &resources)?;
    apply_overrides(&stage, &manifest, &mut archive)?;
    let lock = installer::install_lock();
    let _guard = lock.lock().await;
    if kernel.versions_root().canonicalize()? != version_path || !installer::check_instance_name(&ctx, &check.name).available {
        return Err(invalid("commit", "instance name or versions directory changed"));
    }
    let destination = version_path.join(&check.name);
    match fs::symlink_metadata(&destination) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => {},
        Err(e) => return Err(e.into()),
        Ok(_) => return Err(invalid("commit", "instance already exists")),
    }
    // The Windows rename implementation declines to replace an occupied directory.
    fs::rename(&stage, destination)?;
    kernel.events().publish("version.installed", serde_json::json!({"name": check.name}));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use sha2::{Digest, Sha256};
    use std::io::Write;

    fn bundle(parent: &Path, extra: &[(&str, &[u8])], overrides: serde_json::Value) -> PathBuf {
        let manifest = serde_json::json!({
            "schema_version": 2, "id": "example.test", "name": "Example", "author": {"name": "Example"},
            "description": "", "version": "1.0.0", "license": "MIT", "mode": "standard", "target": "windows",
            "game_version": "1.26.51.01", "resources": [], "overrides": overrides,
        });
        write_bundle(parent, extra, manifest)
    }

    fn write_bundle(parent: &Path, extra: &[(&str, &[u8])], manifest: serde_json::Value) -> PathBuf {
        let path = parent.join("test.bepack");
        let mut zip = zip::ZipWriter::new(fs::File::create(&path).unwrap());
        let options = zip::write::SimpleFileOptions::default();
        zip.start_file("bepack.json", options).unwrap();
        zip.write_all(&serde_json::to_vec(&manifest).unwrap()).unwrap();
        for (name, contents) in extra {
            zip.start_file(*name, options).unwrap();
            zip.write_all(contents).unwrap();
        }
        zip.finish().unwrap();
        path
    }

    #[tokio::test]
    async fn bundled_native_and_shader_require_loader_and_validate_the_payload() {
        let workspace = tempfile::tempdir().unwrap();
        let mut shader = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        shader.start_file("shaders/main.glsl", zip::write::SimpleFileOptions::default()).unwrap();
        shader.write_all(b"shader content").unwrap();
        let shader = shader.finish().unwrap().into_inner();
        let mut dll = [0_u8; 88];
        dll[..2].copy_from_slice(b"MZ");
        dll[60..64].copy_from_slice(&64_u32.to_le_bytes());
        dll[64..68].copy_from_slice(b"PE\0\0");
        dll[68..70].copy_from_slice(&0x8664_u16.to_le_bytes());
        dll[86..88].copy_from_slice(&0x2000_u16.to_le_bytes());
        let mut manifest = serde_json::json!({
            "schema_version": 2, "id": "example.test", "name": "Example", "author": {"name": "Example"},
            "description": "", "version": "1.0.0", "license": "MIT", "mode": "standard", "target": "windows",
            "game_version": "1.26.51.01", "resources": [
                {"type": "native-mod", "path": "payload/arke"},
                {"type": "shader-pack", "path": "payload/original.zip"},
            ],
        });
        let original = br#"{"name":"arke","type":"native","entry":"arke.dll"}"#;
        let entries: [(&str, &[u8]); 3] = [
            ("payload/arke/manifest.json", original),
            ("payload/arke/arke.dll", &dll),
            ("payload/original.zip", &shader),
        ];
        let path = write_bundle(workspace.path(), &entries, manifest.clone());
        assert!(manifest::read(&path).is_err());
        manifest["loader"] = serde_json::json!({"id": "levilamina", "version": "26.51.9"});
        let path = write_bundle(workspace.path(), &entries, manifest.clone());
        let (parsed, mut archive) = manifest::read(&path).unwrap();
        assert!(parsed.runs_code());
        let prepared = tempfile::tempdir().unwrap();
        let resources = resources::prepare(&parsed, &mut archive, prepared.path()).await.unwrap();
        assert_eq!(resources.len(), 2);
        assert_eq!(fs::read(prepared.path().join("shader-1.zip")).unwrap(), shader);
        assert_eq!(fs::read(prepared.path().join("tree-0/arke.dll")).unwrap(), dll);
        drop(archive);

        let server = br#"{"name":"arke","type":"native","entry":"arke.dll","platform":"server"}"#;
        let mut incompatible = entries;
        incompatible[0].1 = server;
        let path = write_bundle(workspace.path(), &incompatible, manifest.clone());
        let (parsed, mut archive) = manifest::read(&path).unwrap();
        let prepared = tempfile::tempdir().unwrap();
        assert!(resources::prepare(&parsed, &mut archive, prepared.path()).await.is_err());
        drop(archive);

        let mut malformed = entries;
        malformed[2].1 = b"not a ZIP";
        let path = write_bundle(workspace.path(), &malformed, manifest);
        let (parsed, mut archive) = manifest::read(&path).unwrap();
        let prepared = tempfile::tempdir().unwrap();
        assert!(resources::prepare(&parsed, &mut archive, prepared.path()).await.is_err());
    }

    #[test]
    fn overrides_replace_only_regular_files() {
        let workspace = tempfile::tempdir().unwrap();
        let path = bundle(workspace.path(), &[("overrides/config/example.json", b"new")], serde_json::json!([{
            "path": "overrides/config/example.json", "target": "config/example.json", "sha256": format!("{:x}", Sha256::digest(b"new")),
        }]));
        let (manifest, mut zip) = manifest::read(&path).unwrap();
        let stage = workspace.path().join("stage");
        fs::create_dir_all(stage.join("config/example.json")).unwrap();
        assert!(apply_overrides(&stage, &manifest, &mut zip).is_err());
        fs::remove_dir(stage.join("config/example.json")).unwrap();
        fs::write(stage.join("config/example.json"), b"old").unwrap();
        apply_overrides(&stage, &manifest, &mut zip).unwrap();
        assert_eq!(fs::read(stage.join("config/example.json")).unwrap(), b"new");
    }

    #[test]
    fn rejects_conflicting_undeclared_and_bad_digest_entries() {
        let workspace = tempfile::tempdir().unwrap();
        let path = bundle(workspace.path(), &[("licenses/Foo/A.txt", b"one"), ("licenses/foo/B.txt", b"two")], serde_json::json!([]));
        assert!(manifest::read(&path).is_err());
        let path = bundle(workspace.path(), &[("payload/undeclared/a.txt", b"one")], serde_json::json!([]));
        assert!(manifest::read(&path).is_err());
        let path = bundle(workspace.path(), &[("overrides/config/example.json", b"new")], serde_json::json!([{
            "path": "overrides/config/example.json", "target": "config/example.json", "sha256": "0".repeat(64),
        }]));
        assert!(manifest::read(&path).is_err());
    }
}
