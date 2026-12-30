//! Source adapters for directly launching prepared Windows GDK instances.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use serde_json::Value;
use sha2::{Digest, Sha256};

use super::{launch, VersionMetaUpdate};
use crate::{
    error::KernelError,
    services::{instance_layout, instance_query::VersionView},
    state::KernelContext,
};

const ID_PREFIX: &str = "external-gdk-";
const GAME_EXE: &str = "Minecraft.Windows.exe";

#[derive(Clone, Copy, PartialEq, Eq)]
enum Source {
    Levi,
    Bb,
}

impl Source {
    fn key(self) -> &'static str {
        match self {
            Self::Levi => "levilauncher",
            Self::Bb => "bedrockboot",
        }
    }

    fn setting(self) -> &'static str {
        match self {
            Self::Levi => "game.compat_levi_directory",
            Self::Bb => "game.compat_bb_directory",
        }
    }

    fn config(self) -> &'static str {
        match self {
            Self::Levi => "version.json",
            Self::Bb => "config/BedrockBoot2/config.json",
        }
    }

    fn option_keys(self) -> [&'static str; 3] {
        match self {
            Self::Levi => ["enableIsolation", "enableEditorMode", "enableConsole"],
            Self::Bb => ["isVersionIsolated", "isEditModel", "isConsole"],
        }
    }
}

pub(crate) struct ExternalInstance {
    pub(crate) path: PathBuf,
    pub(crate) view: VersionView,
    pub(crate) args: Vec<String>,
    pub(crate) env: Vec<(String, String)>,
    source: Source,
    bb_isolated_path: Option<PathBuf>,
}

fn invalid(message: &str) -> KernelError {
    KernelError::InvalidArgument(message.into())
}

fn path_key(path: &Path) -> String {
    path.to_string_lossy().to_lowercase()
}

fn instance_id(source: Source, path: &Path) -> String {
    format!(
        "{ID_PREFIX}{}-{:x}",
        source.key(),
        Sha256::digest(path_key(path))
    )
}

pub(crate) fn is_id(id: &str) -> bool {
    [Source::Levi, Source::Bb].iter().any(|source| {
        id.strip_prefix(ID_PREFIX)
            .and_then(|rest| rest.strip_prefix(source.key()))
            .and_then(|rest| rest.strip_prefix('-'))
            .is_some_and(|hash| hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit()))
    })
}

pub(crate) fn list(kernel: &KernelContext) -> Vec<VersionView> {
    let mut views: Vec<_> = scan(kernel, None)
        .into_iter()
        .map(|inst| inst.view)
        .collect();
    views.sort_by(|a, b| {
        a.display_name
            .cmp(&b.display_name)
            .then_with(|| a.name.cmp(&b.name))
    });
    views
}

pub(crate) fn resolve(kernel: &KernelContext, id: &str) -> Result<ExternalInstance, KernelError> {
    if !is_id(id) {
        return Err(invalid("无效的兼容实例 ID"));
    }
    scan(kernel, Some(id))
        .pop()
        .ok_or_else(|| invalid("兼容实例已不存在或已不在当前兼容目录内"))
}

fn scan(kernel: &KernelContext, id: Option<&str>) -> Vec<ExternalInstance> {
    let native_root = kernel.versions_root().canonicalize().ok();
    let native_key = native_root.as_deref().map(path_key);
    let mut registrations = None;
    let mut result = Vec::new();
    for source in [Source::Levi, Source::Bb] {
        let setting = kernel
            .settings()
            .get_or::<String>(source.setting(), String::new());
        let configured = Path::new(setting.trim());
        if !configured.is_absolute() {
            continue;
        }
        let Ok(root) = configured.canonicalize() else {
            continue;
        };
        let Ok(entries) = fs::read_dir(&root) else {
            continue;
        };
        for entry in entries.flatten() {
            if !entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                continue;
            }
            let Ok(path) = entry.path().canonicalize() else {
                continue;
            };
            if path.parent() != Some(root.as_path()) {
                continue;
            }
            let candidate_key = path_key(&path);
            if native_key
                .as_ref()
                .is_some_and(|native| Path::new(&candidate_key).starts_with(Path::new(native)))
            {
                continue;
            }
            if id.is_some_and(|wanted| instance_id(source, &path) != wanted) {
                continue;
            }
            let Some(instance) = read_instance(source, path) else {
                continue;
            };
            // Loose registration needs an AppxManifest. Its presence alone does not mean registered.
            if instance.path.join("AppxManifest.xml").is_file()
                && registrations
                    .get_or_insert_with(registered_locations)
                    .as_ref()
                    .is_none_or(|paths| paths.contains(&candidate_key))
            {
                continue;
            }
            if result
                .iter()
                .any(|other: &ExternalInstance| other.path == instance.path)
            {
                continue;
            }
            result.push(instance);
            if id.is_some() {
                return result;
            }
        }
    }
    result
}

