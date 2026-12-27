//! Windows x64 GDK sessions. A live process handle is the authority for stop/exit.
use super::{launch::LaunchCtx, monitor, window};
use crate::{
    error::KernelError,
    services::{
        instance_layout,
        instance_metadata::{self, VersionMeta},
    },
    state::KernelContext,
};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    path::{Path, PathBuf},
    sync::{Arc, LazyLock},
    time::{Duration, Instant},
};
use windows::Win32::{
    Foundation::{HANDLE, WAIT_OBJECT_0, WAIT_TIMEOUT},
    System::Threading::{
        OpenProcess, QueryFullProcessImageNameW, TerminateProcess, WaitForSingleObject,
        PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE,
        PROCESS_TERMINATE,
    },
};

#[cfg(test)]
mod tests;

#[derive(Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case", deny_unknown_fields)]
pub enum Login {
    System {},
    Managed { account_id: String },
}

#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    Preparing,
    Launching,
    Running,
    Stopping,
    Observed,
    Unverified,
}
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Snapshot {
    pub session_id: String,
    pub instance_id: String,
    pub name: String,
    pub phase: Phase,
    pub pid: Option<u32>,
    pub can_stop: bool,
    pub login_mode: Option<&'static str>,
    pub account_state: &'static str,
}

// The kernel retains this exact object, not a PID to be reopened when stopping.
struct GameProcess(OwnedHandle);
impl GameProcess {
    fn raw(&self) -> HANDLE {
        HANDLE(self.0.as_raw_handle())
    }
    fn open(pid: u32, exe: &Path, owned: bool) -> Option<Self> {
        let mut access = PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE;
        if owned {
            access |= PROCESS_TERMINATE;
        }
        let raw = unsafe { OpenProcess(access, false, pid) }.ok()?;
        let handle = Self(unsafe { OwnedHandle::from_raw_handle(raw.0) });
        let mut buf = vec![0u16; 32768];
        let mut len = buf.len() as u32;
        unsafe {
            QueryFullProcessImageNameW(
                handle.raw(),
                PROCESS_NAME_WIN32,
                windows::core::PWSTR(buf.as_mut_ptr()),
                &mut len,
            )
        }
        .ok()?;
        let actual = PathBuf::from(String::from_utf16(&buf[..len as usize]).ok()?);
        if actual.canonicalize().ok()? != exe.canonicalize().ok()?
            || unsafe { WaitForSingleObject(handle.raw(), 0) } != WAIT_TIMEOUT
        {
            return None;
        }
        Some(handle)
    }
    fn exited(&self) -> bool {
        unsafe { WaitForSingleObject(self.raw(), 0) == WAIT_OBJECT_0 }
    }
}

