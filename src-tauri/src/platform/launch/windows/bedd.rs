//! Scoped Windows test launches. The disk queue only carries the operation UUID.
//! No account data, environment block or arbitrary executable crosses that queue.
use crate::{
    modules::home::{game_sessions::Login, launch::LaunchCtx},
    registry::instance_source::read_instance_id,
    services::instance_metadata::{self, VersionMeta},
    state::KernelContext,
};
use ::windows::{
    core::PWSTR,
    Win32::{
        Foundation::{CloseHandle, HANDLE},
        System::{Pipes::GetNamedPipeServerProcessId, Threading::*},
    },
};
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    io::{self, Read, Write},
    os::windows::{
        fs::{MetadataExt, OpenOptionsExt},
        io::AsRawHandle,
    },
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

type ResultT<T> = Result<T, &'static str>;
const DENIED: &str = "access_denied";
const INVALID: &str = "invalid_request";

#[derive(Deserialize)]
struct Grant {
    exe: PathBuf,
    home: PathBuf,
    instances: PathBuf,
}

fn key(profile: &str, id: &str) -> String {
    format!("{:x}", Sha256::digest(format!("{profile}\0{id}")))
}
fn text<'a>(v: &'a Value, k: &str) -> ResultT<&'a str> {
    v[k].as_str()
        .filter(|s| !s.contains('\0') && s.len() <= 1024)
        .ok_or(INVALID)
}
fn trusted_server(pipe: &File, grant: &Grant) -> ResultT<()> {
    let mut pid = 0;
    unsafe {
        GetNamedPipeServerProcessId(HANDLE(pipe.as_raw_handle()), &mut pid).map_err(|_| DENIED)?;
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).map_err(|_| DENIED)?;
        let mut b = vec![0u16; 32768];
        let mut len = b.len() as u32;
        let r = QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, PWSTR(b.as_mut_ptr()), &mut len);
        let _ = CloseHandle(h);
        r.map_err(|_| DENIED)?;
        let exe = PathBuf::from(String::from_utf16(&b[..len as usize]).map_err(|_| DENIED)?);
        if exe.canonicalize().map_err(|_| DENIED)? != grant.exe {
            return Err(DENIED);
        }
    }
    Ok(())
}
fn send(f: &mut File, v: Value) -> ResultT<()> {
    let bytes = v.to_string().into_bytes();
    if bytes.len() > 2_097_152 {
        return Err("response_too_large");
    }
    f.write_all(&(bytes.len() as u32).to_le_bytes())
        .and_then(|_| f.write_all(&bytes))
        .map_err(|_| "disconnected")
}
fn receive(f: &mut File) -> ResultT<Value> {
    let mut len = [0; 4];
    read_timed(f, &mut len)?;
    let n = u32::from_le_bytes(len) as usize;
    if !(2..=65536).contains(&n) {
        return Err(INVALID);
    }
    let mut buf = vec![0; n];
    read_timed(f, &mut buf)?;
    serde_json::from_slice(&buf).map_err(|_| INVALID)
}

pub(crate) fn connect(
    k: &KernelContext,
    profile: &Path,
    id: uuid::Uuid,
) -> Result<Value, (&'static str, &'static str)> {
    let denied = (
        DENIED,
        "Use cglctl bedd authorize for this profile and BeDD installation",
    );
    let grant: Grant = fs::read(profile.join("bedd-access-v2.json"))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .ok_or(denied)?;
    // SecurityIdentification: never grant a pipe server impersonation of the launcher.
    let mut pipe = File::options()
        .read(true)
        .write(true)
        .security_qos_flags(0x10000)
        .open(format!(r"\\.\pipe\BeDD.CGL.{id}"))
        .map_err(|_| denied)?;
    trusted_server(&pipe, &grant).map_err(|_| denied)?;
    let profile_key = key("bedd.v1", &profile.to_string_lossy());
    let result = receive(&mut pipe).and_then(|v| execute(k, &grant, &profile_key, &v, &mut pipe));
    match result {
        Ok(data) => {
            if data.get("sessionSize").is_none() {
                send(&mut pipe, json!({"data":data})).map_err(|_| denied)?;
            }
            Ok(json!({"completed":true}))
        }
        Err(code) => {
            let _ = send(&mut pipe, json!({"error":code}));
            Err((code, "BeDD request rejected"))
        }
    }
}

fn plain(path: &Path) -> bool {
    path.symlink_metadata()
        .is_ok_and(|m| m.file_attributes() & 0x400 == 0)
}
// A sorted metadata inventory catches pack updates without reading gigabytes on
// every listing. The actual executable is compared byte-for-byte by digest at start.
fn stamp_tree(h: &mut Sha256, dir: &Path) -> io::Result<()> {
    let mut entries = fs::read_dir(dir)?.collect::<io::Result<Vec<_>>>()?;
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        let m = entry.metadata()?;
        if m.file_attributes() & 0x400 != 0 {
            return Err(io::Error::other("linked asset"));
        }
        h.update(entry.file_name().as_encoded_bytes());
        h.update([0]);
        // Directory timestamps on NTFS can settle after their children close.
        // Hash membership recursively and use timestamps only for actual files.
        if m.is_dir() {
            h.update([1]);
            stamp_tree(h, &entry.path())?;
        } else {
            h.update([2]);
            h.update(m.len().to_le_bytes());
            h.update(m.last_write_time().to_le_bytes());
        }
    }
    h.update([0xff]);
    Ok(())
}

