//! Session-owned read handles for the launcher's managed content roots.

use base64::{engine::general_purpose::STANDARD, Engine};
use copper_native_module_protocol::{instance_source::*, MAX_FRAME_LEN};
use parking_lot::Mutex;
use serde::{de::DeserializeOwned, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashMap, HashSet, VecDeque},
    fs::{self, File, Metadata, OpenOptions},
    io::{self, Read, Seek, SeekFrom, Write},
    path::{Component, Path, PathBuf},
    sync::{atomic::{AtomicUsize, Ordering}, Arc},
    time::{Duration, Instant, SystemTime},
};
use tauri::{AppHandle, Manager};
use uuid::Uuid;

use super::{native_backend::NativeError, native_grants::require_capability};
use crate::{services::{content_records::installed_content_preview, instance_layout as isolate, instance_metadata::{self, VersionMeta}, instance_receipts::{read_selected_source_receipts, read_source_receipts, SourceReceipt}}, state::KernelContext};

pub(crate) const ID_FILE: &str = ".copper-instance-source-id";
const INVENTORY_LIMIT: usize = 4096;
const FILE_LIMIT: usize = 30_000;
const RESOURCE_FRAME: usize = MAX_FRAME_LEN - 4096;
const TREE_ENTRY_LIMIT: usize = 100_000;
const TREE_BYTES_LIMIT: usize = 24 * 1024 * 1024;
const TREE_DEPTH_LIMIT: usize = 64;
const OVERRIDE_FILE_SIZE_LIMIT: u64 = 64 * 1024 * 1024;
const OVERRIDE_HASH_LIMIT: u64 = 1024 * 1024 * 1024;
const MAX_SNAPSHOTS: usize = 4;
// 发布快照要读选中资源的真实字节；资源多、包大时 3 秒必然超时。
// 这里给的是「绝不无限挂起」的上限，而不是性能目标。
const PUBLISH_TIMEOUT: Duration = Duration::from_secs(180);
const PUBLISH_WORKERS: usize = 16;
static INSTANCE_IDS: Mutex<()> = Mutex::new(());
static INSTANCE_RECORD_WRITES: Mutex<()> = Mutex::new(());
// Bound blocking I/O even if multiple sessions make requests or time out at once.
static PUBLISH_SLOTS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);

#[derive(Default)]
pub(crate) struct SessionSources {
    state: Mutex<VecDeque<Snapshot>>,
    publish: Mutex<VecDeque<Snapshot>>,
    locations: Mutex<HashMap<String, (String, ContentLocation)>>,
}

struct Snapshot {
    instance: String,
    revision: String,
    resources: Vec<(usize, Resource)>,
    overrides: Vec<(usize, SourceFile)>,
    include_tree: bool,
    preview: bool,
    entries: Vec<(usize, TreeEntry)>,
    protected_dirs: Vec<(usize, String)>,
    tree_truncated: bool,
    loader: Option<Loader>,
    files: HashMap<String, FileRecord>,
    digests: HashMap<PathBuf, FileDigest>,
    cursor_prefix: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct Stamp {
    len: u64,
    modified: Option<SystemTime>,
    created: Option<SystemTime>,
    #[cfg(unix)]
    change: (u64, i64, i64),
}

impl Stamp {
    fn new(meta: &Metadata) -> Self {
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt;
        Self {
            len: meta.len(), modified: meta.modified().ok(), created: meta.created().ok(),
            #[cfg(unix)]
            change: (meta.ino(), meta.ctime(), meta.ctime_nsec()),
        }
    }
}

#[derive(Clone)]
struct FileDigest { stamp: Stamp, sha256: String }

#[derive(Clone)]
struct FileRecord {
    boundary: PathBuf,
    path: PathBuf,
    digest: FileDigest,
}

pub(crate) fn is_method(method: &str) -> bool { matches!(method, LIST | GET | GET_SELECTED | SELECT | GAME_LAUNCH | GAME_STATUS | GAME_STOP | WORLDS_LIST | WORLDS_EXPORT | BACKUP_EXPORT | CONTENT_LIST | RECORDS_DESCRIBE | RECORDS_READ | RECORDS_PATCH | LOCATION_PATH | LOCATION_RESOLVE | LOCATION_LIST | LOCATION_BROWSE | SCAN | SNAPSHOT | READ) }

impl SessionSources {
    pub(crate) async fn dispatch(self: Arc<Self>, app: AppHandle, caps: &[String], method: &str, params: Value) -> Result<Value, NativeError> {
        if method == SELECT {
            require_capability(caps, SELECT_CAPABILITY)?;
        } else if method == GAME_LAUNCH {
            require_capability(caps, GAME_LAUNCH_CAPABILITY)?;
        } else if matches!(method, GAME_STATUS | GAME_STOP | WORLDS_EXPORT | BACKUP_EXPORT) {
            require_capability(caps, method)?;
        } else if matches!(method, RECORDS_DESCRIBE | RECORDS_READ) {
            require_capability(caps, RECORDS_READ_CAPABILITY)?;
        } else if method == RECORDS_PATCH {
            require_capability(caps, RECORDS_WRITE_CAPABILITY)?;
        } else if method == LOCATION_PATH {
            require_capability(caps, LOCATION_PATH_CAPABILITY)?;
        } else if method == LOCATION_RESOLVE {
            let request: ResolveLocationRequest = decode(params.clone())?;
            require_capability(caps, if request.kind == ContentLocation::InstanceRoot { INSTANCE_TREE_READ } else { LOCATION_READ_CAPABILITY })?;
        } else if method == LOCATION_BROWSE {
            require_capability(caps, INSTANCE_TREE_READ)?;
        } else if method == LOCATION_LIST {
            require_capability(caps, LOCATION_READ_CAPABILITY)?;
        } else {
            require_capability(caps, CAPABILITY)?;
        }
        if method == BACKUP_EXPORT {
            let request: InstanceRef = decode(params)?;
            #[cfg(target_os = "android")]
            {
                let kernel = app.state::<KernelContext>().inner().clone();
                let (dir, name) = tokio::task::spawn_blocking(move || {
                    let (instance, name) = instance_action_target(&kernel, &request.instance_id)?;
                    if instance.meta.android.is_none() {
                        return Err(err("platform_unsupported", "Backup export requires an Android instance"));
                    }
                    Ok((instance.dir, name))
                }).await.map_err(|_| err("host_failure", "Instance lookup did not finish"))??;
                let saved = crate::modules::game_download::android_instance_backup::save_backup(
                    &app, dir, format!("{name}-backup.mcpe"),
                ).await.map_err(|_| err("backup_export_failed", "Could not export instance backup"))?;
                return encode(BackupExportResponse { saved });
            }
            #[cfg(not(target_os = "android"))]
            {
                let _ = request;
                return Err(err("platform_unsupported", "Instance backup export is only available on Android"));
            }
        }
        if method == WORLDS_EXPORT {
            let request: WorldRef = decode(params)?;
            if !world_folder(&request.folder) { return Err(arguments()); }
            let kernel = app.state::<KernelContext>().inner().clone();
            let (name, item_id) = tokio::task::spawn_blocking(move || {
                let (instance, name) = instance_action_target(&kernel, &request.instance_id)?;
                let root = worlds_root(&instance).ok_or_else(world_not_found)?;
                tree_directory(&instance.dir, &root.join(&request.folder)).map_err(|_| world_not_found())?;
                Ok::<_, NativeError>((name, format!("worlds:{}", request.folder)))
            }).await.map_err(|_| err("host_failure", "World lookup did not finish"))??;
            let kernel = app.state::<KernelContext>();
            let saved = crate::modules::home::content::export_content(&app, &kernel, &name, &item_id)
                .await.map_err(|_| err("world_export_failed", "Could not export the selected world"))?;
            return encode(WorldExportResponse { saved });
        }
        if method == SNAPSHOT {
            let deadline = Instant::now() + PUBLISH_TIMEOUT;
            return self.publish_snapshot(app, decode(params)?, deadline).await;
        }
        let method = method.to_owned();
        tokio::task::spawn_blocking(move || {
            let state = app.state::<KernelContext>();
            match method.as_str() {
                LIST => {
                    let _: ListRequest = decode(params)?;
                    let instances = managed_instances(&state.versions_root())?.into_values().map(|x| x.info).collect();
                    encode(ListResponse { instances })
                }
                GET => {
                    let request: InstanceRef = decode(params)?;
                    if !valid_id(&request.instance_id) { return Err(arguments()); }
                    let instance = managed_instance_for_publish(&state.versions_root(), &request.instance_id, Instant::now() + Duration::from_secs(3))?;
                    encode(instance.info)
                }
                GET_SELECTED => {
                    let _: ListRequest = decode(params)?;
                    let selected = state.settings().get::<String>("launch.default_version").unwrap_or_default();
                    encode(selected_instance(&state.versions_root(), &selected)?)
                }
                SELECT => {
                    let request: SelectInstanceRequest = decode(params)?;
                    let selected = request.instance_id.as_deref()
                        .map(|id| instance_action_target(&state, id)).transpose()?;
                    let name = selected.as_ref().map(|(_, name)| name.as_str()).unwrap_or_default();
                    state.settings().set("launch.default_version", &name)
                        .map_err(|_| err("host_failure", "Could not save instance selection"))?;
                    encode(selected.map(|(instance, _)| instance.info))
                }
                GAME_LAUNCH => {
                    let request: LaunchInstanceRequest = decode(params)?;
                    use crate::modules::home::launch::{launch_game_with_quick_play, LaunchCtx, QuickPlayTarget};
                    let (instance, name) = instance_action_target(&state, &request.instance_id)?;
                    let target = match request.quick_play {
                        None => None,
                        Some(QuickPlay::World { folder }) => {
                            let root = worlds_root(&instance).ok_or_else(world_not_found)?;
                            if !world_folder(&folder) || tree_directory(&instance.dir, &root.join(&folder)).is_err() {
                                return Err(world_not_found());
                            }
                            Some(QuickPlayTarget::Singleplayer(folder))
                        }
                        Some(QuickPlay::Server { address, port }) => {
                            let target = crate::platform::launch::quick_play::quick_play_server_target(&address, port)
                                .map_err(|_| arguments())?;
                            Some(QuickPlayTarget::Multiplayer(target))
                        }
                    };
                    let ctx = LaunchCtx::from_kernel(&state);
                    launch_game_with_quick_play(&ctx, &name, true, target)
                        .map_err(|_| err("game_launch_failed", "The platform could not start the instance"))?;
                    state.events().publish("sdk.game.launchAccepted", serde_json::json!({"instanceId": &request.instance_id}));
                    encode(LaunchInstanceResponse { instance_id: request.instance_id, accepted: true })
                }
                GAME_STATUS | GAME_STOP => {
                    #[cfg(target_os = "android")]
                    if method == GAME_STATUS {
                        let request: InstanceRef = decode(params)?;
                        let (instance, name) = instance_action_target(&state, &request.instance_id)?;
                        if instance.meta.android.is_none() {
                            return Err(err("platform_unsupported", "Game status requires an Android instance"));
                        }
                        let running = crate::platform::android::game_session_running(state.paths().android_bridge_dir(), &name)
                            .map_err(|_| err("host_failure", "Could not query game status"))?;
                        return encode(GameStatusResponse { running });
                    }
                    if !cfg!(target_os = "windows") {
                        return Err(err("platform_unsupported", "Game process controls are not available on this platform"));
                    }
                    let request: InstanceRef = decode(params)?;
                    let (instance, name) = instance_action_target(&state, &request.instance_id)?;
                    if instance.meta.android.is_some() || instance.meta.is_uwp() {
                        return Err(err("platform_unsupported", "Game process controls require a desktop GDK instance"));
                    }
                    use crate::modules::home::HomeModule;
                    if method == GAME_STATUS {
                        encode(GameStatusResponse { running: HomeModule::game_running(&state, &name)
                            .map_err(|_| err("host_failure", "Could not query game status"))? })
                    } else {
                        encode(GameStopResponse { stopped: HomeModule::kill_game(&state, &name)
                            .map_err(|_| err("host_failure", "Could not stop game"))? > 0 })
                    }
                }
                WORLDS_LIST => {
                    let request: InstanceRef = decode(params)?;
                    let (instance, _) = instance_action_target(&state, &request.instance_id)?;
                    encode(list_worlds(&instance)?)
                }
                CONTENT_LIST => {
                    use crate::modules::home::content::{list_content, ContentKind};
                    let request: InstanceRef = decode(params)?;
                    let (_, name) = instance_action_target(&state, &request.instance_id)?;
                    let mut entries = Vec::new();
                    for item in list_content(&state, &name).map_err(|_| scan_error())? {
                        let kind = match item.kind {
                            ContentKind::Resources => "resourcePack",
                            ContentKind::Behavior => "behaviorPack",
                            ContentKind::Templates => "worldTemplate",
                            ContentKind::Worlds | ContentKind::Screenshots => continue,
                        };
                        if entries.len() >= 512 { return Err(inventory_limit()); }
                        entries.push(InstalledContentEntry { id: item.id, kind: kind.into(), name: item.name, is_directory: item.is_dir });
                    }
                    entries.sort_by(|a, b| a.id.cmp(&b.id));
                    encode(entries)
                }
                RECORDS_DESCRIBE => {
                    let _: ListRequest = decode(params)?;
                    encode(serde_json::json!({"record":"instance", "fields":[
                        {"name":"enableEditorMode", "type":"boolean", "writable":true, "effectiveOn":["windows"]},
                        {"name":"enableConsole", "type":"boolean", "writable":true, "effectiveOn":["windows"]},
                        {"name":"notes", "type":"string", "writable":true},
                        {"name":"tags", "type":"string[]", "writable":true},
                        {"name":"group", "type":"string", "writable":true}
                    ]}))
                }
                RECORDS_READ => {
                    let request: InstanceRef = decode(params)?;
                    let (instance, _) = instance_action_target(&state, &request.instance_id)?;
                    encode(instance_fields(&instance))
                }
                RECORDS_PATCH => {
                    use crate::modules::home::{HomeModule, VersionMetaUpdate};
                    let request: InstanceFieldsPatch = decode(params)?;
                    if request.fields.enable_editor_mode.is_none() && request.fields.enable_console.is_none()
                        && request.fields.notes.is_none() && request.fields.tags.is_none() && request.fields.group.is_none()
                    {
                        return Err(arguments());
                    }
                    let _guard = INSTANCE_RECORD_WRITES.lock();
                    let (mut instance, name) = instance_action_target(&state, &request.instance_id)?;
                    if request.revision != instance_fields(&instance).revision {
                        return Err(err("revision_conflict", "Instance fields have changed"));
                    }
                    let update = VersionMetaUpdate {
                        enable_editor_mode: request.fields.enable_editor_mode,
                        enable_console: request.fields.enable_console,
                        notes: request.fields.notes,
                        tags: request.fields.tags,
                        group: request.fields.group,
                        ..Default::default()
                    };
                    HomeModule::save_meta(&state, &name, &update)
                        .map_err(|error| match error {
                            crate::error::KernelError::InvalidArgument(_) => arguments(),
                            _ => err("host_failure", "Could not save instance fields"),
                        })?;
                    instance.meta = VersionMeta::read(&instance.dir)
                        .ok_or_else(|| err("host_failure", "Could not read saved instance fields"))?;
                    let fields = instance_fields(&instance);
                    state.events().publish("instances.fields.changed", serde_json::json!({
                        "instanceId": &fields.instance_id, "revision": &fields.revision
                    }));
                    encode(fields)
                }
                LOCATION_PATH => resolve_location_path(&state, decode(params)?),
                LOCATION_RESOLVE => self.resolve_location(&state.versions_root(), decode(params)?),
                LOCATION_LIST => self.list_location(&state.versions_root(), decode(params)?),
                LOCATION_BROWSE => self.browse_location(&state.versions_root(), decode(params)?),
                SCAN => self.scan(&state, decode(params)?),
                READ => self.read(&state, decode(params)?),
                _ => Err(err("unknown_method", "Unknown instance source method")),
            }
        }).await.map_err(|_| err("host_failure", "Instance source worker could not finish"))?
    }

