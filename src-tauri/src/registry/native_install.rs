//! Host-owned v4 install receipts and recovery. The package directory is never
//! authoritative for either its expected contents or the user's approval.
//!
//! All renames are on the data volume. A journal is published before moving the
//! previous directory; it is not discarded until the candidate or rollback is
//! durable. Private module data is not within any of these directories.

use std::collections::{BTreeMap, HashSet};
use std::fs::{self, File, Metadata};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::error::KernelError;
use crate::registry::{manifest::ModuleManifest, modules::is_valid_module_id, package};
use crate::state::KernelContext;

const MAX_TREE: u64 = 1024 * 1024 * 1024;
const MAX_FILE: u64 = 512 * 1024 * 1024;
const MAX_MANIFEST: u64 = 1024 * 1024;
const MAX_JOURNAL: u64 = 16 * 1024 * 1024;
const MAX_ITEMS: usize = 20_000; // Explicit ZIP entries plus implicit directories.
static JOURNAL: parking_lot::Mutex<()> = parking_lot::Mutex::new(());

#[derive(Debug)]
pub(crate) struct NativeInstallReceipt {
    /// SHA-256 of the exact, private archive snapshot used for extraction.
    pub(crate) digest: String,
    pub(crate) executable_sha256: String,
    /// Parsed from the very same module.json bytes whose SHA-256 was checked.
    pub(crate) manifest: ModuleManifest,
    pub(crate) pending_upgrade: bool,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct NativeInstallView {
    pub(crate) digest: String,
    pub(crate) approval_id: String,
    pub(crate) version: String,
    pub(crate) source: String,
    pub(crate) capabilities: Vec<String>,
}

#[derive(Debug, Serialize, Deserialize, Clone, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Source {
    Local,
    Registry { repository: String },
}

#[derive(Debug, Serialize, Deserialize, Clone)]
#[serde(deny_unknown_fields)]
struct Slot {
    id: String,
    version: String,
    digest: String,
    approval_id: String,
    source: Source,
    capabilities: Vec<String>,
    enabled: bool,
    files: BTreeMap<String, String>,
}

#[derive(Debug, Serialize, Deserialize, Clone)]
#[serde(deny_unknown_fields)]
struct Previous {
    // Legacy versions have no receipt; pin their manifest while they are held
    // aside so recovery cannot mistake a different directory for the old slot.
    native: Option<Slot>,
    manifest_sha256: String,
    enabled: bool,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "phase", rename_all = "snake_case", deny_unknown_fields)]
enum State {
    Publishing { candidate: Slot, previous: Option<Previous> },
    Ready { active: Slot, previous: Option<Previous> },
    Restoring { previous: Previous },
    Removing,
}

struct Paths {
    target: PathBuf,
    host: PathBuf,
}

impl Paths {
    fn new(kernel: &KernelContext, id: &str, create: bool) -> Result<Option<Self>, KernelError> {
        Self::at(kernel.paths().data_dir(), kernel.paths().modules_dir(), id, create)
    }

    fn at(data: &Path, modules: &Path, id: &str, create: bool) -> Result<Option<Self>, KernelError> {
        if !is_valid_module_id(id) {
            return Err(failure("invalid module ID"));
        }
        if !ensure_plain_dir(modules, false)? {
            return Err(failure("trusted modules root does not exist"));
        }
        let root = data.join("native-module-installs");
        if !ensure_plain_dir(&root, create)? {
            return Ok(None);
        }
        let host = root.join(id);
        if !ensure_plain_dir(&host, create)? {
            return Ok(None);
        }
        Ok(Some(Self { target: modules.join(id), host }))
    }

    fn journal(&self) -> PathBuf { self.host.join("receipt.json") }
    fn previous(&self) -> PathBuf { self.host.join("previous") }
    fn staged(&self) -> PathBuf { self.host.join("staged") }
    fn rejected(&self) -> PathBuf { self.host.join("rejected") }

    fn read(&self) -> Result<Option<State>, KernelError> {
        let path = self.journal();
        if metadata(&path)?.is_none() {
            return Ok(None);
        }
        let bytes = read_bounded(&path, MAX_JOURNAL)?;
        let state = serde_json::from_slice(&bytes)
            .map_err(|e| failure(format!("invalid receipt journal: {e}")))?;
        Ok(Some(state))
    }