fn registered_locations() -> Option<Vec<String>> {
    use windows::Win32::System::WinRT::{RoInitialize, RoUninitialize, RO_INIT_MULTITHREADED};

    // WinRT initialization is thread-local; do not change the caller apartment.
    std::thread::Builder::new()
        .name("copper-compat-registrations".into())
        .spawn(|| {
            unsafe { RoInitialize(RO_INIT_MULTITHREADED) }.ok()?;
            let paths = query_registered_locations();
            unsafe { RoUninitialize() };
            paths
        })
        .ok()?
        .join()
        .ok()?
}

fn query_registered_locations() -> Option<Vec<String>> {
    use windows::{core::HSTRING, Management::Deployment::PackageManager};
    let manager = PackageManager::new().ok()?;
    let packages = manager.FindPackagesByUserSecurityId(&HSTRING::new()).ok()?;
    Some(
        packages
            .into_iter()
            .filter_map(|package| {
                let location = package.InstalledLocation().ok()?.Path().ok()?;
                PathBuf::from(location.to_string_lossy())
                    .canonicalize()
                    .ok()
                    .as_deref()
                    .map(path_key)
            })
            .collect(),
    )
}

fn text<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value
        .get(key)?
        .as_str()
        .map(str::trim)
        .filter(|v| !v.is_empty())
}

fn enabled(value: &Value, key: &str, default: bool) -> bool {
    match value.get(key) {
        Some(Value::Bool(on)) => *on,
        Some(Value::String(on)) if on.eq_ignore_ascii_case("true") => true,
        Some(Value::String(on)) if on.eq_ignore_ascii_case("false") => false,
        Some(Value::Number(on)) => on.as_i64().map_or(default, |n| n != 0),
        _ => default,
    }
}

fn read_json(path: &Path) -> Result<Value, KernelError> {
    let data = fs::read(path)?;
    Ok(serde_json::from_slice(
        data.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(&data),
    )?)
}

fn instance_file(path: &Path, rel: &str) -> Option<PathBuf> {
    let file = path.join(rel);
    let resolved = file.canonicalize().ok()?;
    (resolved.starts_with(path) && resolved.is_file()).then_some(resolved)
}

fn source_config(path: &Path, source: Source) -> Option<PathBuf> {
    if source == Source::Levi {
        if let Some(current) = instance_file(path, ".levilauncher/instance.json") {
            return Some(current);
        }
    }
    instance_file(path, source.config())
}