    fn resolve_location(&self, root: &Path, request: ResolveLocationRequest) -> Result<Value, NativeError> {
        if !valid_id(&request.instance_id) { return Err(arguments()); }
        let key = (request.instance_id, request.kind);
        let (boundary, path) = content_location(root, &key.0, key.1)?;
        tree_directory(&boundary, &path).map_err(|_| location_unavailable())?;
        let mut locations = self.locations.lock();
        if let Some((handle, _)) = locations.iter().find(|(_, value)| **value == key) {
            return encode(LocationHandle { handle: handle.clone() });
        }
        if locations.len() >= 64 { return Err(inventory_limit()); }
        let handle = Uuid::new_v4().to_string();
        locations.insert(handle.clone(), key);
        encode(LocationHandle { handle })
    }

    fn list_location(&self, root: &Path, request: LocationHandle) -> Result<Value, NativeError> {
        if !valid_id(&request.handle) { return Err(arguments()); }
        let (id, kind) = self.locations.lock().get(&request.handle).cloned()
            .ok_or_else(|| err("location_handle_invalid", "Unknown location handle for this session"))?;
        if kind == ContentLocation::InstanceRoot { return Err(arguments()); }
        let (boundary, path) = content_location(root, &id, kind)?;
        let mut entries = Vec::new();
        for (index, item) in tree_directory(&boundary, &path).map_err(|_| location_unavailable())?.enumerate() {
            if index >= 1024 { return Err(inventory_limit()); }
            let item = item.map_err(|_| location_unavailable())?;
            let Ok(name) = item.file_name().into_string() else { continue; };
            if !portable_segment(&name) { continue; }
            let ty = checked_metadata(&boundary, &item.path()).map_err(|_| location_unavailable())?;
            if ty.is_file() || ty.is_dir() { entries.push(LocationEntry { name, directory: ty.is_dir() }); }
        }
        entries.sort_unstable_by(|a, b| a.name.cmp(&b.name));
        encode(entries)
    }

    fn browse_location(&self, root: &Path, request: BrowseLocationRequest) -> Result<Value, NativeError> {
        const PAGE: usize = 128;
        const SCAN_LIMIT: usize = 16_384;
        if !valid_id(&request.handle)
            || (!request.directory.is_empty() && !portable_tree_path(&request.directory))
            || request.after.as_deref().is_some_and(|name| !portable_segment(name))
        { return Err(arguments()); }
        let (id, kind) = self.locations.lock().get(&request.handle).cloned()
            .filter(|(_, kind)| *kind == ContentLocation::InstanceRoot)
            .ok_or_else(|| err("location_handle_invalid", "Unknown instance root handle for this session"))?;
        let (boundary, root) = content_location(root, &id, kind)?;
        let directory = if request.directory.is_empty() { root } else { publish_path(&root, &request.directory) };
        let mut page = BTreeMap::new();
        for (index, item) in tree_directory(&boundary, &directory).map_err(|_| location_unavailable())?.enumerate() {
            if index >= SCAN_LIMIT { return Err(inventory_limit()); }
            let item = item.map_err(|_| location_unavailable())?;
            let Ok(name) = item.file_name().into_string() else { continue; };
            if !portable_segment(&name) || name == ID_FILE || request.after.as_ref().is_some_and(|after| &name <= after) { continue; }
            let ty = item.file_type().map_err(|_| location_unavailable())?;
            if !ty.is_file() && !ty.is_dir() { continue; }
            let Ok(meta) = checked_metadata(&boundary, &item.path()) else { continue; };
            if !meta.is_file() && !meta.is_dir() { continue; }
            page.insert(name, meta.is_dir());
            if page.len() > PAGE + 1 { page.pop_last(); }
        }
        let more = page.len() > PAGE;
        if more { page.pop_last(); }
        let next_after = if more { page.last_key_value().map(|(name, _)| name.clone()) } else { None };
        let entries = page.into_iter().map(|(name, directory)| LocationEntry { name, directory }).collect();
        encode(BrowseLocationResponse { entries, next_after })
    }

    fn scan(&self, kernel: &KernelContext, request: ScanRequest) -> Result<Value, NativeError> {
        if !valid_id(&request.instance_id) { return Err(arguments()); }
        let skip_protected_dirs = checked_skip_hints(&request)?;
        let mut state = self.state.lock();
        if let Some(cursor) = request.cursor.as_deref() {
            let (prefix, index) = cursor.split_once(':').ok_or_else(arguments)?;
            let snapshot = state.iter().find(|s| s.instance == request.instance_id && s.cursor_prefix == prefix)
                .ok_or_else(stale)?;
            return snapshot.page(index.parse().map_err(|_| arguments())?);
        }
        let instance = managed_instances(&kernel.versions_root())?.remove(&request.instance_id).ok_or_else(|| {
            err("instance_not_found", "The bound launcher instance is unavailable")
        })?;
        let previous = state.iter().find(|s| s.instance == request.instance_id
            && s.include_tree == request.include_tree && s.preview == request.preview);
        let mut snapshot = if request.preview {
            build_preview(kernel, instance, request.include_tree)?
        } else {
            build_snapshot(instance, previous.map(|s| &s.digests), request.include_tree, &skip_protected_dirs)?
        };
        if let Some(old) = previous.filter(|s| s.revision == snapshot.revision) {
            if old.files.values().all(|file| snapshot.digests.get(&file.path).is_some_and(|d| d.stamp == file.digest.stamp)) {
                return old.page(0);
            }
        }
        state.retain(|previous| previous.instance != snapshot.instance
            || previous.include_tree != snapshot.include_tree || previous.preview != snapshot.preview);
        if state.len() == MAX_SNAPSHOTS { state.pop_front(); }
        let page = snapshot.page(0)?;
        snapshot.digests.shrink_to_fit();
        state.push_back(snapshot);
        Ok(page)
    }

    async fn publish_snapshot(&self, app: AppHandle, request: SnapshotRequest, deadline: Instant) -> Result<Value, NativeError> {
        if !valid_id(&request.instance_id) { return Err(arguments()); }
        let selections = match (request.selections, request.cursor.as_deref()) {
            (None, Some(cursor)) => {
                let (prefix, index) = cursor.split_once(':').ok_or_else(arguments)?;
                let snapshots = self.publish.lock();
                let snapshot = snapshots.iter().find(|s| s.instance == request.instance_id && s.cursor_prefix == prefix)
                    .ok_or_else(stale)?;
                return snapshot.page(index.parse().map_err(|_| arguments())?);
            }
            (Some(selections), None) => selections,
            _ => return Err(arguments()),
        };
        // 摘要在进入阻塞线程之前取好并移动进去：阻塞闭包要求 'static，
        // 不能让它借用 `self`。
        let cached = { let state = self.state.lock(); (*state).back().map(|snapshot| snapshot.digests.clone()).unwrap_or_default() };
        let (snapshot, first_page) = tokio::time::timeout_at(tokio::time::Instant::from_std(deadline), async move {
            let permit = PUBLISH_SLOTS.acquire().await.map_err(|_| scan_error())?;
            tokio::task::spawn_blocking(move || {
                let _permit = permit;
                check_publish_deadline(deadline)?;
                validate_publish_selections(&selections)?;
                let kernel = app.state::<KernelContext>();
                let instance = managed_instance_for_publish(&kernel.versions_root(), &request.instance_id, deadline)?;
                let paths = selections.iter().filter(|row| publish_remote_kind(&row.kind))
                    .map(|row| publish_path(&instance.dir, &row.path)).collect::<Vec<_>>();
                let receipts = read_selected_source_receipts(&paths);
                let snapshot = build_publish_snapshot(instance, selections, &receipts, &cached, deadline)?;
                let first_page = snapshot.page(0)?;
                Ok((snapshot, first_page))
            }).await.map_err(|_| err("host_failure", "Instance source worker could not finish"))?
        }).await.map_err(|_| publish_timeout())??;
        let mut snapshots = self.publish.lock();
        check_publish_deadline(deadline)?;
        if snapshots.len() == MAX_SNAPSHOTS { snapshots.pop_front(); }
        snapshots.push_back(snapshot);
        Ok(first_page)
    }

