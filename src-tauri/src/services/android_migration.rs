//! Android migration copies the data directory under the launcher/game writer
//! fence. The internal journal elects the target; the copy stage never boots.
use std::{
    fs::{self, File, Metadata, OpenOptions},
    io::{self, Read, Write},
    path::{Component, Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Mutex,
    },
};

use serde::{Deserialize, Serialize};

use crate::error::KernelError;

const CHUNK: usize = 4 * 1024 * 1024;
const CORE_DB: &str = "copper.db";
const OWNER: &str = "owner";
const JOURNAL: &str = "transaction.json";
const VERSION: u32 = 2;
static LOCK: Mutex<()> = Mutex::new(());
static WORKING: AtomicBool = AtomicBool::new(false);
static PAUSE: AtomicBool = AtomicBool::new(false);
static FILE_BYTES: AtomicU64 = AtomicU64::new(0);

type Result<T> = std::result::Result<T, KernelError>;

fn err(s: impl Into<String>) -> KernelError {
    KernelError::Config(s.into())
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Phase {
    Unavailable,
    Offered,
    Scheduled,
    Copying,
    Paused,
    RestartRequired,
    Complete,
    Cleaned,
    Failed,
    Recovery,
    // Read-only compatibility with v1 journals.
    Preparing,
    Verifying,
    Ready,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MigrationStatus {
    phase: Phase,
    interrupted: bool,
    source: Option<PathBuf>,
    target: Option<PathBuf>,
    done_bytes: u64,
    done_files: u64,
    error: Option<String>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
struct Identity {
    device: u64,
    inode: u64,
}

// Each frame records the last completed child in native byte/name order.
// Only an interrupted directory's remaining siblings are enumerated again.
#[derive(Debug, Deserialize, Serialize)]
struct Cursor {
    relative: PathBuf,
    target_id: Identity,
    last: Option<PathBuf>,
}

#[derive(Debug, Deserialize, Serialize)]
struct Pending {
    relative: PathBuf,
    scratch: PathBuf,
    id: Identity,
    directory: bool,
    bytes: u64,
}

#[derive(Debug, Deserialize, Serialize)]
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
    done_bytes: u64,
    done_files: u64,
    sealed: bool,
    activated: bool,
    boot_ok: bool,
    cleanup_authorized: bool,
    error: Option<String>,
    // An old unsealed stage is discarded rather than trusted: v1 copied
    // database snapshots rather than the original database/sidecar bytes.
    #[serde(default)]
    stack: Vec<Cursor>,
    #[serde(default)]
    pending: Option<Pending>,
    #[serde(default)]
    walked: bool,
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

    fn maintenance(&self) -> bool {
        !self.sealed
            && !self.activated
            && if self.version == 1 {
                self.phase == Phase::RestartRequired
            } else {
                matches!(
                    self.phase,
                    Phase::Scheduled | Phase::Copying | Phase::Paused | Phase::Failed
                )
            }
    }

    fn status(&self) -> MigrationStatus {
        let working = WORKING.load(Ordering::Acquire);
        let interrupted = self.phase == Phase::Copying && !working;
        MigrationStatus {
            phase: if working && self.phase == Phase::RestartRequired {
                Phase::Copying
            } else if interrupted
                || matches!(
                    self.phase,
                    Phase::Preparing | Phase::Verifying | Phase::Ready
                )
            {
                Phase::Paused
            } else if self.version == 1 && self.maintenance() {
                Phase::Scheduled
            } else {
                self.phase
            },
            interrupted,
            source: Some(self.source.clone()),
            target: Some(self.target.clone()),
            done_bytes: self.done_bytes.saturating_add(
                if working && self.phase == Phase::Copying {
                    FILE_BYTES.load(Ordering::Relaxed)
                } else {
                    0
                },
            ),
            done_files: self.done_files,
            error: self.error.clone(),
        }
    }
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

fn atomic_json<T: Serialize>(dir: &Path, name: &str, value: &T) -> Result<()> {
    let mut temp = tempfile::NamedTempFile::new_in(dir)?;
    serde_json::to_writer(&mut temp, value)?;
    temp.as_file().sync_all()?;
    temp.persist(dir.join(name)).map_err(|e| e.error)?;
    sync_dir(dir)
}

fn journal_dir(internal: &Path) -> PathBuf {
    internal.join(".copper-android-migration")
}

fn safe_relative(path: &Path) -> bool {
    !path.as_os_str().is_empty() && path.components().all(|c| matches!(c, Component::Normal(_)))
}

fn safe_name(path: &Path) -> bool {
    safe_relative(path) && path.components().count() == 1
}

fn load(dir: &Path) -> Result<Option<Transaction>> {
    if opt_meta(dir)?.is_none() {
        return Ok(None);
    }
    dir_meta(dir)?;
    let journal = dir.join(JOURNAL);
    if opt_meta(&journal)?.is_none() {
        return Ok(None);
    }
    let tx: Transaction = serde_json::from_reader(checked_file(&journal)?)?;
    if !matches!(tx.version, 1 | VERSION)
        || uuid::Uuid::parse_str(&tx.token)
            .map_or(true, |id| id.is_nil() || id.to_string() != tx.token)
        || !tx.source.is_absolute()
        || !tx.target.is_absolute()
        || tx.source.file_name() != Some("data".as_ref())
        || tx.target.file_name() != Some("data".as_ref())
        || tx.source.starts_with(&tx.target)
        || tx.target.starts_with(&tx.source)
        || tx.activated && !tx.sealed
        || tx.boot_ok && !tx.activated
        || tx.cleanup_authorized && !tx.boot_ok
    {
        return Err(err("安卓迁移记录损坏或版本不受支持"));
    }
    Ok(Some(tx))
}

fn save(dir: &Path, tx: &Transaction) -> Result<()> {
    atomic_json(dir, JOURNAL, tx)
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

fn check_active(active: &Path, data: &Path) -> Result<()> {
    if data_path(active)? != data {
        return Err(err("当前启动器未使用此迁移的数据根"));
    }
    Ok(())
}

fn validate_roots(
    tx: &Transaction,
    internal: &Path,
    external: Option<&Path>,
    source: bool,
) -> Result<()> {
    if data_path(internal)? != tx.source
        || external.map(data_path).transpose()?.as_ref() != Some(&tx.target)
        || dir_id(tx.target.parent().unwrap())? != tx.external_id
        || source && dir_id(&tx.source)? != tx.source_id
    {
        return Err(err("迁移源或外部卷已更换或不可用"));
    }
    Ok(())
}

fn db_present(data: &Path) -> Result<()> {
    if checked_file(&data.join(CORE_DB))?.metadata()?.len() == 0 {
        return Err(err("启动器数据库为空，拒绝创建替代数据库"));
    }
    Ok(())
}

fn owned_stage(tx: &Transaction) -> Result<PathBuf> {
    let stage = tx.stage();
    if tx.stage_id != Some(dir_id(&stage)?)
        || serde_json::from_reader::<_, String>(checked_file(&stage.join(OWNER))?)? != tx.token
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

#[cfg(any(target_os = "android", target_os = "linux"))]
fn rename_exclusive(from: &Path, to: &Path) -> Result<()> {
    use std::{ffi::CString, os::unix::ffi::OsStrExt};
    let from = CString::new(from.as_os_str().as_bytes()).map_err(|_| err("无效迁移路径"))?;
    let to = CString::new(to.as_os_str().as_bytes()).map_err(|_| err("无效迁移路径"))?;
    // Never fall back to a check followed by an overwriting rename.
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

fn stage_data(tx: &Transaction) -> Result<PathBuf> {
    let path = owned_stage(tx)?.join("data");
    if tx.data_id != Some(dir_id(&path)?) {
        return Err(err("暂存数据目录已变化"));
    }
    Ok(path)
}

fn create_stage(dir: &Path, tx: &mut Transaction) -> Result<PathBuf> {
    let stage = tx.stage();
    if tx.stage_id.is_none() {
        // If a process died after storing the owner marker, that exact random
        // ownership token can recover the stage without adopting unrelated data.
        if opt_meta(&stage)?.is_none() {
            let parent = stage.parent().unwrap();
            let temp = tempfile::Builder::new()
                .prefix(".copper-android-stage-")
                .tempdir_in(parent)?;
            atomic_json(temp.path(), OWNER, &tx.token)?;
            rename_exclusive(temp.path(), &stage)?;
            // The temporary name no longer exists. Never remove it after
            // publication, even if another process happens to reuse it.
            let _ = temp.keep();
        }
        let id = dir_id(&stage)?;
        if id.device != tx.external_id.device
            || serde_json::from_reader::<_, String>(checked_file(&stage.join(OWNER))?)? != tx.token
        {
            return Err(err("无法确认暂存目录的所有权"));
        }
        sync_dir(stage.parent().unwrap())?;
        tx.stage_id = Some(id);
        save(dir, tx)?;
    }
    owned_stage(tx)?;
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
        tx.stack.push(Cursor {
            relative: PathBuf::new(),
            target_id: id,
            last: None,
        });
        save(dir, tx)?;
    }
    stage_data(tx)
}

#[derive(Debug)]
enum CopyStop {
    Paused,
    Error(KernelError),
}
type CopyResult<T> = std::result::Result<T, CopyStop>;

impl From<KernelError> for CopyStop {
    fn from(error: KernelError) -> Self {
        Self::Error(error)
    }
}
impl From<io::Error> for CopyStop {
    fn from(error: io::Error) -> Self {
        Self::Error(error.into())
    }
}

fn pause_point() -> CopyResult<()> {
    if PAUSE.load(Ordering::Acquire) {
        Err(CopyStop::Paused)
    } else {
        Ok(())
    }
}

fn finish_pending(dir: &Path, tx: &mut Transaction, data: &Path) -> Result<()> {
    let pending = tx
        .pending
        .take()
        .ok_or_else(|| err("迁移缺少正在落位的文件"))?;
    let parent = tx.stack.last().ok_or_else(|| err("迁移缺少目标目录"))?;
    if !safe_relative(&pending.relative)
        || !safe_name(&pending.scratch)
        || !pending.scratch.to_string_lossy().starts_with("entry-")
        || pending.relative.parent() != Some(parent.relative.as_path())
    {
        return Err(err("迁移记录包含无效路径"));
    }
    let stage = data.parent().unwrap();
    let scratch = stage.join(&pending.scratch);
    let target = data.join(&pending.relative);
    let is_owned = |meta: &Metadata| {
        identity(meta) == pending.id
            && !meta.file_type().is_symlink()
            && if pending.directory {
                meta.is_dir()
            } else {
                meta.is_file()
            }
    };
    match (opt_meta(&scratch)?, opt_meta(&target)?) {
        (Some(meta), None) if is_owned(&meta) => rename_exclusive(&scratch, &target)?,
        (None, Some(meta)) if is_owned(&meta) => (), // interrupted after promotion
        _ => return Err(err(format!("迁移落位冲突: {}", target.display()))),
    }
    sync_dir(target.parent().unwrap())?;
    sync_dir(stage)?;
    tx.stack.last_mut().unwrap().last = Some(PathBuf::from(pending.relative.file_name().unwrap()));
    if pending.directory {
        tx.stack.push(Cursor {
            relative: pending.relative,
            target_id: pending.id,
            last: None,
        });
    } else {
        tx.done_files += 1;
        tx.done_bytes = tx.done_bytes.saturating_add(pending.bytes);
    }
    FILE_BYTES.store(0, Ordering::Relaxed);
    save(dir, tx)
}

fn copy_entry(
    dir: &Path,
    tx: &mut Transaction,
    data: &Path,
    relative: PathBuf,
    buf: &mut [u8],
) -> CopyResult<()> {
    let source = tx.source.join(&relative);
    let meta = fs::symlink_metadata(&source)?;
    if identity(&meta).device != tx.source_id.device || (!meta.is_dir() && !meta.is_file()) {
        return Err(err(format!(
            "迁移不支持其他卷、链接或特殊文件: {}",
            source.display()
        ))
        .into());
    }
    absent(&data.join(&relative))?;
    let stage = data.parent().unwrap();
    let builder = &mut tempfile::Builder::new();
    builder.prefix("entry-");
    let directory = meta.is_dir();
    let (scratch, id, bytes) = if directory {
        let temp = builder.tempdir_in(stage)?;
        let id = dir_id(temp.path())?;
        sync_dir(temp.path())?;
        (temp.keep(), id, 0)
    } else {
        let mut source = checked_file(&source)?;
        let mut temp = builder.tempfile_in(stage)?;
        let mut bytes = 0;
        loop {
            pause_point()?;
            let n = match source.read(buf) {
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                result => result?,
            };
            if n == 0 {
                break;
            }
            temp.write_all(&buf[..n])?;
            bytes += n as u64;
            FILE_BYTES.store(bytes, Ordering::Relaxed);
        }
        // A short read before the original EOF is an I/O failure, not a
        // successful copy. No destination bytes are read back.
        if bytes != meta.len() {
            return Err(err("迁移中源文件长度变化").into());
        }
        temp.as_file().sync_all()?;
        let id = identity(&temp.as_file().metadata()?);
        let (_, path) = temp.keep().map_err(|e| e.error)?;
        (path, id, bytes)
    };
    sync_dir(stage)?;
    tx.pending = Some(Pending {
        relative,
        scratch: PathBuf::from(scratch.file_name().unwrap()),
        id,
        directory,
        bytes,
    });
    save(dir, tx)?;
    finish_pending(dir, tx, data)?;
    Ok(())
}

fn remaining(
    tx: &Transaction,
    data: &Path,
    cursor: &Cursor,
) -> CopyResult<std::vec::IntoIter<PathBuf>> {
    let source = tx.source.join(&cursor.relative);
    if (!cursor.relative.as_os_str().is_empty() && !safe_relative(&cursor.relative))
        || cursor.last.as_deref().is_some_and(|name| !safe_name(name))
        || dir_id(&data.join(&cursor.relative))? != cursor.target_id
        || dir_id(&source)?.device != tx.source_id.device
    {
        return Err(err("迁移目录已变化").into());
    }
    let mut names = Vec::new();
    for entry in fs::read_dir(source)? {
        pause_point()?;
        let name = PathBuf::from(entry?.file_name());
        if !safe_name(&name) || name.to_str().is_none() {
            return Err(err("迁移遇到不支持的文件名").into());
        }
        if cursor.last.as_ref().is_none_or(|last| &name > last) {
            names.push(name);
        }
    }
    names.sort_unstable();
    Ok(names.into_iter())
}

fn copy_tree(dir: &Path, tx: &mut Transaction, data: &Path) -> CopyResult<()> {
    // The journal contains the active DFS branch, never a tree-wide inventory.
    // Keep sibling iterators in memory so files are listed only once on a
    // normal run. Resume lists only the interrupted branch's directories.
    for (index, cursor) in tx.stack.iter().enumerate() {
        let parent = index.checked_sub(1).and_then(|i| tx.stack.get(i));
        let expected = match parent {
            Some(parent) => parent.relative.join(
                parent
                    .last
                    .as_ref()
                    .ok_or_else(|| err("迁移目录进度损坏"))?,
            ),
            None => PathBuf::new(),
        };
        if cursor.relative != expected {
            return Err(err("迁移目录进度损坏").into());
        }
    }
    if tx.pending.is_some() {
        let cursor = tx.stack.last().ok_or_else(|| err("迁移目录进度损坏"))?;
        if !tx
            .stack
            .iter()
            .all(|frame| frame.relative.as_os_str().is_empty() || safe_relative(&frame.relative))
            || dir_id(&data.join(&cursor.relative))? != cursor.target_id
        {
            return Err(err("迁移目录进度不一致").into());
        }
        finish_pending(dir, tx, data)?;
    }
    let mut frames: Vec<_> = tx
        .stack
        .iter()
        .map(|cursor| remaining(tx, data, cursor))
        .collect::<CopyResult<_>>()?;
    let mut buf = vec![0; CHUNK];
    while let Some(entries) = frames.last_mut() {
        pause_point()?;
        if let Some(name) = entries.next() {
            let cursor = tx.stack.last().unwrap();
            let relative = cursor.relative.join(name);
            copy_entry(dir, tx, data, relative, &mut buf)?;
            if tx.stack.len() > frames.len() {
                frames.push(remaining(tx, data, tx.stack.last().unwrap())?);
            }
        } else {
            let cursor = tx.stack.pop().unwrap();
            sync_dir(&data.join(cursor.relative))?;
            frames.pop();
            tx.walked = frames.is_empty();
            save(dir, tx)?;
        }
    }
    if !tx.walked {
        return Err(err("迁移没有完整的目录进度").into());
    }
    Ok(())
}

fn discard_owned_stage(tx: &Transaction) -> Result<()> {
    let stage = tx.stage();
    if opt_meta(&stage)?.is_none() {
        return Ok(());
    }
    let stage = owned_stage(tx)?;
    let discard = stage.with_extension("abandoned");
    rename_exclusive(&stage, &discard)?;
    sync_dir(stage.parent().unwrap())?;
    if let Err(e) = fs::remove_dir_all(&discard) {
        log::warn!("无法删除的安卓迁移暂存目录: {e}");
    }
    Ok(())
}

fn upgrade(dir: &Path, tx: &mut Transaction) -> Result<()> {
    if tx.version != 1 {
        return Ok(());
    }
    if tx.sealed || tx.activated {
        return Err(err("已切换的迁移不可重新准备"));
    }
    if let Err(error) = discard_owned_stage(tx) {
        // v1 may have died before registering its stage. Preserve anything
        // that cannot be proved to be ours and copy into a new private stage.
        log::warn!("[android-migration] preserving prior stage: {error}");
    }
    tx.version = VERSION;
    tx.token = uuid::Uuid::new_v4().to_string();
    tx.stage_id = None;
    tx.data_id = None;
    tx.done_files = 0;
    tx.done_bytes = 0;
    tx.phase = Phase::Scheduled;
    save(dir, tx)
}

fn check_target(tx: &Transaction) -> Result<()> {
    if Some(dir_id(&tx.target)?) != tx.data_id {
        return Err(err("已选定的安卓数据根不可用；拒绝创建替代数据库"));
    }
    Ok(())
}

fn promote(dir: &Path, tx: &mut Transaction) -> Result<()> {
    let stage = owned_stage(tx)?;
    let staged = stage.join("data");
    match (opt_meta(&staged)?, opt_meta(&tx.target)?) {
        (Some(_), None) => {
            stage_data(tx)?;
            rename_exclusive(&staged, &tx.target)?;
        }
        (None, Some(_)) => check_target(tx)?,
        _ => return Err(err("安卓迁移切换位置冲突")),
    }
    sync_dir(&stage)?;
    sync_dir(tx.target.parent().unwrap())?;
    check_target(tx)?;
    tx.activated = true;
    tx.phase = Phase::RestartRequired;
    tx.error = None;
    // This durable authority record precedes any removal from the source.
    save(dir, tx)
}

fn cleanup(dir: &Path, tx: &mut Transaction) -> Result<()> {
    let retired = tx.retired();
    if !tx.cleanup_authorized {
        absent(&retired)?;
        tx.cleanup_authorized = true;
        save(dir, tx)?;
    }
    if opt_meta(&tx.source)?.is_some() {
        if dir_id(&tx.source)? != tx.source_id {
            return Err(err("原数据目录已替换，拒绝删除"));
        }
        rename_exclusive(&tx.source, &retired)?;
        sync_dir(tx.source.parent().unwrap())?;
    }
    if opt_meta(&retired)?.is_some() {
        if dir_id(&retired)? != tx.source_id {
            return Err(err("无法确认待删除目录的所有权"));
        }
        fs::remove_dir_all(&retired)?;
    }
    sync_dir(tx.source.parent().unwrap())?;
    tx.phase = if tx.boot_ok {
        Phase::Cleaned
    } else {
        Phase::RestartRequired
    };
    tx.error = None;
    save(dir, tx)?;
    if let Err(e) = discard_owned_stage(tx) {
        log::warn!("无法清理安卓迁移暂存目录: {e}");
    }
    Ok(())
}

fn offered(internal: &Path, external: Option<&Path>, active: &Path) -> MigrationStatus {
    let source = data_path(internal).ok();
    let target = external.and_then(|root| data_path(root).ok());
    let mut status = MigrationStatus {
        phase: Phase::Unavailable,
        interrupted: false,
        source,
        target,
        done_bytes: 0,
        done_files: 0,
        error: None,
    };
    if let (Some(source), Some(target)) = (&status.source, &status.target) {
        if source.starts_with(target)
            || target.starts_with(source)
            || check_active(active, source).is_err()
            || dir_id(source).is_err()
            || db_present(source).is_err()
        {
            return status;
        }
        match absent(target) {
            Ok(()) => status.phase = Phase::Offered,
            Err(e) => {
                status.phase = Phase::Recovery;
                status.error = Some(e.to_string());
            }
        }
    }
    status
}

/// A writable launcher only schedules or abandons; it never starts copying.
/// The isolated maintenance screen may call the same hook to request a pause
/// or re-arm a failed/interrupted copy before invoking run_maintenance.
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
                version: VERSION,
                token: uuid::Uuid::new_v4().to_string(),
                source_id: dir_id(&source)?,
                external_id: dir_id(target.parent().unwrap())?,
                source,
                target,
                stage_id: None,
                data_id: None,
                phase: Phase::Scheduled,
                done_bytes: 0,
                done_files: 0,
                sealed: false,
                activated: false,
                boot_ok: false,
                cleanup_authorized: false,
                error: None,
                stack: Vec::new(),
                pending: None,
                walked: false,
            };
            save(&dir, &tx)?;
            return Ok(tx.status());
        }
        None => return Err(err("没有可操作的安卓迁移事务")),
    };
    if action == "status" {
        if let Err(e) = validate_roots(&tx, internal, external, !tx.activated) {
            tx.phase = Phase::Recovery;
            tx.error = Some(e.to_string());
        }
        return Ok(tx.status());
    }
    if WORKING.load(Ordering::Acquire) {
        if action == "pause" && !tx.sealed {
            PAUSE.store(true, Ordering::Release);
            return Ok(tx.status());
        }
        return Err(err("迁移工作仍在运行"));
    }
    if tx.sealed || tx.activated {
        return Err(err("迁移已提交，不能更改"));
    }
    validate_roots(&tx, internal, external, true)?;
    check_active(active, &tx.source)?;
    match action {
        "pause" if tx.maintenance() => {
            tx.phase = Phase::Paused;
            save(&dir, &tx)?;
        }
        "resume"
            if tx.version == 1
                || matches!(
                    tx.phase,
                    Phase::Scheduled | Phase::Copying | Phase::Paused | Phase::Failed
                ) =>
        {
            absent(&tx.target)?;
            // An unsealed old journal stays in the old format until the
            // fenced copy worker can discard its incomplete data safely.
            tx.phase = if tx.version == 1 {
                Phase::RestartRequired
            } else {
                Phase::Scheduled
            };
            tx.error = None;
            save(&dir, &tx)?;
        }
        "abandon" => {
            if let Err(error) = discard_owned_stage(&tx) {
                log::warn!("[android-migration] preserving abandoned stage: {error}");
            }
            fs::remove_file(dir.join(JOURNAL))?;
            sync_dir(&dir)?;
            return Ok(offered(internal, external, active));
        }
        _ => return Err(err(format!("不支持当前迁移状态的操作: {action}"))),
    }
    Ok(tx.status())
}

/// Run only in maintenance, with the exclusive writer fence held for this
/// entire call. The journal denies new game and source writers between runs.
pub fn run_maintenance(internal: &Path, external: Option<&Path>) -> Result<MigrationStatus> {
    let dir = journal_dir(internal);
    let mut tx = {
        let _guard = lock()?;
        let tx = load(&dir)?.ok_or_else(|| err("没有待执行的安卓迁移"))?;
        if !(tx.maintenance() && matches!(tx.phase, Phase::Scheduled | Phase::RestartRequired)) {
            return Ok(tx.status());
        }
        if WORKING.swap(true, Ordering::AcqRel) {
            return Ok(tx.status());
        }
        PAUSE.store(false, Ordering::Release);
        FILE_BYTES.store(0, Ordering::Relaxed);
        tx
    };
    struct Worker;
    impl Drop for Worker {
        fn drop(&mut self) {
            FILE_BYTES.store(0, Ordering::Relaxed);
            WORKING.store(false, Ordering::Release);
        }
    }
    let worker = Worker;
    // A v1 schedule predates the live custom-instance-path guard. Defer its
    // automatic removal to target boot, where integration can check that path.
    let cleanup_after_boot = tx.version == 1;
    let result = (|| -> CopyResult<()> {
        pause_point()?;
        validate_roots(&tx, internal, external, true)?;
        absent(&tx.target)?;
        db_present(&tx.source)?;
        upgrade(&dir, &mut tx)?;
        tx.phase = Phase::Copying;
        save(&dir, &tx)?;
        let data = create_stage(&dir, &mut tx)?;
        copy_tree(&dir, &mut tx, &data)?;
        {
            let _guard = lock()?;
            pause_point()?;
            tx.sealed = true;
            tx.phase = Phase::RestartRequired;
            tx.error = None;
            save(&dir, &tx)?;
        }
        promote(&dir, &mut tx)?;
        if !cleanup_after_boot {
            cleanup(&dir, &mut tx)?;
        }
        Ok(())
    })();
    let _guard = lock()?;
    // Always report the last durable state, not an in-memory change that
    // may have failed to persist. Never unseal on a promotion failure.
    let mut latest = load(&dir)?.ok_or_else(|| err("无法读取最近的迁移进度"))?;
    match result {
        Ok(()) => (),
        Err(CopyStop::Paused) => {
            latest.phase = Phase::Paused;
            latest.error = None;
            save(&dir, &latest)?;
        }
        Err(CopyStop::Error(e)) => {
            log::error!("[android-migration] stopped during {:?}: {e}", latest.phase);
            latest.phase = if latest.sealed {
                Phase::RestartRequired
            } else {
                Phase::Failed
            };
            latest.error = Some(e.to_string());
            save(&dir, &latest)?;
        }
    }
    drop(worker);
    Ok(latest.status())
}

pub fn maintenance_pending(internal: &Path) -> Result<bool> {
    let _guard = lock()?;
    Ok(load(&journal_dir(internal))?.is_some_and(|tx| tx.maintenance()))
}

pub fn needs_exclusive_boot(internal: &Path) -> Result<bool> {
    let _guard = lock()?;
    Ok(load(&journal_dir(internal))?.is_some_and(|tx| {
        tx.maintenance()
            || tx.sealed && (!tx.activated || !tx.boot_ok || tx.phase != Phase::Cleaned)
    }))
}

/// Called before opening the database. An interrupted promotion may be
/// finished here under the exclusive fence; no data tree is traversed.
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
        db_present(&tx.target)?;
        return Ok(Some(tx.target.parent().unwrap().to_owned()));
    }
    if tx.sealed {
        validate_roots(&tx, internal, external, true)?;
        promote(&dir, &mut tx)?;
        db_present(&tx.target)?;
        return Ok(Some(tx.target.parent().unwrap().to_owned()));
    }
    if tx.maintenance() {
        return Err(err("请先完成独占存储迁移"));
    }
    if dir_id(&tx.source)? != tx.source_id {
        return Err(err("原安卓数据目录已更换"));
    }
    db_present(&tx.source)?;
    Ok(Some(tx.source.parent().unwrap().to_owned()))
}

/// Called after the target-backed boot and active-root publication, with the
/// exclusive fence still held. Also retries an interrupted source removal.
pub fn mark_boot_success(internal: &Path, active: &Path) -> Result<()> {
    let dir = journal_dir(internal);
    let tx = {
        let _guard = lock()?;
        let Some(mut tx) = load(&dir)? else {
            return Ok(());
        };
        if !tx.activated || tx.phase == Phase::Cleaned {
            return Ok(());
        }
        if data_path(internal)? != tx.source {
            return Err(err("安卓迁移源与宿主不匹配"));
        }
        check_active(active, &tx.target)?;
        check_target(&tx)?;
        tx.boot_ok = true;
        tx.phase = Phase::Complete;
        save(&dir, &tx)?;
        tx
    };
    let mut tx = tx;
    if let Err(e) = cleanup(&dir, &mut tx) {
        let _guard = lock()?;
        let mut latest = load(&dir)?.ok_or_else(|| err("无法读取最近的迁移进度"))?;
        latest.error = Some(e.to_string());
        save(&dir, &latest)?;
        return Err(e);
    }
    Ok(())
}
