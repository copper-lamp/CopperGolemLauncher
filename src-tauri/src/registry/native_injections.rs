//! Module-provided in-game mod registrations.
//!
//! A module's native backend asks the host, through `HostRequest` `game.inject.*`,
//! to inject one DLL that ships inside its own package. The launcher never scans
//! module directories: only explicit registrations are honoured, and the DLL always
//! stays inside the module install directory (it is never copied into a game instance).

use std::path::{Component, Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rusqlite::{params, Connection, OptionalExtension};
use serde::Serialize;
use sha2::{Digest, Sha256};

use crate::registry::native_backend::NativeError;

pub(crate) const GAME_INJECT: &str = "game:inject";

/// Registrations that the backend may issue during the short-lived probe session too:
/// the probe is how the module reports its intent before any page is opened.
pub(crate) fn is_probe_method(method: &str) -> bool {
    matches!(
        method,
        "game.inject.status" | "game.inject.register" | "game.inject.unregister"
    )
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RegisteredInjection {
    pub module_id: String,
    pub platform: String,
    pub relative_path: String,
    pub sha256: String,
}

pub(crate) fn supported_platform() -> &'static str {
    if cfg!(all(windows, target_arch = "x86_64")) {
        "windows-x86_64"
    } else if cfg!(all(windows, target_arch = "aarch64")) {
        "windows-aarch64"
    } else {
        ""
    }
}

pub(crate) fn unsupported_platform() -> NativeError {
    NativeError::new("unsupported_platform", "this launcher build cannot inject game mods")
}

fn invalid_args(message: &str) -> NativeError {
    NativeError::new("invalid_args", message)
}

fn storage_error() -> NativeError {
    NativeError::new("storage_unavailable", "injection registry is unavailable")
}

fn not_found(message: &str) -> NativeError {
    NativeError::new("not_found", message)
}

fn open(host_root: &Path) -> Result<Connection, NativeError> {
    if !host_root.is_absolute() {
        return Err(storage_error());
    }
    std::fs::create_dir_all(host_root).map_err(|_| storage_error())?;
    let db = Connection::open(host_root.join("native-grants.sqlite3")).map_err(|_| storage_error())?;
    db.busy_timeout(Duration::from_secs(2)).map_err(|_| storage_error())?;
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS mod_injections (
            module_id TEXT NOT NULL,
            platform TEXT NOT NULL,
            relative_path TEXT NOT NULL,
            sha256 TEXT NOT NULL,
            mod_version TEXT,
            updated_at INTEGER NOT NULL,
            PRIMARY KEY (module_id, platform)
        );",
    )
    .map_err(|_| storage_error())?;
    Ok(db)
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|value| value.as_millis() as i64)
        .unwrap_or_default()
}

/// Reject absolute paths, drive prefixes, `.`/`..` and backslashes before touching the disk.
fn safe_relative(relative: &str, platform: &str) -> Result<(), NativeError> {
    if relative.is_empty() || relative.len() > 512 || relative.contains('\\') || relative.starts_with('/') {
        return Err(invalid_args("injection path must be a forward-slash relative path"));
    }
    if !relative.starts_with(&format!("mods/{platform}/")) {
        return Err(invalid_args("injection path must live under mods/<platform>/"));
    }
    if !relative.to_ascii_lowercase().ends_with(".dll") {
        return Err(invalid_args("only .dll files can be registered for injection"));
    }
    if !Path::new(relative)
        .components()
        .all(|component| matches!(component, Component::Normal(_)))
    {
        return Err(invalid_args("injection path must not contain . or .. segments"));
    }
    Ok(())
}

/// Resolve a registered DLL inside `<modules>/<module_id>/`, keeping it inside that root
/// even when a symlink or junction is involved.
fn resolve(modules_root: &Path, module_id: &str, relative: &str) -> Result<PathBuf, NativeError> {
    if !crate::registry::modules::is_valid_module_id(module_id) {
        return Err(invalid_args("invalid module id"));
    }
    let module_dir = modules_root.join(module_id);
    let module_root = std::fs::canonicalize(&module_dir)
        .map_err(|_| not_found("module install directory is missing"))?;
    let path = std::fs::canonicalize(module_dir.join(relative))
        .map_err(|_| not_found("registered mod dll is missing"))?;
    if !path.starts_with(&module_root) {
        return Err(NativeError::new(
            "path_denied",
            "registered mod dll escapes the module directory",
        ));
    }
    if !path.is_file() {
        return Err(not_found("registered mod dll is not a file"));
    }
    Ok(path)
}

fn sha256_file(path: &Path) -> Result<String, NativeError> {
    use std::io::Read;

    let mut file = std::fs::File::open(path).map_err(|_| storage_error())?;
    let mut hasher = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let read = file.read(&mut buffer).map_err(|_| storage_error())?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(format!("{:x}", hasher.finalize()))
}