    fn write(&self, state: &State) -> Result<(), KernelError> {
        let mut file = tempfile::NamedTempFile::new_in(&self.host)?;
        serde_json::to_writer(&mut file, state)
            .map_err(|e| failure(format!("cannot write receipt: {e}")))?;
        if file.as_file().metadata()?.len() > MAX_JOURNAL {
            return Err(failure("receipt exceeds size limit"));
        }
        file.flush()?;
        file.as_file().sync_all()?;
        file.persist(self.journal()).map_err(|e| e.error)?;
        sync_dir(&self.host)?;
        Ok(())
    }

    fn clear(&self) -> Result<(), KernelError> {
        fs::remove_file(self.journal())?;
        sync_dir(&self.host)
    }

    fn move_slot(&self, from: &Path, to: &Path) -> Result<(), KernelError> {
        if !ensure_plain_dir(from, false)? || metadata(to)?.is_some() {
            return Err(failure("module slot is missing or destination is occupied"));
        }
        fs::rename(from, to)?;
        sync_dir(from.parent().expect("slot has a parent"))?;
        sync_dir(to.parent().expect("slot has a parent"))
    }

    fn remove_leftovers(&self, keep_previous: bool) {
        for path in [Some(self.staged()), Some(self.rejected()), (!keep_previous).then(|| self.previous())].into_iter().flatten() {
            if let Err(e) = remove_slot(&path) {
                log::warn!("[native-install] cleanup {}: {e}", path.display());
            }
        }
    }
}

fn sync_dir(_path: &Path) -> Result<(), KernelError> {
    #[cfg(unix)]
    File::open(_path)?.sync_all()?;
    // Windows does not expose POSIX directory fsync; the receipt itself is
    // flushed before atomic replacement, and recovery checks the slot layout.
    Ok(())
}

fn failure(message: impl std::fmt::Display) -> KernelError {
    KernelError::Module(format!("native_install: {message}"))
}

