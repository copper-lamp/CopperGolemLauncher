//! 存储占用核算原语：分类表、可取消的目录遍历、白名单清理。
//!
//! 这里只做「量」和「删」两件事，不带任何状态：
//! 扫描编排、快照与清单缓存都在 storage_scan 里，清理入口也由它转调本模块。
//!
//! 只统计**可清理**的东西：缓存、临时文件、日志、翻译缓存。
//! 游戏本体与实例用户数据不属于可清理范围，因此不再出现在分类表里，
//! 扫描也不会再走版本目录（上一版 90% 的时间花在那里）。
//!
//! 遍历刻意避开两次全盘：
//! - 分类各自遍历自己的根，不再为求 total 再扫一遍整盘；
//! - 根及其祖先先检查重解析点，递归里不再逐目录 canonicalize；
//! - 遇到重解析点（junction / symlink）直接跳过，避免跨盘重复计数与环。

use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use serde::Serialize;

use crate::error::KernelError;

use super::database::DatabaseService;
use super::paths::Paths;
use super::settings::SettingsService;
use super::translation;

/// 每遍历多少条目录项检查一次取消与进度。
const CHECK_INTERVAL: u64 = 2048;

/// 分类的度量方式：目录树，还是数据库里的翻译缓存表。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CategoryKind {
    Tree,
    File,
    Translation,
    Metadata,
}

/// 一个分类的定义。
#[derive(Debug, Clone)]
pub struct CategoryDef {
    pub id: &'static str,
    pub kind: CategoryKind,
    pub roots: Vec<PathBuf>,
    pub cleanable: bool,
    // Android 允许系统提供的应用目录别名，由运行时路径指定信任边界。
    pub anchor: Option<PathBuf>,
}

/// 目录分类的构造器。
fn tree(id: &'static str, roots: Vec<PathBuf>) -> CategoryDef {
    CategoryDef {
        id,
        kind: CategoryKind::Tree,
        roots,
        cleanable: true,
        anchor: None,
    }
}

/// 遍历控制：取消信号与进度回调（回调按目录项节奏调用，天然节流）。
pub struct Walk<'a> {
    pub cancel: Option<&'a AtomicBool>,
    pub on_progress: Option<&'a dyn Fn(u64, u64)>,
}

impl<'a> Walk<'a> {
    pub fn cancelled(&self) -> bool {
        self.cancel
            .map(|flag| flag.load(Ordering::Relaxed))
            .unwrap_or(false)
    }
}

impl Default for Walk<'_> {
    fn default() -> Self {
        Self {
            cancel: None,
            on_progress: None,
        }
    }
}

/// 遍历结果：字节数、文件数、被跳过的条目数。
#[derive(Debug, Default, Clone, Copy)]
pub struct WalkTotals {
    pub bytes: u64,
    pub files: u64,
    pub skipped: u64,
}

impl WalkTotals {
    fn add(&mut self, other: WalkTotals) {
        self.bytes = self.bytes.saturating_add(other.bytes);
        self.files = self.files.saturating_add(other.files);
        self.skipped = self.skipped.saturating_add(other.skipped);
    }
}

/// 是否重解析点（Windows junction / symlink，Unix symlink）。
#[cfg(windows)]
fn is_reparse_point(meta: &std::fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
    meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
}

#[cfg(not(windows))]
fn is_reparse_point(meta: &std::fs::Metadata) -> bool {
    meta.file_type().is_symlink()
}

