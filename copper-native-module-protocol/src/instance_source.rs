//! Read-only access to launcher-managed Bedrock instance content.
//!
//! The native module declares [CAPABILITY] and sends the methods below as
//! HostRequest messages. File handles belong to the current native session.

use serde::{Deserialize, Serialize};

pub const CAPABILITY: &str = "instance.source.read";
pub const LIST: &str = "instance.source.list";
pub const GET: &str = "instances.get";
pub const GET_SELECTED: &str = "instances.getSelected";
pub const SELECT: &str = "instances.select";
pub const SELECT_CAPABILITY: &str = "instances.selection.write";
pub const GAME_LAUNCH: &str = "game.launch";
pub const GAME_LAUNCH_CAPABILITY: &str = "game.launch";
pub const GAME_STATUS: &str = "game.status";
pub const GAME_STOP: &str = "game.stop";
pub const WORLDS_LIST: &str = "worlds.list";
pub const WORLDS_EXPORT: &str = "worlds.export";
pub const CONTENT_LIST: &str = "content.list";
pub const BACKUP_EXPORT: &str = "instances.backup.export";

#[derive(Debug, Deserialize, Serialize)]
pub struct BackupExportResponse { pub saved: bool }

#[derive(Debug, Deserialize, Serialize)]
pub struct GameStatusResponse { pub running: bool }

#[derive(Debug, Deserialize, Serialize)]
pub struct GameStopResponse { pub stopped: bool }