    fn read(&self, kernel: &KernelContext, request: ReadRequest) -> Result<Value, NativeError> {
        if !valid_id(&request.handle) || !(1..=MAX_READ_LENGTH).contains(&request.length) {
            return Err(arguments());
        }
        let find = |snapshots: &VecDeque<Snapshot>| snapshots.iter().find_map(|s| {
            s.files.get(&request.handle).map(|file| (s.instance.clone(), file.clone()))
        });
        let selected = find(&self.publish.lock());
        let (instance, record) = selected.or_else(|| find(&self.state.lock())).ok_or_else(stale)?;
        // Check that the instance still owns this directory, including after removal or relocation.
        let versions = kernel.versions_root().canonicalize().map_err(|_| stale())?;
        if record.boundary.parent() != Some(versions.as_path()) || instance_metadata::is_bound(&record.boundary) || read_instance_id(&record.boundary).as_deref() != Some(instance.as_str()) {
            return Err(stale());
        }
        encode(read_chunk(&record, request.offset, request.length)?)
    }
}

fn checked_skip_hints(request: &ScanRequest) -> Result<HashSet<&str>, NativeError> {
    let Some(hints) = &request.skip_protected_dirs else { return Ok(HashSet::new()); };
    if request.cursor.is_some() || !request.include_tree || request.preview
        || hints.len() > MAX_SKIP_PROTECTED_DIRS || !hints.iter().all(|path| portable_tree_path(path)) {
        return Err(arguments());
    }
    Ok(hints.iter().map(String::as_str).collect())
}

fn portable_tree_path(path: &str) -> bool {
    path.len() <= 1024 && path.split('/').all(portable_segment)
}

fn read_chunk(record: &FileRecord, offset: u64, length: usize) -> Result<ReadResponse, NativeError> {
    let mut file = open_scoped(&record.boundary, &record.path).map_err(|_| stale())?;
    let stamp = &record.digest.stamp;
    if stamp.len < offset { return Err(arguments()); }
    if file.metadata().map(|m| Stamp::new(&m)).ok().as_ref() != Some(stamp) { return Err(stale()); }
    let count = (stamp.len - offset).min(length as u64) as usize;
    let mut bytes = vec![0; count];
    file.seek(SeekFrom::Start(offset)).and_then(|_| file.read_exact(&mut bytes)).map_err(|_| stale())?;
    if file.metadata().map(|m| Stamp::new(&m)).ok().as_ref() != Some(stamp) { return Err(stale()); }
    Ok(ReadResponse { bytes_base64: STANDARD.encode(bytes), eof: offset + count as u64 == stamp.len })
}

impl Snapshot {
    fn page(&self, start: usize) -> Result<Value, NativeError> {
        let override_end = self.resources.len() + self.overrides.len();
        let entry_end = override_end + self.entries.len();
        let count = entry_end + self.protected_dirs.len();
        if start > count { return Err(stale()); }
        let mut total = 0;
        let mut next = start;
        let resources = page_items(&self.resources, 0, &mut next, &mut total);
        let overrides = page_items(&self.overrides, self.resources.len(), &mut next, &mut total);
        let entries = page_items(&self.entries, override_end, &mut next, &mut total);
        let protected_dirs = page_items(&self.protected_dirs, entry_end, &mut next, &mut total);
        if next == start && next < count { return Err(inventory_limit()); }
        encode(ScanResponse {
            revision: self.revision.clone(),
            resources,
            loader: self.loader.clone(),
            overrides,
            entries,
            protected_dirs,
            tree_truncated: self.tree_truncated,
            next_cursor: (next < count).then(|| format!("{}:{next}", self.cursor_prefix)),
        })
    }
}

fn page_items<T: Clone>(items: &[(usize, T)], first: usize, next: &mut usize, total: &mut usize) -> Vec<T> {
    let Some(start) = next.checked_sub(first) else { return Vec::new(); };
    let Some(remaining) = items.get(start..) else { return Vec::new(); };
    let mut page = Vec::new();
    for (bytes, item) in remaining {
        if *total + bytes + 1 > RESOURCE_FRAME { break; }
        *total += bytes + 1;
        *next += 1;
        page.push(item.clone());
    }
    page
}

struct ManagedInstance { info: Instance, dir: PathBuf, meta: VersionMeta }

fn location_unavailable() -> NativeError {
    err("location_unavailable", "The managed content directory is unavailable")
}

fn content_location(root: &Path, id: &str, kind: ContentLocation) -> Result<(PathBuf, PathBuf), NativeError> {
    let instance = managed_instance_for_publish(root, id, Instant::now() + Duration::from_secs(3))?;
    let roots = isolate::content_roots_existing(&instance.dir, &instance.meta);
    let segment = match kind {
        ContentLocation::ResourcePacks => isolate::RESOURCE_PACKS_DIR,
        ContentLocation::BehaviorPacks => isolate::BEHAVIOR_PACKS_DIR,
        ContentLocation::InstanceRoot => return Ok((instance.dir.clone(), instance.dir)),
    };
    Ok((instance.dir, roots.com_mojang.join(segment)))
}

fn resolve_location_path(kernel: &KernelContext, request: LocationPathRequest) -> Result<Value, NativeError> {
    if !matches!(&request, LocationPathRequest::Instance { .. })
        && !cfg!(any(target_os = "windows", target_os = "linux", target_os = "macos"))
    {
        return Err(err("platform_unsupported", "Absolute launcher-wide locations are only available on desktop"));
    }
    let path = match request {
        LocationPathRequest::Data {} => kernel.paths().data_dir().clone(),
        LocationPathRequest::Cache {} => kernel.paths().cache_dir().clone(),
        LocationPathRequest::Logs {} => kernel.paths().logs_dir().clone(),
        LocationPathRequest::Instance { instance_id } => {
            if !valid_id(&instance_id) { return Err(arguments()); }
            managed_instance_for_publish(&kernel.versions_root(), &instance_id, Instant::now() + Duration::from_secs(3))?.dir
        }
    };
    if !path.is_absolute() {
        return Err(err("location_unavailable", "The launcher location is not absolute"));
    }
    let path = path.into_os_string().into_string()
        .map_err(|_| err("location_unavailable", "The launcher location cannot be represented as text"))?;
    encode(LocationPathResponse { path })
}

fn instance_fields(instance: &ManagedInstance) -> InstanceFields {
    let instance_id = instance.info.id.clone();
    let enable_editor_mode = instance.meta.enable_editor_mode;
    let enable_console = instance.meta.enable_console;
    let notes = instance.meta.notes.clone();
    let tags = instance.meta.tags.clone();
    let group = instance.meta.group.clone();
    let visible = serde_json::json!([&instance_id, enable_editor_mode, enable_console, &notes, &tags, &group]);
    let revision = format!("instance-fields-v2:{:x}", Sha256::digest(visible.to_string().as_bytes()));
    InstanceFields { instance_id, revision, enable_editor_mode, enable_console, notes, tags, group }
}

fn world_folder(folder: &str) -> bool {
    !folder.is_empty() && folder.len() <= 255 && folder.trim() == folder && !folder.starts_with('.')
        && !folder.contains(['/', '\\', ':']) && !folder.chars().any(char::is_control)
}

fn world_not_found() -> NativeError { err("world_not_found", "The requested world directory is unavailable") }

fn worlds_root(instance: &ManagedInstance) -> Option<PathBuf> {
    isolate::first_player_worlds_dir(&isolate::content_roots_existing(&instance.dir, &instance.meta))
}

fn list_worlds(instance: &ManagedInstance) -> Result<Vec<WorldEntry>, NativeError> {
    let Some(root) = worlds_root(instance) else { return Ok(Vec::new()); };
    let entries = tree_directory(&instance.dir, &root).map_err(|_| world_not_found())?;
    let mut worlds = Vec::new();
    for (index, entry) in entries.enumerate() {
        if index >= INVENTORY_LIMIT { return Err(inventory_limit()); }
        let entry = entry.map_err(|_| scan_error())?;
        let Some(folder) = entry.file_name().into_string().ok().filter(|folder| world_folder(folder)) else { continue; };
        if !entry.file_type().map_err(|_| scan_error())?.is_dir()
            || tree_directory(&instance.dir, &entry.path()).is_err() { continue; }
        let path = entry.path();
        let name = open_scoped(&instance.dir, &path.join("levelname.txt")).ok().and_then(|file| {
            let mut bytes = Vec::new();
            file.take(1024).read_to_end(&mut bytes).ok()?;
            let name = String::from_utf8_lossy(&bytes).trim().to_owned();
            (!name.is_empty()).then_some(name)
        });
        if name.is_none() && open_scoped(&instance.dir, &path.join("level.dat")).is_err() { continue; }
        worlds.push(WorldEntry { name: name.unwrap_or_else(|| folder.clone()), folder });
        if worlds.len() > 512 { return Err(inventory_limit()); }
    }
    worlds.sort_by(|a, b| a.folder.cmp(&b.folder));
    Ok(worlds)
}

#[cfg(not(any(target_os = "android", target_os = "ios")))]
pub(crate) fn cli_instances(kernel: &KernelContext) -> Result<Vec<Instance>, NativeError> {
    Ok(managed_instances(&kernel.versions_root())?.into_values().map(|instance| instance.info).collect())
}

pub(crate) fn managed_instance_name(kernel: &KernelContext, id: &str) -> Result<String, NativeError> {
    instance_action_target(kernel, id).map(|(_, name)| name)
}

fn instance_action_target(kernel: &KernelContext, id: &str) -> Result<(ManagedInstance, String), NativeError> {
    if !valid_id(id) { return Err(arguments()); }
    let instance = managed_instance_for_publish(&kernel.versions_root(), id, Instant::now() + Duration::from_secs(3))?;
    let name = instance.dir.file_name().and_then(|name| name.to_str())
        .filter(|name| name.trim() == *name).ok_or_else(arguments)?.to_owned();
    Ok((instance, name))
}

fn selected_instance(root: &Path, selected: &str) -> Result<SelectedInstanceResponse, NativeError> {
    let Ok(dir) = instance_metadata::resolve_version_dir(root, selected) else { return Ok(None); };
    // Compare directory identity, not the display name. Use the same inventory as LIST
    // so duplicate persisted IDs and paths outside the managed scope stay excluded.
    let root = match root.canonicalize() {
        Ok(root) => root,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(scan_error()),
    };
    let expected = root.join(dir.file_name().ok_or_else(arguments)?);
    Ok(managed_instances(&root)?.into_values().find(|instance| instance.dir == expected).map(|instance| instance.info))
}

fn managed_instances(root: &Path) -> Result<BTreeMap<String, ManagedInstance>, NativeError> {
    let _guard = INSTANCE_IDS.lock();
    let root = match root.canonicalize() {
        Ok(root) => root,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(BTreeMap::new()),
        Err(_) => return Err(scan_error()),
    };
    let mut entries: Vec<_> = fs::read_dir(&root).map_err(|_| scan_error())?
        .collect::<io::Result<_>>().map_err(|_| scan_error())?;
    entries.sort_by_key(|e| e.file_name());
    let mut instances = BTreeMap::new();
    let mut duplicates = HashSet::new();
    for entry in entries {
        let dir = entry.path();
        if !checked_metadata(&root, &dir).is_ok_and(|meta| meta.is_dir()) || instance_metadata::is_bound(&dir) { continue; }
        if open_scoped(&dir, &dir.join(crate::services::instance_metadata::META_FILE)).is_err() { continue; }
        let Some(meta) = VersionMeta::read(&dir) else { continue };
        if meta.game_version.trim().is_empty() { continue; }
        let id = instance_id(&dir).map_err(|_| err("instance_id_unavailable", "A managed instance ID could not be persisted"))?;
        let platform = if meta.android.is_some() { "android" } else { "windows" };
        let info = Instance { id: id.clone(), name: meta.name.clone(), game_version: meta.game_version.clone(), platform: platform.into() };
        if instances.insert(id.clone(), ManagedInstance { info, dir, meta }).is_some() { duplicates.insert(id); }
        if instances.len() > INVENTORY_LIMIT { return Err(inventory_limit()); }
    }
    // A manual filesystem copy may duplicate a marker. Exclude both copies rather
    // than rebind a project to whichever copy happened to be enumerated first.
    instances.retain(|id, _| !duplicates.contains(id));
    Ok(instances)
}

fn managed_instance_for_publish(root: &Path, id: &str, deadline: Instant) -> Result<ManagedInstance, NativeError> {
    let not_found = || err("instance_not_found", "The bound launcher instance is unavailable");
    let root = root.canonicalize().map_err(|error| {
        if error.kind() == io::ErrorKind::NotFound { not_found() } else { scan_error() }
    })?;
    let mut instance = None;
    for entry in fs::read_dir(&root).map_err(|_| scan_error())? {
        check_publish_deadline(deadline)?;
        let entry = entry.map_err(|_| scan_error())?;
        if !entry.file_type().is_ok_and(|ty| ty.is_dir()) { continue; }
        let dir = entry.path();
        if read_instance_id(&dir).as_deref() != Some(id) || instance_metadata::is_bound(&dir) {
            continue;
        }
        if open_scoped(&dir, &dir.join(crate::services::instance_metadata::META_FILE)).is_err() { continue; }
        let Some(meta) = VersionMeta::read(&dir) else { continue; };
        if meta.game_version.trim().is_empty() { continue; }
        // A copied ID is ambiguous just as it is in the regular inventory.
        if instance.is_some() { return Err(not_found()); }
        let platform = if meta.android.is_some() { "android" } else { "windows" };
        let info = Instance { id: id.to_owned(), name: meta.name.clone(), game_version: meta.game_version.clone(), platform: platform.into() };
        instance = Some(ManagedInstance { info, dir, meta });
    }
    instance.ok_or_else(not_found)
}

pub(crate) fn instance_id(dir: &Path) -> io::Result<String> {
    let marker = dir.join(ID_FILE);
    match open_scoped(dir, &marker) {
        Ok(file) => decode_id(file),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            let id = Uuid::new_v4().to_string();
            let mut temp = tempfile::NamedTempFile::new_in(dir)?;
            temp.write_all(id.as_bytes())?;
            temp.as_file().sync_all()?;
            match temp.persist_noclobber(&marker) {
                Ok(_) => Ok(id),
                Err(e) if e.error.kind() == io::ErrorKind::AlreadyExists => decode_id(open_scoped(dir, &marker)?),
                Err(e) => Err(e.error),
            }
        }
        Err(e) => Err(e),
    }
}

pub(crate) fn read_instance_id(dir: &Path) -> Option<String> {
    decode_id(open_scoped(dir, &dir.join(ID_FILE)).ok()?).ok()
}

fn decode_id(file: File) -> io::Result<String> {
    let mut id = String::new();
    file.take(37).read_to_string(&mut id)?;
    if valid_id(&id) { Ok(id) } else { Err(unsafe_path()) }
}

fn valid_id(value: &str) -> bool {
    Uuid::parse_str(value).is_ok_and(|uuid| uuid.to_string() == value)
}

const PACK_DIRS: &[(&str, &str)] = &[
    ("resource_packs", "resource-pack"), ("development_resource_packs", "resource-pack"),
    ("behavior_packs", "behavior-pack"), ("development_behavior_packs", "behavior-pack"),
    ("world_templates", "world-template"), ("skin_packs", "skin-pack"),
];

fn build_preview(kernel: &KernelContext, instance: ManagedInstance, include_tree: bool) -> Result<Snapshot, NativeError> {
    let boundary = &instance.dir;
    let records = installed_content_preview(kernel.db(), boundary)
        .map_err(|_| scan_error())?;
    preview_snapshot(instance, include_tree, records)
}

fn preview_snapshot(instance: ManagedInstance, include_tree: bool, records: Vec<(PathBuf, Option<String>)>) -> Result<Snapshot, NativeError> {
    let boundary = &instance.dir;
    let roots = isolate::content_roots_existing(boundary, &instance.meta);
    let mut candidates = BTreeMap::new();
    for (stored_path, name) in records {
        let Some(path) = preview_record_path(boundary, &stored_path) else { continue };
        if let Some((parent, kind)) = preview_category(boundary, &roots, &path) {
            let path = parent.join(path.file_name().unwrap());
            candidates.entry((parent, kind, path)).or_insert(name);
        }
    }
    let lip = read_lip_state(boundary);
    if let Some(state) = &lip {
        for package in &state.packages {
            for relative in &package.files {
                let mut ancestors = Path::new(relative).ancestors();
                // The lock lists individual installed files rather than scan roots.
                let Some(root) = ancestors.find(|path| path.components().count() == 2) else { continue };
                let path = boundary.join(root);
                if let Some((parent, kind @ ("native-mod" | "shader-pack"))) = preview_category(boundary, &roots, &path) {
                    let path = parent.join(path.file_name().unwrap());
                    candidates.entry((parent, kind, path)).or_insert(None);
                }
                // Arke shader packs are nested one level deeper than native mods.
                if let Some(root) = Path::new(relative).ancestors().find(|path| path.components().count() == 4) {
                    let path = boundary.join(root);
                    if let Some((parent, kind @ "shader-pack")) = preview_category(boundary, &roots, &path) {
                        let path = parent.join(path.file_name().unwrap());
                        candidates.entry((parent, kind, path)).or_insert(None);
                    }
                }
            }
        }
    }
    let loader = lip.as_ref().and_then(|state| lip_loader(state, |package| !package.files.is_empty()));
    let mut snap = Snapshot {
        instance: instance.info.id, revision: String::new(), resources: Vec::new(),
        overrides: Vec::new(), include_tree, preview: true, entries: Vec::new(), protected_dirs: Vec::new(), tree_truncated: false,
        loader, files: HashMap::new(), digests: HashMap::new(), cursor_prefix: Uuid::new_v4().to_string(),
    };
    let mut revision = Sha256::new();
    hash_field(&mut revision, b"preview");
    hash_field(&mut revision, instance.info.game_version.as_bytes());
    hash_field(&mut revision, instance.info.platform.as_bytes());
    if let Some(loader) = &snap.loader { hash_field(&mut revision, loader.version.as_bytes()); }
    let mut rows = BTreeMap::new();
    for ((parent, kind, path), name) in candidates {
        // Validate only the recorded root; preview does not open or inspect its payload.
        let Ok(meta) = checked_metadata(boundary, &path) else { continue };
        if !meta.is_dir() && !(kind == "shader-pack" && meta.is_file()) { continue; }
        let Ok(resolved) = path.canonicalize() else { continue };
        if !resolved.starts_with(boundary) { continue; }
        let Some(filename) = resolved.file_name().and_then(|name| name.to_str()) else { continue };
        let path = parent.join(filename);
        if filename.starts_with('.') || (kind == "native-mod" && filename.eq_ignore_ascii_case("levilamina")) { continue; }
        let Ok(key) = path.strip_prefix(boundary).map_err(|_| "unsafe_resource_path").and_then(portable_path) else { continue };
        let resource = Resource {
            id: resource_id(&key), name: name.as_deref().and_then(display_name).unwrap_or_else(|| filename.into()),
            kind: kind.into(), path: Some(key), files: Vec::new(), remote: None, license: None,
            issue: Some("pending_source_verification".into()),
        };
        rows.entry((parent, kind, path)).or_insert(resource);
        if rows.len() > INVENTORY_LIMIT { return Err(inventory_limit()); }
    }
    for resource in rows.into_values() {
        let bytes = serde_json::to_vec(&resource).map_err(|_| scan_error())?;
        hash_field(&mut revision, &bytes);
        snap.resources.push((bytes.len(), resource));
    }
    snap.revision = format!("{:x}", revision.finalize());
    Ok(snap)
}