/// 检查遍历根及位于信任边界内的每级祖先。缺失目录是正常态。
pub(super) fn checked_metadata(target: &Path, anchor: Option<&Path>) -> Result<Option<std::fs::Metadata>, KernelError> {
    if !target.is_absolute() || target.components().any(|part| part == Component::ParentDir) {
        return Err(KernelError::InvalidArgument(format!("无效的存储扫描路径: {}", target.display())));
    }
    let mut ancestry: Vec<_> = if let Some(anchor) = anchor {
        if target == anchor || !target.starts_with(anchor) {
            return Err(KernelError::InvalidArgument(format!("存储扫描路径超出应用目录: {}", target.display())));
        }
        let mut ancestry: Vec<_> = target.ancestors().take_while(|path| *path != anchor).collect();
        ancestry.push(anchor);
        ancestry
    } else {
        target.ancestors().collect()
    };
    ancestry.reverse();
    let mut result = None;
    for path in ancestry {
        // Windows 的盘符前缀（如 C:）自身不是应检查的绝对路径。
        if !path.is_absolute() {
            continue;
        }
        let meta = match std::fs::symlink_metadata(path) {
            Ok(meta) => meta,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        if is_reparse_point(&meta) {
            return Err(KernelError::InvalidArgument(format!("拒绝访问重解析点: {}", path.display())));
        }
        result = Some(meta);
    }
    Ok(result)
}

/// 遍历一个根，累加普通文件字节数。
///
/// 出错不冒泡：读不了的目录计入 skipped 继续走，扫描不能因为一个坏目录整盘失败。
pub fn walk(root: &Path, anchor: Option<&Path>, file_only: bool, control: &Walk) -> WalkTotals {
    let mut totals = WalkTotals::default();
    if control.cancelled() {
        return totals;
    }
    let meta = match checked_metadata(root, anchor) {
        Ok(Some(meta)) => meta,
        Ok(None) => return totals,
        Err(_) => {
            totals.skipped += 1;
            return totals;
        }
    };
    if meta.is_file() {
        totals.bytes = meta.len();
        totals.files = 1;
        return totals;
    }
    if file_only || !meta.is_dir() {
        return totals;
    }

    let mut stack = vec![root.to_path_buf()];
    let mut seen: u64 = 0;
    while let Some(dir) = stack.pop() {
        if control.cancelled() {
            return totals;
        }
        let reader = match std::fs::read_dir(&dir) {
            Ok(reader) => reader,
            Err(_) => {
                totals.skipped += 1;
                continue;
            }
        };
        for entry in reader {
            seen += 1;
            if seen % CHECK_INTERVAL == 0 {
                if control.cancelled() {
                    return totals;
                }
                if let Some(callback) = control.on_progress {
                    callback(totals.files, totals.bytes);
                }
            }
            let entry = match entry {
                Ok(entry) => entry,
                Err(_) => {
                    totals.skipped += 1;
                    continue;
                }
            };
            let path = entry.path();
            let meta = match std::fs::symlink_metadata(&path) {
                Ok(meta) => meta,
                Err(_) => {
                    totals.skipped += 1;
                    continue;
                }
            };
            if is_reparse_point(&meta) {
                continue;
            }
            if meta.is_dir() {
                stack.push(path);
            } else if meta.is_file() {
                totals.bytes = totals.bytes.saturating_add(meta.len());
                totals.files += 1;
            }
        }
    }
    totals
}

/// 扫描和清理共用平台白名单。布尔值在入口由编译目标决定，桌面测试也可覆盖 Android。
pub fn categories(paths: &Paths, settings: &SettingsService) -> Vec<CategoryDef> {
    categories_for_platform(paths, settings, cfg!(target_os = "android"))
}

fn categories_for_platform(paths: &Paths, settings: &SettingsService, android: bool) -> Vec<CategoryDef> {
    let cache = paths.cache_dir();
    let mut defs = vec![CategoryDef {
        id: "translation",
        kind: CategoryKind::Translation,
        roots: Vec::new(),
        cleanable: true,
        anchor: None,
    }];
    let mut metadata = tree("metadata", vec![cache.join(super::metadata_cache::FILE_NAME)]);
    metadata.kind = CategoryKind::Metadata;

    if android {
        // kernel.log 持续打开；只回收上一轮日志。Android 不采用可重定向到任意位置的日志根。
        if paths.logs_dir() == &paths.data_dir().join("logs") {
            let mut logs = tree("logs", vec![paths.logs_dir().join("kernel.log.prev")]);
            logs.kind = CategoryKind::File;
            defs.push(logs);
        }
        defs.push(metadata);
        // filesDir 所在的应用私有目录由 Android 提供。其祖先可能有系统路径别名（如 /data/user/0）。
        // 从 filesDir 开始检查链接，不能跟随由应用内容创建的 cache、data 或更深的链接。
        let app_dir = paths.launcher_root().parent();
        for def in &mut defs {
            def.anchor = app_dir.map(Path::to_owned);
        }
        return defs;
    }

    defs.extend([
        tree("logs", vec![paths.logs_dir().to_path_buf()]),
        metadata,
        tree("loaders", vec![cache.join("lip")]),
        tree("registry", vec![cache.join("registry"), cache.join("gdkshared")]),
        tree("temp", vec![cache.join("updates"), cache.join("content"), cache.join("global-import")]),
        tree("installers", vec![cache.join("game-download"), cache.join("system-installers"), paths.package_root(settings)]),
    ]);
    defs
}

/// 清理结果：释放字节数与各分类实际删除的字节数。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CleanReport {
    pub freed_bytes: u64,
    pub cleared: HashMap<String, u64>,
}