struct Entry {
    snapshot: Snapshot,
    dir: PathBuf,
    data: PathBuf,
    process: Option<Arc<GameProcess>>,
}
static ACTIVE: LazyLock<Mutex<HashMap<String, Entry>>> = LazyLock::new(Default::default);
pub struct Lease(String);
impl Drop for Lease {
    fn drop(&mut self) {
        ACTIVE.lock().remove(&self.0);
    }
}
fn conflict() -> KernelError {
    KernelError::Conflict("game_session_conflict".into())
}
fn overlaps(a: &Path, b: &Path) -> bool {
    a.starts_with(b) || b.starts_with(a)
}
impl Lease {
    pub fn reserve(name: &str, dir: &Path, meta: &VersionMeta) -> Result<Self, KernelError> {
        let root = dir.canonicalize()?;
        let data = instance_layout::data_dir(&root, meta);
        Self::reserve_paths(name, root, data)
    }
    pub(crate) fn reserve_bound(name: &str, dir: &Path, data: &Path) -> Result<Self, KernelError> {
        Self::reserve_paths(name, dir.canonicalize()?, data.to_path_buf())
    }
    fn reserve_paths(name: &str, root: PathBuf, data: PathBuf) -> Result<Self, KernelError> {
        let instance_id = crate::registry::instance_source::instance_id(&root)?;
        let data = match data.canonicalize() {
            Ok(path) => path,
            Err(e)
                if e.kind() == std::io::ErrorKind::NotFound && data.symlink_metadata().is_err() =>
            {
                data
            }
            Err(e) => return Err(e.into()),
        };
        Self::insert(name, instance_id, root, data)
    }
    fn insert(
        name: &str,
        instance_id: String,
        dir: PathBuf,
        data: PathBuf,
    ) -> Result<Self, KernelError> {
        let mut active = ACTIVE.lock();
        if active.values().any(|e| {
            e.snapshot.instance_id == instance_id
                || [&dir, &data]
                    .iter()
                    .any(|p| overlaps(p, &e.dir) || overlaps(p, &e.data))
        }) {
            return Err(conflict());
        }
        let id = uuid::Uuid::new_v4().to_string();
        let snapshot = Snapshot {
            session_id: id.clone(),
            instance_id,
            name: name.into(),
            phase: Phase::Preparing,
            pid: None,
            can_stop: false,
            login_mode: Some("system"),
            account_state: "unknown",
        };
        active.insert(
            id.clone(),
            Entry {
                snapshot,
                dir,
                data,
                process: None,
            },
        );
        Ok(Self(id))
    }
    pub(crate) fn mark_managed(&self) {
        let mut active = ACTIVE.lock();
        if let Some(entry) = active.get_mut(&self.0) {
            entry.snapshot.login_mode = Some("managed");
            entry.snapshot.account_state = "unknown";
        }
    }
    pub(crate) fn mark_bridge_ready(&self) {
        let mut active = ACTIVE.lock();
        if let Some(entry) = active.get_mut(&self.0) {
            entry.snapshot.account_state = "bridge_ready";
        }
    }
    fn attach(&self, pid: u32, process: Arc<GameProcess>, owned: bool) {
        let mut active = ACTIVE.lock();
        let e = active.get_mut(&self.0).expect("live lease");
        e.snapshot.pid = Some(pid);
        e.snapshot.can_stop = owned;
        e.process = Some(process);
        e.snapshot.phase = if owned {
            Phase::Launching
        } else {
            Phase::Observed
        };
        if !owned {
            e.snapshot.login_mode = None;
        }
    }
    fn ready(&self, window_seen: bool) {
        let mut active = ACTIVE.lock();
        let e = active.get_mut(&self.0).expect("live lease");
        if e.snapshot.phase == Phase::Launching {
            e.snapshot.phase = if window_seen {
                Phase::Running
            } else {
                Phase::Unverified
            };
        }
    }
}
pub fn stop(id: &str) -> Result<(), KernelError> {
    let mut active = ACTIVE.lock();
    let entry = active
        .get_mut(id)
        .ok_or_else(|| KernelError::InvalidArgument("session_not_found".into()))?;
    if entry.snapshot.phase == Phase::Stopping {
        return Ok(());
    }
    let process = entry
        .process
        .as_ref()
        .filter(|p| entry.snapshot.can_stop && !p.exited())
        .ok_or_else(|| KernelError::InvalidArgument("session_not_controllable".into()))?;
    unsafe { TerminateProcess(process.raw(), 1) }
        .map_err(|_| KernelError::InvalidArgument("session_stop_failed".into()))?;
    entry.snapshot.phase = Phase::Stopping;
    entry.snapshot.can_stop = false;
    Ok(())
}
pub fn stop_tracked(dir: &Path) -> Option<Result<usize, KernelError>> {
    let dir = dir.canonicalize().ok()?;
    let id = ACTIVE
        .lock()
        .values()
        .find(|e| e.dir == dir)?
        .snapshot
        .session_id
        .clone();
    Some(stop(&id).map(|_| 1))
}
pub fn tracked(dir: &Path) -> bool {
    dir.canonicalize()
        .is_ok_and(|dir| ACTIVE.lock().values().any(|e| e.dir == dir))
}
pub fn snapshots() -> Vec<Snapshot> {
    let mut rows: Vec<_> = ACTIVE.lock().values().map(|e| e.snapshot.clone()).collect();
    rows.sort_by(|a, b| a.instance_id.cmp(&b.instance_id));
    rows
}

