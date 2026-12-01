use std::{collections::HashSet, path::Path};

use serde::Deserialize;
use sha2::{Digest, Sha256};

use crate::error::KernelError;
use super::{archive::Archive, invalid, path_key, portable};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    schema_version: u32,
    id: String,
    pub name: String,
    pub version: String,
    author: Author,
    description: String,
    license: String,
    #[serde(default, deserialize_with = "optional")]
    license_file: Option<String>,
    #[serde(default, deserialize_with = "optional")]
    repository: Option<String>,
    mode: String,
    target: String,
    pub game_version: String,
    #[serde(default, deserialize_with = "optional")]
    pub loader: Option<Loader>,
    pub resources: Vec<Resource>,
    #[serde(default)]
    pub overrides: Vec<Override>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Author {
    name: String,
    #[serde(default, deserialize_with = "optional")]
    url: Option<String>,
    #[serde(default, deserialize_with = "optional")]
    email: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Loader {
    id: String,
    pub version: String,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum Kind { ResourcePack, BehaviorPack, World, WorldTemplate, NativeMod, ShaderPack }

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Resource {
    #[serde(rename = "type")]
    pub kind: Kind,
    #[serde(default, deserialize_with = "optional")]
    path: Option<String>,
    #[serde(default, deserialize_with = "optional")]
    url: Option<String>,
    #[serde(default, deserialize_with = "optional")]
    sha256: Option<String>,
}

pub enum Source<'a> { Bundled(&'a str), External(&'a str, &'a str) }

impl Loader {
    /// 加载器种类（如 `levilamina`）。
    pub fn kind(&self) -> &str { &self.id }
}