fn preview_record_path(boundary: &Path, path: &Path) -> Option<PathBuf> {
    if let Ok(relative) = path.strip_prefix(boundary) { return Some(boundary.join(relative)); }
    #[cfg(windows)]
    {
        let boundary_text = boundary.to_str()?;
        let ordinary = boundary_text.strip_prefix(r"\\?\UNC\").map(|rest| format!(r"\\{rest}"))
            .or_else(|| boundary_text.strip_prefix(r"\\?\").map(str::to_owned));
        let path_text = path.to_str()?.replace('/', "\\");
        for prefix in [Some(boundary_text), ordinary.as_deref()].into_iter().flatten() {
            if path_text.get(..prefix.len()).is_some_and(|head| head.eq_ignore_ascii_case(prefix)) {
                if let Some(relative) = path_text.get(prefix.len()..)?.strip_prefix('\\') {
                    return Some(boundary.join(relative));
                }
            }
        }
    }
    None
}

fn preview_category(boundary: &Path, roots: &isolate::ContentRoots, path: &Path) -> Option<(PathBuf, &'static str)> {
    portable_path(path.strip_prefix(boundary).ok()?).ok()?;
    let parent = path.parent()?;
    for (dir, kind) in [("mods", "native-mod"), ("shaderpacks", "shader-pack"), ("mods/arke/shaderpacks", "shader-pack")] {
        let expected = boundary.join(dir);
        if parent == expected || cfg!(windows) && parent.to_str()?.eq_ignore_ascii_case(expected.to_str()?) {
            return Some((expected, kind));
        }
    }
    if roots.worlds.as_deref() == Some(parent) { return Some((parent.to_path_buf(), "world")); }
    let root = parent.parent()?;
    let category = parent.file_name()?.to_str()?;
    let shared = root == roots.com_mojang;
    let user = roots.worlds.is_none() && root.strip_prefix(&roots.users_root).ok().is_some_and(|relative| {
        let mut parts = relative.components();
        let Some(Component::Normal(user)) = parts.next() else { return false };
        let Some(user) = user.to_str() else { return false };
        !user.starts_with('.') && !user.eq_ignore_ascii_case("shared")
            && parts.as_path() == Path::new(isolate::SHARED_GAME_DIR)
    });
    if !shared && !user { return None; }
    if roots.worlds.is_none() && category == isolate::WORLDS_DIR { return Some((parent.to_path_buf(), "world")); }
    PACK_DIRS.iter().find_map(|&(dir, kind)| (dir == category).then(|| (parent.to_path_buf(), kind)))
}

fn resource_id(key: &str) -> String {
    format!("{:x}", Sha256::digest(key.as_bytes()))
}

fn build_snapshot(instance: ManagedInstance, cached: Option<&HashMap<PathBuf, FileDigest>>, include_tree: bool, skip_protected_dirs: &HashSet<&str>) -> Result<Snapshot, NativeError> {
    let boundary = &instance.dir;
    let roots = isolate::content_roots_existing(boundary, &instance.meta);
    let receipts = read_source_receipts(boundary);
    let mut categories = Vec::new();
    for (dir, kind) in PACK_DIRS { categories.push((roots.com_mojang.join(dir), *kind)); }
    categories.extend([(boundary.join("mods"), "native-mod"), (boundary.join("shaderpacks"), "shader-pack"), (boundary.join("mods/arke/shaderpacks"), "shader-pack")]);
    if let Some(worlds) = roots.worlds.as_ref() {
        categories.push((worlds.clone(), "world"));
    } else {
        for user in dir_entries(boundary, &roots.users_root)? {
            if user.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with('.') || n.eq_ignore_ascii_case("shared")) { continue; }
            let game = user.join(isolate::SHARED_GAME_DIR);
            categories.push((game.join(isolate::WORLDS_DIR), "world"));
            for (dir, kind) in PACK_DIRS { categories.push((game.join(dir), *kind)); }
        }
        categories.push((roots.com_mojang.join(isolate::WORLDS_DIR), "world"));
    }
    if let Some(dir) = isolate::screenshots_dir(&roots) { categories.push((dir, "screenshot")); }
    categories.sort_unstable();
    categories.dedup();
    let mut snap = Snapshot {
        instance: instance.info.id, revision: String::new(), resources: Vec::new(),
        overrides: Vec::new(), include_tree, preview: false, entries: Vec::new(), protected_dirs: Vec::new(), tree_truncated: false,
        loader: installed_loader(boundary),
        files: HashMap::new(), digests: HashMap::new(), cursor_prefix: Uuid::new_v4().to_string(),
    };
    let mut revision = Sha256::new();
    hash_field(&mut revision, instance.info.game_version.as_bytes());
    hash_field(&mut revision, instance.info.platform.as_bytes());
    if let Some(loader) = &snap.loader {
        hash_field(&mut revision, loader.id.as_bytes());
        hash_field(&mut revision, loader.version.as_bytes());
    }
    for (dir, kind) in categories {
        for path in dir_entries(boundary, &dir)? {
            let Some(name) = path.file_name().and_then(|name| name.to_str()) else { continue };
            if name.starts_with('.') || (kind == "native-mod" && name.eq_ignore_ascii_case("levilamina")) { continue; }
            let Ok(key) = path.strip_prefix(boundary).map_err(|_| "unsafe_resource_path").and_then(portable_path) else { continue };
            let id = resource_id(&key);
            let resource = Resource { id, kind: kind.into(), name: name.into(), path: Some(key), files: Vec::new(), remote: None, license: None, issue: None };
            let mut builder = PackageScan { boundary, cached, fresh: &mut snap.digests };
            let package = builder.package(&path, kind);
            add_resource(&mut snap, &mut revision, boundary, resource, package, receipts.get(&path))?;
            if snap.resources.len() > INVENTORY_LIMIT { return Err(inventory_limit()); }
        }
    }
    scan_tree(boundary, cached, skip_protected_dirs, &mut snap, &mut revision)?;
    snap.revision = format!("{:x}", revision.finalize());
    Ok(snap)
}

type PackageResult = Result<(Option<String>, PackageFiles, Option<String>), &'static str>;

fn publish_remote_kind(kind: &str) -> bool {
    matches!(kind, "resource-pack" | "behavior-pack" | "native-mod" | "shader-pack")
}

fn add_resource(
    snap: &mut Snapshot, revision: &mut Sha256, boundary: &Path,
    mut resource: Resource, package: PackageResult, receipt: Option<&SourceReceipt>,
) -> Result<(), NativeError> {
    match package {
        Ok((name, files, license)) => {
            resource.name = name.unwrap_or(resource.name);
            let tree = tree_digest(files.iter().map(|(path, _, d)| (path.as_str(), d.sha256.as_str())));
            hash_field(revision, tree.as_bytes());
            resource.license = license;
            if publish_remote_kind(&resource.kind) {
                resource.remote = receipt
                    .filter(|receipt| receipt.tree_sha256 == tree)
                    .and_then(|receipt| receipt.remote.clone());
            }
            if resource.remote.is_none() {
                for (relative, file_path, digest) in files {
                    let eligible = file_path.strip_prefix(boundary).ok()
                        .and_then(|path| portable_path(path).ok())
                        .is_some_and(|path| bepack_override_path_allowed(&path));
                    if eligible {
                        resource.files.push(record_source_file(boundary, &mut snap.files, relative, file_path, digest));
                    }
                }
                if resource.files.is_empty() {
                    resource.issue = Some("resource_no_publishable_files".into());
                }
            }
        }
        Err(code) => resource.issue = Some(code.into()),
    }
    let mut bytes = serde_json::to_vec(&resource).map_err(|_| scan_error())?.len();
    if bytes >= RESOURCE_FRAME {
        for file in resource.files.drain(..) { snap.files.remove(&file.handle); }
        resource.issue = Some("resource_inventory_limit".into());
        bytes = serde_json::to_vec(&resource).map_err(|_| scan_error())?.len();
    }
    for field in [&resource.id, &resource.kind, &resource.name] { hash_field(revision, field.as_bytes()); }
    for field in [&resource.license, &resource.issue].into_iter().flatten() { hash_field(revision, field.as_bytes()); }
    if let Some(remote) = &resource.remote {
        hash_field(revision, remote.url.as_bytes());
        hash_field(revision, remote.sha256.as_bytes());
    }
    snap.resources.push((bytes, resource));
    Ok(())
}

fn check_publish_deadline(deadline: Instant) -> Result<(), NativeError> {
    if Instant::now() >= deadline { return Err(publish_timeout()); }
    Ok(())
}

fn validate_publish_selections(selections: &[SnapshotSelection]) -> Result<(), NativeError> {
    if selections.len() > INVENTORY_LIMIT { return Err(inventory_limit()); }
    for selection in selections {
        if !portable_tree_path(&selection.path) { return Err(arguments()); }
        match selection.kind.as_str() {
            "override" => {
                if selection.id.is_some() || selection.path.split('/').count() > TREE_DEPTH_LIMIT {
                    return Err(arguments());
                }
            }
            "resource-pack" | "behavior-pack" | "world" | "world-template" | "native-mod" | "shader-pack" | "skin-pack" => {
                if selection.id.as_ref().is_some_and(|id| *id != resource_id(&selection.path)) {
                    return Err(arguments());
                }
            }
            _ => return Err(arguments()),
        }
    }
    Ok(())
}

fn publish_path(boundary: &Path, relative: &str) -> PathBuf {
    // Append individual segments so a Windows verbatim root retains native separators.
    let mut path = boundary.to_path_buf();
    path.extend(relative.split('/'));
    path
}

struct PublishPackage {
    name: Option<String>,
    license: Option<String>,
    files: Vec<(String, PathBuf)>,
}

fn prepare_publish_package(boundary: &Path, path: &Path, kind: &str, deadline: Instant) -> Result<PublishPackage, &'static str> {
    checked_metadata(boundary, path).map_err(|_| "unsafe_resource_path")?;
    if path.canonicalize().ok().as_deref() != Some(path) { return Err("unsafe_resource_path"); }
    let (name, license, archive) = package_layout(boundary, path, kind)?;
    let mut files = Vec::new();
    if let Some((relative, _)) = archive {
        files.push((relative, path.to_path_buf()));
    } else {
        PackageWalk {
            boundary, root: path, publishable_only: matches!(kind, "world" | "world-template"),
            exclude_shaders: kind == "native-mod", deadline: Some(deadline),
        }.walk(path, 0, &mut |relative, path, _| {
            if files.len() >= FILE_LIMIT { return Err("resource_inventory_limit"); }
            files.push((relative, path));
            Ok(())
        })?;
    }
    files.sort_unstable_by(|a, b| a.0.cmp(&b.0));
    let mut names = HashSet::new();
    if files.iter().any(|(path, _)| !names.insert(path.to_lowercase())) {
        return Err("unsafe_resource_path");
    }
    Ok(PublishPackage { name, license, files })
}

fn selected_override_paths(boundary: &Path, candidates: &mut Vec<(String, PathBuf)>, deadline: Instant) -> Result<(), NativeError> {
    // Check the exact spelling and portable case-fold uniqueness at each selected
    // ancestor. Only their parent directories are opened, and only names are read.
    let mut parents: HashMap<&Path, HashMap<String, Option<String>>> = HashMap::new();
    for (_, path) in candidates.iter() {
        for part in path.ancestors().take_while(|part| *part != boundary) {
            let name = part.file_name().unwrap().to_str().unwrap();
            parents.entry(part.parent().unwrap()).or_default().entry(name.to_lowercase()).or_default();
        }
    }
    for (parent, wanted) in &mut parents {
        check_publish_deadline(deadline)?;
        let Ok(siblings) = tree_directory(boundary, parent) else { continue; };
        for entry in siblings {
            check_publish_deadline(deadline)?;
            let Ok(entry) = entry else { wanted.clear(); break; };
            let name = entry.file_name();
            let Some(name) = name.to_str() else { continue; };
            if let Some(actual) = wanted.get_mut(&name.to_lowercase()) {
                match actual {
                    Some(previous) => previous.clear(), // More than one spelling matches.
                    None => *actual = Some(name.to_owned()),
                }
            }
        }
    }
    let allowed: Vec<_> = candidates.iter().map(|(_, path)| {
        path.ancestors().take_while(|part| *part != boundary).all(|part| {
            let name = part.file_name().unwrap().to_str().unwrap();
            parents[part.parent().unwrap()].get(&name.to_lowercase())
                .and_then(Option::as_deref) == Some(name)
        })
    }).collect();
    drop(parents);
    let mut allowed = allowed.into_iter();
    candidates.retain(|_| allowed.next().unwrap_or(false));
    Ok(())
}

fn parallel_publish_map<T: Sync, U: Send>(
    items: &[T], deadline: Instant, map: impl Fn(&T) -> U + Sync,
) -> Result<Vec<U>, NativeError> {
    check_publish_deadline(deadline)?;
    if items.is_empty() { return Ok(Vec::new()); }
    let workers = std::thread::available_parallelism().map_or(2, |cpus| cpus.get())
        .clamp(2, PUBLISH_WORKERS).min(items.len());
    let next = AtomicUsize::new(0);
    let work = || {
        let mut completed = Vec::new();
        while Instant::now() < deadline {
            let index = next.fetch_add(1, Ordering::Relaxed);
            let Some(item) = items.get(index) else { break; };
            completed.push((index, map(item)));
        }
        completed
    };
    let mut results = std::thread::scope(|scope| {
        let mut threads = Vec::new();
        for _ in 1..workers {
            threads.push(std::thread::Builder::new().name("instance-publish".into())
                .spawn_scoped(scope, &work).map_err(|_| scan_error())?);
        }
        let mut results = work();
        for thread in threads { results.extend(thread.join().map_err(|_| scan_error())?); }
        Ok::<_, NativeError>(results)
    })?;
    check_publish_deadline(deadline)?;
    if results.len() != items.len() { return Err(publish_timeout()); }
    results.sort_unstable_by_key(|(index, _)| *index);
    Ok(results.into_iter().map(|(_, result)| result).collect())
}

fn build_publish_snapshot(
    instance: ManagedInstance, mut selections: Vec<SnapshotSelection>, receipts: &HashMap<PathBuf, SourceReceipt>,
    cached: &HashMap<PathBuf, FileDigest>, deadline: Instant,
) -> Result<Snapshot, NativeError> {
    check_publish_deadline(deadline)?;
    let boundary = &instance.dir;
    let mut snap = Snapshot {
        instance: instance.info.id, revision: String::new(), resources: Vec::new(), overrides: Vec::new(),
        include_tree: false, preview: false, entries: Vec::new(), protected_dirs: Vec::new(), tree_truncated: false,
        loader: installed_loader(boundary), files: HashMap::new(), digests: HashMap::new(), cursor_prefix: Uuid::new_v4().to_string(),
    };
    let mut revision = Sha256::new();
    hash_field(&mut revision, b"publish_snapshot");
    hash_field(&mut revision, instance.info.game_version.as_bytes());
    hash_field(&mut revision, instance.info.platform.as_bytes());
    if let Some(loader) = &snap.loader {
        hash_field(&mut revision, loader.id.as_bytes());
        hash_field(&mut revision, loader.version.as_bytes());
    }

    selections.sort_unstable_by(|a, b| (&a.path, &a.kind).cmp(&(&b.path, &b.kind)));
    selections.dedup_by(|a, b| a.path == b.path && a.kind == b.kind);
    let roots = selections.iter().any(|selection| selection.kind != "override")
        .then(|| isolate::content_roots_existing(boundary, &instance.meta));
    let mut resources = Vec::new();
    let mut overrides = Vec::new();
    let mut file_paths = HashSet::new();
    let mut override_budget = OVERRIDE_HASH_LIMIT;
    for selection in selections {
        check_publish_deadline(deadline)?;
        let path = publish_path(boundary, &selection.path);
        hash_field(&mut revision, selection.path.as_bytes());
        hash_field(&mut revision, selection.kind.as_bytes());
        if selection.kind == "override" {
            if !bepack_override_path_allowed(&selection.path) { continue; }
            let Ok(meta) = checked_metadata(boundary, &path) else { continue; };
            if !meta.is_file() || meta.len() > OVERRIDE_FILE_SIZE_LIMIT { continue; }
            override_budget = override_budget.checked_sub(meta.len()).ok_or_else(inventory_limit)?;
            overrides.push((selection.path, path));
            continue;
        }
        let Some(kind) = roots.as_ref().and_then(|roots| {
            // The full inventory also recognizes the shared worlds directory on GDK.
            if roots.worlds.is_none() && path.parent() == Some(roots.com_mojang.join(isolate::WORLDS_DIR).as_path()) {
                Some("world")
            } else {
                preview_category(boundary, roots, &path).map(|(_, kind)| kind)
            }
        }) else { continue; };
        let Some(name) = path.file_name().and_then(|name| name.to_str()) else { continue; };
        if kind != selection.kind || name.starts_with('.') || kind == "native-mod" && name.eq_ignore_ascii_case("levilamina") {
            continue;
        }
        let package = prepare_publish_package(boundary, &path, kind, deadline);
        if let Ok(package) = &package {
            for (_, file) in &package.files {
                file_paths.insert(file.clone());
                if file_paths.len() > FILE_LIMIT { return Err(inventory_limit()); }
            }
        }
        let resource = Resource {
            id: resource_id(&selection.path), name: name.into(), kind: selection.kind, path: Some(selection.path),
            files: Vec::new(), remote: None, license: None, issue: None,
        };
        resources.push((resource, path, package));
    }
    selected_override_paths(boundary, &mut overrides, deadline)?;
    for (_, path) in &overrides { file_paths.insert(path.clone()); }
    if file_paths.len() > FILE_LIMIT { return Err(inventory_limit()); }

    let file_paths: Vec<_> = file_paths.into_iter().collect();
    let scanned = parallel_publish_map(&file_paths, deadline, |path| hash_file_cached(boundary, path, Some(deadline), cached))?;
    let digests: HashMap<_, _> = file_paths.into_iter().zip(scanned).collect();
    for (resource, path, package) in resources {
        check_publish_deadline(deadline)?;
        let package = package.and_then(|package| {
            let files = package.files.into_iter().map(|(relative, path)| {
                let digest = digests.get(&path).and_then(|digest| digest.as_ref().ok())
                    .ok_or("resource_unreadable")?;
                Ok((relative, path, digest.clone()))
            }).collect::<Result<PackageFiles, &'static str>>()?;
            Ok((package.name, files, package.license))
        });
        add_resource(&mut snap, &mut revision, boundary, resource, package, receipts.get(&path))?;
    }
    let mut override_budget = OVERRIDE_HASH_LIMIT;
    for (relative, path) in overrides {
        check_publish_deadline(deadline)?;
        let Some(digest) = digests.get(&path).and_then(|digest| digest.as_ref().ok()) else { continue; };
        if digest.stamp.len > OVERRIDE_FILE_SIZE_LIMIT { continue; }
        override_budget = override_budget.checked_sub(digest.stamp.len).ok_or_else(inventory_limit)?;
        hash_field(&mut revision, relative.as_bytes());
        hash_field(&mut revision, digest.sha256.as_bytes());
        let file = record_source_file(boundary, &mut snap.files, relative, path, digest.clone());
        let size = serde_json::to_vec(&file).map_err(|_| scan_error())?.len();
        snap.overrides.push((size, file));
    }
    check_publish_deadline(deadline)?;
    snap.revision = format!("{:x}", revision.finalize());
    Ok(snap)
}

fn scan_tree(
    boundary: &Path, cached: Option<&HashMap<PathBuf, FileDigest>>, skip_protected_dirs: &HashSet<&str>,
    snapshot: &mut Snapshot, revision: &mut Sha256,
) -> Result<(), NativeError> {
    let TreeInventory { mut entries, omitted, truncated } =
        collect_tree(boundary, TREE_ENTRY_LIMIT, TREE_BYTES_LIMIT, skip_protected_dirs)?;
    let mut seen = HashSet::new();
    let mut ambiguous = HashSet::new();
    for (_, entry) in &entries {
        let key = entry.path.to_lowercase();
        if !seen.insert(key.clone()) { ambiguous.insert(key); }
    }
    let protected_dirs = if snapshot.include_tree { prune_tree(&mut entries, omitted) } else { Vec::new() };
    entries.sort_unstable_by(|a, b| a.1.path.cmp(&b.1.path));
    let mut hash_budget = OVERRIDE_HASH_LIMIT;
    for (bytes, entry) in &mut entries {
        if !entry.directory && entry.issue.is_none() {
            let collision = entry.path.match_indices('/').map(|(i, _)| &entry.path[..i])
                .chain(std::iter::once(entry.path.as_str()))
                .any(|path| ambiguous.contains(&path.to_lowercase()));
            if collision {
                entry.issue = Some("unsafe_resource_path".into());
            } else {
                match override_digest(boundary, &entry.path, cached, &mut snapshot.digests, &mut hash_budget) {
                    Ok((path, digest)) => {
                        hash_field(revision, entry.path.as_bytes());
                        hash_field(revision, digest.sha256.as_bytes());
                        let file = record_source_file(boundary, &mut snapshot.files, entry.path.clone(), path, digest);
                        let size = serde_json::to_vec(&file).map_err(|_| scan_error())?.len();
                        snapshot.overrides.push((size, file));
                    }
                    Err(issue) => entry.issue = Some(issue.into()),
                }
            }
            if entry.issue.is_some() { *bytes = serde_json::to_vec(&entry).map_err(|_| scan_error())?.len(); }
        }
    }
    if snapshot.include_tree {
        for (_, entry) in &entries {
            hash_field(revision, entry.path.as_bytes());
            hash_field(revision, &[u8::from(entry.directory)]);
            hash_field(revision, entry.issue.as_deref().unwrap_or_default().as_bytes());
        }
        hash_field(revision, &[u8::from(truncated)]);
        hash_field(revision, b"protected_dirs");
        for dir in protected_dirs {
            hash_field(revision, dir.as_bytes());
            snapshot.protected_dirs.push((serde_json::to_vec(&dir).map_err(|_| scan_error())?.len(), dir));
        }
        snapshot.entries = entries;
        snapshot.tree_truncated = truncated;
    } else if truncated {
        // Older clients have no coverage field, so an incomplete override inventory is an error.
        return Err(inventory_limit());
    }
    Ok(())
}

fn override_digest(
    boundary: &Path, relative: &str, cached: Option<&HashMap<PathBuf, FileDigest>>,
    fresh: &mut HashMap<PathBuf, FileDigest>, hash_budget: &mut u64,
) -> Result<(PathBuf, FileDigest), &'static str> {
    let path = boundary.join(relative);
    let metadata = checked_metadata(boundary, &path).map_err(|_| "override_unavailable")?;
    if !metadata.is_file() { return Err("unsafe_resource_path"); }
    if metadata.len() > OVERRIDE_FILE_SIZE_LIMIT { return Err("override_file_limit"); }
    if !fresh.contains_key(&path) {
        *hash_budget = hash_budget.checked_sub(metadata.len()).ok_or("instance_tree_limit")?;
    }
    let mut scanner = PackageScan { boundary, cached, fresh };
    let digest = scanner.digest(&path, &metadata).map_err(|issue| {
        if issue == "resource_inventory_limit" { "instance_tree_limit" } else { "override_unavailable" }
    })?;
    Ok((path, digest))
}