fn inventory(k: &KernelContext) -> ResultT<Vec<(Value, PathBuf, VersionMeta)>> {
    let root = k.versions_root();
    if !root.exists() {
        return Ok(vec![]);
    }
    let root = root.canonicalize().map_err(|_| "inventory_failed")?;
    let mut rows = vec![];
    let mut counts = std::collections::HashMap::new();
    for entry in fs::read_dir(&root).map_err(|_| "inventory_failed")? {
        let dir = entry.map_err(|_| "inventory_failed")?.path();
        if !plain(&dir) || !plain(&dir.join("version.json")) || instance_metadata::is_bound(&dir) {
            continue;
        }
        let Some(meta) = VersionMeta::read(&dir) else {
            continue;
        };
        if meta.android.is_some() {
            continue;
        }
        let id = read_instance_id(&dir).unwrap_or_default();
        *counts.entry(id.clone()).or_insert(0usize) += 1;
        let mut h = Sha256::new();
        h.update(fs::read(dir.join("version.json")).map_err(|_| "inventory_failed")?);
        for name in [
            "Minecraft.Windows.exe",
            "MicrosoftGame.config",
            "resources.pri",
            "PreLoaderConfig.json",
            "bedrock_runtime_data",
            "PreLoader.dll",
            "mods/PreLoader/PreLoader.dll",
            "mods/LeviLamina/LeviLamina.dll",
            "mods/LeviLamina/manifest.json",
        ] {
            if let Ok(m) = dir.join(name).metadata() {
                h.update(m.len().to_le_bytes());
                h.update(m.last_write_time().to_le_bytes());
            }
        }
        let unsafe_assets = ["data", "Installers"].iter().any(|name| {
            let path = dir.join(name);
            path.exists() && (!plain(&path) || stamp_tree(&mut h, &path).is_err())
        });
        let display = dir.to_string_lossy();
        let row = json!({"id":id,"name":meta.name,"gameVersion":meta.game_version,"channel":meta.version_type,
            "locked":meta.bepack.is_some(),"type":meta.package_type.as_deref().unwrap_or("gdk"),"mode":meta.mode,"loaderVersion":meta.loader,
            "managedAllowed":meta.uses_copper_account() && meta.supports_copper_account(),
            "revision":format!("{:x}",h.finalize()),"path":display.strip_prefix(r"\\?\").unwrap_or(&display)});
        let mut row = row;
        if unsafe_assets {
            row["reason"] = json!("unsafe_assets");
        }
        rows.push((row, dir, meta));
    }
    for (v, _, _) in &mut rows {
        let id = text(v, "id")?;
        if id.is_empty() {
            v["reason"] = json!("id_missing");
        } else if counts[id] != 1 {
            v["reason"] = json!("duplicate_id");
        }
    }
    Ok(rows)
}
fn execute(k: &KernelContext, g: &Grant, p: &str, v: &Value, pipe: &mut File) -> ResultT<Value> {
    let action = text(v, "action")?;
    if action == "accounts.list" {
        let selected = k.settings().get::<String>("windows.xbox.selection");
        let accounts:Vec<_>=k.account().list_checked().map_err(|_|"accounts_unavailable")?.into_iter()
            .map(|a|json!({"id":key(p,&a.id),"gamertag":a.gamertag,"needsLogin":a.needs_login,
                "selected":selected.as_ref()==Some(&a.id),"availability":if a.xuid.is_some(){"candidate"}else{"unavailable"}})).collect();
        return Ok(
            json!({"profileKey":p,"defaultMode":if selected.is_some(){"managed"}else{"system"},"accounts":accounts}),
        );
    }
    let mut bases = inventory(k)?;
    if action == "bases.list" {
        return Ok(
            json!({"profileKey":p,"bases":bases.into_iter().map(|x|x.0).collect::<Vec<_>>()}),
        );
    }
    if !matches!(action, "launch.plan" | "account.prepare") {
        return Err(INVALID);
    }
    let source = text(v, "sourceId")?;
    let (base, root, meta) = bases
        .drain(..)
        .find(|x| x.0["id"] == source && x.0["reason"].is_null())
        .ok_or("instance_unavailable")?;
    if v["revision"] != base["revision"] || v["profileKey"] != p {
        return Err("source_changed");
    }
    if !meta.supports_copper_account()
        || !meta.version_type.eq_ignore_ascii_case("release")
        || meta.mode.as_deref() == Some("client")
        || meta.bepack.is_some()
    {
        return Err("unsupported_base");
    }
    let ctx = LaunchCtx::from_kernel(k);
    let login = match text(v, "account")? {
        "system" => Some(Login::System {}),
        "default" => None,
        alias => {
            if !meta.uses_copper_account() {
                return Err("managed_disabled");
            }
            let a = k
                .account()
                .list_checked()
                .map_err(|_| "accounts_unavailable")?
                .into_iter()
                .find(|a| key(p, &a.id) == alias)
                .ok_or("account_missing")?;
            if a.needs_login || a.xuid.is_none() {
                return Err("login_required");
            }
            Some(Login::Managed { account_id: a.id })
        }
    };
    let selected =
        super::resolve_managed_account(&ctx, &meta, login).map_err(|_| "account_unavailable")?;
    let identity = selected
        .as_ref()
        .map(|id| key(p, id))
        .unwrap_or_else(|| "system".into());
    if action == "launch.plan" {
        return Ok(json!({"identityKey":identity,"profileKey":p}));
    }
    if v["identityKey"] != identity {
        return Err("selection_changed");
    }
    let name = text(v, "cloneName")?;
    if !name.starts_with("cgl-")
        || !name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'.')
    {
        return Err(INVALID);
    }
    let dir = g.instances.join(name);
    if !plain(&dir)
        || dir.canonicalize().map_err(|_| DENIED)? != dir
        || dir.starts_with(root.parent().ok_or(DENIED)?)
        || root.starts_with(&dir)
    {
        return Err(DENIED);
    }
    let rec: Value =
        serde_json::from_slice(&fs::read(dir.join(".bedd/clone.json")).map_err(|_| DENIED)?)
            .map_err(|_| DENIED)?;
    if rec["source"] != "cgl"
        || rec["sourceId"] != source
        || rec["sourceRevision"] != base["revision"]
        || rec["profileKey"] != p
        || rec["identityKey"] != identity
        || rec["baseGameVersion"] != meta.game_version
    {
        return Err("clone_mismatch");
    }
    for (key, path) in [("home", &g.home), ("instances", &g.instances)] {
        if Path::new(text(v, key)?)
            .canonicalize()
            .map_err(|_| DENIED)?
            != *path
        {
            return Err(DENIED);
        }
    }
    // The approved BeDD process owns the game. No child process creation,
    // injection, native loader deployment or game session lease in CGL.
    let Some(id) = selected else {
        return Ok(json!({"identityKey":"system","profileKey":p}));
    };
    let payload = k
        .account()
        .prepare_windows_managed_session(&id)
        .map_err(|_| {
            // The account service marks explicit reauthentication failures.
            // Do not turn network, service, or storage failures into login prompts.
            match k.account().list_checked() {
                Ok(accounts) => match accounts.into_iter().find(|a| a.id == id) {
                    Some(account) if account.needs_login => "login_required",
                    Some(_) => "managed_session_failed",
                    None => "account_missing",
                },
                Err(_) => "accounts_unavailable",
            }
        })?;
    if payload.is_empty() || payload.len() > 256 * 1024 {
        return Err("invalid_session");
    }
    let info = json!({"identityKey":identity, "profileKey":p, "sessionSize":payload.len()});
    // Never encode the ephemeral game frame in a receipt or an account listing.
    send(pipe, json!({"data":info}))?;
    pipe.write_all(&payload).map_err(|_| "disconnected")?;
    Ok(info)
}

fn read_timed(pipe: &mut File, mut bytes: &mut [u8]) -> ResultT<()> {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !bytes.is_empty() {
        let mut available = 0;
        unsafe {
            ::windows::Win32::System::Pipes::PeekNamedPipe(
                HANDLE(pipe.as_raw_handle()),
                None,
                0,
                None,
                Some(&mut available),
                None,
            )
        }
        .map_err(|_| "disconnected")?;
        if Instant::now() >= deadline {
            return Err("timeout");
        }
        if available == 0 {
            std::thread::sleep(Duration::from_millis(10));
            continue;
        }
        let n = bytes.len().min(available as usize);
        pipe.read_exact(&mut bytes[..n])
            .map_err(|_| "disconnected")?;
        bytes = &mut bytes[n..];
    }
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn opaque_account_ids_are_profile_scoped() {
        assert_ne!(key("a", "one"), key("b", "one"));
        assert_ne!(key("a", "one"), key("a", "two"));
        assert_eq!(key("a", "one").len(), 64);
    }
    #[test]
    fn nested_asset_changes_revision() {
        let root = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        let sub = root.join("pack");
        fs::create_dir_all(&sub).unwrap();
        let digest = || {
            let mut h = Sha256::new();
            stamp_tree(&mut h, &root).unwrap();
            h.finalize()
        };
        let file = sub.join("asset");
        fs::write(&file, "a").unwrap();
        // Stabilize the fixture before checking the read-only inventory.
        {
            let handle = File::options().write(true).open(&file).unwrap();
            handle
                .set_modified(std::time::UNIX_EPOCH + Duration::from_secs(1_700_000_000))
                .unwrap();
            handle.sync_all().unwrap();
        }
        let before = digest();
        assert_eq!(before, digest());
        fs::write(&file, "changed").unwrap();
        assert_ne!(before, digest());
        fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn rejects_invalid_strings() {
        assert!(text(&json!({"label":"a\u{0}b"}), "label").is_err());
        assert!(text(&json!({}), "name").is_err());
    }
}