/// 按分类清理白名单目标。
///
/// 只删 cleanable 分类，且每个目标都要通过 clear_allowlisted 的边界校验；
/// 释放字节数直接累加每个目标实际删掉的字节数，不再前后全盘对比。
pub fn clean(
    paths: &Paths,
    settings: &SettingsService,
    db: &DatabaseService,
    requested: &[String],
) -> Result<CleanReport, KernelError> {
    let defs = categories(paths, settings);
    let versions = if cfg!(target_os = "android") {
        paths.versions_dir().clone()
    } else {
        paths.versions_root(settings)
    };
    clean_categories(paths, &versions, db, requested, &defs)
}

fn clean_categories(
    paths: &Paths,
    versions: &Path,
    db: &DatabaseService,
    requested: &[String],
    defs: &[CategoryDef],
) -> Result<CleanReport, KernelError> {
    let mut wanted: Vec<&CategoryDef> = Vec::new();
    for id in requested {
        let def = defs
            .iter()
            .find(|def| def.id == id)
            .ok_or_else(|| KernelError::InvalidArgument(format!("未知存储分类: {id}")))?;
        if !def.cleanable {
            return Err(KernelError::InvalidArgument(format!("分类不可清理: {id}")));
        }
        if !wanted.iter().any(|item| item.id == def.id) {
            wanted.push(def);
        }
    }

    // 检查所有选中根后再开始删除，防止一条非法配置导致未预期的部分清理。
    let protected = [paths.versions_dir().as_path(), versions, paths.modules_dir(), paths.db_file(), paths.locator_dir()];
    for def in &wanted {
        for root in &def.roots {
            check_protected(root, paths.launcher_root(), &protected)?;
            checked_metadata(root, def.anchor.as_deref())?;
        }
    }

    let mut report = CleanReport {
        freed_bytes: 0,
        cleared: HashMap::new(),
    };
    for def in wanted {
        let freed = match def.kind {
            CategoryKind::Translation => translation::clear_cache_bytes(db)?,
            CategoryKind::Metadata => super::metadata_cache::with_file_access(|| {
                let target = &def.roots[0];
                // Do not discard a main database while SQLite still has a journal to recover.
                for suffix in ["metadata.sqlite-journal", "metadata.sqlite-wal", "metadata.sqlite-shm"] {
                    if checked_metadata(&target.with_file_name(suffix), def.anchor.as_deref())?.is_some() {
                        return Err(KernelError::Conflict("元数据缓存仍有 SQLite 日志，请刷新元数据后重试".into()));
                    }
                }
                clear_allowlisted(target, def.anchor.as_deref(), true)
            })?,
            CategoryKind::Tree | CategoryKind::File => {
                let mut freed = 0u64;
                for root in &def.roots {
                    freed = freed.saturating_add(clear_allowlisted(root, def.anchor.as_deref(), def.kind == CategoryKind::File)?);
                }
                freed
            }
        };
        report.freed_bytes = report.freed_bytes.saturating_add(freed);
        report.cleared.insert(def.id.to_string(), freed);
    }
    Ok(report)
}