pub(crate) fn register(
    host_root: &Path,
    modules_root: &Path,
    module_id: &str,
    platform: &str,
    relative_path: &str,
    expected_sha256: &str,
    mod_version: Option<&str>,
) -> Result<PathBuf, NativeError> {
    if platform != supported_platform() {
        return Err(unsupported_platform());
    }
    safe_relative(relative_path, platform)?;
    let path = resolve(modules_root, module_id, relative_path)?;
    let digest = sha256_file(&path)?;
    if !digest.eq_ignore_ascii_case(expected_sha256) {
        return Err(NativeError::new(
            "integrity_failed",
            "registered mod dll does not match the declared sha256",
        ));
    }
    let db = open(host_root)?;
    db.execute(
        "INSERT INTO mod_injections(module_id, platform, relative_path, sha256, mod_version, updated_at)
         VALUES(?1, ?2, ?3, ?4, ?5, ?6)
         ON CONFLICT(module_id, platform) DO UPDATE SET
             relative_path = excluded.relative_path,
             sha256 = excluded.sha256,
             mod_version = excluded.mod_version,
             updated_at = excluded.updated_at",
        params![module_id, platform, relative_path, digest, mod_version, now_ms()],
    )
    .map_err(|_| storage_error())?;
    Ok(path)
}

pub(crate) fn unregister(
    host_root: &Path,
    module_id: &str,
    platform: &str,
) -> Result<bool, NativeError> {
    // Never report a successful removal for a platform this build cannot inject
    // into: an Android module would otherwise see a clean "removed" answer.
    if platform != supported_platform() {
        return Err(unsupported_platform());
    }
    let db = open(host_root)?;
    let changed = db
        .execute(
            "DELETE FROM mod_injections WHERE module_id = ?1 AND platform = ?2",
            params![module_id, platform],
        )
        .map_err(|_| storage_error())?;
    Ok(changed > 0)
}

pub(crate) fn status(
    host_root: &Path,
    module_id: &str,
    platform: &str,
) -> Result<bool, NativeError> {
    let db = open(host_root)?;
    let registered = db
        .query_row(
            "SELECT 1 FROM mod_injections WHERE module_id = ?1 AND platform = ?2",
            params![module_id, platform],
            |_| Ok(()),
        )
        .optional()
        .map_err(|_| storage_error())?
        .is_some();
    Ok(registered)
}

pub(crate) fn list(host_root: &Path) -> Result<Vec<RegisteredInjection>, NativeError> {
    let db = open(host_root)?;
    let mut statement = db
        .prepare("SELECT module_id, platform, relative_path, sha256 FROM mod_injections ORDER BY module_id")
        .map_err(|_| storage_error())?;
    let rows = statement
        .query_map([], |row| {
            Ok(RegisteredInjection {
                module_id: row.get(0)?,
                platform: row.get(1)?,
                relative_path: row.get(2)?,
                sha256: row.get(3)?,
            })
        })
        .map_err(|_| storage_error())?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_| storage_error())?;
    Ok(rows)
}

/// Resolve and re-verify a registration at launch time.
pub(crate) fn resolve_registered(
    modules_root: &Path,
    row: &RegisteredInjection,
) -> Result<PathBuf, NativeError> {
    safe_relative(&row.relative_path, &row.platform)?;
    let path = resolve(modules_root, &row.module_id, &row.relative_path)?;
    let digest = sha256_file(&path)?;
    if !digest.eq_ignore_ascii_case(&row.sha256) {
        return Err(NativeError::new(
            "integrity_failed",
            "registered mod dll changed after registration",
        ));
    }
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_root(tag: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!("copper-inject-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        path
    }

    #[test]
    fn rejects_unsafe_paths() {
        let platform = supported_platform();
        assert!(safe_relative("../evil.dll", platform).is_err());
        assert!(safe_relative("/abs/a.dll", platform).is_err());
        assert!(safe_relative("mods/windows-x86_64/../../evil.dll", platform).is_err());
        assert!(safe_relative("mods/windows-x86_64/a.exe", platform).is_err());
        assert!(safe_relative("mods/windows-x86_64/a.dll", platform).is_ok());
    }

    #[test]
    fn register_roundtrip_and_hash_guard() {
        let data = temp_root("data");
        let modules = temp_root("modules");
        let module_id = "copper-lamp.player";
        let platform = supported_platform();
        let relative = format!("mods/{platform}/TestMod.dll");
        let dll = modules.join(module_id).join(&relative);
        std::fs::create_dir_all(dll.parent().unwrap()).unwrap();
        std::fs::write(&dll, b"module-dll").unwrap();
        let digest = sha256_file(&dll).unwrap();
        let host = data.join("host");

        let resolved = register(
            &host,
            &modules,
            module_id,
            platform,
            &relative,
            &digest,
            Some("0.1.0"),
        )
        .unwrap();
        assert!(resolved.ends_with("TestMod.dll"));
        assert!(status(&host, module_id, platform).unwrap());

        let rows = list(&host).unwrap();
        assert_eq!(rows.len(), 1);
        assert!(resolve_registered(&modules, &rows[0]).is_ok());

        std::fs::write(&dll, b"tampered").unwrap();
        assert!(resolve_registered(&modules, &rows[0]).is_err());

        assert!(unregister(&host, module_id, platform).unwrap());
        assert!(!status(&host, module_id, platform).unwrap());

        let _ = std::fs::remove_dir_all(&data);
        let _ = std::fs::remove_dir_all(&modules);
    }
}