fn metadata(path: &Path) -> Result<Option<Metadata>, KernelError> {
    match fs::symlink_metadata(path) {
        Ok(value) => {
            #[cfg(windows)]
            {
                use std::os::windows::fs::MetadataExt;
                // FILE_ATTRIBUTE_REPARSE_POINT, including Windows junctions.
                if value.file_attributes() & 0x400 != 0 {
                    return Err(failure("linked or reparse-point path"));
                }
            }
            if value.file_type().is_symlink() {
                return Err(failure("linked path"));
            }
            Ok(Some(value))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

pub(super) fn ensure_plain_dir(path: &Path, create: bool) -> Result<bool, KernelError> {
    match metadata(path)? {
        Some(value) if value.is_dir() => Ok(true),
        Some(_) => Err(failure("expected a directory")),
        None if !create => Ok(false),
        None => {
            fs::create_dir(path)?;
            sync_dir(path.parent().expect("directory has a parent"))?;
            Ok(true)
        }
    }
}

fn remove_slot(path: &Path) -> Result<(), KernelError> {
    if ensure_plain_dir(path, false)? {
        fs::remove_dir_all(path)?;
        sync_dir(path.parent().expect("slot has a parent"))?;
    }
    Ok(())
}

fn checked_file(path: &Path, limit: u64) -> Result<File, KernelError> {
    if !metadata(path)?.is_some_and(|m| m.is_file() && m.len() <= limit) {
        return Err(failure(format!("file missing, irregular or oversized: {}", path.display())));
    }
    let file = File::open(path)?;
    let m = file.metadata()?;
    if !m.is_file() || m.len() > limit {
        return Err(failure("file changed while opening"));
    }
    Ok(file)
}

pub(super) fn read_bounded(path: &Path, limit: u64) -> Result<Vec<u8>, KernelError> {
    let mut bytes = Vec::new();
    checked_file(path, limit)?.take(limit + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit {
        return Err(failure("file grew beyond size limit"));
    }
    Ok(bytes)
}

fn hash_file(path: &Path, limit: u64) -> Result<(String, u64), KernelError> {
    let mut hash = Sha256::new();
    let count = std::io::copy(&mut checked_file(path, limit)?.take(limit + 1), &mut hash)?;
    if count > limit {
        return Err(failure("file grew beyond size limit"));
    }
    Ok((format!("{:x}", hash.finalize()), count))
}

fn hash_bytes(bytes: &[u8]) -> String { format!("{:x}", Sha256::digest(bytes)) }

fn tree_hashes(dir: &Path) -> Result<BTreeMap<String, String>, KernelError> {
    if !ensure_plain_dir(dir, false)? {
        return Err(failure("installed directory does not exist"));
    }
    let mut dirs = vec![dir.to_path_buf()];
    let mut files = BTreeMap::new();
    let mut names = HashSet::new();
    let mut bytes = 0u64;
    while let Some(parent) = dirs.pop() {
        for entry in fs::read_dir(parent)? {
            let path = entry?.path();
            let relative = path.strip_prefix(dir).map_err(|_| failure("file outside install root"))?;
            let key = relative.to_str().ok_or_else(|| failure("non-UTF-8 install path"))?.replace('\\', "/");
            if key.len() > 4096 || package::safe_relative_path(&key).as_deref() != Some(relative)
                || !names.insert(key.to_lowercase()) || names.len() > MAX_ITEMS
            {
                return Err(failure("invalid, duplicate or excessive install paths"));
            }
            let entry = metadata(&path)?.ok_or_else(|| failure("install path disappeared"))?;
            if entry.is_dir() {
                dirs.push(path);
            } else if entry.is_file() {
                let (hash, count) = hash_file(&path, MAX_FILE.min(MAX_TREE - bytes))?;
                bytes += count;
                files.insert(key, hash);
            } else {
                return Err(failure("non-regular file in installed directory"));
            }
        }
    }
    Ok(files)
}

fn validate_raw(dir: &Path, slot: &Slot) -> Result<ModuleManifest, KernelError> {
    let raw = read_bounded(&dir.join(package::MANIFEST_FILE), MAX_MANIFEST)?;
    if slot.files.get(package::MANIFEST_FILE) != Some(&hash_bytes(&raw)) {
        return Err(failure("module.json does not match the install receipt"));
    }
    let manifest = ModuleManifest::parse_and_validate(&raw)?;
    if !manifest.is_native() || manifest.id != slot.id || manifest.version != slot.version {
        return Err(failure("module identity does not match the install receipt"));
    }
    Ok(manifest)
}

fn verify_slot(dir: &Path, slot: &Slot) -> Result<ModuleManifest, KernelError> {
    if tree_hashes(dir)? != slot.files {
        return Err(failure("installed files do not match the install receipt"));
    }
    let manifest = validate_raw(dir, slot)?;
    if !manifest.supports_current_platform() || !manifest.accepts_launcher(env!("CARGO_PKG_VERSION")) {
        return Err(failure("native module platform or launcher version is incompatible"));
    }
    Ok(manifest)
}

fn pin_staging(dir: &Path, manifest: &ModuleManifest, digest: String, executable_pin: &str, source: Source) -> Result<Slot, KernelError> {
    let backend = manifest.native_backend().ok_or_else(|| failure("missing v4 backend"))?;
    let executable = backend.entrypoint().ok_or_else(|| failure("no native executable for the current platform"))?;
    pin_staging_entry(dir, manifest, digest, executable, executable_pin, source)
}

fn pin_staging_entry(dir: &Path, manifest: &ModuleManifest, digest: String, executable: &str, executable_pin: &str, source: Source) -> Result<Slot, KernelError> {
    let backend = manifest.native_backend().ok_or_else(|| failure("missing v4 backend"))?;
    let mut capabilities = backend.capabilities.clone();
    capabilities.sort_unstable();
    let files = tree_hashes(dir)?;
    // The strict v4 archive verifier checks the PE and frontend entry. Check
    // complete coverage against the exact tree being pinned as a final guard.
    let sums = read_bounded(&dir.join(package::CHECKSUM_FILE), MAX_JOURNAL)?;
    let text = std::str::from_utf8(&sums).map_err(|_| failure("invalid checksum list encoding"))?;
    let mut covered = HashSet::new();
    for line in text.lines().filter(|line| !line.trim().is_empty()) {
        let (hash, name) = line.split_once("  ").ok_or_else(|| failure("invalid checksum line"))?;
        if name.eq_ignore_ascii_case(package::CHECKSUM_FILE) || !covered.insert(name)
            || !files.get(name).is_some_and(|actual| actual.eq_ignore_ascii_case(hash))
        {
            return Err(failure("checksum list does not match the staged tree"));
        }
    }
    let sums_hash = hash_bytes(&sums);
    if files.get(package::CHECKSUM_FILE) != Some(&sums_hash) || covered.len() + 1 != files.len()
        || !files.get(executable).is_some_and(|actual| actual == executable_pin)
        || !files.contains_key(package::MANIFEST_FILE)
    {
        return Err(failure("checksum list must cover every payload file"));
    }
    let slot = Slot {
        id: manifest.id.clone(), version: manifest.version.clone(), digest,
        approval_id: uuid::Uuid::new_v4().to_string(), source, capabilities, enabled: false, files,
    };
    if &validate_raw(dir, &slot)? != manifest {
        return Err(failure("staged module.json changed after archive validation"));
    }
    Ok(slot)
}

fn enabled_key(id: &str) -> String { format!("modules.{id}.enabled") }

fn old_at(path: &Path, previous: &Previous) -> Result<(), KernelError> {
    if !ensure_plain_dir(path, false)?
        || hash_file(&path.join(package::MANIFEST_FILE), MAX_MANIFEST)?.0 != previous.manifest_sha256
    {
        return Err(failure("previous version could not be verified for recovery"));
    }
    if let Some(slot) = &previous.native {
        if tree_hashes(path)? != slot.files { return Err(failure("previous version files have changed")); }
    }
    Ok(())
}

fn restore_directory(paths: &Paths, previous: &Previous) -> Result<(), KernelError> {
    if ensure_plain_dir(&paths.previous(), false)? {
        old_at(&paths.previous(), previous)?;
        if ensure_plain_dir(&paths.target, false)? {
            paths.move_slot(&paths.target, &paths.rejected())?;
        }
        paths.move_slot(&paths.previous(), &paths.target)?;
    } else {
        // The previous directory is already in place (including a crash after the rename).
        old_at(&paths.target, previous)?;
    }
    Ok(())
}

fn restore(kernel: &KernelContext, paths: &Paths, id: &str, previous: Previous) -> Result<(), KernelError> {
    restore_directory(paths, &previous)?;
    kernel.settings().set(&enabled_key(id), &previous.enabled)?;
    if let Some(active) = previous.native {
        paths.write(&State::Ready { active, previous: None })?;
    } else {
        paths.clear()?;
    }
    paths.remove_leftovers(false);
    Ok(())
}

fn finish_remove(paths: &Paths) -> Result<(), KernelError> {
    // A removal journal owns these install slots only, never module data.
    for path in [&paths.target, &paths.previous(), &paths.staged(), &paths.rejected()] {
        remove_slot(path)?;
    }
    paths.clear()
}

fn recover_one(kernel: &KernelContext, paths: &Paths, id: &str, startup: bool) -> Result<(), KernelError> {
    match paths.read()? {
        Some(State::Publishing { previous: Some(previous), .. }) | Some(State::Restoring { previous }) => {
            restore(kernel, paths, id, previous)
        }
        Some(State::Publishing { candidate, previous: None }) => {
            if ensure_plain_dir(&paths.target, false)? {
                // Don't remove an unexpected directory after an interrupted first install.
                if tree_hashes(&paths.target)? != candidate.files {
                    return Err(failure("unexpected directory during first-install recovery"));
                }
                paths.move_slot(&paths.target, &paths.rejected())?;
            }
            paths.clear()?;
            paths.remove_leftovers(false);
            Ok(())
        }
        Some(State::Removing) => finish_remove(paths),
        // An intact Ready upgrade is deliberately kept until its first explicit
        // enable and successful handshake, even across launcher restarts.
        Some(State::Ready { active, previous: Some(previous) }) if startup && verify_slot(&paths.target, &active).is_err() => {
            paths.write(&State::Restoring { previous: previous.clone() })?;
            restore(kernel, paths, id, previous)
        }
        Some(State::Ready { previous, .. }) => {
            paths.remove_leftovers(previous.is_some());
            Ok(())
        }
        None => { paths.remove_leftovers(false); Ok(()) }
    }
}

pub(crate) fn recover_pending(kernel: &KernelContext) -> Result<(), KernelError> {
    let _guard = JOURNAL.lock();
    let root = kernel.paths().data_dir().join("native-module-installs");
    if !ensure_plain_dir(&root, false)? { return Ok(()); }
    for entry in fs::read_dir(&root)? {
        let entry = entry?;
        let Ok(id) = entry.file_name().into_string() else { continue };
        if !is_valid_module_id(&id) { continue; }
        match Paths::new(kernel, &id, false).and_then(|paths| {
            if let Some(paths) = paths { recover_one(kernel, &paths, &id, true)?; }
            Ok(())
        }) {
            Ok(()) => {},
            Err(e) => log::warn!("[native-install] could not recover {id}: {e}"),
        }
    }
    Ok(())
}

pub(crate) fn is_managed(kernel: &KernelContext, id: &str) -> Result<bool, KernelError> {
    is_managed_at(kernel.paths().data_dir(), kernel.paths().modules_dir(), id)
}

pub(crate) fn is_managed_at(data: &Path, modules: &Path, id: &str) -> Result<bool, KernelError> {
    let Some(paths) = Paths::at(data, modules, id, false)? else { return Ok(false) };
    Ok(metadata(&paths.journal())?.is_some())
}

/// Identify a native install even when its receipt is missing or malformed.
/// Used for commands, not as permission to load an executable.
pub(crate) fn is_native_target(kernel: &KernelContext, id: &str) -> Result<bool, KernelError> {
    is_native_target_at(kernel.paths().data_dir(), kernel.paths().modules_dir(), id)
}

pub(crate) fn is_native_target_at(data: &Path, modules: &Path, id: &str) -> Result<bool, KernelError> {
    if !is_valid_module_id(id) { return Ok(false); }
    if is_managed_at(data, modules, id)? { return Ok(true); }
    let dir = modules.join(id);
    if !ensure_plain_dir(&dir, false)? { return Ok(false); }
    let raw = match read_bounded(&dir.join(package::MANIFEST_FILE), MAX_MANIFEST) {
        Ok(raw) => raw,
        Err(_) => return Ok(false),
    };
    Ok(ModuleManifest::parse(&raw).is_ok_and(|m| m.is_native()))
}

/// Refuse to re-enable, replace or remove a module whose backend already ran
/// inside this process.
///
/// An Android backend is mapped into the launcher and can never be unloaded, so
/// a second image for the same module cannot be started and the old one would
/// silently stay resident. Every mutating entry point must ask for a restart
/// instead of leaving a half-replaced backend behind.
pub(crate) fn reject_loaded_backend(
    native: &crate::registry::native_backend::NativeBackends,
    id: &str,
) -> Result<(), crate::error::CommandError> {
    if native.requires_restart(id) {
        return Err(crate::error::CommandError::module_failure(
            "restart_required",
            format!("模块 `{id}` 的原生后端已装载进当前进程，需重启启动器后才能再次启用、替换或卸载"),
        ));
    }
    Ok(())
}

pub(crate) fn install_view(kernel: &KernelContext, id: &str) -> Option<NativeInstallView> {
    let paths = Paths::new(kernel, id, false).ok()??;
    let State::Ready { active, .. } = paths.read().ok()?? else { return None };
    if active.id != id || validate_raw(&paths.target, &active).is_err() { return None; }
    Some(NativeInstallView {
        digest: active.digest, approval_id: active.approval_id, version: active.version,
        source: match active.source { Source::Local => "local".into(), Source::Registry { repository } => repository },
        capabilities: active.capabilities,
    })
}

/// Re-check the canonical install slot, all payload bytes, and user consent.
/// The caller uses this manifest and digest, not the prior filesystem read.
pub(crate) fn prepare_load(kernel: &KernelContext, id: &str, dir: &Path, manifest: &ModuleManifest) -> Result<NativeInstallReceipt, KernelError> {
    let _guard = JOURNAL.lock();
    let paths = Paths::new(kernel, id, false)?.ok_or_else(|| failure("missing install receipt"))?;
    let Some(State::Ready { active, previous }) = paths.read()? else { return Err(failure("install receipt is missing or transition is incomplete")); };
    if active.id != id || !manifest.is_native() || !ensure_plain_dir(&paths.target, false)? || !ensure_plain_dir(dir, false)?
        || fs::canonicalize(dir)? != fs::canonicalize(kernel.paths().modules_dir())?.join(id)
        || fs::canonicalize(dir)? != fs::canonicalize(&paths.target)?
    {
        return Err(failure("load target is not the trusted module slot"));
    }
    if !active.enabled || !kernel.settings().get_or(&enabled_key(id), false) {
        return Err(failure("native module requires explicit user enablement"));
    }
    let verified = verify_slot(dir, &active)?;
    if &verified != manifest { return Err(failure("module.json changed during load")); }
    let backend = verified.native_backend().ok_or_else(|| failure("missing v4 backend"))?;
    let executable = backend.entrypoint().ok_or_else(|| failure("no native executable for the current platform"))?;
    let executable_sha256 = active.files.get(executable).cloned().ok_or_else(|| failure("receipt does not pin the backend executable"))?;
    Ok(NativeInstallReceipt { digest: active.digest, executable_sha256, manifest: verified, pending_upgrade: previous.is_some() })
}

/// Close the activation gate before waiting on the process supervisor.
pub(crate) fn disable_for_retirement(kernel: &KernelContext, id: &str) -> Result<(), KernelError> {
    let _guard = JOURNAL.lock();
    kernel.settings().set(&enabled_key(id), &false)
}

pub(crate) fn set_enabled(kernel: &KernelContext, id: &str, enabled: bool, digest: Option<&str>, approval_id: Option<&str>) -> Result<(), KernelError> {
    let _guard = JOURNAL.lock();
    if !enabled { kernel.settings().set(&enabled_key(id), &false)?; }
    let Some(paths) = Paths::new(kernel, id, false)? else {
        return if enabled { Err(failure("missing install receipt; reinstall using the import confirmation")) } else { Ok(()) };
    };
    let Some(State::Ready { mut active, previous }) = paths.read()? else {
        return if enabled { Err(failure("install receipt is missing or transition is incomplete")) } else { Ok(()) };
    };
    if active.id != id { return Err(failure("receipt identity does not match this module")); }
    if enabled {
        if digest != Some(active.digest.as_str()) || approval_id != Some(active.approval_id.as_str()) {
            return Err(failure("review and approve the currently installed native package in module settings"));
        }
        verify_slot(&paths.target, &active)?;
        // Setting true first leaves the old, unapproved receipt fail-closed if the write fails.
        kernel.settings().set(&enabled_key(id), &true)?;
        active.enabled = true;
        paths.write(&State::Ready { active, previous })?;
    } else {
        active.enabled = false;
        paths.write(&State::Ready { active, previous })?;
    }
    Ok(())
}

/// Stage and publish a verified native package, retaining the previous version
/// until the supervisor confirms a successful activation of this exact digest.
pub(crate) fn install(kernel: &KernelContext, staging: &Path, manifest: &ModuleManifest, digest: String, executable_pin: Option<&str>, source: Source, retire: Option<&dyn Fn(&str) -> Result<(), KernelError>>) -> Result<(), KernelError> {
    let guard = JOURNAL.lock();
    let id = &manifest.id;
    let slot = pin_staging(staging, manifest, digest, executable_pin.ok_or_else(|| failure("archive validation did not pin the executable"))?, source)?;
    let paths = Paths::new(kernel, id, true)?.ok_or_else(|| failure("could not create the install journal"))?;
    recover_one(kernel, &paths, id, false)?;
    let previous = if ensure_plain_dir(&paths.target, false)? {
        let raw = read_bounded(&paths.target.join(package::MANIFEST_FILE), MAX_MANIFEST)?;
        let old = ModuleManifest::parse(&raw)?;
        if old.id != *id { return Err(failure("previous install has a different module ID")); }
        let native = match paths.read()? {
            Some(State::Ready { active, previous: None }) if old.is_native() => {
                verify_slot(&paths.target, &active)?;
                Some(active)
            }
            Some(State::Ready { previous: Some(_), .. }) => return Err(failure("finish activation of the pending upgrade before replacing it")),
            None if !old.is_native() => None,
            _ => return Err(failure("cannot replace an install with an invalid or missing receipt; uninstall it first")),
        };
        Some(Previous {
            native, manifest_sha256: hash_bytes(&raw),
            enabled: kernel.settings().get_or(&enabled_key(id), true),
        })
    } else {
        if paths.read()?.is_some() { return Err(failure("installed slot is missing; uninstall it before retrying")); }
        None
    };
    paths.move_slot(staging, &paths.staged())?;
    if let Err(error) = paths.write(&State::Publishing { candidate: slot.clone(), previous: previous.clone() }) {
        // The journal may already be published if a directory flush failed.
        let _ = recover_one(kernel, &paths, id, false);
        return Err(error);
    }
    if let Err(error) = kernel.settings().set(&enabled_key(id), &false) {
        let _ = recover_one(kernel, &paths, id, false);
        return Err(error);
    }
    // Transition receipts are not loadable; release the journal while the
    // supervisor reaps so an in-flight handshake can observe that transition.
    drop(guard);
    let retirement = retire.map_or(Ok(()), |retire| retire(id));
    let _guard = JOURNAL.lock();
    if let Err(error) = retirement {
        if let Err(restore_error) = recover_one(kernel, &paths, id, false) {
            return Err(failure(format!("could not retire previous backend: {error}; recovery is pending: {restore_error}")));
        }
        return Err(error);
    }
    let publish = (|| {
        if previous.is_some() { paths.move_slot(&paths.target, &paths.previous())?; }
        paths.move_slot(&paths.staged(), &paths.target)?;
        paths.write(&State::Ready { active: slot, previous })
    })();
    if let Err(error) = publish {
        if let Err(restore_error) = recover_one(kernel, &paths, id, false) {
            return Err(failure(format!("could not publish candidate: {error}; recovery is pending: {restore_error}")));
        }
        return Err(error);
    }
    Ok(())
}

/// Call after reaping a failed candidate process, with the digest captured by
/// prepare_load. A rollback changes the disk slot; re-registration needs restart.
pub(crate) fn finish_activation(kernel: &KernelContext, id: &str, digest: &str, succeeded: bool) -> Result<(), KernelError> {
    let _guard = JOURNAL.lock();
    let Some(paths) = Paths::new(kernel, id, false)? else { return Err(failure("activation no longer owns an installed slot")); };
    let Some(State::Ready { mut active, previous }) = paths.read()? else { return Err(failure("activation no longer owns a ready installed slot")); };
    if active.id != id || active.digest != digest { return Err(failure("stale activation result")); }
    if !active.enabled || !kernel.settings().get_or(&enabled_key(id), false) {
        return Err(failure("activation approval was revoked"));
    }
    if succeeded {
        if previous.is_some() {
            paths.write(&State::Ready { active, previous: None })?;
            paths.remove_leftovers(false);
        }
    } else if let Some(previous) = previous {
        paths.write(&State::Restoring { previous: previous.clone() })?;
        restore(kernel, &paths, id, previous)?;
        // The in-memory module still points at the rejected manifest. Leave it
        // inactive and let the normal boot path register the restored version.
        kernel.modules().mark_native_stopped(id);
        if let Err(error) = kernel.modules().unregister(id) {
            log::warn!("[native-install] could not unregister rejected upgrade {id}: {error}");
        }
        kernel.modules().mark_failed(id, "Native upgrade failed; the previous version was restored. Restart to load it.".into());
        kernel.events().publish("modules-changed", serde_json::json!({ "id": id }));
        log::warn!("[native-install] restored the previous version of {id}; restart to load it");
    } else {
        kernel.settings().set(&enabled_key(id), &false)?;
        active.enabled = false;
        paths.write(&State::Ready { active, previous: None })?;
    }
    Ok(())
}

pub(crate) fn uninstall(kernel: &KernelContext, id: &str) -> Result<(), KernelError> {
    let _guard = JOURNAL.lock();
    let paths = Paths::new(kernel, id, true)?.ok_or_else(|| failure("could not create the removal journal"))?;
    // The command must have checked the canonical uninstall target, stopped
    // execution and revoked API access before marking the slot for removal.
    kernel.settings().set(&enabled_key(id), &false)?;
    paths.write(&State::Removing)?;
    finish_remove(&paths)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stage(root: &Path) -> (ModuleManifest, Slot) {
        let schema: serde_json::Value = serde_json::from_str(include_str!("../../../schemas/cglm-manifest-v4.schema.json")).unwrap();
        let raw = serde_json::to_vec(&schema["examples"][0]).unwrap();
        let manifest = ModuleManifest::parse_and_validate(&raw).unwrap();
        let executable = manifest.native_backend().unwrap().entrypoint_for("windows-x86_64").unwrap();
        let bytes = b"receipt test fixture; never executable";
        let mut sums = String::new();
        for (file, contents) in [(package::MANIFEST_FILE, raw.as_slice()), (executable, bytes.as_slice()), ("frontend/register.js", b"export {};".as_slice())] {
            let path = root.join(file);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, contents).unwrap();
            sums.push_str(&format!("{}  {file}\n", hash_bytes(contents)));
        }
        fs::write(root.join(package::CHECKSUM_FILE), sums).unwrap();
        let slot = pin_staging_entry(root, &manifest, hash_bytes(b"fixture archive"), executable, &hash_bytes(bytes), Source::Local).unwrap();
        (manifest, slot)
    }

    #[test]
    fn pins_raw_manifest_and_exact_file_set() {
        let root = tempfile::tempdir().unwrap();
        let (manifest, slot) = stage(root.path());
        let manifest_path = root.path().join(package::MANIFEST_FILE);
        let raw = fs::read(&manifest_path).unwrap();
        assert_eq!(validate_raw(root.path(), &slot).unwrap(), manifest);
        assert_eq!(tree_hashes(root.path()).unwrap(), slot.files);
        assert!(!slot.enabled);

        // Reformatting does not change the parsed manifest, but breaks the raw pin.
        let mut reformatted = raw.clone();
        reformatted.push(b'\n');
        assert_eq!(ModuleManifest::parse_and_validate(&reformatted).unwrap(), manifest);
        fs::write(&manifest_path, reformatted).unwrap();
        assert!(validate_raw(root.path(), &slot).is_err());
        fs::write(&manifest_path, raw).unwrap();

        fs::write(root.path().join("frontend/extra.js"), b"extra").unwrap();
        assert_ne!(tree_hashes(root.path()).unwrap(), slot.files);
    }

    #[test]
    fn approval_is_unique_for_each_install_of_the_same_bytes() {
        let a = tempfile::tempdir().unwrap();
        let b = tempfile::tempdir().unwrap();
        let (_, first) = stage(a.path());
        let (_, second) = stage(b.path());
        assert_eq!(first.digest, second.digest);
        assert_ne!(first.approval_id, second.approval_id);
    }

    #[test]
    fn interrupted_rollback_restores_previous_slot_idempotently() {
        let data = tempfile::tempdir().unwrap();
        let modules = data.path().join("modules");
        fs::create_dir(&modules).unwrap();
        let (_, slot) = stage(&data.path().join("old"));
        let paths = Paths::at(data.path(), &modules, &slot.id, true).unwrap().unwrap();
        fs::rename(data.path().join("old"), paths.previous()).unwrap();
        let mut prior_slot = slot.clone();
        prior_slot.enabled = true;
        let previous = Previous { native: Some(prior_slot), manifest_sha256: slot.files[package::MANIFEST_FILE].clone(), enabled: true };
        stage(&paths.target);
        let private_data = data.path().join("private-data");
        fs::write(&private_data, b"user data").unwrap();
        paths.write(&State::Ready { active: slot, previous: Some(previous.clone()) }).unwrap();
        paths.write(&State::Restoring { previous: previous.clone() }).unwrap();
        assert!(matches!(paths.read().unwrap(), Some(State::Restoring { .. })));
        restore_directory(&paths, &previous).unwrap();
        // Recovery after the renames but before the journal update must also work.
        restore_directory(&paths, &previous).unwrap();
        assert_eq!(fs::read(&private_data).unwrap(), b"user data");
        assert!(paths.rejected().is_dir());
        assert!(!paths.previous().exists());
    }
}