/// 拒绝清理覆盖持久数据的配置路径，也拒绝在实例根下面清理。
fn check_protected(target: &Path, launcher_root: &Path, protected: &[&Path]) -> Result<(), KernelError> {
    // Windows 路径匹配通常不区分大小写。使用组件比较，避免 C:\games 匹配 C:\games-old。
    fn contains(path: &Path, parent: &Path) -> bool {
        #[cfg(not(windows))]
        return path.starts_with(parent);
        #[cfg(windows)]
        {
            let mut parts = path.components();
            parent.components().all(|expected| {
                parts.next().is_some_and(|actual| {
                    actual == expected || actual.as_os_str().to_string_lossy().to_lowercase()
                        == expected.as_os_str().to_string_lossy().to_lowercase()
                })
            })
        }
    }
    if contains(launcher_root, target) || protected.iter().any(|path| contains(path, target) || contains(target, path)) {
        return Err(KernelError::InvalidArgument(format!("拒绝清理受保护的路径: {}", target.display())));
    }
    Ok(())
}

/// 核算实际删除的普通文件字节数。文件型分类拒绝目录，避免误清其他数据。
fn clear_allowlisted(target: &Path, anchor: Option<&Path>, file_only: bool) -> Result<u64, KernelError> {
    let Some(meta) = checked_metadata(target, anchor)? else {
        return Ok(0);
    };
    if meta.is_file() {
        std::fs::remove_file(target)?;
        return Ok(meta.len());
    }
    if file_only || !meta.is_dir() {
        return Err(KernelError::InvalidArgument(format!("拒绝清理非预期类型的路径: {}", target.display())));
    }
    remove_tree_contents(target)
}