struct TreeInventory {
    entries: Vec<(usize, TreeEntry)>,
    omitted: Vec<std::ops::Range<usize>>,
    truncated: bool,
}

struct TreeDirectory {
    prefix: String,
    children: std::iter::Peekable<fs::ReadDir>,
    row: usize,
    has_protected_file: bool,
    incomplete_or_other: bool,
}

impl TreeDirectory {
    fn new(prefix: String, children: std::iter::Peekable<fs::ReadDir>, row: usize) -> Self {
        Self { prefix, children, row, has_protected_file: false, incomplete_or_other: false }
    }
}

fn collect_tree(
    boundary: &Path, entry_limit: usize, bytes_limit: usize, skip_protected_dirs: &HashSet<&str>,
) -> Result<TreeInventory, NativeError> {
    let mut tree = TreeInventory { entries: Vec::new(), omitted: Vec::new(), truncated: false };
    let root = match tree_directory(boundary, boundary) {
        Ok(root) => root,
        Err(_) => { tree.truncated = true; return Ok(tree); }
    };
    let mut stack = vec![TreeDirectory::new(String::new(), root.peekable(), 0)];
    let mut visited = 0;
    let mut bytes_total = 0;
    while !stack.is_empty() {
        let depth = stack.len();
        let frame = stack.last_mut().unwrap();
        let Some(child) = frame.children.next() else {
            let done = stack.pop().unwrap();
            if let Some(parent) = stack.last_mut() {
                if done.has_protected_file && !done.incomplete_or_other && portable_tree_path(&done.prefix) {
                    tree.omitted.push(done.row..tree.entries.len());
                }
                parent.has_protected_file |= done.has_protected_file;
                parent.incomplete_or_other |= done.incomplete_or_other;
            }
            continue;
        };
        if visited == entry_limit { tree.truncated = true; break; }
        visited += 1;
        let Ok(child) = child else {
            tree.truncated = true;
            frame.incomplete_or_other = true;
            continue;
        };
        let name = child.file_name();
        let Some(name) = name.to_str() else {
            tree.truncated = true;
            frame.incomplete_or_other = true;
            continue;
        };
        let path = child.path();
        let relative = if frame.prefix.is_empty() { name.to_owned() } else { format!("{}/{name}", frame.prefix) };
        let mut directory = false;
        let mut descend = None;
        let mut skip = false;
        let issue = match fs::symlink_metadata(&path) {
            Ok(meta) if linked(&meta) => Some("unsafe_resource_path"),
            Ok(meta) if meta.is_dir() => {
                directory = true;
                if depth >= TREE_DEPTH_LIMIT {
                    tree.truncated = true;
                    Some("instance_tree_limit")
                } else {
                    match tree_directory(boundary, &path) {
                        Ok(children) => {
                            let mut children = children.peekable();
                            if skip_protected_dirs.contains(relative.as_str()) && matches!(children.peek(), Some(Ok(_))) {
                                skip = true;
                            } else {
                                descend = Some(children);
                            }
                            None
                        }
                        Err(_) => { tree.truncated = true; Some("instance_tree_unreadable") }
                    }
                }
            }
            Ok(meta) if meta.is_file() => {
                if !portable_tree_path(&relative) { Some("unsafe_resource_path") }
                else if bepack_override_path_allowed(&relative) { None }
                else { Some("override_not_allowed") }
            }
            Ok(_) => Some("unsafe_resource_path"),
            Err(_) => { tree.truncated = true; Some("instance_tree_unreadable") }
        };
        match (directory, issue, skip) {
            (false, Some("override_not_allowed"), _) => frame.has_protected_file = true,
            (true, None, false) => {},
            _ => frame.incomplete_or_other = true,
        }
        let entry = TreeEntry { path: relative, directory, issue: issue.map(str::to_owned) };
        let bytes = serde_json::to_vec(&entry).map_err(|_| scan_error())?.len();
        if bytes + 1 > RESOURCE_FRAME || bytes_total + bytes + 1 > bytes_limit {
            tree.truncated = true;
            break;
        }
        bytes_total += bytes + 1;
        let row = tree.entries.len();
        if let Some(children) = descend {
            let mut child = TreeDirectory::new(entry.path.clone(), children, row);
            child.incomplete_or_other = !portable_tree_path(&entry.path);
            stack.push(child);
        }
        if skip { tree.omitted.push(row..row + 1); }
        tree.entries.push((bytes, entry));
    }
    Ok(tree)
}