// A restarted launcher has no original handle. Never infer account or control rights from a path.
pub fn recover(kernel: &KernelContext) {
    let root = kernel.versions_root();
    for item in super::HomeModule::list_versions(kernel) {
        let Ok(dir) = instance_metadata::resolve_version_dir(&root, &item.name) else {
            continue;
        };
        if tracked(&dir) || crate::services::instance_compatibility::is_bound(&dir) {
            continue;
        }
        let Some(meta) = VersionMeta::read(&dir) else {
            continue;
        };
        if meta.android.is_some() || meta.is_uwp() {
            continue;
        }
        let exe = super::launch::game_exe_path(&dir);
        let Some(pid) = super::launch::find_pid_at_path(&exe) else {
            continue;
        };
        let Some(handle) = GameProcess::open(pid, &exe, false) else {
            continue;
        };
        let Ok(lease) = Lease::reserve(&item.name, &dir, &meta) else {
            continue;
        };
        let process = Arc::new(handle);
        lease.attach(pid, process.clone(), false);
        let events = kernel.events().clone();
        let notify = monitor::register_monitor(&dir);
        kernel.runtime().spawn(async move {
            wait_exit(&process, None).await;
            let id = lease.0.clone();
            drop(lease);
            if notify {
                monitor::unregister_monitor(&dir);
                events.publish(
                    "game.exited",
                    serde_json::json!({"name":item.name,"sessionId":id,"reason":"closed"}),
                );
            }
        });
    }
}
async fn wait_exit(
    process: &GameProcess,
    clock: Option<(&crate::services::playtime::PlaytimeService, &str)>,
) {
    while !process.exited() {
        tokio::time::sleep(Duration::from_millis(monitor::WATCH_INTERVAL_MS)).await;
        if let Some((service, id)) = clock {
            service.touch_windows(id);
        }
    }
}
pub fn monitor_game(
    ctx: &LaunchCtx,
    name: &str,
    pid: u32,
    handle: OwnedHandle,
    lease: Lease,
) -> String {
    let id = lease.0.clone();
    let process = Arc::new(GameProcess(handle));
    lease.attach(pid, process.clone(), true);
    let ctx = ctx.clone();
    let name = name.to_owned();
    let after = ctx
        .settings
        .get_or::<String>("launch.after_launch", "keep".into());
    let exit = ctx
        .settings
        .get_or::<String>("launch.after_game_exit", "keep".into());
    ctx.runtime.clone().spawn(async move {
        let deadline = Instant::now() + Duration::from_secs(monitor::WINDOW_TIMEOUT_SECS);
        let visible = loop {
            if process.exited() {
                break false;
            }
            if window::game_window_presented(pid) {
                break true;
            }
            if Instant::now() >= deadline {
                break false;
            }
            tokio::time::sleep(Duration::from_millis(monitor::POLL_INTERVAL_MS)).await;
        };
        let reason = if process.exited() {
            "crashed"
        } else {
            lease.ready(visible);
            ctx.events.publish(
                "game.launched",
                serde_json::json!({"name":name,"sessionId":lease.0}),
            );
            let _ = window::apply_launcher_action(ctx.hwnd, window::AfterLaunch::parse(&after));
            if let Some(service) = ctx.playtime.as_ref() {
                if let Err(e) = service.begin_windows(&lease.0, &name) {
                    log::warn!("[session] begin: {e}");
                }
            }
            wait_exit(
                &process,
                ctx.playtime.as_deref().map(|p| (p, lease.0.as_str())),
            )
            .await;
            if let Some(service) = ctx.playtime.as_ref() {
                if let Err(e) = service.end_windows(&lease.0) {
                    log::warn!("[session] end: {e}");
                }
            }
            "closed"
        };
        let session_id = lease.0.clone();
        drop(lease);
        ctx.events.publish(
            "game.exited",
            serde_json::json!({"name":name,"sessionId":session_id,"reason":reason}),
        );
        if ACTIVE.lock().is_empty() {
            let _ = window::apply_exit_action(ctx.hwnd, window::AfterGameExit::parse(&exit));
        }
    });
    id
}
