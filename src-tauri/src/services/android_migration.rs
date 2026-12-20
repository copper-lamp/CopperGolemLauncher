//! Explicit Android internal files/data -> app-specific external files/data migration.
//!
//! The internal journal is the authority, not the external staging name or the
//! Kotlin active-root hint. Only a caller holding the durable all-writer fence
//! may seal a switch; boot itself does no tree traversal, copying or deletion.
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File, Metadata, OpenOptions},
    io::{self, Read, Seek, SeekFrom, Write},
    path::{Component, Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Mutex,
    },
    time::Duration,
};

use rusqlite::{Connection, OpenFlags};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::error::KernelError;

const CHUNK: usize = 4 * 1024 * 1024;
const CORE_DB: &str = "copper.db";
const OWNER: &str = "owner";
const SQLITE_HEADER: &[u8] = b"SQLite format 3\0";
const JOURNAL: &str = "transaction.json";
const MANIFEST: &str = "manifest.json";
static LOCK: Mutex<()> = Mutex::new(());
static WORKING: AtomicBool = AtomicBool::new(false);
static PAUSE: AtomicBool = AtomicBool::new(false);

type Result<T> = std::result::Result<T, KernelError>;

fn err(s: impl Into<String>) -> KernelError {
    KernelError::Config(s.into())
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Phase {
    Unavailable,
    Offered,
    Preparing,
    Copying,
    Verifying,
    Paused,
    Ready,
    RestartRequired,
    Complete,
    Cleaned,
    Failed,
    Recovery,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MigrationStatus {
    phase: Phase,
    manifest_ready: bool,
    interrupted: bool,
    scan_files: u64,
    scan_bytes: u64,
    source: Option<PathBuf>,
    target: Option<PathBuf>,
    done_bytes: u64,
    total_bytes: u64,
    done_files: u64,
    total_files: u64,
    error: Option<String>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
struct Identity {
    device: u64,
    inode: u64,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
struct Transaction {
    version: u32,
    token: String,
    source: PathBuf,
    target: PathBuf,
    source_id: Identity,
    external_id: Identity,
    stage_id: Option<Identity>,
    data_id: Option<Identity>,
    phase: Phase,
    manifest_hash: Option<[u8; 32]>,
    next: usize,
    offset: u64,
    done_bytes: u64,
    total_bytes: u64,
    done_files: u64,
    total_files: u64,
    partial_id: Option<Identity>,
    retained: BTreeSet<PathBuf>,
    reconcile: bool,
    sealed: bool,
    activated: bool,
    boot_ok: bool,
    cleanup_authorized: bool,
    error: Option<String>,
}

impl Transaction {
    fn stage(&self) -> PathBuf {
        self.target
            .with_file_name(format!(".copper-android-migration-{}", self.token))
    }
    fn retired(&self) -> PathBuf {
        self.source
            .with_file_name(format!(".copper-android-retired-{}", self.token))
    }
    fn status(&self) -> MigrationStatus {
        MigrationStatus {
            phase: self.phase,
            manifest_ready: self.manifest_hash.is_some() && !self.reconcile,
            interrupted: false,
            scan_files: 0,
            scan_bytes: 0,
            source: Some(self.source.clone()),
            target: Some(self.target.clone()),
            done_bytes: self.done_bytes,
            total_bytes: self.total_bytes,
            done_files: self.done_files,
            total_files: self.total_files,
            error: self.error.clone(),
        }
    }
}

#[derive(Debug, Deserialize, Eq, PartialEq, Serialize)]
struct Entry {
    relative: PathBuf,
    kind: Kind,
}

#[derive(Debug, Deserialize, Eq, PartialEq, Serialize)]
enum Kind {
    Directory,
    File {
        size: u64,
        hash: [u8; 32],
        sqlite: bool,
    },
}

fn dir_meta(path: &Path) -> Result<Metadata> {
    let meta = fs::symlink_metadata(path)?;
    if !meta.is_dir() || meta.file_type().is_symlink() {
        return Err(err(format!("不是安全目录: {}", path.display())));
    }
    Ok(meta)
}

fn opt_meta(path: &Path) -> Result<Option<Metadata>> {
    match fs::symlink_metadata(path) {
        Ok(m) => Ok(Some(m)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

#[cfg(unix)]
fn identity(meta: &Metadata) -> Identity {
    use std::os::unix::fs::MetadataExt;
    Identity {
        device: meta.dev(),
        inode: meta.ino(),
    }
}

#[cfg(not(unix))]
fn identity(_meta: &Metadata) -> Identity {
    Identity {
        device: 0,
        inode: 0,
    }
}

fn dir_id(path: &Path) -> Result<Identity> {
    Ok(identity(&dir_meta(path)?))
}

fn checked_file(path: &Path) -> Result<File> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let before = fs::symlink_metadata(path)?;
    if !before.is_file() || before.file_type().is_symlink() {
        return Err(err("迁移拒绝链接或特殊文件"));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if before.nlink() != 1 {
            return Err(err("迁移拒绝硬链接"));
        }
    }
    let file = options.open(path)?;
    let after = file.metadata()?;
    if !after.is_file() || identity(&before) != identity(&after) {
        return Err(err("迁移文件在打开时发生变化"));
    }
    Ok(file)
}

fn sync_dir(path: &Path) -> Result<()> {
    dir_meta(path)?;
    #[cfg(unix)]
    File::open(path)?.sync_all()?;
    Ok(())
}

fn atomic_json<T: Serialize + ?Sized>(dir: &Path, name: &str, value: &T) -> Result<[u8; 32]> {
    let bytes = serde_json::to_vec(value)?;
    let mut temp = tempfile::NamedTempFile::new_in(dir)?;
    temp.write_all(&bytes)?;
    temp.as_file().sync_all()?;
    temp.persist(dir.join(name)).map_err(|e| e.error)?;
    sync_dir(dir)?;
    Ok(Sha256::digest(bytes).into())
}

fn journal_dir(internal: &Path) -> PathBuf {
    internal.join(".copper-android-migration")
}

fn load(dir: &Path) -> Result<Option<Transaction>> {
    if opt_meta(dir)?.is_none() {
        return Ok(None);
    }
    dir_meta(dir)?;
    if opt_meta(&dir.join(JOURNAL))?.is_none() {
        return Ok(None);
    }
    let tx: Transaction = serde_json::from_reader(checked_file(&dir.join(JOURNAL))?)?;
    if tx.version != 1
        || uuid::Uuid::parse_str(&tx.token)
            .map_or(true, |id| id.is_nil() || id.to_string() != tx.token)
        || !tx.source.is_absolute()
        || !tx.target.is_absolute()
        || tx.source.file_name() != Some("data".as_ref())
        || tx.target.file_name() != Some("data".as_ref())
        || tx.boot_ok && !tx.activated
        || tx.cleanup_authorized && !tx.boot_ok
    {
        return Err(err("安卓迁移记录损坏或版本不受支持"));
    }
    Ok(Some(tx))
}

fn save(dir: &Path, tx: &Transaction) -> Result<()> {
    atomic_json(dir, JOURNAL, tx).map(|_| ())
}

fn lock() -> Result<std::sync::MutexGuard<'static, ()>> {
    LOCK.lock().map_err(|_| err("迁移状态锁不可用"))
}

fn data_path(root: &Path) -> Result<PathBuf> {
    if !root.is_absolute() || root.components().any(|c| matches!(c, Component::ParentDir)) {
        return Err(err("安卓迁移需要宿主提供绝对路径"));
    }
    Ok(root.canonicalize()?.join("data"))
}

fn validate_roots(
    tx: &Transaction,
    internal: &Path,
    external: Option<&Path>,
    source_required: bool,
) -> Result<()> {
    if data_path(internal)? != tx.source
        || external.map(data_path).transpose()?.as_ref() != Some(&tx.target)
        || dir_id(tx.target.parent().unwrap())? != tx.external_id
        || source_required && dir_id(&tx.source)? != tx.source_id
    {
        return Err(err("迁移源或外部卷已更换或不可用"));
    }
    Ok(())
}

fn owned_stage(tx: &Transaction) -> Result<PathBuf> {
    let stage = tx.stage();
    if Some(dir_id(&stage)?) != tx.stage_id
        || serde_json::from_reader::<_, String>(checked_file(&stage.join(OWNER))?)?
            != tx.token.to_string()
    {
        return Err(err("无法证明迁移暂存目录属于当前事务"));
    }
    Ok(stage)
}

fn absent(path: &Path) -> Result<()> {
    if opt_meta(path)?.is_some() {
        return Err(err(format!("目标已存在，拒绝覆盖: {}", path.display())));
    }
    Ok(())
}

fn verify_stage(tx: &Transaction) -> Result<PathBuf> {
    let path = owned_stage(tx)?.join("data");
    if Some(dir_id(&path)?) != tx.data_id {
        return Err(err("暂存的数据目录已变化"));
    }
    Ok(path)
}

fn pause_point() -> Result<()> {
    if PAUSE.load(Ordering::Acquire) {
        return Err(err("迁移已暂停"));
    }
    Ok(())
}

fn safe_relative(path: &Path) -> bool {
    !path.as_os_str().is_empty()
        && path.to_str().is_some()
        && path.components().all(|c| matches!(c, Component::Normal(_)))
}

fn read_manifest(dir: &Path, tx: &Transaction) -> Result<Vec<Entry>> {
    let mut bytes = Vec::new();
    checked_file(&dir.join(manifest_name(
        tx.manifest_hash.ok_or_else(|| err("迁移清单缺失"))?,
    )))?
    .read_to_end(&mut bytes)?;
    if Some(Sha256::digest(&bytes).into()) != tx.manifest_hash {
        return Err(err("迁移清单损坏"));
    }
    let entries: Vec<Entry> = serde_json::from_slice(&bytes)?;
    if entries.iter().any(|e| !safe_relative(&e.relative))
        || entries.windows(2).any(|e| e[0].relative >= e[1].relative)
    {
        return Err(err("迁移清单路径不安全"));
    }
    Ok(entries)
}

fn regular_hash(path: &Path) -> Result<(u64, [u8; 32])> {
    let mut file = checked_file(path)?;
    let metadata = file.metadata()?;
    let mut digest = Sha256::new();
    let mut buf = vec![0; CHUNK];
    let mut size = 0u64;
    loop {
        pause_point()?;
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        size = size
            .checked_add(n as u64)
            .ok_or_else(|| err("迁移文件过大"))?;
        digest.update(&buf[..n]);
    }
    let after = file.metadata()?;
    if size != metadata.len()
        || after.len() != size
        || metadata.modified()? != after.modified()?
        || identity(&fs::symlink_metadata(path)?) != identity(&after)
    {
        return Err(err(format!("扫描期间文件变化: {}", path.display())));
    }
    Ok((size, digest.finalize().into()))
}

fn sqlite_header(path: &Path) -> Result<bool> {
    let mut header = [0u8; 16];
    let mut f = checked_file(path)?;
    match f.read_exact(&mut header) {
        Ok(()) => Ok(header == SQLITE_HEADER),
        Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => Ok(false),
        Err(e) => Err(e.into()),
    }
}

fn sqlite_hash(path: &Path) -> Result<(u64, [u8; 32])> {
    let (size, _) = regular_hash(path)?;
    let mut file = checked_file(path)?;
    let mut header = [0u8; 100];
    file.read_exact(&mut header)?;
    if &header[..16] != SQLITE_HEADER {
        return Err(err("SQLite 快照头无效"));
    }
    // sqlite3_backup changes destination journaling bytes, change counters,
    // schema-cookie cache invalidator, and the library-version header field.
    // These are not data/schema. All other header bytes and pages are compared.
    for range in [18..20, 24..28, 40..44, 92..100] {
        header[range].fill(0);
    }
    let mut digest = Sha256::new();
    digest.update(header);
    let mut buf = vec![0; CHUNK];
    loop {
        pause_point()?;
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        digest.update(&buf[..n]);
    }
    Ok((size, digest.finalize().into()))
}

fn open_readonly(path: &Path) -> Result<Connection> {
    checked_file(path)?;
    let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    conn.busy_timeout(Duration::from_secs(2))?;
    Ok(conn)
}

// rusqlite's bundled SQLite exposes the backup API without enabling a new
// Cargo feature. RAII ensures sqlite3_backup_finish runs even on pause/error.
fn snapshot(path: &Path, scratch: &Path) -> Result<tempfile::TempDir> {
    use rusqlite::ffi;
    let scratch = tempfile::Builder::new()
        .prefix("sqlite-")
        .tempdir_in(scratch)?;
    let snap = scratch.path().join("snapshot");
    let src = open_readonly(path)?;
    // Hold one read transaction so backup pages are from a consistent snapshot,
    // even if other connections append to the source WAL during live copying.
    src.execute_batch("BEGIN; SELECT count(*) FROM sqlite_schema;")?;
    let dst = Connection::open(&snap)?;
    let main = c"main";
    struct Backup(*mut ffi::sqlite3_backup);
    impl Drop for Backup {
        fn drop(&mut self) {
            unsafe {
                ffi::sqlite3_backup_finish(self.0);
            }
        }
    }
    // Both connections and C strings outlive the handle; destination SQLite
    // is used again only after sqlite3_backup_finish releases it.
    {
        let raw = unsafe {
            ffi::sqlite3_backup_init(dst.handle(), main.as_ptr(), src.handle(), main.as_ptr())
        };
        if raw.is_null() {
            return Err(err("无法创建 SQLite 一致性快照"));
        }
        let backup = Backup(raw);
        let mut retries = 0;
        loop {
            pause_point()?;
            match unsafe { ffi::sqlite3_backup_step(backup.0, 256) } {
                ffi::SQLITE_DONE => break,
                ffi::SQLITE_OK => retries = 0,
                ffi::SQLITE_BUSY | ffi::SQLITE_LOCKED if retries < 20 => {
                    retries += 1;
                    std::thread::sleep(Duration::from_millis(50));
                }
                rc => return Err(err(format!("SQLite 快照失败: {rc}"))),
            }
        }
    }
    let integrity: String = dst.query_row("PRAGMA quick_check", [], |r| r.get(0))?;
    if integrity != "ok" {
        return Err(err(format!("SQLite 快照完整性校验失败: {integrity}")));
    }
    dst.close().map_err(|(_, e)| e)?;
    OpenOptions::new().write(true).open(&snap)?.sync_all()?;
    Ok(scratch)
}

// Advisory counters for the live inventory, separate from durable copy progress.
static SCAN_FILES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static SCAN_BYTES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn scan_inventory(root: &Path, scratch: &Path) -> Result<Vec<Entry>> {
    scan_inner(root, scratch, true, true)
}

fn scan(root: &Path, scratch: &Path, source: bool) -> Result<Vec<Entry>> {
    scan_inner(root, scratch, source, false)
}

fn scan_inner(root: &Path, scratch: &Path, source: bool, report: bool) -> Result<Vec<Entry>> {
    let device = dir_id(root)?.device;
    let mut manifest = Vec::new();
    let mut pending = vec![PathBuf::new()];
    let mut has_core = false;
    while let Some(relative) = pending.pop() {
        pause_point()?;
        let folder = root.join(&relative);
        if dir_id(&folder)?.device != device {
            return Err(err("迁移数据包含嵌套卷"));
        }
        let mut files = BTreeMap::new();
        let mut keys = BTreeSet::new();
        for item in fs::read_dir(&folder)? {
            pause_point()?;
            let item = item?;
            let name = item
                .file_name()
                .into_string()
                .map_err(|_| err("迁移不支持非 UTF-8 文件名"))?;
            let rel = relative.join(&name);
            if !safe_relative(&rel) || !keys.insert(name.to_lowercase()) {
                return Err(err("迁移路径冲突"));
            }
            let meta = fs::symlink_metadata(item.path())?;
            if identity(&meta).device != device {
                return Err(err("迁移数据包含嵌套卷"));
            }
            if meta.file_type().is_symlink() {
                return Err(err("迁移不支持符号链接"));
            }
            if meta.is_dir() {
                pending.push(rel.clone());
                manifest.push(Entry {
                    relative: rel,
                    kind: Kind::Directory,
                });
            } else if meta.is_file() {
                if report {
                    SCAN_BYTES.fetch_add(meta.len(), Ordering::Relaxed);
                    SCAN_FILES.fetch_add(1, Ordering::Relaxed);
                }
                files.insert(name, rel);
            } else {
                return Err(err("迁移不支持设备或特殊文件"));
            }
        }
        let sidecar_base = |name: &str| {
            ["-wal", "-shm", "-journal"]
                .into_iter()
                .find_map(|s| name.strip_suffix(s))
                .map(str::to_owned)
        };
        let mut sqlite = BTreeSet::new();
        for (name, rel) in &files {
            if sqlite_header(&root.join(rel))? {
                sqlite.insert(name.clone());
            }
        }
        for (name, rel) in files {
            if let Some(base) = sidecar_base(&name) {
                if sqlite.contains(&base) {
                    if source {
                        continue;
                    }
                    return Err(err("暂存 SQLite 含非预期的 WAL 或回滚日志"));
                }
                // Do not silently copy an orphaned SQLite recovery stream.
                if base.ends_with(".db") || base.ends_with(".sqlite") || base.ends_with(".sqlite3")
                {
                    return Err(err("发现缺少对应数据库的 SQLite 日志"));
                }
            }
            let path = root.join(&rel);
            let is_sqlite = sqlite.contains(&name);
            if rel == Path::new(CORE_DB) {
                if !is_sqlite {
                    return Err(err("迁移源的启动器数据库不是有效的 SQLite 文件"));
                }
                has_core = true;
            }
            let (size, hash) = if is_sqlite && source {
                let tmp = snapshot(&path, scratch)?;
                sqlite_hash(&tmp.path().join("snapshot"))?
            } else if is_sqlite {
                sqlite_hash(&path)?
            } else {
                regular_hash(&path)?
            };
            manifest.push(Entry {
                relative: rel,
                kind: Kind::File {
                    size,
                    hash,
                    sqlite: is_sqlite,
                },
            });
        }
    }
    if !has_core {
        return Err(err("迁移缺少启动器数据库"));
    }
    manifest.sort_unstable_by(|a, b| a.relative.cmp(&b.relative));
    Ok(manifest)
}

fn validate_complete(dir: &Path, tx: &Transaction, stage_data: &Path) -> Result<()> {
    let expected = read_manifest(dir, tx)?;
    let scratch = stage_data.parent().unwrap();
    if scan(&tx.source, scratch, true)? != expected {
        return Err(err("源文件已新增、删除或发生变化；请放弃并重新准备迁移"));
    }
    if scan(stage_data, scratch, false)? != expected {
        return Err(err("暂存数据与完整迁移清单不一致"));
    }
    Ok(())
}

#[cfg(any(target_os = "android", target_os = "linux"))]
fn rename_exclusive(from: &Path, to: &Path) -> Result<()> {
    use std::{ffi::CString, os::unix::ffi::OsStrExt};
    let from = CString::new(from.as_os_str().as_bytes()).map_err(|_| err("无效迁移路径"))?;
    let to = CString::new(to.as_os_str().as_bytes()).map_err(|_| err("无效迁移路径"))?;
    // Never substitute a check followed by ordinary rename: it could replace
    // an unrelated directory created after the check.
    let rc = unsafe {
        libc::syscall(
            libc::SYS_renameat2,
            libc::AT_FDCWD,
            from.as_ptr(),
            libc::AT_FDCWD,
            to.as_ptr(),
            1u32,
        )
    };
    if rc != 0 {
        return Err(io::Error::last_os_error().into());
    }
    Ok(())
}

#[cfg(not(any(target_os = "android", target_os = "linux")))]
fn rename_exclusive(_: &Path, _: &Path) -> Result<()> {
    Err(err("平台不支持安卓迁移原子切换"))
}

fn create_stage(dir: &Path, tx: &mut Transaction) -> Result<PathBuf> {
    let stage = tx.stage();
    match tx.stage_id {
        Some(_) => {
            owned_stage(tx)?;
        }
        None => {
            fs::create_dir(&stage)?;
            atomic_json(&stage, OWNER, &tx.token)?;
            sync_dir(stage.parent().unwrap())?;
            tx.stage_id = Some(dir_id(&stage)?);
            if tx.stage_id.unwrap().device != tx.external_id.device {
                return Err(err("暂存目录不在目标卷"));
            }
            save(dir, tx)?;
        }
    }
    let data = stage.join("data");
    if tx.data_id.is_none() {
        if opt_meta(&data)?.is_none() {
            fs::create_dir(&data)?;
        }
        let id = dir_id(&data)?;
        if id.device != tx.external_id.device || fs::read_dir(&data)?.next().transpose()?.is_some()
        {
            return Err(err("未登记的暂存数据目录非空或不在目标卷"));
        }
        sync_dir(&stage)?;
        tx.data_id = Some(id);
        save(dir, tx)?;
    }
    verify_stage(tx)
}

fn manifest_name(hash: [u8; 32]) -> String {
    format!(
        "{MANIFEST}-{:x}",
        sha2::digest::Output::<Sha256>::from(hash)
    )
}

fn store_manifest(dir: &Path, entries: &[Entry]) -> Result<[u8; 32]> {
    let bytes = serde_json::to_vec(entries)?;
    let hash = Sha256::digest(bytes).into();
    if opt_meta(&dir.join(manifest_name(hash)))?.is_none() {
        atomic_json(dir, &manifest_name(hash), entries)?;
    }
    Ok(hash)
}

/// Reconciliation is restartable: the old manifest/checkpoint stays authoritative
/// while entries are removed. Staged paths must belong to a known manifest and
/// files must match their authenticated old or new entry before being retained
/// or removed. Unknown content causes recovery rather than recursive deletion.
fn reconcile(dir: &Path, tx: &mut Transaction, stage_data: &Path) -> Result<Vec<Entry>> {
    let stage = stage_data.parent().unwrap();
    let old = read_manifest(dir, tx)?;
    let new = scan_inventory(&tx.source, stage)?;
    let old_entries: BTreeMap<_, _> = old.iter().map(|e| (&e.relative, &e.kind)).collect();
    let new_entries: BTreeMap<_, _> = new.iter().map(|e| (&e.relative, &e.kind)).collect();
    let mut retained = BTreeSet::new();
    let mut discard = Vec::new();
    let mut pending = vec![PathBuf::new()];
    while let Some(rel) = pending.pop() {
        pause_point()?;
        let folder = stage_data.join(&rel);
        if dir_id(&folder)?.device != tx.external_id.device {
            return Err(err("暂存目录跨卷"));
        }
        for item in fs::read_dir(&folder)? {
            let item = item?;
            let rel = rel.join(item.file_name());
            let meta = fs::symlink_metadata(item.path())?;
            if identity(&meta).device != tx.external_id.device || meta.file_type().is_symlink() {
                return Err(err("未知暂存链接或跨卷路径"));
            }
            let known = old_entries
                .get(&rel)
                .copied()
                .or_else(|| new_entries.get(&rel).copied())
                .ok_or_else(|| err("发现不属于迁移清单的暂存数据"))?;
            let actual = if meta.is_dir() {
                pending.push(rel.clone());
                Kind::Directory
            } else if let Kind::File { sqlite, .. } = known {
                let (size, hash) = if *sqlite {
                    sqlite_hash(&item.path())?
                } else {
                    regular_hash(&item.path())?
                };
                Kind::File {
                    size,
                    hash,
                    sqlite: *sqlite,
                }
            } else {
                return Err(err("暂存数据类型不一致"));
            };
            if new_entries.get(&rel).copied() == Some(&actual) {
                retained.insert(rel);
            } else if old_entries.get(&rel).copied() == Some(&actual) {
                discard.push((rel, meta.is_dir()));
            } else {
                return Err(err("暂存数据内容不属于已认证的迁移清单"));
            }
        }
    }
    // Descendants precede their directories; remove_dir will still refuse
    // unexpected children or a racing writer rather than deleting their data.
    discard.sort_unstable_by(|a, b| b.0.cmp(&a.0));
    for (rel, is_dir) in discard {
        pause_point()?;
        let path = stage_data.join(rel);
        if is_dir {
            fs::remove_dir(&path)?;
        } else {
            fs::remove_file(&path)?;
        }
        sync_dir(path.parent().unwrap())?;
    }
    let next = new
        .iter()
        .take_while(|e| retained.contains(&e.relative))
        .count();
    let partial = stage.join("partial");
    let can_keep =
        old.get(tx.next).is_some_and(|e| Some(e) == new.get(next)) && opt_meta(&partial)?.is_some();
    if !can_keep {
        if opt_meta(&partial)?.is_some() {
            let file = checked_file(&partial)?;
            if tx.partial_id.is_some() && tx.partial_id != Some(identity(&file.metadata()?))
                || tx.partial_id.is_none() && file.metadata()?.len() != 0
            {
                return Err(err("未能确认暂存分块所有权"));
            }
            fs::remove_file(&partial)?;
            sync_dir(stage)?;
        }
        tx.partial_id = None;
        tx.offset = 0;
    }
    tx.total_bytes = 0;
    tx.total_files = 0;
    tx.done_bytes = tx.offset;
    tx.done_files = 0;
    for e in &new {
        if let Kind::File { size, .. } = e.kind {
            tx.total_bytes = tx
                .total_bytes
                .checked_add(size)
                .ok_or_else(|| err("迁移总大小过大"))?;
            tx.total_files += 1;
            if retained.contains(&e.relative) {
                tx.done_bytes += size;
                tx.done_files += 1;
            }
        }
    }
    tx.next = next;
    tx.retained = retained;
    tx.manifest_hash = Some(store_manifest(dir, &new)?);
    tx.reconcile = false;
    save(dir, tx)?;
    Ok(new)
}

fn prepare(dir: &Path, tx: &mut Transaction, stage_data: &Path) -> Result<Vec<Entry>> {
    if tx.manifest_hash.is_some() {
        return read_manifest(dir, tx);
    }
    log::info!("[android-migration] scanning source and preparing SQLite snapshots");
    let entries = scan_inventory(&tx.source, stage_data.parent().unwrap())?;
    let mut size = 0u64;
    let mut files = 0u64;
    for e in &entries {
        if let Kind::File { size: n, .. } = e.kind {
            size = size.checked_add(n).ok_or_else(|| err("迁移总大小过大"))?;
            files = files.checked_add(1).ok_or_else(|| err("迁移文件数过大"))?;
        }
    }
    tx.manifest_hash = Some(store_manifest(dir, &entries)?);
    tx.total_bytes = size;
    tx.total_files = files;
    log::info!("[android-migration] manifest ready: {files} files, {size} bytes");
    tx.phase = Phase::Copying;
    save(dir, tx)?;
    Ok(entries)
}

fn verify_parent(root: &Path, relative: &Path) -> Result<()> {
    let device = dir_id(root)?.device;
    for parent in relative.ancestors().skip(1) {
        if dir_id(&root.join(parent))?.device != device {
            return Err(err("迁移路径跨卷"));
        }
    }
    Ok(())
}

fn copy_entry(dir: &Path, tx: &mut Transaction, stage_data: &Path, entry: &Entry) -> Result<()> {
    let target = stage_data.join(&entry.relative);
    let source = tx.source.join(&entry.relative);
    let stage = stage_data.parent().unwrap();
    if tx.retained.contains(&entry.relative) {
        tx.next += 1;
        return save(dir, tx);
    }
    verify_parent(stage_data, &entry.relative)?;
    verify_parent(&tx.source, &entry.relative)?;
    let Kind::File { size, hash, sqlite } = entry.kind else {
        if opt_meta(&target)?.is_none() {
            fs::create_dir(&target)?;
        }
        if dir_id(&target)?.device != tx.external_id.device {
            return Err(err("暂存目录跨卷"));
        }
        sync_dir(target.parent().unwrap())?;
        tx.next += 1;
        return save(dir, tx);
    };
    let partial = stage.join("partial");
    let verify = |p: &Path| {
        if sqlite {
            sqlite_hash(p)
        } else {
            regular_hash(p)
        }
    };
    if opt_meta(&target)?.is_some() {
        if tx.offset != size
            || tx.partial_id != Some(identity(&checked_file(&target)?.metadata()?))
            || opt_meta(&partial)?.is_some()
            || verify(&target)? != (size, hash)
        {
            return Err(err("暂存目标含未登记或不一致的文件"));
        }
        // Crash between same-volume promotion and journaling the file count.
        sync_dir(target.parent().unwrap())?;
        sync_dir(stage)?;
    } else {
        let _snapshot;
        let mut input = if sqlite {
            _snapshot = snapshot(&source, stage)?;
            let snap = _snapshot.path().join("snapshot");
            if sqlite_hash(&snap)? != (size, hash) {
                return Err(err("SQLite 源数据已变化；请重新准备迁移"));
            }
            // Header fields excluded by SQLite comparison can differ on a new
            // backup. Verify every persisted byte before reusing that prefix.
            checked_file(&snap)?
        } else {
            checked_file(&source)?
        };
        if input.metadata()?.len() != size || tx.offset > size {
            return Err(err("源文件长度已变化；请重新准备迁移"));
        }
        let mut opts = OpenOptions::new();
        opts.read(true).write(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
        }
        let mut output = if tx.partial_id.is_some() {
            let expected = checked_file(&partial)?.metadata()?;
            let output = opts.open(&partial)?;
            let got = output.metadata()?;
            if tx.partial_id != Some(identity(&got))
                || identity(&expected) != identity(&got)
                || got.len() < tx.offset
            {
                return Err(err("已保存的迁移进度不一致"));
            }
            output
        } else {
            // A crash immediately after create_new may leave an empty file in
            // this owned, transaction-private directory. Adopt only that case.
            let output = if opt_meta(&partial)?.is_some() {
                let before = checked_file(&partial)?.metadata()?;
                let output = opts.open(&partial)?;
                if before.len() != 0 || identity(&before) != identity(&output.metadata()?) {
                    return Err(err("未知迁移分块"));
                }
                output
            } else {
                opts.create_new(true).open(&partial)?
            };
            output.sync_all()?;
            sync_dir(stage)?;
            tx.partial_id = Some(identity(&output.metadata()?));
            save(dir, tx)?;
            output
        };
        output.set_len(tx.offset)?;
        let mut left = tx.offset;
        let mut actual = vec![0; CHUNK];
        let mut expected = vec![0; CHUNK];
        while left != 0 {
            pause_point()?;
            let n = left.min(CHUNK as u64) as usize;
            input.read_exact(&mut expected[..n])?;
            output.read_exact(&mut actual[..n])?;
            if actual[..n] != expected[..n] {
                return Err(err("源文件或已保存分块发生变化；请重新准备迁移"));
            }
            left -= n as u64;
        }
        output.seek(SeekFrom::Start(tx.offset))?;
        while tx.offset < size {
            pause_point()?;
            let n = (size - tx.offset).min(CHUNK as u64) as usize;
            input.read_exact(&mut actual[..n])?;
            output.write_all(&actual[..n])?;
            output.sync_data()?;
            tx.offset += n as u64;
            tx.done_bytes += n as u64;
            save(dir, tx)?;
        }
        output.sync_all()?;
        drop(output);
        if verify(&partial)? != (size, hash) {
            return Err(err("文件校验不一致；请重新准备迁移"));
        }
        rename_exclusive(&partial, &target)?;
        sync_dir(target.parent().unwrap())?;
        sync_dir(stage)?;
    }
    tx.next += 1;
    tx.offset = 0;
    tx.partial_id = None;
    tx.done_files += 1;
    save(dir, tx)
}

fn run_copy(dir: &Path, tx: &mut Transaction) -> Result<()> {
    pause_point()?;
    let target_parent = tx.target.parent().unwrap();
    if dir_id(target_parent)? != tx.external_id || dir_id(&tx.source)? != tx.source_id {
        return Err(err("迁移目录已替换"));
    }
    absent(&tx.target)?;
    let stage_data = create_stage(dir, tx)
        .map_err(|e| err(format!("准备目标暂存目录失败：{e}")))?;
    let entries = if tx.reconcile && tx.manifest_hash.is_some() {
        reconcile(dir, tx, &stage_data)?
    } else {
        prepare(dir, tx, &stage_data)?
    };
    tx.phase = Phase::Copying;
    save(dir, tx)?;
    for entry in entries.iter().skip(tx.next) {
        pause_point()?;
        copy_entry(dir, tx, &stage_data, entry)?;
    }
    if tx.next != entries.len()
        || tx.done_files != tx.total_files
        || tx.done_bytes != tx.total_bytes
    {
        return Err(err("迁移进度与清单不一致"));
    }
    tx.phase = Phase::Verifying;
    save(dir, tx)?;
    validate_complete(dir, tx, &stage_data)?;
    if dir_id(&tx.source)? != tx.source_id || verify_stage(tx)? != stage_data {
        return Err(err("验证过程中迁移路径已替换"));
    }
    absent(&tx.target)?;
    sync_dir(&stage_data)?;
    tx.phase = Phase::Ready;
    save(dir, tx)
}

fn spawn_worker(dir: &Path, tx: &Transaction) -> Result<()> {
    if WORKING.swap(true, Ordering::AcqRel) {
        return Err(err("迁移工作已运行"));
    }
    PAUSE.store(false, Ordering::Release);
    SCAN_FILES.store(0, Ordering::Relaxed);
    SCAN_BYTES.store(0, Ordering::Relaxed);
    let dir = dir.to_owned();
    let mut tx = tx.clone();
    log::info!("[android-migration] starting worker: phase={:?}, manifest={}, checkpoint={}/{} files", tx.phase, tx.manifest_hash.is_some(), tx.done_files, tx.total_files);
    let failure_checkpoint = (dir.clone(), tx.clone());
    let spawn = std::thread::Builder::new()
        .name("android-storage-migration".to_owned())
        .spawn(move || {
            let result =
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run_copy(&dir, &mut tx)));
            if let Ok(_guard) = lock() {
                let result = match result {
                    Ok(r) => r,
                    Err(_) => Err(err("安卓迁移工作意外终止")),
                };
                let paused = PAUSE.load(Ordering::Acquire);
                if let Err(error) = &result {
                    if paused {
                        log::info!("[android-migration] paused during {:?}; discovered {} files, {} bytes", tx.phase, SCAN_FILES.load(Ordering::Relaxed), SCAN_BYTES.load(Ordering::Relaxed));
                    } else {
                        log::error!("[android-migration] worker failed during {:?}: {error}", tx.phase);
                    }
                } else if !paused {
                    log::info!("[android-migration] copy and verification complete");
                }
                if result.is_err() || paused {
                    // The in-memory offset may have advanced before an unsuccessful
                    // journal write. Reload the last durable checkpoint, not tx.
                    let latest = match load(&dir) {
                        Ok(latest) => latest,
                        Err(error) => { log::error!("[android-migration] cannot reload checkpoint: {error}"); None }
                    };
                    if let Some(mut latest) = latest {
                        latest.phase = if PAUSE.load(Ordering::Acquire) {
                            Phase::Paused
                        } else {
                            Phase::Failed
                        };
                        latest.error = if latest.phase == Phase::Paused {
                            None
                        } else {
                            result.err().map(|e| e.to_string())
                        };
                        if let Err(e) = save(&dir, &latest) {
                            log::error!("无法更新安卓迁移状态: {e}");
                        }
                    }
                }
                WORKING.store(false, Ordering::Release);
                PAUSE.store(false, Ordering::Release);
            } else {
                WORKING.store(false, Ordering::Release);
            }
        });
    if let Err(e) = spawn {
        WORKING.store(false, Ordering::Release);
        log::error!("[android-migration] cannot start worker: {e}");
        let (dir, mut tx) = failure_checkpoint;
        tx.phase = Phase::Failed;
        tx.error = Some(format!("无法启动迁移线程：{e}"));
        save(&dir, &tx)?;
        return Err(e.into());
    }
    Ok(())
}

fn check_active(active: &Path, data: &Path) -> Result<()> {
    if data_path(active)? != data {
        return Err(err("当前启动器未使用此迁移的数据根"));
    }
    Ok(())
}

fn offered(internal: &Path, external: Option<&Path>, active: &Path) -> MigrationStatus {
    let source = data_path(internal).ok();
    let target = external.and_then(|p| data_path(p).ok());
    let mut status = MigrationStatus {
        phase: Phase::Unavailable,
        manifest_ready: false,
        interrupted: false,
        scan_files: 0,
        scan_bytes: 0,
        source: source.clone(),
        target: target.clone(),
        done_bytes: 0,
        total_bytes: 0,
        done_files: 0,
        total_files: 0,
        error: None,
    };
    if let (Some(s), Some(t)) = (source, target) {
        if check_active(active, &s).is_err() || s.starts_with(&t) || t.starts_with(&s) {
            return status;
        }
        match (dir_id(&s), sqlite_header(&s.join(CORE_DB)), absent(&t)) {
            (Ok(_), Ok(true), Ok(())) => status.phase = Phase::Offered,
            (Ok(_), Ok(true), Err(e)) => {
                status.phase = Phase::Recovery;
                status.error = Some(e.to_string());
            }
            _ => (),
        }
    }
    status
}

fn phase_in_progress(phase: Phase) -> bool {
    matches!(phase, Phase::Preparing | Phase::Copying | Phase::Verifying)
}

/// Call from a blocking worker (particularly for cleanup). A live migration
/// only reads the source; its output is never used as a launcher root.
pub fn action(
    internal: &Path,
    external: Option<&Path>,
    active: &Path,
    action: &str,
) -> Result<MigrationStatus> {
    let _guard = lock()?;
    let dir = journal_dir(internal);
    let mut tx = match load(&dir)? {
        Some(tx) => tx,
        None if action == "status" => return Ok(offered(internal, external, active)),
        None if action == "start" => {
            let status = offered(internal, external, active);
            if status.phase != Phase::Offered {
                return Ok(status);
            }
            let source = status.source.unwrap();
            let target = status.target.unwrap();
            if opt_meta(&dir)?.is_none() {
                fs::create_dir(&dir)?;
                sync_dir(internal)?;
            }
            let tx = Transaction {
                version: 1,
                token: uuid::Uuid::new_v4().to_string(),
                source_id: dir_id(&source)?,
                external_id: dir_id(target.parent().unwrap())?,
                source,
                target,
                stage_id: None,
                data_id: None,
                phase: Phase::Preparing,
                manifest_hash: None,
                next: 0,
                offset: 0,
                done_bytes: 0,
                total_bytes: 0,
                done_files: 0,
                total_files: 0,
                partial_id: None,
                retained: BTreeSet::new(),
                reconcile: false,
                sealed: false,
                activated: false,
                boot_ok: false,
                cleanup_authorized: false,
                error: None,
            };
            save(&dir, &tx)?;
            spawn_worker(&dir, &tx)?;
            return Ok(tx.status());
        }
        None => return Err(err("没有可操作的安卓迁移事务")),
    };
    if action == "status" {
        let interrupted = phase_in_progress(tx.phase) && !WORKING.load(Ordering::Acquire);
        if interrupted { tx.phase = Phase::Paused; }
        if let Err(e) = validate_roots(&tx, internal, external, !tx.activated) {
            tx.phase = Phase::Recovery;
            tx.error = Some(e.to_string());
        }
        let mut status = tx.status();
        if !status.manifest_ready {
            status.scan_files = SCAN_FILES.load(Ordering::Relaxed);
            status.scan_bytes = SCAN_BYTES.load(Ordering::Relaxed);
        }
        status.interrupted = interrupted && status.phase == Phase::Paused;
        if status.interrupted {
            static REPORTED: AtomicBool = AtomicBool::new(false);
            if !REPORTED.swap(true, Ordering::AcqRel) {
                log::warn!("[android-migration] found unfinished checkpoint without worker: manifest={}, files={}/{}", status.manifest_ready, status.done_files, status.total_files);
            }
        }
        return Ok(status);
    }
    if WORKING.load(Ordering::Acquire) {
        if action == "pause" {
            PAUSE.store(true, Ordering::Release);
            // Do not report paused until the worker finishes its last sync and
            // persists Paused. Subsequent status polls see the acknowledgement.
            return Ok(tx.status());
        }
        return Err(err("请先暂停迁移并等待当前分块完成"));
    }
    if phase_in_progress(tx.phase) {
        tx.phase = Phase::Paused;
    }
    match action {
        "pause" if tx.phase == Phase::Paused => {
            save(&dir, &tx)?;
        }
        "resume"
            if !tx.activated
                && !tx.sealed
                && matches!(tx.phase, Phase::Paused | Phase::Failed | Phase::Recovery) =>
        {
            validate_roots(&tx, internal, external, true)?;
            check_active(active, &tx.source)?;
            absent(&tx.target)?;
            tx.reconcile = tx.manifest_hash.is_some();
            tx.phase = Phase::Preparing;
            tx.error = None;
            save(&dir, &tx)?;
            spawn_worker(&dir, &tx)?;
        }
        "abandon" if !tx.activated && !tx.sealed => {
            validate_roots(&tx, internal, external, true)?;
            check_active(active, &tx.source)?;
            if opt_meta(&tx.stage())?.is_some() {
                let stage = owned_stage(&tx)?;
                // Atomically detach the owned directory. A failed deletion
                // only leaves uniquely named staging debris, not live data.
                let discard = stage.with_extension("abandoned");
                rename_exclusive(&stage, &discard)?;
                sync_dir(stage.parent().unwrap())?;
                if let Err(e) = fs::remove_dir_all(&discard) {
                    log::warn!("保留无法删除的安卓迁移暂存目录: {e}");
                }
            }
            // The journal is removed last; a stale manifest without a journal
            // can never be read as a current transaction.
            fs::remove_file(dir.join(JOURNAL))?;
            sync_dir(&dir)?;
            return Ok(offered(internal, external, active));
        }
        "commit" if tx.phase == Phase::Ready && !tx.activated => {
            validate_roots(&tx, internal, external, true)?;
            check_active(active, &tx.source)?;
            absent(&tx.target)?;
            verify_stage(&tx)?;
            tx.phase = Phase::RestartRequired;
            tx.error = None;
            save(&dir, &tx)?;
        }
        "cleanup" if tx.activated && tx.boot_ok && tx.phase != Phase::Cleaned => {
            validate_roots(&tx, internal, external, !tx.cleanup_authorized)?;
            check_active(active, &tx.target)?;
            check_target(&tx)?;
            cleanup(&dir, &mut tx)?;
        }
        "cleanup" if tx.phase == Phase::Cleaned => (),
        _ => return Err(err(format!("不支持当前迁移状态的操作: {action}"))),
    }
    Ok(tx.status())
}

pub fn maintenance_pending(internal: &Path) -> Result<bool> {
    let _guard = lock()?;
    Ok(load(&journal_dir(internal))?
        .is_some_and(|t| t.phase == Phase::RestartRequired && !t.sealed && !t.activated))
}

pub fn needs_exclusive_boot(internal: &Path) -> Result<bool> {
    let _guard = lock()?;
    Ok(load(&journal_dir(internal))?.is_some_and(|t| t.sealed && !t.activated))
}

/// Integration contract: run in isolated maintenance mode under the exclusive
/// launcher/game writer fence. That fence must prevent source/target writes
/// from the start of this call until boot_root completes the election, across
/// process death. An ordinary live core must never call this hook.
pub fn seal_for_restart(
    internal: &Path,
    external: Option<&Path>,
    active: &Path,
) -> Result<MigrationStatus> {
    let _guard = lock()?;
    let dir = journal_dir(internal);
    let mut tx = load(&dir)?.ok_or_else(|| err("没有待确认的安卓迁移"))?;
    if WORKING.load(Ordering::Acquire)
        || tx.phase != Phase::RestartRequired
        || tx.sealed
        || tx.activated
    {
        return Err(err("没有可封存的安卓迁移"));
    }
    let validate = || {
        validate_roots(&tx, internal, external, true)?;
        check_active(active, &tx.source)?;
        absent(&tx.target)?;
        let stage_data = verify_stage(&tx)?;
        validate_complete(&dir, &tx, &stage_data)?;
        validate_roots(&tx, internal, external, true)?;
        verify_stage(&tx)?;
        absent(&tx.target)
    };
    match validate() {
        Ok(()) => {
            tx.sealed = true;
            tx.error = None;
        }
        Err(e) => {
            tx.phase = Phase::Failed;
            tx.error = Some(e.to_string());
        }
    }
    save(&dir, &tx)?;
    Ok(tx.status())
}

fn check_target(tx: &Transaction) -> Result<()> {
    if Some(dir_id(&tx.target)?) != tx.data_id || !sqlite_header(&tx.target.join(CORE_DB))? {
        return Err(err("已选定的安卓数据根不可用；拒绝创建替代数据库"));
    }
    Ok(())
}

/// Call before *any* writable service/log/database on startup. The caller
/// must acquire the exclusive fence for any pending sealed promotion. This
/// function never scans, hashes, copies or deletes a data tree.
pub fn boot_root(internal: &Path, external: Option<&Path>) -> Result<Option<PathBuf>> {
    let _guard = lock()?;
    let dir = journal_dir(internal);
    let Some(mut tx) = load(&dir)? else {
        return Ok(None);
    };
    if data_path(internal)? != tx.source {
        return Err(err("安卓迁移源与宿主不匹配"));
    }
    if tx.activated {
        validate_roots(&tx, internal, external, false)?;
        check_target(&tx)?;
        return Ok(Some(tx.target.parent().unwrap().to_owned()));
    }
    let source_root = tx.source.parent().unwrap().to_owned();
    if tx.sealed {
        let promote = || {
            validate_roots(&tx, internal, external, true)?;
            let stage = owned_stage(&tx)?;
            let staged = stage.join("data");
            match (opt_meta(&staged)?, opt_meta(&tx.target)?) {
                (Some(_), None) => {
                    verify_stage(&tx)?;
                    rename_exclusive(&staged, &tx.target)?;
                }
                // An interruption after rename but before the journal update.
                (None, Some(_)) => check_target(&tx)?,
                _ => return Err(err("安卓迁移切换位置冲突")),
            }
            sync_dir(&stage)?;
            sync_dir(tx.target.parent().unwrap())?;
            check_target(&tx)
        };
        if let Err(e) = promote() {
            // Keep the fence closed: this may be an interrupted promotion;
            // allowing source writes here would invalidate the sealed proof.
            tx.phase = Phase::Recovery;
            tx.error = Some(e.to_string());
            save(&dir, &tx)?;
            return Err(e);
        }
        tx.activated = true;
        tx.phase = Phase::RestartRequired;
        tx.error = None;
        save(&dir, &tx)?;
        return Ok(Some(tx.target.parent().unwrap().to_owned()));
    }
    if dir_id(&tx.source)? != tx.source_id || !sqlite_header(&tx.source.join(CORE_DB))? {
        return Err(err("原安卓数据根不可用；拒绝创建替代数据库"));
    }
    // An unsealed schedule indicates maintenance is needed. If integration
    // chooses to boot the ordinary core anyway, invalidate that schedule.
    if tx.phase == Phase::RestartRequired {
        tx.phase = Phase::Recovery;
        tx.error = Some("没有完成独占维护验证；仍在使用原数据目录".to_owned());
        save(&dir, &tx)?;
    }
    Ok(Some(source_root))
}

/// Call only after successful normal core initialization against active.
pub fn mark_boot_success(internal: &Path, active: &Path) -> Result<()> {
    let _guard = lock()?;
    let dir = journal_dir(internal);
    let Some(mut tx) = load(&dir)? else {
        return Ok(());
    };
    if !tx.activated || tx.boot_ok {
        return Ok(());
    }
    check_active(active, &tx.target)?;
    check_target(&tx)?;
    tx.boot_ok = true;
    tx.phase = Phase::Complete;
    save(&dir, &tx)
}

fn cleanup(dir: &Path, tx: &mut Transaction) -> Result<()> {
    let retired = tx.retired();
    if !tx.cleanup_authorized {
        absent(&retired)?;
        // Normal target writes are expected after a successful boot. Only
        // confirm that the preserved source hasn't gained un-migrated data.
        let stage = owned_stage(tx)?;
        let expected = read_manifest(dir, tx)?;
        if scan(&tx.source, &stage, true)? != expected || dir_id(&tx.source)? != tx.source_id {
            tx.phase = Phase::Recovery;
            tx.error = Some("原数据目录已变化，已保留且未清理".to_owned());
            return save(dir, tx);
        }
        // Authorization is recorded before the rename so only an explicit
        // action can ever resume cleanup after a process interruption.
        tx.cleanup_authorized = true;
        save(dir, tx)?;
    }
    if let Some(meta) = opt_meta(&tx.source)? {
        if !meta.is_dir() || identity(&meta) != tx.source_id {
            return Err(err("原数据目录已替换，拒绝清理"));
        }
        // Recheck after an interruption before detaching the live path.
        let stage = owned_stage(tx)?;
        if scan(&tx.source, &stage, true)? != read_manifest(dir, tx)? {
            tx.phase = Phase::Recovery;
            tx.error = Some("原数据目录已变化，已保留且未清理".to_owned());
            return save(dir, tx);
        }
        rename_exclusive(&tx.source, &retired)?;
        sync_dir(tx.source.parent().unwrap())?;
    }
    if opt_meta(&retired)?.is_some() {
        if dir_id(&retired)? != tx.source_id {
            return Err(err("无法证明待清理目录属于此事务"));
        }
        fs::remove_dir_all(&retired)?;
        sync_dir(retired.parent().unwrap())?;
    }
    tx.phase = Phase::Cleaned;
    tx.error = None;
    save(dir, tx)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wal_snapshot_is_standalone_and_manifest_detects_changes() {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("source");
        let stage = temp.path().join("stage");
        fs::create_dir(&source).unwrap();
        fs::create_dir(&stage).unwrap();
        fs::create_dir(source.join("empty")).unwrap();
        fs::write(source.join("ordinary"), b"before").unwrap();
        let conn = Connection::open(source.join(CORE_DB)).unwrap();
        conn.execute_batch("PRAGMA journal_mode=WAL; CREATE TABLE records(value); INSERT INTO records VALUES (42);").unwrap();
        let initial = scan(&source, &stage, true).unwrap();
        let snapshot = snapshot(&source.join(CORE_DB), temp.path()).unwrap();
        fs::copy(snapshot.path().join("snapshot"), stage.join(CORE_DB)).unwrap();
        fs::create_dir(stage.join("empty")).unwrap();
        fs::write(stage.join("ordinary"), b"before").unwrap();
        assert_eq!(initial, scan(&stage, temp.path(), false).unwrap());
        let copied = open_readonly(&stage.join(CORE_DB)).unwrap();
        assert_eq!(
            copied
                .query_row("SELECT value FROM records", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            42
        );
        drop(copied);
        conn.execute_batch("INSERT INTO records VALUES (84)")
            .unwrap();
        assert_ne!(initial, scan(&source, &stage, true).unwrap());
        conn.execute_batch("DELETE FROM records WHERE value = 84")
            .unwrap();
        fs::remove_file(source.join("ordinary")).unwrap();
        assert!(!scan(&source, &stage, true)
            .unwrap()
            .iter()
            .any(|e| e.relative == Path::new("ordinary")));
    }
}