fn prune_tree(entries: &mut Vec<(usize, TreeEntry)>, mut omitted: Vec<std::ops::Range<usize>>) -> Vec<String> {
    // Parent ranges contain their descendants. Emit only the outermost root of each range.
    omitted.sort_unstable_by_key(|range| range.start);
    let mut omitted = omitted.into_iter().peekable();
    let mut row = 0;
    let mut hidden_until = 0;
    let mut protected_dirs = Vec::new();
    entries.retain(|(_, entry)| {
        if row >= hidden_until && omitted.peek().is_some_and(|range| range.start == row) {
            hidden_until = omitted.next().unwrap().end;
            protected_dirs.push(entry.path.clone());
        }
        while omitted.peek().is_some_and(|range| range.start < hidden_until) { omitted.next(); }
        row += 1;
        row > hidden_until
    });
    protected_dirs.sort_unstable();
    protected_dirs
}

fn tree_directory(boundary: &Path, dir: &Path) -> io::Result<fs::ReadDir> {
    if !checked_metadata(boundary, dir)?.is_dir() { return Err(unsafe_path()); }
    let children = fs::read_dir(dir)?;
    if dir.canonicalize()? != dir { return Err(unsafe_path()); }
    Ok(children)
}

fn record_source_file(
    boundary: &Path, records: &mut HashMap<String, FileRecord>,
    relative: String, path: PathBuf, digest: FileDigest,
) -> SourceFile {
    let handle = Uuid::new_v4().to_string();
    let file = SourceFile { path: relative, handle: handle.clone(), size: digest.stamp.len, sha256: digest.sha256.clone() };
    records.insert(handle, FileRecord { boundary: boundary.to_path_buf(), path, digest });
    file
}

fn installed_loader(boundary: &Path) -> Option<Loader> {
    for root in [boundary.join("mods/LeviLamina"), boundary.join("mods/levilamina")] {
        if let Some(manifest) = read_json(boundary, &root.join("manifest.json")) {
            if let (Some("LeviLamina" | "levilamina"), Some(entry), Some(version)) = (
                manifest.get("name").and_then(Value::as_str),
                manifest.get("entry").and_then(Value::as_str),
                manifest.get("version").and_then(Value::as_str),
            ) {
                if portable_segment(entry) && open_scoped(boundary, &root.join(entry)).is_ok()
                    && version.len() <= 64 && semver::Version::parse(version.trim_start_matches('v')).is_ok() {
                    return Some(Loader { id: "levilamina".into(), version: version.trim_start_matches('v').into() });
                }
            }
        }
    }
    let state = read_lip_state(boundary)?;
    lip_loader(&state, |package| package.files.iter().any(|relative| {
        checked_metadata(boundary, &boundary.join(relative)).is_ok_and(|meta| meta.is_file())
    }))
}

fn read_lip_state(boundary: &Path) -> Option<crate::services::lip_engine::State> {
    let raw = limited_read(boundary, &boundary.join(".lip/state.json"), 8 * 1024 * 1024).ok()?;
    let state: crate::services::lip_engine::State = serde_json::from_slice(&raw).ok()?;
    state.validate().ok()?;
    Some(state)
}

fn lip_loader(state: &crate::services::lip_engine::State, installed: impl Fn(&crate::services::lip_engine::InstalledPackage) -> bool) -> Option<Loader> {
    let mut loaders = state.packages.iter().filter(|package| {
        package.manifest.id.eq_ignore_ascii_case("github.com/liteldev/levilamina")
            || package.manifest.id.eq_ignore_ascii_case("liteldev/levilamina")
    }).filter(|package| installed(package));
    let version = loaders.next()?.manifest.version.to_string();
    if loaders.any(|package| package.manifest.version.to_string() != version) { return None; }
    Some(Loader { id: "levilamina".into(), version })
}

struct PackageScan<'a> {
    boundary: &'a Path,
    cached: Option<&'a HashMap<PathBuf, FileDigest>>,
    fresh: &'a mut HashMap<PathBuf, FileDigest>,
}

type PackageFiles = Vec<(String, PathBuf, FileDigest)>;

impl PackageScan<'_> {
    fn package(&mut self, path: &Path, kind: &str) -> PackageResult {
        let (display_name, license, archive) = package_layout(self.boundary, path, kind)?;
        if let Some((relative, meta)) = archive {
            let digest = self.digest(path, &meta)?;
            return Ok((None, vec![(relative, path.to_path_buf(), digest)], None));
        }
        let mut files = Vec::new();
        self.walk(path, path, 0, matches!(kind, "world" | "world-template"), &mut files)?;
        files.sort_unstable_by(|a, b| a.0.cmp(&b.0));
        let mut names = HashSet::new();
        if files.iter().any(|(relative, _, _)| !names.insert(relative.to_lowercase())) {
            return Err("unsafe_resource_path");
        }
        if kind == "native-mod" { files.retain(|(path, _, _)| !path.starts_with("shaderpacks/")); }
        Ok((display_name, files, license))
    }

    fn digest(&mut self, path: &Path, metadata: &Metadata) -> Result<FileDigest, &'static str> {
        if let Some(digest) = self.fresh.get(path) { return Ok(digest.clone()); }
        if self.fresh.len() >= FILE_LIMIT { return Err("resource_inventory_limit"); }
        let stamp = Stamp::new(metadata);
        let cached = self.cached.and_then(|cache| cache.get(path)).filter(|d| d.stamp == stamp);
        let digest = match cached {
            Some(digest) => {
                // Revalidate link count and the resolved path even when contents are cached.
                open_scoped(self.boundary, path).map_err(|_| "unsafe_resource_path")?;
                digest.clone()
            }
            None => hash_file(self.boundary, path).map_err(|_| "resource_unreadable")?,
        };
        self.fresh.insert(path.to_path_buf(), digest.clone());
        Ok(digest)
    }

    fn walk(&mut self, root: &Path, dir: &Path, depth: usize, publishable_only: bool, files: &mut PackageFiles) -> Result<(), &'static str> {
        PackageWalk { boundary: self.boundary, root, publishable_only, exclude_shaders: false, deadline: None }
            .walk(dir, depth, &mut |relative, path, metadata| {
                let digest = self.digest(&path, &metadata)?;
                files.push((relative, path, digest));
                Ok(())
            })
    }
}

type PackageLayout = (Option<String>, Option<String>, Option<(String, Metadata)>);

fn package_layout(boundary: &Path, path: &Path, kind: &str) -> Result<PackageLayout, &'static str> {
    let meta = checked_metadata(boundary, path).map_err(|_| "unsafe_resource_path")?;
    if kind == "shader-pack" && meta.is_file() {
        let relative = portable_path(Path::new(path.file_name().ok_or("unsafe_resource_path")?))?;
        if !relative.to_ascii_lowercase().ends_with(".zip") { return Err("unsupported_archive_layout"); }
        return Ok((None, None, Some((relative, meta))));
    }
    if !meta.is_dir() { return Err("unsupported_archive_layout"); }
    let (display_name, license) = match kind {
        "resource-pack" | "behavior-pack" => {
            let manifest = parse_manifest(boundary, path, kind)?;
            let name = manifest.pointer("/header/name").and_then(Value::as_str).and_then(display_name);
            let license = recognized_license(boundary, path, &manifest);
            (name, license)
        }
        "world" | "world-template" => {
            open_scoped(boundary, &path.join("level.dat")).map_err(|_| "invalid_world")?;
            let name = if kind == "world-template" {
                let manifest = read_json(boundary, &path.join("manifest.json")).ok_or("invalid_pack_manifest")?;
                if !manifest.get("modules").and_then(Value::as_array).into_iter().flatten()
                    .any(|module| module.get("type").and_then(Value::as_str) == Some("world_template")) {
                    return Err("invalid_pack_manifest");
                }
                manifest.pointer("/header/name").and_then(Value::as_str).and_then(display_name)
            } else {
                limited_read(boundary, &path.join("levelname.txt"), 4096).ok()
                    .and_then(|bytes| String::from_utf8(bytes).ok()).and_then(|name| display_name(&name))
            };
            (name, None)
        }
        "native-mod" => {
            let manifest = ["manifest.json", "manifest.json.close", "pack_manifest.json"]
                .into_iter().find_map(|name| read_json(boundary, &path.join(name))).ok_or("invalid_native_mod")?;
            (manifest.get("name").and_then(Value::as_str).and_then(display_name), None)
        }
        _ => return Err("unsupported_resource_kind"),
    };
    Ok((display_name, license, None))
}

struct PackageWalk<'a> {
    boundary: &'a Path,
    root: &'a Path,
    publishable_only: bool,
    exclude_shaders: bool,
    deadline: Option<Instant>,
}

impl PackageWalk<'_> {
    fn walk(
        &self, dir: &Path, depth: usize,
        visit: &mut impl FnMut(String, PathBuf, Metadata) -> Result<(), &'static str>,
    ) -> Result<(), &'static str> {
        if depth >= 32 { return Err("resource_inventory_limit"); }
        for path in dir_entries(self.boundary, dir).map_err(|_| "resource_unreadable")? {
            if self.deadline.is_some_and(|deadline| Instant::now() >= deadline) { return Err("timeout"); }
            if self.publishable_only {
                let target = portable_path(path.strip_prefix(self.boundary).map_err(|_| "unsafe_resource_path")?)?;
                if !bepack_override_path_allowed(&target) { continue; }
            }
            let metadata = checked_metadata(self.boundary, &path).map_err(|_| "unsafe_resource_path")?;
            if metadata.is_dir() {
                if self.exclude_shaders && depth == 0 && path.file_name() == Some(std::ffi::OsStr::new("shaderpacks")) {
                    continue;
                }
                self.walk(&path, depth + 1, visit)?;
            } else if metadata.is_file() {
                let relative = portable_path(path.strip_prefix(self.root).map_err(|_| "unsafe_resource_path")?)?;
                visit(relative, path, metadata)?;
            } else { return Err("unsafe_resource_path"); }
        }
        Ok(())
    }
}

fn display_name(name: &str) -> Option<String> {
    let name = name.trim();
    (!name.is_empty() && name.len() <= 512).then(|| name.to_owned())
}

fn read_json(boundary: &Path, path: &Path) -> Option<Value> {
    let raw = limited_read(boundary, path, 1024 * 1024).ok()?;
    serde_json::from_slice(raw.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(&raw)).ok()
}

fn parse_manifest(boundary: &Path, pack: &Path, kind: &str) -> Result<Value, &'static str> {
    let raw = limited_read(boundary, &pack.join("manifest.json"), 1024 * 1024).map_err(|_| "invalid_pack_manifest")?;
    let manifest: Value = serde_json::from_slice(raw.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(&raw)).map_err(|_| "invalid_pack_manifest")?;
    let header_id = manifest.pointer("/header/uuid").and_then(Value::as_str);
    let mut resource = false;
    let mut behavior = false;
    for entry in manifest.get("modules").and_then(Value::as_array).into_iter().flatten() {
        match entry.get("type").and_then(Value::as_str) {
            Some("resources") => resource = true,
            Some("data" | "script") => behavior = true,
            _ => (),
        }
    }
    if header_id.is_none_or(|id| Uuid::parse_str(id).is_err()) || !matches!((kind, resource, behavior), ("resource-pack", true, false) | ("behavior-pack", false, true)) {
        return Err("invalid_pack_manifest");
    }
    Ok(manifest)
}

fn recognized_license(boundary: &Path, pack: &Path, manifest: &Value) -> Option<String> {
    let declared = manifest.get("license").or_else(|| manifest.pointer("/metadata/license"))?.as_str()?;
    // Preserve the accompanying grant and attribution files in the bundle. Require
    // a matching license grant, not merely the presence of a file named LICENSE.
    let text = ["LICENSE", "LICENSE.txt", "LICENSE.md", "COPYING"].iter().find_map(|name| {
        let bytes = limited_read(boundary, &pack.join(name), 128 * 1024).ok()?;
        Some(String::from_utf8(bytes).ok()?.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase())
    })?;
    let allowed = match declared {
        "MIT" => text.contains("permission is hereby granted, free of charge, to any person obtaining a copy")
            && text.contains("to use, copy, modify, merge, publish, distribute, sublicense, and/or sell")
            && text.contains("the above copyright notice and this permission notice shall be included"),
        "Apache-2.0" => text.contains("apache license version 2.0, january 2004")
            && text.contains("grant of copyright license") && text.contains("redistribution"),
        _ => false,
    };
    allowed.then(|| declared.to_owned())
}

fn dir_entries(boundary: &Path, dir: &Path) -> Result<Vec<PathBuf>, NativeError> {
    match checked_metadata(boundary, dir) {
        Ok(meta) if meta.is_dir() => (),
        Ok(_) => return Ok(Vec::new()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) if e.kind() == io::ErrorKind::InvalidData => return Ok(Vec::new()),
        Err(_) => return Err(scan_error()),
    }
    let mut paths = Vec::new();
    for entry in fs::read_dir(dir).map_err(|_| scan_error())? {
        paths.push(entry.map_err(|_| scan_error())?.path());
        if paths.len() > FILE_LIMIT { return Err(inventory_limit()); }
    }
    paths.sort_unstable();
    Ok(paths)
}

fn portable_path(path: &Path) -> Result<String, &'static str> {
    let mut names = Vec::new();
    for part in path.components() {
        let Component::Normal(name) = part else { return Err("unsafe_resource_path") };
        let name = name.to_str().ok_or("unsafe_resource_path")?;
        if !portable_segment(name) { return Err("unsafe_resource_path"); }
        names.push(name);
    }
    let relative = names.join("/");
    if relative.is_empty() || relative.len() > 1024 { return Err("unsafe_resource_path"); }
    Ok(relative)
}

fn checked_metadata(boundary: &Path, path: &Path) -> io::Result<Metadata> {
    let relative = path.strip_prefix(boundary).map_err(|_| unsafe_path())?;
    let mut current = boundary.to_owned();
    let mut meta = fs::symlink_metadata(&current)?;
    if !meta.is_dir() || linked(&meta) { return Err(unsafe_path()); }
    for part in relative.components() {
        let Component::Normal(name) = part else { return Err(unsafe_path()) };
        current.push(name);
        meta = fs::symlink_metadata(&current)?;
        if linked(&meta) { return Err(unsafe_path()); }
    }
    Ok(meta)
}