fn read_instance(source: Source, path: PathBuf) -> Option<ExternalInstance> {
    instance_file(&path, GAME_EXE)?;
    instance_file(&path, "MicrosoftGame.config")?;
    let raw = read_json(&source_config(&path, source)?).ok()?;
    let folder_name = path.file_name()?.to_string_lossy();
    let (info, settings, version_key, name_key, type_key) = match source {
        Source::Levi => {
            if text(&raw, "packageType").is_some_and(|v| !v.eq_ignore_ascii_case("gdk")) {
                return None;
            }
            (&raw, &raw, "gameVersion", "name", "type")
        }
        Source::Bb => {
            let info = raw.get("info")?;
            if text(info, "buildType").is_some_and(|v| !v.eq_ignore_ascii_case("gdk")) {
                return None;
            }
            (
                info,
                raw.get("config")?,
                "version",
                "versionName",
                "versionType",
            )
        }
    };
    if [&raw, info, settings]
        .into_iter()
        .any(|v| enabled(v, "registered", false) || enabled(v, "isRegistered", false))
    {
        return None;
    }
    let version = text(info, version_key)?;
    let channel = version_type(source, info, type_key, &path);
    let [isolation_key, editor_key, console_key] = source.option_keys();
    let editor = enabled(settings, editor_key, false);
    let editor_supported = instance_layout::supports_editor_mode(version, channel);
    let (args, env) = match source {
        Source::Levi => {
            let mut args =
                launch::parse_launch_args(text(settings, "launchArgs").unwrap_or_default());
            if editor {
                args.extend(["-Editor".into(), "true".into()]);
            }
            (
                args,
                launch::user_env(text(settings, "envVars").unwrap_or_default()),
            )
        }
        Source::Bb => {
            let mut args = Vec::new();
            if editor {
                args.push("minecraft://creator/?Editor=true".into());
            }
            args.extend(windows_args(
                text(settings, "otherCommand").unwrap_or_default(),
            ));
            (args, Vec::new())
        }
    };
    let loader = loader_version(&path);
    let bb_isolated_path = settings
        .get("isolatedConfig")
        .and_then(|v| text(v, "isolatedFolderStr"))
        .map(PathBuf::from)
        .filter(|path| path.is_absolute());
    Some(ExternalInstance {
        view: VersionView {
            name: instance_id(source, &path),
            source: Some(source.key().into()),
            display_name: Some(text(info, name_key).unwrap_or(&folder_name).into()),
            game_version: version.into(),
            version_type: channel.into(),
            is_android: false,
            show_mod_panel: true,
            enable_isolation: enabled(settings, isolation_key, true),
            enable_editor_mode: editor,
            enable_console: enabled(settings, console_key, false),
            use_copper_account: false,
            copper_account_supported: false,
            editor_supported,
            registered: false,
            mode: if loader.is_some() { "levi" } else { "original" }.into(),
            loader,
            created_at: text(info, "createdAt").unwrap_or_default().into(),
            client_id: None,
            client_dll: None,
            logo_data_url: None,
            folder: path.to_string_lossy().into_owned(),
            compatibility: None,
        },
        path,
        args,
        env,
        source,
        bb_isolated_path,
    })
}

fn version_type(source: Source, info: &Value, key: &str, path: &Path) -> &'static str {
    match text(info, key).map(str::to_ascii_lowercase).as_deref() {
        Some("preview") => "preview",
        Some("beta") => "beta",
        Some("release") => "release",
        _ if source == Source::Bb => {
            // BB serializes .NET enums numerically. MicrosoftGame.config also identifies
            // Preview by its package identity, independently of the numeric enum order.
            let xml = fs::read_to_string(path.join("MicrosoftGame.config")).unwrap_or_default();
            if xml.to_ascii_lowercase().contains("minecraftwindowsbeta") {
                "preview"
            } else {
                "release"
            }
        }
        _ => "release",
    }
}

fn loader_version(path: &Path) -> Option<String> {
    let manifest = read_json(&instance_file(path, "mods/LeviLamina/manifest.json")?).ok()?;
    let version = text(&manifest, "version")?;
    Some(version.trim_start_matches('v').into())
}

fn windows_args(raw: &str) -> Vec<String> {
    use windows::{
        core::PCWSTR,
        Win32::{
            Foundation::{LocalFree, HLOCAL},
            UI::Shell::CommandLineToArgvW,
        },
    };
    let line: Vec<u16> = format!("minecraft {raw}")
        .encode_utf16()
        .chain([0])
        .collect();
    let mut count = 0;
    // The argument vector and its strings occupy one LocalFree allocation.
    unsafe {
        let argv = CommandLineToArgvW(PCWSTR(line.as_ptr()), &mut count);
        if argv.is_null() {
            return Vec::new();
        }
        let args = std::slice::from_raw_parts(argv, count as usize)
            .iter()
            .skip(1)
            .map(|arg| {
                arg.to_string()
                    .unwrap_or_else(|_| String::from_utf16_lossy(arg.as_wide()))
            })
            .collect();
        let _ = LocalFree(HLOCAL(argv.cast()));
        args
    }
}