/// 保留分类根及无法安全清理的子项（链接、特殊文件）。
fn remove_tree_contents(dir: &Path) -> Result<u64, KernelError> {
    let mut bytes = 0u64;
    for entry in std::fs::read_dir(dir)? {
        let path = entry?.path();
        let meta = std::fs::symlink_metadata(&path)?;
        if is_reparse_point(&meta) {
            continue;
        }
        if meta.is_file() {
            std::fs::remove_file(&path)?;
            bytes = bytes.saturating_add(meta.len());
        } else if meta.is_dir() {
            bytes = bytes.saturating_add(remove_tree_contents(&path)?);
            if let Err(error) = std::fs::remove_dir(&path) {
                if error.kind() != std::io::ErrorKind::DirectoryNotEmpty {
                    return Err(error.into());
                }
            }
        }
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::registry::events::EventBus;
    use crate::services::database::DatabaseService;
    use crate::services::paths::Paths;
    use crate::services::settings::SettingsService;
    use std::collections::HashMap;
    use std::sync::Arc;

    fn fixture() -> (tempfile::TempDir, Paths, SettingsService, Arc<DatabaseService>) {
        let temp = tempfile::tempdir().expect("temp dir");
        let paths = Paths::with_root(temp.path().join("data"));
        let db = Arc::new(DatabaseService::open(paths.db_file()).expect("db"));
        db.migrate_scope("core", crate::services::database::CORE_MIGRATIONS)
            .expect("migrations");
        let settings = SettingsService::new(
            Arc::clone(&db),
            Arc::new(EventBus::new()),
            HashMap::new(),
        )
        .expect("settings");
        (temp, paths, settings, db)
    }

    fn write_bytes(path: &Path, len: usize) {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).expect("parent");
        }
        std::fs::write(path, vec![0u8; len]).expect("write");
    }

    #[test]
    fn categories_keep_stable_order() {
        let (_temp, paths, settings, _db) = fixture();
        let defs = categories_for_platform(&paths, &settings, false);
        let ids: Vec<&str> = defs.iter().map(|def| def.id).collect();
        assert_eq!(ids, ["translation", "logs", "metadata", "loaders", "registry", "temp", "installers"]);
        assert!(defs.iter().all(|def| def.cleanable));
    }

    #[test]
    fn clean_accumulates_freed_bytes_per_category() {
        let (_temp, paths, settings, db) = fixture();
        let cache = paths.cache_dir();
        write_bytes(&cache.join("content").join("a.bin"), 4096);
        write_bytes(&cache.join("lip").join("b.bin"), 2048);

        let report = clean(
            &paths,
            &settings,
            &db,
            &["temp".into(), "loaders".into()],
        )
        .expect("clean");
        assert_eq!(report.freed_bytes, 6144);
        assert_eq!(report.cleared.get("temp").copied(), Some(4096));
        assert_eq!(report.cleared.get("loaders").copied(), Some(2048));
        assert!(!cache.join("content").join("a.bin").exists());

        let again = clean(&paths, &settings, &db, &["temp".into()]).expect("idempotent");
        assert_eq!(again.freed_bytes, 0);
    }

    #[test]
    fn clean_removes_translation_cache_rows() {
        let (_temp, paths, settings, db) = fixture();
        db.migrate_scope("translation", translation::MIGRATIONS)
            .expect("translation migrations");
        db.with_conn(|conn| {
            conn.execute(
                "INSERT INTO core_translation_cache(identity, translated, expires, accessed) VALUES ('a','hello',1,1)",
                [],
            )?;
            Ok(())
        })
        .expect("seed");

        let report = clean(&paths, &settings, &db, &["translation".into()]).expect("clean");
        assert_eq!(report.freed_bytes, 5);
        let rows: i64 = db
            .with_conn(|conn| Ok(conn.query_row("SELECT COUNT(*) FROM core_translation_cache", [], |row| row.get(0))?))
            .expect("count");
        assert_eq!(rows, 0);
        let again = clean(&paths, &settings, &db, &["translation".into()]).expect("idempotent");
        assert_eq!(again.freed_bytes, 0);
    }

    #[test]
    fn clean_refuses_unknown_and_escaping_targets() {
        let (_temp, paths, settings, db) = fixture();
        let unknown = clean(&paths, &settings, &db, &["game".into()]);
        assert!(matches!(unknown, Err(KernelError::InvalidArgument(_))));
        let escaped_id = clean(&paths, &settings, &db, &["nope".into()]);
        assert!(matches!(escaped_id, Err(KernelError::InvalidArgument(_))));

        let escaped = check_protected(paths.data_dir(), paths.launcher_root(), &[paths.versions_dir()]);
        assert!(matches!(escaped, Err(KernelError::InvalidArgument(_))));
    }

    #[test]
    fn android_only_counts_and_cleans_owned_reclaimable_files() {
        let (temp, paths, settings, db) = fixture();
        let external = temp.path().join("Android/data/com.copperlamp.coppergolem/files");
        settings.set("game.root", &external.to_string_lossy().to_string()).unwrap();
        let launcher = paths.launcher_root();
        let protected = [
            paths.versions_dir().join("instance/base.apk.bundle"),
            paths.versions_dir().join("instance/splits/config.apk.bundle"),
            paths.versions_dir().join("instance/game/files/minecraftWorlds/save"),
            paths.versions_dir().join("instance/game/data/options.txt"),
            paths.versions_dir().join("instance/game/cache/session"),
            paths.versions_dir().join(".import/job/base.apk"),
            paths.cache_dir().join("runtime_libs/instance/arm64-v8a/libminecraftpe.so"),
            paths.cache_dir().join("content/staging/job/resource"),
            paths.cache_dir().join("updates/pending.apk"),
            paths.cache_dir().join("global-import/legacy.mcpack"),
            launcher.parent().unwrap().join("cache/global-import/queued.mcpack"),
            external.join(".download/user.apk"),
            paths.logs_dir().join("kernel.log"),
        ];
        for path in &protected {
            write_bytes(path, 100);
        }
        let log = paths.logs_dir().join("kernel.log.prev");
        let metadata = paths.cache_dir().join(super::super::metadata_cache::FILE_NAME);
        write_bytes(&log, 20);
        write_bytes(&metadata, 30);
        let defs = categories_for_platform(&paths, &settings, true);
        let ids: Vec<_> = defs.iter().map(|def| def.id).collect();
        assert_eq!(ids, ["translation", "logs", "metadata"]);
        let measured: u64 = defs.iter().flat_map(|def| {
            def.roots.iter().map(move |root| walk(root, def.anchor.as_deref(), true, &Walk::default()).bytes)
        }).sum();
        assert_eq!(measured, 50);
        let clean = |ids: &[String]| clean_categories(&paths, paths.versions_dir(), &db, ids, &defs);
        for id in ["installers", "temp", "registry", "loaders"] {
            assert!(matches!(clean(&["logs".into(), id.into()]), Err(KernelError::InvalidArgument(_))));
        }
        assert!(log.exists());
        assert_eq!(clean(&["logs".into(), "metadata".into()]).unwrap().freed_bytes, 50);
        assert!(protected.iter().all(|path| path.exists()));
    }

    #[test]
    fn file_category_does_not_walk_or_delete_directory() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().join("metadata.sqlite");
        let sentinel = root.join("save");
        write_bytes(&sentinel, 20);
        assert_eq!(walk(&root, None, true, &Walk::default()).bytes, 0);
        assert!(clear_allowlisted(&root, None, true).is_err());
        assert!(sentinel.exists());
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn scan_and_cleanup_reject_redirected_ancestor_and_skip_link_children() {
        fn link(source: &Path, alias: &Path) {
            #[cfg(unix)]
            std::os::unix::fs::symlink(source, alias).unwrap();
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                // 路径可能含空格，且 cmd 会把未加引号路径里的 "/" 当作开关，故整条命令加引号后原样传入。
                let command = format!("mklink /J \"{}\" \"{}\"", alias.display(), source.display());
                assert!(std::process::Command::new("cmd.exe")
                    .args(["/D", "/C"]).raw_arg(command)
                    .output().unwrap().status.success());
            }
        }
        let temp = tempfile::tempdir().unwrap();
        let outside = temp.path().join("outside");
        let sentinel = outside.join("payload/sentinel");
        write_bytes(&sentinel, 100);
        let link_root = temp.path().join("link");
        link(&outside, &link_root);
        let redirected = link_root.join("payload");
        assert_eq!(walk(&redirected, Some(temp.path()), false, &Walk::default()).bytes, 0);
        assert!(clear_allowlisted(&redirected, Some(temp.path()), false).is_err());
        let tree = temp.path().join("tree");
        write_bytes(&tree.join("sub/removable"), 20);
        let child_link = tree.join("sub").join("link");
        link(&outside, &child_link);
        assert_eq!(walk(&tree, None, false, &Walk::default()).bytes, 20);
        assert_eq!(clear_allowlisted(&tree, None, false).unwrap(), 20);
        assert!(sentinel.exists());
        #[cfg(windows)]
        for path in [link_root, child_link] {
            std::fs::remove_dir(path).unwrap();
        }
    }

    #[test]
    fn walk_counts_files_and_skips_missing() {
        let temp = tempfile::tempdir().expect("temp");
        let root = temp.path();
        write_bytes(&root.join("a").join("1.bin"), 100);
        write_bytes(&root.join("b").join("2.bin"), 200);
        let totals = walk(root, None, false, &Walk::default());
        assert_eq!(totals.bytes, 300);
        assert_eq!(totals.files, 2);
        let missing = walk(&root.join("missing"), None, false, &Walk::default());
        assert_eq!(missing.bytes, 0);
    }
}