fn linked(meta: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        meta.file_attributes() & 0x400 != 0 // FILE_ATTRIBUTE_REPARSE_POINT
    }
    #[cfg(not(windows))]
    { meta.file_type().is_symlink() }
}

fn open_scoped(boundary: &Path, path: &Path) -> io::Result<File> {
    if !checked_metadata(boundary, path)?.is_file() { return Err(unsafe_path()); }
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(0x0020_0000); // FILE_FLAG_OPEN_REPARSE_POINT
    }
    let file = options.open(path)?;
    let meta = file.metadata()?;
    if !meta.is_file() || linked(&meta) { return Err(unsafe_path()); }
    verify_open_file(&file, path)?;
    Ok(file)
}

#[cfg(unix)]
fn verify_open_file(file: &File, path: &Path) -> io::Result<()> {
    use std::os::{fd::AsRawFd, unix::fs::MetadataExt};
    let actual = fs::read_link(format!("/proc/self/fd/{}", file.as_raw_fd()))?;
    if actual != path || file.metadata()?.nlink() != 1 { return Err(unsafe_path()); }
    Ok(())
}

#[cfg(windows)]
fn verify_open_file(file: &File, path: &Path) -> io::Result<()> {
    use std::os::windows::{ffi::OsStringExt, io::AsRawHandle};
    use windows::Win32::{Foundation::HANDLE, Storage::FileSystem::{GetFileInformationByHandle, GetFinalPathNameByHandleW, BY_HANDLE_FILE_INFORMATION, FILE_NAME_NORMALIZED}};
    let handle = HANDLE(file.as_raw_handle());
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    unsafe { GetFileInformationByHandle(handle, &mut info) }.map_err(|_| unsafe_path())?;
    if info.nNumberOfLinks != 1 { return Err(unsafe_path()); }
    let mut buffer = vec![0; 32768];
    let len = unsafe { GetFinalPathNameByHandleW(handle, &mut buffer, FILE_NAME_NORMALIZED) } as usize;
    if len == 0 || len >= buffer.len() { return Err(unsafe_path()); }
    let actual = PathBuf::from(std::ffi::OsString::from_wide(&buffer[..len]));
    if actual != path { return Err(unsafe_path()); }
    Ok(())
}

#[cfg(not(any(windows, unix)))]
fn verify_open_file(_: &File, _: &Path) -> io::Result<()> { Err(unsafe_path()) }

fn limited_read(boundary: &Path, path: &Path, maximum: u64) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    open_scoped(boundary, path)?.take(maximum + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > maximum { return Err(unsafe_path()); }
    Ok(bytes)
}

fn hash_file(boundary: &Path, path: &Path) -> io::Result<FileDigest> {
    hash_file_before(boundary, path, None)
}

/// 复用上次扫描的摘要：文件的时间戳与大小没变就不再读一遍。
///
/// 发布快照与全量扫描读的是同一批文件；没有这一步，选中资源会被完整重读一次，
/// 大包下就是几秒到几十秒的纯重复 I/O。
fn hash_file_cached(
    boundary: &Path, path: &Path, deadline: Option<Instant>, cached: &HashMap<PathBuf, FileDigest>,
) -> io::Result<FileDigest> {
    let file = open_scoped(boundary, path)?;
    let stamp = Stamp::new(&file.metadata()?);
    if let Some(hit) = cached.get(path).filter(|hit| hit.stamp == stamp && hit.sha256.len() == 64) {
        return Ok(hit.clone());
    }
    drop(file);
    hash_file_before(boundary, path, deadline)
}

fn hash_file_before(boundary: &Path, path: &Path, deadline: Option<Instant>) -> io::Result<FileDigest> {
    let mut file = open_scoped(boundary, path)?;
    let stamp = Stamp::new(&file.metadata()?);
    let mut digest = Sha256::new();
    let mut bounded = (&mut file).take(stamp.len);
    let count = if let Some(deadline) = deadline {
        let mut buffer = [0; 64 * 1024];
        let mut total = 0;
        while total < stamp.len {
            if Instant::now() >= deadline { return Err(io::ErrorKind::TimedOut.into()); }
            let count = bounded.read(&mut buffer)?;
            if count == 0 { break; }
            digest.update(&buffer[..count]);
            total += count as u64;
        }
        total
    } else {
        io::copy(&mut bounded, &mut digest)?
    };
    if count != stamp.len || Stamp::new(&file.metadata()?) != stamp { return Err(unsafe_path()); }
    Ok(FileDigest { stamp, sha256: format!("{:x}", digest.finalize()) })
}

fn hash_field(digest: &mut Sha256, field: &[u8]) {
    digest.update((field.len() as u64).to_le_bytes());
    digest.update(field);
}

fn tree_digest<'a>(files: impl IntoIterator<Item = (&'a str, &'a str)>) -> String {
    let mut digest = Sha256::new();
    for (path, sha256) in files {
        hash_field(&mut digest, path.as_bytes());
        hash_field(&mut digest, sha256.as_bytes());
    }
    format!("{:x}", digest.finalize())
}

pub(crate) fn installed_pack_digest(pack: &Path) -> Option<String> {
    if linked(&fs::symlink_metadata(pack).ok()?) { return None; }
    let pack = pack.canonicalize().ok()?;
    let mut files = Vec::new();
    if pack.is_file() { return installed_file_evidence(&pack).map(|(tree, _)| tree); }
    let mut fresh = HashMap::new();
    PackageScan { boundary: &pack, cached: None, fresh: &mut fresh }.walk(&pack, &pack, 0, false, &mut files).ok()?;
    files.sort_unstable_by(|a, b| a.0.cmp(&b.0));
    if pack.components().rev().take(2).last().is_some_and(|part| part.as_os_str() == "mods") {
        files.retain(|(path, _, _)| !path.starts_with("shaderpacks/"));
    }
    Some(tree_digest(files.iter().map(|(path, _, d)| (path.as_str(), d.sha256.as_str()))))
}

pub(crate) fn installed_file_evidence(path: &Path) -> Option<(String, String)> {
    if linked(&fs::symlink_metadata(path).ok()?) { return None; }
    let path = path.canonicalize().ok()?;
    let digest = hash_file(path.parent()?, &path).ok()?;
    let name = portable_path(Path::new(path.file_name()?)).ok()?;
    Some((tree_digest([(name.as_str(), digest.sha256.as_str())]), digest.sha256))
}

#[cfg(test)]
pub(crate) fn verified_archive(archive: &Path, expected: &str) -> Option<File> {
    snapshot_archive(archive, Some(expected)).map(|(file, _)| file)
}

pub(crate) fn snapshot_archive(archive: &Path, expected: Option<&str>) -> Option<(File, String)> {
    struct HashingWriter<'a> { file: &'a mut File, digest: &'a mut Sha256 }
    impl std::io::Write for HashingWriter<'_> {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            let size = self.file.write(bytes)?;
            self.digest.update(&bytes[..size]);
            Ok(size)
        }
        fn flush(&mut self) -> io::Result<()> { self.file.flush() }
    }
    if linked(&fs::symlink_metadata(archive).ok()?) { return None; }
    let path = archive.canonicalize().ok()?;
    let source = open_scoped(path.parent()?, &path).ok()?;
    let size = source.metadata().ok()?.len();
    if size > 2 * 1024 * 1024 * 1024 { return None; }
    let mut copy = tempfile::tempfile_in(path.parent()?).ok()?;
    let mut digest = Sha256::new();
    let count = io::copy(&mut source.take(size + 1), &mut HashingWriter { file: &mut copy, digest: &mut digest }).ok()?;
    let sha256 = format!("{:x}", digest.finalize());
    if count != size || expected.is_some_and(|expected| expected != sha256) { return None; }
    copy.rewind().ok()?;
    Some((copy, sha256))
}

fn decode<T: DeserializeOwned>(value: Value) -> Result<T, NativeError> { serde_json::from_value(value).map_err(|_| arguments()) }
fn encode(value: impl Serialize) -> Result<Value, NativeError> {
    let raw = serde_json::to_vec(&value).map_err(|_| scan_error())?;
    if raw.len() > RESOURCE_FRAME + 2048 { return Err(inventory_limit()); }
    serde_json::from_slice(&raw).map_err(|_| scan_error())
}
fn err(code: &'static str, message: &'static str) -> NativeError { NativeError::new(code, message) }
fn arguments() -> NativeError { err("invalid_arguments", "Invalid instance source arguments") }
fn stale() -> NativeError { err("source_stale", "The instance source changed. Scan it again.") }
fn scan_error() -> NativeError { err("instance_scan_failed", "The launcher could not read the instance inventory") }
fn publish_timeout() -> NativeError { err("timeout", "The selected instance snapshot exceeded its 3-second deadline") }
fn inventory_limit() -> NativeError { err("instance_inventory_limit", "The instance inventory exceeds the host limit") }
fn unsafe_path() -> io::Error { io::Error::new(io::ErrorKind::InvalidData, "Unsafe instance source path") }

#[cfg(test)]
mod tests {
    use super::*;

    fn publish_instance(boundary: &Path) -> ManagedInstance {
        ManagedInstance {
            info: Instance { id: "instance".into(), name: "instance".into(), game_version: "1.26".into(), platform: "windows".into() },
            dir: boundary.to_path_buf(), meta: VersionMeta::default(),
        }
    }

    fn selection(path: &str, kind: &str) -> SnapshotSelection {
        SnapshotSelection { path: path.into(), kind: kind.into(), id: None }
    }