impl Resource {
    pub fn source(&self) -> Source<'_> {
        match (&self.path, &self.url, &self.sha256) {
            (Some(path), None, None) => Source::Bundled(path),
            (None, Some(url), Some(digest)) => Source::External(url, digest),
            _ => unreachable!("source was preflighted"),
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Override { pub path: String, pub target: String, pub sha256: String }

fn optional<'de, D: serde::Deserializer<'de>, T: Deserialize<'de>>(d: D) -> Result<Option<T>, D::Error> {
    T::deserialize(d).map(Some)
}

pub fn https(url: &str) -> Result<reqwest::Url, KernelError> {
    let parsed = reqwest::Url::parse(url).map_err(|_| invalid("URL", "invalid HTTPS URL"))?;
    if parsed.scheme() != "https" || parsed.host().is_none() || !parsed.username().is_empty()
        || parsed.password().is_some() || parsed.fragment().is_some()
        || url.strip_prefix("https://").and_then(|s| s.split(['/', '?', '#']).next()).is_none_or(|authority| authority.contains('@'))
    {
        return Err(invalid("URL", "must be HTTPS without credentials or fragment"));
    }
    Ok(parsed)
}

fn digest(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

pub fn digest_matches(bytes: &[u8], expected: &str) -> bool {
    format!("{:x}", Sha256::digest(bytes)) == expected
}

pub fn read(path: &Path) -> Result<(Manifest, Archive), KernelError> {
    let mut archive = Archive::open(path)?;
    let bytes = archive.bytes("bepack.json", 1024 * 1024)?;
    // Inspect mode separately to distinguish a recognized, unsupported mode.
    #[derive(Deserialize)]
    struct Mode { mode: String }
    let mode: Mode = serde_json::from_slice(&bytes).map_err(|e| invalid("bepack.json", e))?;
    if mode.mode != "standard" {
        return Err(invalid("/mode", format!("unsupported mode {:?}", mode.mode)));
    }
    let manifest: Manifest = serde_json::from_slice(&bytes).map_err(|e| invalid("bepack.json", e))?;
    manifest.validate(&mut archive)?;
    Ok((manifest, archive))
}

impl Manifest {
    /// 包清单 id（`bepack.json` 的 `id`）。
    pub fn manifest_id(&self) -> &str { &self.id }
    /// 运行目标（当前只支持 `windows`）。
    pub fn target(&self) -> &str { &self.target }
    /// 包模式（`standard` / `combo`）。
    pub fn mode(&self) -> &str { &self.mode }

    pub fn runs_code(&self) -> bool {
        self.loader.is_some()
            || !self.overrides.is_empty()
            || self.resources.iter().any(|resource| matches!(resource.kind, Kind::BehaviorPack | Kind::World | Kind::WorldTemplate))
    }

    fn validate(&self, archive: &mut Archive) -> Result<(), KernelError> {
        if self.schema_version != 2 { return Err(invalid("/schema_version", "expected 2")); }
        if self.mode != "standard" || self.target != "windows" {
            return Err(invalid("/target", format!("unsupported runtime {:?}", self.target)));
        }
        let id_part = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit());
        if self.id.len() > 128 || !self.id.contains('.') || !self.id.split('.').all(|s| s.split('-').all(id_part)) {
            return Err(invalid("/id", "invalid package ID"));
        }
        if self.name.trim().is_empty() || self.name.chars().count() > 128 || self.author.name.trim().is_empty() || self.description.chars().count() > 10_000 {
            return Err(invalid("bepack.json", "invalid package name, author or description"));
        }
        if self.author.email.as_ref().is_some_and(|s| s.chars().any(char::is_control)) { return Err(invalid("/author/email", "invalid email field")); }
        if let Some(url) = &self.author.url { https(url).map_err(|e| invalid("/author/url", e))?; }
        if let Some(url) = &self.repository { https(url).map_err(|e| invalid("/repository", e))?; }
        if semver::Version::parse(&self.version).is_err() || self.version.contains('+') {
            return Err(invalid("/version", "expected SemVer without build metadata"));
        }
        if self.license.trim().is_empty() || (self.license.contains("LicenseRef-") && self.license_file.is_none()) {
            return Err(invalid("/license", "missing license or custom license file"));
        }
        if let Some(path) = &self.license_file {
            if !path.starts_with("licenses/") || !archive.files().any(|name| name == path) {
                return Err(invalid("/license_file", "missing regular file under licenses/"));
            }
        }
        let fields: Vec<_> = self.game_version.split('.').collect();
        if !(3..=4).contains(&fields.len()) || !fields.iter().all(|field| !field.is_empty() && field.bytes().all(|b| b.is_ascii_digit()) && field.parse::<u64>().is_ok()) {
            return Err(invalid("/game_version", "expected exact game version with 3 or 4 numeric components"));
        }
        if let Some(loader) = &self.loader {
            if loader.id != "levilamina" || loader.version.trim() != loader.version || loader.version.is_empty() || loader.version.len() > 64 || loader.version.chars().any(char::is_control) {
                return Err(invalid("/loader", "expected LeviLamina and an exact release version"));
            }
        }
        if self.resources.len() > 512 || self.overrides.len() > 512 {
            return Err(invalid("bepack.json", "too many resources or overrides"));
        }
        let mut payloads = HashSet::new();
        for (i, res) in self.resources.iter().enumerate() {
            let field = format!("/resources/{i}");
            match (&res.path, &res.url, &res.sha256) {
                (Some(path), None, None) => {
                    if !portable(path) || !path.starts_with("payload/") || path.split('/').count() != 2 ||
                        !payloads.insert(path.as_str()) {
                        return Err(invalid(&field, "invalid or repeated payload path"));
                    }
                    if res.kind == Kind::ShaderPack {
                        if !path.to_ascii_lowercase().ends_with(".zip") || !archive.files().any(|name| name == path) {
                            return Err(invalid(&field, "expected a bundled shader ZIP file"));
                        }
                    } else if !archive.files().any(|name| name.strip_prefix(path).is_some_and(|s| s.starts_with('/'))) {
                        return Err(invalid(&field, "expected a bundled resource directory"));
                    }
                }
                (None, Some(url), Some(sha)) if !matches!(res.kind, Kind::World | Kind::WorldTemplate) => {
                    https(url).map_err(|e| invalid(&format!("{field}/url"), e))?;
                    if !digest(sha) { return Err(invalid(&format!("{field}/sha256"), "invalid SHA-256")); }
                }
                _ => return Err(invalid(&field, "expected one allowed source for this resource type")),
            }
            if matches!(res.kind, Kind::NativeMod | Kind::ShaderPack) && self.loader.is_none() {
                return Err(invalid(&field, "resource requires LeviLamina"));
            }
        }
        let mut targets = std::collections::BTreeSet::new();
        let mut sources = HashSet::new();
        for (i, entry) in self.overrides.iter().enumerate() {
            let field = format!("/overrides/{i}");
            if entry.path.strip_prefix("overrides/") != Some(entry.target.as_str()) ||
                !portable(&entry.target) || !copper_native_module_protocol::instance_source::bepack_override_path_allowed(&entry.target) ||
                !targets.insert(path_key(&entry.target)) || !sources.insert(entry.path.as_str()) {
                return Err(invalid(&field, "invalid, unauthorized or duplicate override path"));
            }
            let bytes = archive.bytes(&entry.path, super::OVERRIDE_LIMIT).map_err(|e| invalid(&field, e))?;
            if !digest(&entry.sha256) || !digest_matches(&bytes, &entry.sha256) {
                return Err(invalid(&format!("{field}/sha256"), "override SHA-256 mismatch"));
            }
        }
        for target in &targets {
            if target.match_indices('/').any(|(index, _)| targets.contains(&target[..index])) {
                return Err(invalid("/overrides", "override file and directory destinations conflict"));
            }
        }
        if archive.names().any(|name| name == "pack_icon.png") {
            let bytes = archive.bytes("pack_icon.png", 4 * 1024 * 1024)?;
            validate_pack_icon(&bytes)?;
        }
        for name in archive.files() {
            let assigned = payloads.contains(name) || name.strip_prefix("payload/")
                .and_then(|rest| rest.split_once('/'))
                .is_some_and(|(root, _)| payloads.contains(format!("payload/{root}").as_str()));
            if !matches!(name, "bepack.json" | "pack_icon.png") && !assigned && !name.starts_with("licenses/") && !sources.contains(name) {
                return Err(invalid("ZIP", format!("undeclared file {name:?}")));
            }
        }
        for name in archive.names().filter(|name| !name.contains('/')) {
            if !matches!(name, "bepack.json" | "pack_icon.png" | "payload" | "licenses" | "overrides") {
                return Err(invalid("ZIP", format!("unexpected root {name:?}")));
            }
        }
        Ok(())
    }
}

fn validate_pack_icon(bytes: &[u8]) -> Result<(), KernelError> {
    let invalid = || invalid("pack_icon.png", "invalid or unsupported static PNG image");
    let Some(mut chunks) = bytes.strip_prefix(b"\x89PNG\r\n\x1a\n") else { return Err(invalid()); };
    // Require the first IEND to be the end of the actual file. PNG decoders may
    // ignore bytes after IEND, but these bytes would still be distributed.
    loop {
        let length = chunks.get(..4).and_then(|n| n.try_into().ok()).map(u32::from_be_bytes).ok_or_else(invalid)? as usize;
        let kind = chunks.get(4..8).ok_or_else(invalid)?;
        let next = length.checked_add(12).and_then(|n| chunks.get(n..)).ok_or_else(invalid)?;
        if kind == b"IEND" {
            if length != 0 || !next.is_empty() { return Err(invalid()); }
            break;
        }
        chunks = next;
    }
    let mut decoder = png::Decoder::new_with_limits(std::io::Cursor::new(bytes), png::Limits { bytes: 32 * 1024 * 1024 });
    decoder.set_ignore_text_chunk(true);
    let mut reader = decoder.read_info().map_err(|_| invalid())?;
    let (width, height) = reader.info().size();
    if width == 0 || height == 0 || u64::from(width) * u64::from(height) > 16_777_216 || reader.info().animation_control.is_some() {
        return Err(invalid());
    }
    while reader.next_row().map_err(|_| invalid())?.is_some() {}
    reader.finish().map_err(|_| invalid())?;
    Ok(())
}
