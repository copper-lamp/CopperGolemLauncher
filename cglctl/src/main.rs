//! Console client for the desktop launcher's local request channel.
use serde_json::{json, Value};
use std::{env, fs, io::{self, Write}, path::PathBuf, process::{Command, ExitCode, Stdio}, thread, time::{Duration, Instant}};

const HELP: &str = "cglctl [--launcher EXE] [--profile DIR] [--timeout SEC] [--json] COMMAND

Commands:
  schema
  doctor | host status
  logs tail [--lines N]
  module list
  module deploy TARGET PACKAGE [development; run from CopperCore]
  instance list
  game launch --instance ID [--arg=VALUE ...]
  game status --instance ID
  request get UUID
  bedd authorize BEDD_EXE HOME INSTANCES | bedd revoke
  bedd connect --operation UUID

On Windows, instance list includes configured LeviLauncher and BedrockBoot instances.
Use the listed ID to launch or query status. Compatibility launch uses game login only.
Options may appear before or after commands. Use --arg=VALUE for values starting with '-'.";

type Failure = (u8, &'static str, String, Option<uuid::Uuid>);
fn fail(exit: u8, code: &'static str, message: impl ToString) -> Failure {
    (exit, code, message.to_string(), None)
}
fn io_failure(error: io::Error) -> Failure {
    fail(if error.kind() == io::ErrorKind::PermissionDenied { 4 } else { 5 }, "local_io", error)
}

fn run() -> Result<(u8, Value), Failure> {
    let raw: Vec<_> = env::args_os().skip(1).collect();
    if raw.first().is_some_and(|v| v == "module") && raw.get(1).is_some_and(|v| v == "deploy") {
        return deploy(&raw[2..]);
    }
    let mut positional = Vec::new();
    let mut profile = None;
    let mut executable = None;
    let mut timeout = 30u64;
    let mut instance = None;
    let mut operation = None;
    let mut lines: Option<usize> = None;
    let mut extra_args = Vec::new();
    let mut args = env::args().skip(1);
    while let Some(arg) = args.next() {
        let (key, inline) = arg.split_once('=').unwrap_or((&arg, ""));
        let value = |args: &mut std::iter::Skip<env::Args>| -> Result<String, Failure> {
            if arg.contains('=') { Ok(inline.to_owned()) }
            else { args.next().ok_or_else(|| fail(2, "usage", format!("Missing value for {key}"))) }
        };
        match key {
            "--json" | "--non-interactive" if !arg.contains('=') => {},
            "--profile" => profile = Some(PathBuf::from(value(&mut args)?)),
            "--launcher" => executable = Some(PathBuf::from(value(&mut args)?)),
            "--operation" => operation = Some(uuid::Uuid::parse_str(&value(&mut args)?).map_err(|_| fail(2,"usage","Expected operation UUID"))?),
            "--instance" => instance = Some(value(&mut args)?),
            "--timeout" => timeout = value(&mut args)?.parse().ok().filter(|n| (1..=600).contains(n))
                .ok_or_else(|| fail(2, "usage", "Timeout must be 1–600 seconds"))?,
            "--lines" => lines = Some(value(&mut args)?.parse().ok().filter(|n| (1..=500).contains(n))
                .ok_or_else(|| fail(2, "usage", "Lines must be 1–500"))?),
            "--arg" => extra_args.push(value(&mut args)?),
            _ if arg.starts_with('-') => return Err(fail(2, "usage", format!("Unknown option: {arg}"))),
            _ => positional.push(arg),
        }
    }
    let words: Vec<_> = positional.iter().map(String::as_str).collect();
    if lines.is_some() && words != ["logs", "tail"] { return Err(fail(2, "usage", "--lines is only valid with logs tail")); }
    if operation.is_some() && words != ["bedd", "connect"] { return Err(fail(2, "usage", "--operation requires bedd connect")); }
    if words == ["schema"] && instance.is_none() && extra_args.is_empty() {
        return Ok((0, json!({"schemaVersion":1,"requestId":null,"data":{
            "name":"cglctl","commands":["schema","doctor","host status","logs tail","module list","module deploy","instance list","game launch","game status","request get","bedd connect","bedd authorize","bedd revoke"],
            "help":HELP,"exitCodes":{"success":0,"usage":2,"unavailable":3,"permission":4,"failed":5,"timeout":6}
        }})));
    }
    let requested = match words.as_slice() {
        ["request", "get", raw] if instance.is_none() && extra_args.is_empty() => Some(uuid::Uuid::parse_str(raw)
            .map_err(|_| fail(2, "usage", "Expected request UUID"))?),
        _ => None,
    };
    let request = match words.as_slice() {
        ["bedd", "connect"] if operation.is_some() && instance.is_none() && extra_args.is_empty() => json!({"command":"bedd_connect","operation":operation.unwrap().to_string()}),
        ["bedd", "authorize", _, _, _] | ["bedd","revoke"] => Value::Null,
        ["logs", "tail"] if instance.is_none() && extra_args.is_empty() => json!({"command":"logs_tail","lines":lines.unwrap_or(50)}),
        ["doctor"] | ["host", "status"] if instance.is_none() && extra_args.is_empty() => json!({"command":"host_status"}),
        ["module", "list"] if instance.is_none() && extra_args.is_empty() => json!({"command":"module_list"}),
        ["instance", "list"] if instance.is_none() && extra_args.is_empty() => json!({"command":"instance_list"}),
        ["game", "launch"] if instance.is_some() => json!({"command":"game_launch","instance_id":instance,"args":extra_args}),
        ["game", "status"] if instance.is_some() && extra_args.is_empty() => json!({"command":"game_status","instance_id":instance}),
        _ if requested.is_some() => Value::Null,
        _ => return Err(fail(2, "usage", "Unknown command or invalid options; run cglctl --help")),
    };
    if !cfg!(windows) { return Err(fail(3, "platform_unsupported", "This CLI client currently supports Windows")); }
    let profile = profile.or_else(|| env::var_os("COPPER_DATA_DIR").map(PathBuf::from));
    let default_root = || env::var_os("APPDATA").map(PathBuf::from).map(|p| p.join("com.copperlamp.coppergolem"));
    let root = profile.clone().or_else(default_root).filter(|path| path.is_absolute())
        .ok_or_else(|| fail(2, "usage", "Supply an absolute --profile directory"))?;
    if words.starts_with(&["bedd"]) && request.is_null() {
        let grant = root.join("bedd-access-v2.json");
        if words[1] == "authorize" {
            let exe = PathBuf::from(words[2]).canonicalize().map_err(io_failure)?;
            if !exe.is_file() || !exe.ends_with("BeDD.exe") { return Err(fail(2,"usage","Expected BeDD.exe")); }
            let directory = |s: &str| {
                let path = PathBuf::from(s);
                fs::create_dir_all(&path).map_err(io_failure)?;
                path.canonicalize().map_err(io_failure)
            };
            let data = json!({"exe":exe, "home":directory(words[3])?, "instances":directory(words[4])?});
            fs::create_dir_all(&root).map_err(io_failure)?;
            let mut staged = tempfile::NamedTempFile::new_in(&root).map_err(io_failure)?;
            staged.write_all(data.to_string().as_bytes()).map_err(io_failure)?;
            staged.persist(grant).map_err(|e| io_failure(e.error))?;
        } else if grant.exists() { fs::remove_file(grant).map_err(io_failure)?; }
        return Ok((0,json!({"schemaVersion":1,"requestId":null,"data":{"authorized":words[1]=="authorize"}})));
    }
    let queue = root.join("agent-cli");
    let id = requested.or(operation).unwrap_or_else(uuid::Uuid::new_v4);
    let response = queue.join(format!("{id}.response.json"));
    if requested.is_none() {
        let exe = executable.or_else(|| env::var_os("COPPER_LAUNCHER").map(PathBuf::from))
            .or_else(|| env::current_exe().ok().and_then(|p| {
                let dir = p.parent()?;
                ["CopperGolem.exe", "copper-core.exe"].into_iter().map(|name| dir.join(name)).find(|p| p.is_file())
            })).filter(|p| p.is_file()).ok_or_else(|| fail(3, "launcher_not_found", "Use --launcher or COPPER_LAUNCHER to select the installed executable"))?;
        let bytes = serde_json::to_vec(&request).map_err(|e| fail(2, "usage", e))?;
        if bytes.len() > 64 * 1024 { return Err(fail(2, "usage", "Request exceeds size limit")); }
        fs::create_dir_all(&queue).map_err(io_failure)?;
        let root = root.canonicalize().map_err(io_failure)?;
        if queue.canonicalize().map_err(io_failure)? != root.join("agent-cli") {
            return Err(fail(4, "invalid_profile", "CLI directory must be inside the selected profile"));
        }
        let mut staged = tempfile::NamedTempFile::new_in(&queue).map_err(io_failure)?;
        staged.write_all(&bytes).map_err(io_failure)?;
        staged.persist_noclobber(queue.join(format!("{id}.request.json"))).map_err(|error| io_failure(error.error))?;
        let mut process = Command::new(exe);
        process.arg("--copper-cli-request").arg(id.to_string())
            .stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
        if profile.is_some() { process.env("COPPER_DATA_DIR", root); }
        process.spawn().map_err(|e| (3, "launcher_start_failed", e.to_string(), Some(id)))?;
    }
    let start = Instant::now();
    loop {
        match fs::read(&response) {
            Ok(bytes) => {
                let body: Value = serde_json::from_slice(&bytes).map_err(|e| (5,"invalid_receipt",e.to_string(),Some(id)))?;
                if body["schemaVersion"].as_u64() != Some(1) || body["requestId"].as_str() != Some(id.to_string().as_str())
                    || (body.get("data").is_some() == body.get("error").is_some()) {
                    return Err((5,"invalid_receipt","Receipt does not match the request".into(),Some(id)));
                }
                return Ok((if body.get("error").is_some() { 5 } else { 0 }, body));
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {},
            Err(error) => return Err(io_failure(error)),
        }
        if requested.is_some() || start.elapsed() >= Duration::from_secs(timeout) {
            return Err((6,"receipt_pending","No receipt; check the exact profile and use request get with the original ID".into(),Some(id)));
        }
        thread::sleep(Duration::from_millis(100));
    }
}

fn deploy(args: &[std::ffi::OsString]) -> Result<(u8, Value), Failure> {
    let script = PathBuf::from("scripts/deploy-dev-module.mjs");
    let Some(target) = args.first().and_then(|value| value.to_str()) else {
        return Err(fail(2, "usage", "Expected module deploy windows|android PACKAGE"));
    };
    if !matches!(target, "windows" | "android") || args.len() < 2 {
        return Err(fail(2, "usage", "Expected module deploy windows|android PACKAGE"));
    }
    if args[1].to_string_lossy().starts_with('-') || !PathBuf::from(&args[1]).is_file() {
        return Err(fail(2, "usage", "Expected an existing module package; initialize devices with the development script"));
    }
    if !script.is_file() { return Err(fail(3, "development_checkout_required", "Run module deploy from the CopperCore source checkout")); }
    let result = Command::new("node").arg(script).args(args.iter().filter(|arg| *arg != "--json"))
        .stdin(Stdio::null()).stderr(Stdio::inherit()).output()
        .map_err(|error| fail(3, "development_tool_unavailable", error))?;
    if !result.status.success() { return Err(fail(5, "deployment_failed", "Development deployment failed; see stderr")); }
    let data: Value = serde_json::from_slice(&result.stdout)
        .map_err(|_| fail(5, "invalid_receipt", "Expected deployment receipt; use the development script directly for initialization"))?;
    Ok((0, json!({"schemaVersion":1,"requestId":null,"data":data})))
}

fn main() -> ExitCode {
    if env::args().len() == 1 || env::args().nth(1).is_some_and(|arg| arg == "--help" || arg == "-h") {
        println!("{HELP}");
        return ExitCode::SUCCESS;
    }
    let (exit, body) = match run() {
        Ok(result) => result,
        Err((exit, code, message, id)) => (exit, json!({"schemaVersion":1,"requestId":id.map(|id| id.to_string()),"error":{"code":code,"message":message}})),
    };
    println!("{body}");
    ExitCode::from(exit)
}