    #[test]
    fn publish_snapshot_checks_only_selected_packages_and_overrides() {
        let temp = tempfile::tempdir().unwrap();
        let boundary = temp.path().canonicalize().unwrap();
        for dir in ["mods/First", "mods/Unselected", "mods/LeviLamina", "author"] {
            fs::create_dir_all(publish_path(&boundary, dir)).unwrap();
        }
        let first = publish_path(&boundary, "mods/First");
        fs::write(first.join("manifest.json"), br#"{"name":"First"}"#).unwrap();
        fs::write(first.join("payload.dll"), b"hello").unwrap();
        fs::write(publish_path(&boundary, "mods/LeviLamina/manifest.json"), br#"{"name":"LeviLamina","entry":"loader.dll","version":"v1.2.3"}"#).unwrap();
        fs::write(publish_path(&boundary, "mods/LeviLamina/loader.dll"), b"loader").unwrap();
        fs::write(publish_path(&boundary, "author/selected.txt"), b"selected").unwrap();
        fs::write(publish_path(&boundary, "author/unselected.txt"), b"unselected").unwrap();
        fs::write(publish_path(&boundary, "author/token.txt"), b"private").unwrap();
        fs::hard_link(publish_path(&boundary, "author/unselected.txt"), publish_path(&boundary, "author/linked.txt")).unwrap();
        let receipts = HashMap::from([(first.clone(), SourceReceipt {
            tree_sha256: installed_pack_digest(&first).unwrap(),
            remote: Some(RemoteSource { url: "https://example.org/immutable.zip".into(), sha256: "a".repeat(64) }),
        })]);
        let run = || {
            let selections = vec![
                selection("mods/First", "native-mod"), selection("mods/First", "world"),
                selection("mods/LeviLamina", "native-mod"), selection("author/selected.txt", "override"),
                selection("author/token.txt", "override"), selection("author/linked.txt", "override"),
                selection("author/SELECTED.txt", "override"), selection("author", "override"),
            ];
            validate_publish_selections(&selections).unwrap();
            build_publish_snapshot(publish_instance(&boundary), selections, &receipts, &HashMap::new(), Instant::now() + PUBLISH_TIMEOUT).unwrap()
        };
        let snapshot = run();
        assert_eq!(snapshot.revision, run().revision);
        let page: ScanResponse = decode(snapshot.page(0).unwrap()).unwrap();
        assert!(page.entries.is_empty() && page.protected_dirs.is_empty() && page.next_cursor.is_none());
        assert_eq!(page.loader.unwrap().version, "1.2.3");
        assert_eq!(page.resources.len(), 1);
        assert_eq!(page.resources[0].path.as_deref(), Some("mods/First"));
        assert!(page.resources[0].remote.is_some() && page.resources[0].files.is_empty());
        assert_eq!(page.overrides.len(), 1);
        assert_eq!(page.overrides[0].path, "author/selected.txt");
        let file = snapshot.files.get(&page.overrides[0].handle).unwrap();
        assert_eq!(STANDARD.decode(read_chunk(file, 0, 32).unwrap().bytes_base64).unwrap(), b"selected");
        assert_eq!(snapshot.files.len(), 1);

        fs::write(first.join("payload.dll"), b"changed payload").unwrap();
        let changed = run();
        assert_ne!(changed.revision, snapshot.revision);
        let changed: ScanResponse = decode(changed.page(0).unwrap()).unwrap();
        assert!(changed.resources[0].remote.is_none());
        assert_eq!(changed.resources[0].files.len(), 2);
    }

    #[test]
    fn publish_selection_rejects_unsafe_paths_and_id_mismatch() {
        for path in ["../outside", "/absolute", "mods/../a", "mods//a", "mods/AUX.txt", "mods/a/"] {
            assert_eq!(validate_publish_selections(&[selection(path, "native-mod")]).unwrap_err().code, "invalid_arguments");
        }
        let mut row = selection("mods/Example", "native-mod");
        row.id = Some(resource_id("mods/Other"));
        assert!(validate_publish_selections(&[row]).is_err());
    }

    #[test]
    fn publish_parallelism_uses_multiple_threads_and_checks_deadline() {
        let barrier = std::sync::Barrier::new(2);
        let values = parallel_publish_map(&[0, 1], Instant::now() + PUBLISH_TIMEOUT, |value| {
            let id = std::thread::current().id();
            barrier.wait();
            (*value, id)
        }).unwrap();
        assert_eq!([values[0].0, values[1].0], [0, 1]);
        assert_ne!(values[0].1, values[1].1);
        assert_eq!(parallel_publish_map(&[0], Instant::now(), |_| 0).unwrap_err().code, "timeout");
    }

    #[test]
    fn preview_reads_only_recorded_roots_and_never_grants_handles() {
        let temp = tempfile::tempdir().unwrap();
        let boundary = temp.path().canonicalize().unwrap();
        let first = boundary.join("mods/first");
        let second = boundary.join("mods/second");
        for path in [&first, &second, &boundary.join("mods/unrecorded")] {
            fs::create_dir_all(path).unwrap();
        }
        // Missing manifests and unreadable payloads do not get verified during preview.
        let instance = ManagedInstance {
            info: Instance { id: "instance".into(), name: "instance".into(), game_version: "1.26".into(), platform: "windows".into() },
            dir: boundary.clone(), meta: VersionMeta::default(),
        };
        let snapshot = preview_snapshot(instance, true, vec![
            (second, Some("Second display name".into())),
            (first.clone(), None),
            (first, None),
            (boundary.join("mods/missing"), None),
            (boundary.join("mods/../outside"), None),
        ]).unwrap();
        assert!(snapshot.files.is_empty() && snapshot.digests.is_empty());
        let page: ScanResponse = decode(snapshot.page(0).unwrap()).unwrap();
        assert!(page.entries.is_empty() && page.overrides.is_empty());
        assert_eq!(page.resources.len(), 2);
        assert_eq!(page.resources[0].path.as_deref(), Some("mods/first"));
        assert_eq!(page.resources[0].id, resource_id("mods/first"));
        assert_eq!(page.resources[1].name, "Second display name");
        assert!(page.resources.iter().all(|row| row.files.is_empty() && row.remote.is_none()
            && row.issue.as_deref() == Some("pending_source_verification")));
    }

    fn inventory_at(boundary: &Path, entry_limit: usize, bytes_limit: usize, hints: &[&str]) -> (Vec<(usize, TreeEntry)>, Vec<String>, bool) {
        let hints = hints.iter().copied().collect();
        let TreeInventory { mut entries, omitted, truncated } = collect_tree(boundary, entry_limit, bytes_limit, &hints).unwrap();
        let protected_dirs = prune_tree(&mut entries, omitted);
        entries.sort_unstable_by(|a, b| a.1.path.cmp(&b.1.path));
        (entries, protected_dirs, truncated)
    }

    #[test]
    fn tree_lists_empty_directories_and_protected_files() {
        let temp = tempfile::tempdir().unwrap();
        let boundary = temp.path().canonicalize().unwrap();
        fs::create_dir_all(boundary.join("author/empty")).unwrap();
        fs::write(boundary.join("author/asset.custom"), b"asset").unwrap();
        fs::write(boundary.join("author/credentials.json"), b"private").unwrap();
        let (entries, protected_dirs, truncated) = inventory_at(&boundary, 5, 4096, &[]);
        assert!(protected_dirs.is_empty());
        assert!(!truncated);
        let summary: Vec<_> = entries.iter().map(|(_, e)| (e.path.as_str(), e.directory, e.issue.as_deref())).collect();
        assert_eq!(summary, [
            ("author", true, None),
            ("author/asset.custom", false, None),
            ("author/credentials.json", false, Some("override_not_allowed")),
            ("author/empty", true, None),
        ]);
        assert!(!inventory_at(&boundary, 4, 4096, &[]).2);
        assert!(inventory_at(&boundary, 3, 4096, &[]).2);
        assert!(inventory_at(&boundary, 5, 1, &[]).2);
    }

    #[test]
    fn tree_prunes_only_complete_policy_coverage_with_files() {
        let temp = tempfile::tempdir().unwrap();
        let boundary = temp.path().canonicalize().unwrap();
        fs::create_dir_all(boundary.join("author/private/nested/empty")).unwrap();
        fs::create_dir_all(boundary.join("author/empty")).unwrap();
        fs::create_dir_all(boundary.join("Installers")).unwrap();
        fs::write(boundary.join("Installers/runtime.dat"), b"runtime").unwrap();
        fs::write(boundary.join("author/private/nested/token.json"), b"private").unwrap();
        fs::write(boundary.join("author/asset.custom"), b"asset").unwrap();
        let (entries, protected, truncated) = inventory_at(&boundary, 100, 4096, &[]);
        assert!(!truncated);
        assert_eq!(protected, ["Installers", "author/private"]);
        assert_eq!(entries.iter().map(|(_, e)| e.path.as_str()).collect::<Vec<_>>(), ["author", "author/asset.custom", "author/empty"]);
    }

    #[test]
    fn tree_keeps_truncated_and_faulted_branches_visible() {
        let temp = tempfile::tempdir().unwrap();
        let boundary = temp.path().canonicalize().unwrap();
        fs::create_dir_all(boundary.join("author")).unwrap();
        for name in ["token.json", "credentials.json", "secret.json"] {
            fs::write(boundary.join("author").join(name), b"private").unwrap();
        }
        let (entries, protected, truncated) = inventory_at(&boundary, 3, 4096, &[]);
        assert!(truncated && protected.is_empty());
        assert_eq!(entries.len(), 3);
        assert_eq!(entries[0].1.path, "author");

        let deep = (0..TREE_DEPTH_LIMIT).fold(boundary.join("author"), |path, _| path.join("d"));
        fs::create_dir_all(deep).unwrap();
        let (entries, protected, truncated) = inventory_at(&boundary, 1000, TREE_BYTES_LIMIT, &[]);
        assert!(truncated && protected.is_empty());
        assert!(entries.iter().any(|(_, e)| e.issue.as_deref() == Some("instance_tree_limit")));
    }

    #[test]
    fn tree_hints_preserve_ancestors_and_ignore_empty_or_replaced_paths() {
        let temp = tempfile::tempdir().unwrap();
        let boundary = temp.path().canonicalize().unwrap();
        fs::create_dir_all(boundary.join("author/old")).unwrap();
        fs::create_dir_all(boundary.join("author/empty")).unwrap();
        fs::write(boundary.join("author/old/newly-eligible.bin"), b"asset").unwrap();
        fs::write(boundary.join("author/token.json"), b"private").unwrap();
        fs::write(boundary.join("author/replaced"), b"asset").unwrap();
        let (entries, protected, truncated) = inventory_at(&boundary, 100, 4096,
            &["author/old", "author/empty", "author/replaced", "author/missing"]);
        assert!(!truncated);
        assert_eq!(protected, ["author/old"]);
        assert_eq!(entries.iter().map(|(_, e)| e.path.as_str()).collect::<Vec<_>>(),
            ["author", "author/empty", "author/replaced", "author/token.json"]);
        let (entries, protected, _) = inventory_at(&boundary, 100, 4096, &[]);
        assert!(protected.is_empty());
        assert!(entries.iter().any(|(_, e)| e.path == "author/old/newly-eligible.bin" && e.issue.is_none()));
    }

    #[test]
    fn tree_hint_scope_and_paths_are_validated() {
        let mut request = ScanRequest { instance_id: "instance".into(), cursor: None, include_tree: true,
            skip_protected_dirs: Some(vec!["author/private".into()]), preview: false };
        assert!(checked_skip_hints(&request).unwrap().contains("author/private"));
        request.cursor = Some("page:1".into());
        assert!(checked_skip_hints(&request).is_err());
        request.cursor = None;
        request.preview = true;
        assert!(checked_skip_hints(&request).is_err());
        request.preview = false;
        request.include_tree = false;
        assert!(checked_skip_hints(&request).is_err());
        request.include_tree = true;
        for path in ["", "/author", "author/", "author/..", "author//private", "author/AUX.txt", "author\\private"] {
            request.skip_protected_dirs = Some(vec![path.into()]);
            assert!(checked_skip_hints(&request).is_err(), "{path}");
        }
        request.skip_protected_dirs = Some(vec!["author".into(); MAX_SKIP_PROTECTED_DIRS + 1]);
        assert!(checked_skip_hints(&request).is_err());
    }

    #[test]
    fn tree_pagination_crosses_the_override_boundary() {
        let mut snapshot = Snapshot {
            instance: "instance".into(), revision: "revision".into(), resources: Vec::new(),
            overrides: vec![(RESOURCE_FRAME - 1, SourceFile {
                path: "author/file".into(), handle: "handle".into(), size: 1, sha256: "digest".into(),
            })],
            include_tree: true, preview: false, protected_dirs: vec![(RESOURCE_FRAME - 1, "protected".into())], entries: vec![(100, TreeEntry {
                path: "author/file".into(), directory: false, issue: None,
            })],
            tree_truncated: true, loader: None, files: HashMap::new(), digests: HashMap::new(),
            cursor_prefix: "page".into(),
        };
        let first: ScanResponse = decode(snapshot.page(0).unwrap()).unwrap();
        assert_eq!(first.overrides.len(), 1);
        assert!(first.entries.is_empty());
        assert_eq!(first.next_cursor.as_deref(), Some("page:1"));
        let second: ScanResponse = decode(snapshot.page(1).unwrap()).unwrap();
        assert_eq!(second.entries.len(), 1);
        assert!(second.overrides.is_empty());
        assert!(second.tree_truncated);
        assert!(second.protected_dirs.is_empty());
        assert_eq!(second.next_cursor.as_deref(), Some("page:2"));
        let third: ScanResponse = decode(snapshot.page(2).unwrap()).unwrap();
        assert_eq!(third.protected_dirs, ["protected"]);
        assert!(third.next_cursor.is_none());
        snapshot.entries[0].0 = RESOURCE_FRAME;
        assert_eq!(snapshot.page(1).unwrap_err().code, "instance_inventory_limit");
    }

    #[test]
    fn instance_root_browse_pages_custom_directories_and_keeps_handles_session_local() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let dir = root.join("chosen");
        let custom = dir.join("custom");
        fs::create_dir_all(&custom).unwrap();
        let meta = VersionMeta { name: "Chosen".into(), game_version: "1.26".into(), ..VersionMeta::default() };
        VersionMeta::write(&dir, &meta).unwrap();
        for i in 0..129 { fs::write(custom.join(format!("config-{i:03}.txt")), b"").unwrap(); }
        let session = SessionSources::default();
        let handle: LocationHandle = decode(session.resolve_location(root, ResolveLocationRequest {
            instance_id: instance_id(&dir).unwrap(), kind: ContentLocation::InstanceRoot,
        }).unwrap()).unwrap();
        let request = |directory: &str, after| BrowseLocationRequest {
            handle: handle.handle.clone(), directory: directory.into(), after,
        };
        let first: BrowseLocationResponse = decode(session.browse_location(root, request("custom", None)).unwrap()).unwrap();
        assert_eq!(first.entries.len(), 128);
        let next: BrowseLocationResponse = decode(session.browse_location(root, request("custom", first.next_after)).unwrap()).unwrap();
        assert_eq!(next.entries.len(), 1);
        assert_eq!(next.entries[0].name, "config-128.txt");
        assert!(next.next_after.is_none());
        assert_eq!(session.browse_location(root, request("../outside", None)).unwrap_err().code, "invalid_arguments");
        assert_eq!(SessionSources::default().browse_location(root, request("custom", None)).unwrap_err().code, "location_handle_invalid");
    }

    #[test]
    fn selected_instance_resolves_only_the_configured_managed_directory() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let dir = root.join("chosen");
        fs::create_dir(&dir).unwrap();
        let meta = VersionMeta { name: "Display name".into(), game_version: "1.26".into(), ..VersionMeta::default() };
        VersionMeta::write(&dir, &meta).unwrap();
        for missing in ["", "missing", "Display name", "../chosen"] {
            assert!(selected_instance(root, missing).unwrap().is_none());
        }
        let selected = selected_instance(root, "chosen").unwrap().unwrap();
        assert_eq!(selected.name, "Display name");
        assert_eq!(selected.id, instance_id(&dir).unwrap());
        let duplicate = root.join("copy");
        fs::create_dir(&duplicate).unwrap();
        VersionMeta::write(&duplicate, &meta).unwrap();
        fs::copy(dir.join(ID_FILE), duplicate.join(ID_FILE)).unwrap();
        assert!(selected_instance(root, "chosen").unwrap().is_none());
    }

    #[test]
    fn rename_preserves_instance_id_and_recreation_gets_new_id() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let first = root.join("first");
        let renamed = root.join("renamed");
        fs::create_dir(&first).unwrap();
        let saved = instance_id(&first).unwrap();
        assert_eq!(instance_id(&first).unwrap(), saved);
        fs::rename(&first, &renamed).unwrap();
        assert_eq!(instance_id(&renamed).unwrap(), saved);
        fs::create_dir(&first).unwrap();
        assert_ne!(instance_id(&first).unwrap(), saved);
    }

    #[test]
    fn chunk_digest_becomes_stale_after_file_changes() {
        let temp = tempfile::tempdir().unwrap();
        let boundary = temp.path().canonicalize().unwrap();
        let path = boundary.join("content.bin");
        fs::write(&path, b"abcdef").unwrap();
        let digest = hash_file(&boundary, &path).unwrap();
        let record = FileRecord { boundary, path: path.clone(), digest };
        let chunk = read_chunk(&record, 3, 256).unwrap();
        assert_eq!(STANDARD.decode(chunk.bytes_base64).unwrap(), b"def");
        assert!(chunk.eof);
        fs::write(&path, b"changed").unwrap();
        assert_eq!(read_chunk(&record, 0, 256).unwrap_err().code, "source_stale");
    }

    #[test]
    fn archive_provenance_requires_the_exact_sha256() {
        let temp = tempfile::tempdir().unwrap();
        let archive = temp.path().join("archive.mcpack");
        fs::write(&archive, b"original content").unwrap();
        let sha256 = format!("{:x}", Sha256::digest(b"original content"));
        let mut copy = verified_archive(&archive, &sha256).unwrap();
        fs::write(&archive, b"changed content").unwrap();
        assert!(verified_archive(&archive, &sha256).is_none());
        let mut bytes = Vec::new();
        copy.read_to_end(&mut bytes).unwrap();
        assert_eq!(bytes, b"original content");
    }

    #[test]
    fn source_files_must_be_portable_and_unlinked() {
        let temp = tempfile::tempdir().unwrap();
        let boundary = temp.path().canonicalize().unwrap();
        let outside = boundary.join("outside.bin");
        let hardlink = boundary.join("hardlink.bin");
        fs::write(&outside, b"secret").unwrap();
        fs::hard_link(&outside, &hardlink).unwrap();
        assert!(open_scoped(&boundary, &hardlink).is_err());
        assert!(portable_path(Path::new("../secret")).is_err());
        assert!(portable_path(Path::new("AUX.txt")).is_err());
        assert_eq!(portable_path(Path::new("textures/image.png")).unwrap(), "textures/image.png");
    }
}
