//! Local, profile-bound CLI requests delivered through the desktop single-instance channel.
use std::{fs, io::{self, Read, Write}, path::Path};
use serde::Deserialize;
use serde_json::{json, Value};
use tauri::{AppHandle, Manager};
use crate::state::KernelContext;

const FLAG: &str = "--copper-cli-request";
const MAX_REQUEST: u64 = 64 * 1024;

#[derive(Deserialize)]
#[serde(tag = "command", rename_all = "snake_case", deny_unknown_fields)]
enum Request {
    HostStatus,
    #[cfg(all(windows, target_arch="x86_64"))]
    BeddConnect { operation: String },
    LogsTail { lines: usize },
    InstanceList,
    ModuleList,
    GameLaunch { instance_id: String, #[serde(default)] args: Vec<String> },
    GameStatus { instance_id: String },
}

pub(crate) fn is_cli(args: &[String]) -> bool {
    args.get(1).is_some_and(|arg| arg == FLAG)
}

pub(crate) fn dispatch(app: &AppHandle, args: &[String]) {
    let Some(id) = args.get(2).and_then(|value| uuid::Uuid::parse_str(value).ok()) else { return; };
    if args.len() != 3 { return; }
    let Some(kernel) = app.try_state::<KernelContext>() else { return; };
    let kernel = kernel.inner().clone();
    let profile = if std::env::var_os("COPPER_DATA_DIR").is_some_and(|value| !value.is_empty()) {
        kernel.paths().launcher_root().to_path_buf()
    } else {
        let Ok(root) = app.path().app_data_dir() else { return; };
        root
    };
    tauri::async_runtime::spawn_blocking(move || {
        if let Err(error) = handle(&kernel, &profile, id) {
            log::warn!("[agent-cli] could not process request {id}: {error}");
        }
    });
}

fn handle(kernel: &KernelContext, profile: &Path, id: uuid::Uuid) -> io::Result<()> {
    let root = profile.canonicalize()?;
    let queue = root.join("agent-cli");
    if queue.canonicalize()? != queue { return Err(io::Error::other("Invalid CLI directory")); }
    let request = queue.join(format!("{id}.request.json"));
    if !fs::symlink_metadata(&request)?.file_type().is_file() { return Err(io::Error::other("Invalid CLI request file")); }
    // Claim before performing any operation. Replaying the same ID cannot launch again.
    let claim = queue.join(format!("{id}.claim"));
    let _claim = fs::OpenOptions::new().write(true).create_new(true).open(claim)?;
    let mut bytes = Vec::new();
    fs::File::open(&request)?.take(MAX_REQUEST + 1).read_to_end(&mut bytes)?;
    fs::remove_file(request)?;
    let result = if bytes.len() as u64 <= MAX_REQUEST {
        match serde_json::from_slice::<Request>(&bytes) {
            #[cfg(all(windows, target_arch="x86_64"))]
            Ok(Request::BeddConnect { operation }) if operation == id.to_string() =>
                crate::platform::launch::bedd::connect(kernel, &root, id),
            Ok(request) => execute(kernel, request),
            Err(_) => Err(("invalid_request", "Invalid command or parameters")),
        }
    } else { Err(("invalid_request", "Request exceeds size limit")) };
    let response = match result {
        Ok(data) => json!({"schemaVersion":1,"requestId":id.to_string(),"data":data}),
        Err((code, message)) => json!({"schemaVersion":1,"requestId":id.to_string(),"error":{"code":code,"message":message}}),
    };
    write_response(&queue, id, &response)
}

fn write_response(queue: &Path, id: uuid::Uuid, response: &Value) -> io::Result<()> {
    let mut temp = tempfile::NamedTempFile::new_in(queue)?;
    serde_json::to_writer(&mut temp, response).map_err(io::Error::other)?;
    temp.flush()?;
    temp.persist_noclobber(queue.join(format!("{id}.response.json"))).map_err(|error| error.error)?;
    Ok(())
}

fn execute(kernel: &KernelContext, request: Request) -> Result<Value, (&'static str, &'static str)> {
    use crate::{modules::home::{launch::{launch_game_with_options, LaunchCtx}, HomeModule}, registry::instance_source};
    let lookup = |id: &str| {
        #[cfg(windows)]
        if crate::modules::home::compat_directory::is_id(id) {
            return Ok(id.to_owned());
        }
        instance_source::managed_instance_name(kernel, id).map_err(|_| ("instance_unavailable", "Managed instance is unavailable"))
    };
    match request {
        #[cfg(all(windows, target_arch="x86_64"))]
        Request::BeddConnect { .. } => Err(("invalid_request", "Invalid operation ID")),
        Request::HostStatus => Ok(json!({"ready":true, "hostPid":std::process::id(), "beddV2":cfg!(all(windows,target_arch="x86_64")),"platform":std::env::consts::OS,"arch":std::env::consts::ARCH,"logsDir":kernel.paths().logs_dir()})),
        Request::LogsTail { lines } => {
            use std::io::{Seek, SeekFrom};
            if !(1..=500).contains(&lines) { return Err(("invalid_request", "Lines must be 1–500")); }
            let path = kernel.paths().logs_dir().join("kernel.log");
            let missing = ("logs_unavailable", "Could not read the launcher log");
            let mut file = fs::File::open(path).map_err(|_| missing)?;
            let size = file.metadata().map_err(|_| missing)?.len();
            let start = size.saturating_sub(256 * 1024);
            file.seek(SeekFrom::Start(start)).map_err(|_| missing)?;
            let mut bytes = Vec::new();
            file.take(size - start).read_to_end(&mut bytes).map_err(|_| missing)?;
            let text = String::from_utf8_lossy(&bytes);
            let text = if start == 0 { text.as_ref() } else { text.split_once('\n').map_or("", |(_, rest)| rest) };
            let mut tail: Vec<_> = text.lines().rev().take(lines).collect();
            tail.reverse();
            Ok(json!({"source":"kernel.log","lines":tail,"truncatedBytes":start}))
        }
        Request::ModuleList => Ok(json!(kernel.modules().list(kernel))),
        Request::InstanceList => {
            let managed = instance_source::cli_instances(kernel)
                .map_err(|_| ("instance_unavailable", "Could not list managed instances"))?;
            let rows = managed.into_iter().map(|instance| json!(instance));
            #[cfg(windows)]
            let rows = rows.chain(crate::modules::home::compat_directory::list(kernel).into_iter().map(|view| json!({
                "id": view.name, "name": view.display_name.unwrap_or(view.name.clone()),
                "gameVersion": view.game_version, "platform": "windows", "source": view.source,
            })));
            Ok(Value::Array(rows.collect()))
        }
        Request::GameLaunch { instance_id, args } => {
            static LAUNCH: std::sync::Mutex<()> = std::sync::Mutex::new(());
            let _launch = LAUNCH.lock().map_err(|_| ("host_failure", "Launch queue is unavailable"))?;
            let name = lookup(&instance_id)?;
            #[cfg(windows)]
            if crate::modules::home::compat_directory::is_id(&name) {
                let start = HomeModule::prepare_direct_launch(kernel, &name, args)
                    .map_err(|error| { log::warn!("[agent-cli] compatibility launch rejected: {error}"); ("game_launch_failed", "Launcher rejected launch; see host log") })?
                    .ok_or(("instance_unavailable", "Compatibility instance is unavailable"))?;
                start().map_err(|error| { log::warn!("[agent-cli] compatibility launch failed: {error}"); ("game_launch_failed", "Launcher rejected launch; see host log") })?;
                return Ok(json!({"instanceId":instance_id,"accepted":true}));
            }
            launch_game_with_options(&LaunchCtx::from_kernel(kernel), &name, true, None, args)
                .map_err(|error| { log::warn!("[agent-cli] launch failed: {error}"); ("game_launch_failed", "Launcher rejected launch; see host log") })?;
            Ok(json!({"instanceId":instance_id,"accepted":true}))
        }
        Request::GameStatus { instance_id } => {
            if !cfg!(windows) { return Err(("platform_unsupported", "Game status is not available over this transport")); }
            let name = lookup(&instance_id)?;
            let running = HomeModule::game_running(kernel, &name).map_err(|_| ("host_failure", "Could not query game status"))?;
            Ok(json!({"instanceId":instance_id,"running":running}))
        }
    }
}