impl ExternalInstance {
    pub(crate) fn data_root(&self) -> Result<PathBuf, KernelError> {
        let channel_dir = if self.view.version_type == "preview"
            || (self.source == Source::Bb && self.view.version_type == "beta")
        {
            "Minecraft Bedrock Preview"
        } else {
            "Minecraft Bedrock"
        };
        if !self.view.enable_isolation {
            return std::env::var_os("APPDATA")
                .map(PathBuf::from)
                .filter(|path| path.is_absolute())
                .map(|path| path.join(channel_dir))
                .ok_or_else(|| invalid("找不到游戏的 AppData 数据目录"));
        }
        if self.source == Source::Bb {
            let path = self
                .bb_isolated_path
                .as_ref()
                .ok_or_else(|| invalid("BedrockBoot 实例未保存实际隔离目录"))?;
            let preview = path.join(" Preview");
            if channel_dir.ends_with("Preview")
                && !path.join("Users").is_dir()
                && preview.join("Users").is_dir()
            {
                return Ok(preview);
            }
            return Ok(path.clone());
        }
        let standard = self.path.join(channel_dir);
        let flat = &self.path;
        if flat.join("Users").is_dir() && !standard.join("Users").is_dir() {
            return Ok(flat.clone());
        }
        if standard.join("Users").is_dir() || self.view.game_version == "1.26.0.24" {
            return Ok(
                if self.view.game_version == "1.26.0.24" && !standard.join("Users").is_dir() {
                    self.path.join("Minecraft Bedrock Preview")
                } else {
                    standard
                },
            );
        }
        if instance_layout::parse_version(&self.view.game_version)
            .is_some_and(|v| v >= [1, 26, 0, 0])
        {
            return Ok(flat.clone());
        }
        Ok(standard)
    }