#[derive(Debug, Deserialize, Serialize)]
pub struct WorldExportResponse { pub saved: bool }

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorldRef { pub instance_id: String, pub folder: String }

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InstalledContentEntry {
    pub id: String,
    pub kind: String,
    pub name: String,
    pub is_directory: bool,
}
pub const RECORDS_DESCRIBE: &str = "kernel.records.describe";
pub const RECORDS_READ: &str = "kernel.records.read";
pub const RECORDS_PATCH: &str = "kernel.records.patch";
pub const RECORDS_READ_CAPABILITY: &str = "kernel.instances.fields.read";
pub const RECORDS_WRITE_CAPABILITY: &str = "kernel.instances.fields.write";

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct InstanceFieldsPatch {
    pub instance_id: String,
    pub revision: String,
    pub fields: InstanceFieldsUpdate,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct InstanceFieldsUpdate {
    pub enable_editor_mode: Option<bool>,
    pub enable_console: Option<bool>,
    pub notes: Option<String>,
    pub tags: Option<Vec<String>>,
    pub group: Option<String>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InstanceFields {
    pub instance_id: String,
    pub revision: String,
    pub enable_editor_mode: bool,
    pub enable_console: bool,
    #[serde(default)]
    pub notes: String,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub group: String,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum QuickPlay {
    World { folder: String },
    Server { address: String, port: u16 },
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct InstanceRef { pub instance_id: String }

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorldEntry { pub folder: String, pub name: String }

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SelectInstanceRequest { pub instance_id: Option<String> }

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LaunchInstanceRequest {
    pub instance_id: String,
    pub quick_play: Option<QuickPlay>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LaunchInstanceResponse {
    pub instance_id: String,
    /// The platform accepted the request; this does not mean the game is running.
    pub accepted: bool,
}
pub const LOCATION_PATH: &str = "locations.resolvePath";
pub const LOCATION_PATH_CAPABILITY: &str = "locations.path.read";
pub const LOCATION_RESOLVE: &str = "locations.resolve";
pub const LOCATION_LIST: &str = "locations.list";
pub const LOCATION_READ_CAPABILITY: &str = "locations.content.read";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum ContentLocation { ResourcePacks, BehaviorPacks, InstanceRoot }

pub const INSTANCE_TREE_READ: &str = "instances.files.read";
pub const LOCATION_BROWSE: &str = "locations.browse";

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BrowseLocationRequest {
    pub handle: String,
    #[serde(default)]
    pub directory: String,
    pub after: Option<String>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BrowseLocationResponse {
    pub entries: Vec<LocationEntry>,
    pub next_after: Option<String>,
}

#[cfg(test)]
#[test]
fn instance_root_browse_wire_contract() {
    let resolve: ResolveLocationRequest = serde_json::from_str(r#"{"instanceId":"id","kind":"instanceRoot"}"#).unwrap();
    assert_eq!(resolve.kind, ContentLocation::InstanceRoot);
    let browse: BrowseLocationRequest = serde_json::from_str(r#"{"handle":"id","directory":"custom/config","after":"first"}"#).unwrap();
    assert_eq!(browse.directory, "custom/config");
    assert_eq!(browse.after.as_deref(), Some("first"));
    assert!(serde_json::from_str::<BrowseLocationRequest>(r#"{"handle":"id","instanceId":"other"}"#).is_err());
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ResolveLocationRequest { pub instance_id: String, pub kind: ContentLocation }

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct LocationHandle { pub handle: String }

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct LocationEntry { pub name: String, pub directory: bool }

#[cfg(test)]
#[test]
fn managed_location_wire_contract() {
    let request: ResolveLocationRequest = serde_json::from_str(r#"{"instanceId":"id","kind":"resourcePacks"}"#).unwrap();
    assert_eq!(request.kind, ContentLocation::ResourcePacks);
    assert!(serde_json::from_str::<ResolveLocationRequest>(r#"{"instanceId":"id","kind":"data"}"#).is_err());
    assert!(serde_json::from_str::<LocationHandle>(r#"{"handle":"id","path":"outside"}"#).is_err());
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase", deny_unknown_fields)]
pub enum LocationPathRequest {
    Data {},
    Cache {},
    Logs {},
    Instance { #[serde(rename = "instanceId")] instance_id: String },
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct LocationPathResponse {
    /// Absolute path, not a file access grant. Instance paths also support Android.
    pub path: String,
}

#[cfg(test)]
#[test]
fn location_path_wire_contract() {
    let request = serde_json::from_str::<LocationPathRequest>(r#"{"kind":"instance","instanceId":"selected"}"#).unwrap();
    assert!(matches!(request, LocationPathRequest::Instance { instance_id } if instance_id == "selected"));
    for invalid in [r#"{"kind":"data","path":"other"}"#, r#"{"kind":"instance"}"#, r#"{"kind":"database"}"#] {
        assert!(serde_json::from_str::<LocationPathRequest>(invalid).is_err());
    }
}
pub const SCAN: &str = "instance.source.scan";
pub const SNAPSHOT: &str = "instance.source.snapshot";
pub const READ: &str = "instance.source.read";
pub const MAX_READ_LENGTH: usize = 256 * 1024;
pub const MAX_SKIP_PROTECTED_DIRS: usize = 256;

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ListRequest {}

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ListResponse {
    pub instances: Vec<Instance>,
}

/// No selection (or a selection outside the managed inventory) serializes as null.
pub type SelectedInstanceResponse = Option<Instance>;

#[cfg(test)]
#[test]
fn selected_instance_wire_contract() {
    assert!(serde_json::from_str::<ListRequest>(r#"{"instanceId":"other"}"#).is_err());
    assert_eq!(serde_json::to_value(SelectedInstanceResponse::None).unwrap(), serde_json::Value::Null);
    let selected: SelectedInstanceResponse = serde_json::from_str(
        r#"{"id":"opaque","name":"World","gameVersion":"1.26","platform":"windows"}"#,
    ).unwrap();
    assert_eq!(selected.unwrap().id, "opaque");
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Instance {
    pub id: String,
    pub name: String,
    pub game_version: String,
    pub platform: String,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ScanRequest {
    pub instance_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
    /// Include the instance tree. A continuation uses the initial page’s scan mode.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub include_tree: bool,
    /// Portable directory paths to omit from this initial, non-preview tree scan only.
    /// These are inventory hints, not evidence that a path is protected.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skip_protected_dirs: Option<Vec<String>>,
    /// Return display-only installation metadata without tree entries, read handles, or verified remotes.
    /// Continuations inherit the mode of the first page.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub preview: bool,
}

/// Verify exactly the requested publish inputs. A continuation supplies only the cursor.
#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SnapshotRequest {
    pub instance_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selections: Option<Vec<SnapshotSelection>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SnapshotSelection {
    /// Exact, portable path relative to the instance root.
    pub path: String,
    /// Inventory resource kind, or "override" for a single file.
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ScanResponse {
    pub revision: String,
    pub resources: Vec<Resource>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub loader: Option<Loader>,
    /// Safe files whose paths are relative to the instance root.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub overrides: Vec<SourceFile>,
    /// Instance-relative filesystem metadata. Only matching `overrides` grant read handles.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub entries: Vec<TreeEntry>,
    /// Directory roots omitted from the tree after policy classification or an honored hint.
    /// Collect these across all pages; hinted roots have not been rescanned.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub protected_dirs: Vec<String>,
    /// Some filesystem entries could not be inventoried. This is independent of pagination.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub tree_truncated: bool,
    /// Continue this exact inventory using the same instance ID and session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TreeEntry {
    pub path: String,
    pub directory: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub issue: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Loader {
    pub id: String,
    pub version: String,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Resource {
    pub id: String,
    pub name: String,
    pub kind: String,
    /// Portable instance-relative root of this resource.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    pub files: Vec<SourceFile>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote: Option<RemoteSource>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub license: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub issue: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SourceFile {
    /// Portable, slash-separated path relative to the resource root.
    pub path: String,
    pub handle: String,
    pub size: u64,
    pub sha256: String,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RemoteSource {
    pub url: String,
    pub sha256: String,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReadRequest {
    pub handle: String,
    pub offset: u64,
    pub length: usize,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReadResponse {
    pub bytes_base64: String,
    pub eof: bool,
}

/// Shared Standard BePack policy for author files. Filesystem callers also
/// verify the instance boundary, file type, and link count independently.
pub fn bepack_override_path_allowed(path: &str) -> bool {
    if path.len() > 1024 || !path.split('/').all(portable_segment) { return false; }
    let lower = path.to_ascii_lowercase();
    let mut segments = lower.split('/');
    let root = segments.next().unwrap_or_default();
    if matches!(root, "data" | "installers" | "bedrock_runtime_data" | "appxmetadata"
        | "uap.assets" | "uap.win10.assets" | "logs" | "bootstrapstorage" | "premium_cache") {
        return false;
    }
    if matches!(root, "appxmanifest.xml" | "appxblockmap.xml" | "appxsignature.p7x"
        | "[content_types].xml" | "microsoftgame.config" | "xboxservices.config" | "in-app-purchase.xml"
        | "layout.xml" | "largelogo.png" | "logo.png" | "smalllogo.png" | "storelogo.png"
        | "mcsplashscreen.png" | "minecrafticon.ico" | "frtest-report.json" | "preloaderconfig.json"
        | "tooth_lock.json") || root.starts_with("layout_") && root.ends_with(".xml") {
        return false;
    }
    if !lower.contains('/') && (root.starts_with("minecraft.windows.exe.")
        || root.rsplit_once('.').is_some_and(|(_, ext)| matches!(ext,
            "exe" | "dll" | "pri" | "winmd" | "appx" | "appxbundle" | "msix" | "msixbundle" | "msixvc"))) {
        return false;
    }
    !std::iter::once(root).chain(segments).any(blocked_instance_name)
}

pub fn portable_segment(name: &str) -> bool {
    if name.is_empty() || name.len() > 255 || name.ends_with(['.', ' '])
        || name.chars().any(|c| c.is_control() || matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|')) {
        return false;
    }
    let stem = name.split('.').next().unwrap_or_default().trim_end().to_ascii_uppercase();
    !matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$")
        && !stem.strip_prefix("COM").or_else(|| stem.strip_prefix("LPT"))
            .is_some_and(|suffix| matches!(suffix, "0" | "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"))
}

fn blocked_instance_name(name: &str) -> bool {
    name.starts_with('.') || ["account", "credential", "token", "password", "secret", "xboxlive", "profile", "host", "copper", "session", "cookie", "keystore"]
        .iter().any(|word| name.split(|c: char| !c.is_ascii_alphanumeric()).any(|segment| segment.starts_with(word)))
        || name.split(|c: char| !c.is_ascii_alphanumeric()).any(|segment| matches!(segment, "auth" | "authentication" | "authorization"))
        || ["accesstoken", "refreshtoken", "idtoken", "apikey", "clientsecret", "xboxauth"].iter().any(|word| name.contains(word))
        || name.rsplit_once('.').is_some_and(|(_, ext)| matches!(ext, "pem" | "key" | "pfx" | "p12" | "kdbx"))
        || matches!(name, "bootstrapstorage" | "premium_cache" | "version.json" | "launcher.json" | "servers.json" | "whitelist.json" | "permissions.json" | "allowlist.json" | "options.txt")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn publish_snapshot_wire_accepts_exact_paths_and_optional_id() {
        let first = serde_json::json!({"instanceId":"demo","selections":[
            {"path":"mods/Example","kind":"native-mod"},
            {"path":"author/note.txt","kind":"override"},
        ]});
        let initial: SnapshotRequest = serde_json::from_value(first.clone()).unwrap();
        assert!(initial.selections.as_ref().unwrap()[0].id.is_none());
        assert_eq!(serde_json::to_value(initial).unwrap(), first);
        let page = serde_json::json!({"instanceId":"demo","cursor":"token:2"});
        let continuation: SnapshotRequest = serde_json::from_value(page.clone()).unwrap();
        assert!(continuation.selections.is_none());
        assert_eq!(serde_json::to_value(continuation).unwrap(), page);
        assert!(serde_json::from_value::<SnapshotRequest>(serde_json::json!({
            "instanceId":"demo", "selections":[], "includeTree":true
        })).is_err());
    }

    #[test]
    fn scan_preview_flag_is_opt_in() {
        let normal: ScanRequest = serde_json::from_str(r#"{"instanceId":"demo"}"#).unwrap();
        assert!(!normal.preview);
        assert!(serde_json::to_value(normal).unwrap().get("preview").is_none());
        let preview: ScanRequest = serde_json::from_str(r#"{"instanceId":"demo","preview":true}"#).unwrap();
        assert!(preview.preview);
        assert_eq!(serde_json::to_value(preview).unwrap()["preview"], true);
    }

    #[test]
    fn override_policy_admits_author_assets_and_protects_instance_state() {
        for path in ["readme", "assets/example.custom", "author/asset.custom", "mods/arke/Arke.dll", "plugins/my-plugin.bin",
            "config/arke/settings.toml", "Minecraft Bedrock/Users/123/games/com.mojang/minecraftWorlds/My World/db/000000.ldb"] {
            assert!(bepack_override_path_allowed(path), "{path}");
        }
        for path in ["config/../assets.json", "config//test.json", "config/COM¹.json",
            "config/credential_dump.json", "auth/session.json", "config/accessToken.json", "config/signing.pem", "version.json",
            ".copper-instance-source-id", "data/resource_packs/vanilla/manifest.json", "Microsoft.UI.Xaml.dll",
            "Minecraft.Windows.exe.orig", "Installers/runtime.dat", "AppxManifest.xml"] {
            assert!(!bepack_override_path_allowed(path), "{path}");
        }
    }
}