    pub(crate) fn save(&self, update: &VersionMetaUpdate) -> Result<(), KernelError> {
        if update.show_mod_panel.is_some() || update.reset_mod_panel == Some(true) {
            return Err(invalid("android_mod_panel_unsupported"));
        }
        let values = [
            update.enable_isolation,
            update.enable_editor_mode,
            update.enable_console,
        ];
        if values.iter().all(Option::is_none) {
            return Ok(());
        }
        let path = source_config(&self.path, self.source)
            .ok_or_else(|| invalid("兼容实例配置文件不存在"))?;
        let mut raw = read_json(&path)?;
        let settings = match self.source {
            Source::Levi => raw.as_object_mut(),
            Source::Bb => raw.get_mut("config").and_then(Value::as_object_mut),
        }
        .ok_or_else(|| invalid("兼容实例配置格式无效"))?;
        if self.source == Source::Bb && update.enable_isolation == Some(true) {
            let saved = settings
                .get("isolatedConfig")
                .and_then(|v| text(v, "isolatedFolderStr"));
            if !saved.is_some_and(|path| Path::new(path).is_absolute()) {
                return Err(invalid("BedrockBoot 实例未保存实际隔离目录"));
            }
        }
        let mut changed = false;
        for (key, value) in self.source.option_keys().into_iter().zip(values) {
            if let Some(value) = value {
                if settings.get(key) != Some(&Value::Bool(value)) {
                    settings.insert(key.into(), Value::Bool(value));
                    changed = true;
                }
            }
        }
        if changed {
            let mut tmp =
                tempfile::NamedTempFile::new_in(path.parent().expect("config has parent"))?;
            serde_json::to_writer_pretty(&mut tmp, &raw)?;
            tmp.write_all(b"\n")?;
            tmp.persist(path).map_err(|e| e.error)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn fixture(source: Source, raw: Value) -> (tempfile::TempDir, PathBuf) {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("实例");
        let config = path.join(source.config());
        fs::create_dir_all(config.parent().unwrap()).unwrap();
        fs::write(path.join(GAME_EXE), []).unwrap();
        fs::write(path.join("MicrosoftGame.config"), "<Game/>").unwrap();
        fs::write(config, raw.to_string()).unwrap();
        let path = path.canonicalize().unwrap();
        (root, path)
    }

    #[test]
    fn levi_options_layout_and_loader() {
        let (_root, path) = fixture(
            Source::Levi,
            json!({
                "name":"Levi", "gameVersion":"1.21.90.1", "type":"release",
                "enableEditorMode":true, "launchArgs":"--label \"two words\"",
                "envVars":"A=x=y\nB=two", "unknown": {"kept": true}
            }),
        );
        fs::create_dir_all(path.join("mods/LeviLamina")).unwrap();
        fs::write(
            path.join("mods/LeviLamina/manifest.json"),
            r#"{"version":"v1.2.3"}"#,
        )
        .unwrap();
        let instance = read_instance(Source::Levi, path.clone()).unwrap();
        assert_eq!(instance.view.loader.as_deref(), Some("1.2.3"));
        assert_eq!(instance.args, ["--label", "two words", "-Editor", "true"]);
        assert_eq!(instance.env[0], ("A".into(), "x=y".into()));
        assert_eq!(
            instance.data_root().unwrap(),
            path.join("Minecraft Bedrock")
        );
        fs::create_dir(path.join("Users")).unwrap();
        assert_eq!(instance.data_root().unwrap(), path);
        instance
            .save(&VersionMetaUpdate {
                enable_console: Some(true),
                ..Default::default()
            })
            .unwrap();
        let updated = read_json(&path.join("version.json")).unwrap();
        assert_eq!(updated["enableConsole"], true);
        assert_eq!(updated["unknown"]["kept"], true);
    }

    #[test]
    fn levi_reads_and_updates_nested_instance_config() {
        let (_root, path) = fixture(
            Source::Levi,
            json!({"gameVersion":"1.26.51.01", "packageType":"gdk"}),
        );
        let nested = path.join(".levilauncher/instance.json");
        fs::create_dir(nested.parent().unwrap()).unwrap();
        fs::write(
            &nested,
            r#"{"gameVersion":"1.26.51.01","packageType":"gdk","enableConsole":false,"kept":42}"#,
        )
        .unwrap();
        let instance = read_instance(Source::Levi, path.clone()).unwrap();
        instance
            .save(&VersionMetaUpdate {
                enable_console: Some(true),
                ..Default::default()
            })
            .unwrap();
        let updated = read_json(&nested).unwrap();
        assert_eq!(updated["enableConsole"], true);
        assert_eq!(updated["kept"], 42);
        assert_eq!(
            read_json(&path.join("version.json")).unwrap()["enableConsole"],
            Value::Null
        );
    }

    #[test]
    fn bb_numeric_enums_use_manifest_and_preserve_saved_isolation_root() {
        let data = tempfile::tempdir().unwrap();
        let (_root, path) = fixture(
            Source::Bb,
            json!({
                "info":{"version":"1.26.0.24", "buildType":0, "versionType":1, "versionName":"BB"},
                "config":{"isEditModel":true, "otherCommand":"--tag \"a b\" \"\"",
                    "isolatedConfig":{"isolatedFolderStr":data.path()}, "other":17},
                "playerData":{"totalSessions":5}
            }),
        );
        fs::write(
            path.join("MicrosoftGame.config"),
            r#"<Identity Name="Microsoft.MinecraftWindowsBeta"/>"#,
        )
        .unwrap();
        let instance = read_instance(Source::Bb, path.clone()).unwrap();
        assert_eq!(instance.view.version_type, "preview");
        assert_eq!(
            instance.args,
            ["minecraft://creator/?Editor=true", "--tag", "a b", ""]
        );
        assert_eq!(instance.data_root().unwrap(), data.path());
        fs::create_dir_all(data.path().join(" Preview/Users")).unwrap();
        assert_eq!(instance.data_root().unwrap(), data.path().join(" Preview"));
        instance
            .save(&VersionMetaUpdate {
                enable_editor_mode: Some(false),
                ..Default::default()
            })
            .unwrap();
        let updated = read_json(&path.join(Source::Bb.config())).unwrap();
        assert_eq!(updated["config"]["isEditModel"], false);
        assert_eq!(updated["config"]["other"], 17);
        assert_eq!(updated["playerData"]["totalSessions"], 5);
    }

    #[test]
    fn excludes_registered_or_non_gdk_and_ids_do_not_follow_matching_names() {
        let (_first, a) = fixture(
            Source::Levi,
            json!({"gameVersion":"1.26.0.50", "registered":true}),
        );
        let (_second, b) = fixture(
            Source::Levi,
            json!({"gameVersion":"1.26.0.50", "packageType":"uwp"}),
        );
        assert!(read_instance(Source::Levi, a.clone()).is_none());
        assert!(read_instance(Source::Levi, b.clone()).is_none());
        assert!(is_id(&instance_id(Source::Levi, &a)));
        assert_ne!(instance_id(Source::Levi, &a), instance_id(Source::Levi, &b));
        assert_ne!(instance_id(Source::Levi, &a), instance_id(Source::Bb, &a));
        assert!(!is_id("external-gdk-levilauncher-../实例"));
    }
}
