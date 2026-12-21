use std::{
    collections::HashSet,
    fs::{self, File, Metadata},
    io::{self, Read},
    path::{Component, Path, PathBuf},
};

use super::{find_item, image_mime, is_archive, load_dir_for, ContentKind};
use crate::{
    error::KernelError,
    services::{
        content_archive::{self, sanitize_relative},
        instance_access, native_save,
    },
    state::KernelContext,
};

pub async fn export_content(
    app: &tauri::AppHandle,
    kernel: &KernelContext,
    instance: &str,
    item_id: &str,
) -> Result<bool, KernelError> {
    let (_, leaf) = item_id
        .split_once(':')
        .ok_or_else(|| invalid("Invalid content item"))?;
    if leaf.starts_with('.')
        || leaf.contains(['/', '\\', ':'])
        || !matches!(
            Path::new(leaf).components().next(),
            Some(Component::Normal(_))
        )
    {
        return Err(invalid("Invalid content item name"));
    }
    let roots = instance_access::content_roots(&kernel.versions_root(), instance)?;
    let item = find_item(&roots, item_id)?;
    let path = PathBuf::from(&item.path);
    // Export only the same active items the list exposes, not legacy backup paths.
    let parent = load_dir_for(item.kind, &roots);
    if path.parent() != Some(parent.as_path()) || is_link(&fs::symlink_metadata(&path)?) {
        return Err(invalid("Content is not an active file or directory"));
    }
    let format = Format::for_item(item.kind, leaf, item.is_dir)?;
    let name = export_filename(&item.name, leaf, format.extension);
    let destination_source = path.clone();
    native_save::save_checked(
        app,
        name,
        format.mime,
        move |destination| {
            // A user may select their instance folder from the picker. In particular don't
            // allow the staged archive to become an input to its own directory traversal.
            let source = destination_source.canonicalize()?;
            if destination
                .canonicalize()
                .is_ok_and(|target| target == source)
                || (item.is_dir
                    && destination
                        .parent()
                        .and_then(|p| p.canonicalize().ok())
                        .is_some_and(|p| p.starts_with(&source)))
            {
                return Err(invalid(
                    "The export destination overlaps the source resource",
                ));
            }
            Ok(())
        },
        move |target| write_export(&path, item.is_dir, target, format),
    )
    .await
}

#[derive(Clone, Copy)]
struct Format {
    kind: ContentKind,
    extension: &'static str,
    mime: &'static str,
}

impl Format {
    fn for_item(kind: ContentKind, filename: &str, directory: bool) -> Result<Self, KernelError> {
        if kind == ContentKind::Screenshots {
            let mime =
                image_mime(filename).ok_or_else(|| invalid("Unsupported screenshot format"))?;
            if directory {
                return Err(invalid("Screenshot is not a file"));
            }
            let extension = match mime {
                "image/png" => "png",
                "image/webp" => "webp",
                _ if filename.to_ascii_lowercase().ends_with(".jpeg") => "jpeg",
                _ => "jpg",
            };
            return Ok(Self {
                kind,
                extension,
                mime,
            });
        }
        if !directory && !is_archive(filename) {
            return Err(invalid("Unsupported content archive format"));
        }
        let extension = match kind {
            ContentKind::Resources | ContentKind::Behavior => "mcpack",
            ContentKind::Worlds => "mcworld",
            ContentKind::Templates => "mctemplate",
            ContentKind::Screenshots => unreachable!(),
        };
        // Generic binary avoids a document provider appending .zip to Bedrock's extension.
        Ok(Self {
            kind,
            extension,
            mime: "application/octet-stream",
        })
    }

    fn marker(self) -> &'static str {
        match self.kind {
            ContentKind::Worlds | ContentKind::Templates => "level.dat",
            _ => "manifest.json",
        }
    }
}

fn export_filename(display: &str, original: &str, extension: &str) -> String {
    // A file-backed item falls back to displaying its existing filename.
    let stem = if display == original && (is_archive(original) || image_mime(original).is_some()) {
        Path::new(display)
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or(display)
    } else {
        display
    };
    let safe: String = stem
        .chars()
        .map(|ch| {
            if ch.is_control() || matches!(ch, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|')
            {
                '_'
            } else {
                ch
            }
        })
        .scan(0, |length, ch| {
            *length += ch.len_utf8();
            (*length <= 200).then_some(ch)
        })
        .collect();
    let safe = safe.trim_matches([' ', '.']);
    let safe = if safe.is_empty() { "resource" } else { safe };
    let name = format!("{safe}.{extension}");
    if sanitize_relative(&name).is_some() {
        name
    } else {
        format!("_{name}")
    }
}

fn write_export(
    source: &Path,
    directory: bool,
    target: &Path,
    format: Format,
) -> Result<(), KernelError> {
    let meta = fs::symlink_metadata(source)?;
    if is_link(&meta)
        || if directory {
            !meta.is_dir()
        } else {
            !meta.is_file()
        }
    {
        return Err(invalid("Content source cannot be exported"));
    }
    if format.kind == ContentKind::Screenshots {
        fs::copy(source, target)?;
        return parse_image(File::open(target)?, format.mime);
    }
    let mut output = zip::ZipWriter::new(File::create(target)?);
    if directory {
        append_directory(&mut output, source, "")?;
    } else {
        flatten_archive(&mut output, source, format.marker())?;
    }
    drop(output.finish().map_err(zip_error)?);
    parse_export(target, format)
}

fn is_link(meta: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        // Windows directory junctions also have the reparse point bit.
        meta.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    {
        meta.file_type().is_symlink()
    }
}

fn options(size: u64) -> zip::write::SimpleFileOptions {
    zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated)
        .large_file(size >= u32::MAX as u64)
}

fn append_directory(
    zip: &mut zip::ZipWriter<File>,
    directory: &Path,
    prefix: &str,
) -> Result<(), KernelError> {
    for entry in fs::read_dir(directory)? {
        let entry = entry?;
        let meta = fs::symlink_metadata(entry.path())?;
        let leaf = entry.file_name();
        let leaf = leaf
            .to_str()
            .ok_or_else(|| invalid("Resource contains a non-Unicode filename"))?;
        let name = format!("{prefix}{leaf}");
        check_entry(&name)?;
        if is_link(&meta) {
            return Err(invalid("Resource contains a link or junction"));
        }
        if meta.is_dir() {
            let prefix = format!("{name}/");
            zip.add_directory(&prefix, options(0)).map_err(zip_error)?;
            append_directory(zip, &entry.path(), &prefix)?;
        } else if meta.is_file() {
            zip.start_file(name, options(meta.len()))
                .map_err(zip_error)?;
            io::copy(&mut File::open(entry.path())?, zip)?;
        } else {
            return Err(invalid("Resource contains an unsupported special file"));
        }
    }
    Ok(())
}

fn check_entry(name: &str) -> Result<(), KernelError> {
    if name.contains('\\') || sanitize_relative(name).as_deref() != Some(name) {
        return Err(invalid("Resource contains an unsafe archive path"));
    }
    Ok(())
}

fn flatten_archive(
    out: &mut zip::ZipWriter<File>,
    source: &Path,
    marker: &str,
) -> Result<(), KernelError> {
    let mut input = zip::ZipArchive::new(File::open(source)?).map_err(zip_error)?;
    let mut roots = Vec::new();
    let mut entries = Vec::with_capacity(input.len());
    for i in 0..input.len() {
        let file = input.by_index_raw(i).map_err(zip_error)?;
        let name = file.name().replace('\\', "/");
        let name = name.trim_end_matches('/').trim_start_matches("./");
        check_entry(name)?;
        if file
            .unix_mode()
            .is_some_and(|mode| mode & 0o170000 == 0o120000)
        {
            return Err(invalid("Resource archive contains a symbolic link"));
        }
        if !file.is_dir() && name.rsplit('/').next() == Some(marker) {
            let root = name.strip_suffix(marker).unwrap_or_default();
            if !root
                .split('/')
                .filter(|p| !p.is_empty())
                .any(|p| p.starts_with('.') || p.eq_ignore_ascii_case("__macosx"))
            {
                roots.push(root.to_owned());
            }
        }
        entries.push((name.to_owned(), file.is_dir()));
    }
    roots.sort_unstable_by_key(|root| root.len());
    let root = roots
        .first()
        .ok_or_else(|| invalid("Resource archive has no content root"))?;
    if roots.iter().any(|candidate| !candidate.starts_with(root)) {
        return Err(invalid(
            "Resource archive contains more than one content root",
        ));
    }
    let mut names = HashSet::new();
    for (i, (name, directory)) in entries.into_iter().enumerate() {
        let Some(relative) = name.strip_prefix(root).filter(|name| !name.is_empty()) else {
            continue;
        };
        if !names.insert(relative.to_owned()) {
            return Err(invalid("Resource archive contains duplicate entries"));
        }
        if directory {
            out.add_directory(format!("{relative}/"), options(0))
                .map_err(zip_error)?;
        } else {
            let mut file = input.by_index(i).map_err(zip_error)?;
            out.start_file(relative, options(file.size()))
                .map_err(zip_error)?;
            io::copy(&mut file, out)?;
        }
    }
    Ok(())
}

fn parse_export(path: &Path, format: Format) -> Result<(), KernelError> {
    let mut zip = zip::ZipArchive::new(File::open(path)?).map_err(zip_error)?;
    if matches!(format.kind, ContentKind::Worlds | ContentKind::Templates) {
        let mut level = zip.by_name("level.dat").map_err(zip_error)?;
        // Bedrock: little-endian version and payload length, then an NBT compound tag.
        let mut header = [0; 9];
        level.read_exact(&mut header)?;
        let bytes = u32::from_le_bytes([header[4], header[5], header[6], header[7]]) as u64;
        if bytes < 4 || bytes + 8 != level.size() || header[8] != 10 {
            return Err(invalid("Invalid Bedrock world level.dat"));
        }
        if format.kind == ContentKind::Worlds {
            return Ok(());
        }
    }
    let manifest =
        content_archive::read_bedrock_manifest(zip.by_name("manifest.json").map_err(zip_error)?)?;
    if format.kind == ContentKind::Templates {
        if !content_archive::has_template_module(&manifest) {
            return Err(invalid("Not a Bedrock world template"));
        }
    } else {
        let has_module = manifest
            .get("modules")
            .and_then(|value| value.as_array())
            .is_some_and(|modules| {
                modules.iter().any(|entry| {
                    entry
                        .get("type")
                        .and_then(|value| value.as_str())
                        .is_some_and(|name| !name.trim().is_empty())
                })
            });
        if !manifest
            .get("header")
            .is_some_and(|value| value.is_object())
            || !has_module
        {
            return Err(invalid("Invalid Bedrock pack manifest"));
        }
    }
    Ok(())
}

fn parse_image(mut file: File, mime: &str) -> Result<(), KernelError> {
    let length = file.metadata()?.len();
    let mut header = [0; 24];
    file.read_exact(&mut header)?;
    let valid = match mime {
        "image/png" => {
            header.starts_with(b"\x89PNG\r\n\x1a\n\x00\x00\x00\x0dIHDR")
                && header[16..20] != [0; 4]
                && header[20..24] != [0; 4]
                && length >= 45
        }
        "image/jpeg" => {
            use std::io::{Seek, SeekFrom};
            let mut end = [0; 2];
            file.seek(SeekFrom::End(-2))?;
            file.read_exact(&mut end)?;
            header.starts_with(&[0xff, 0xd8, 0xff]) && end == [0xff, 0xd9]
        }
        "image/webp" => {
            header.starts_with(b"RIFF")
                && &header[8..12] == b"WEBP"
                && matches!(&header[12..16], b"VP8 " | b"VP8L" | b"VP8X")
                && u32::from_le_bytes([header[4], header[5], header[6], header[7]]) as u64 + 8
                    == length
        }
        _ => false,
    };
    if valid {
        Ok(())
    } else {
        Err(invalid("Screenshot does not match its image format"))
    }
}

fn invalid(message: &str) -> KernelError {
    KernelError::InvalidArgument(message.into())
}
fn zip_error(error: zip::result::ZipError) -> KernelError {
    invalid(&format!("Content archive: {error}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn nested_content_export_writes_pack_root_contents() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("source.zip");
        let output = dir.path().join("export.mcpack");
        let mut zip = zip::ZipWriter::new(File::create(&source).unwrap());
        zip.start_file("wrapper/pack/manifest.json", options(0))
            .unwrap();
        zip.write_all(br#"{"header":{"name":"Shown name"},"modules":[{"type":"resources"}]}"#)
            .unwrap();
        zip.start_file("wrapper/pack/textures/stone.png", options(0))
            .unwrap();
        zip.write_all(b"texture data").unwrap();
        zip.start_file("wrapper/readme.txt", options(0)).unwrap();
        zip.write_all(b"outside pack root").unwrap();
        zip.finish().unwrap();
        let format = Format::for_item(ContentKind::Resources, "source.zip", false).unwrap();
        write_export(&source, false, &output, format).unwrap();
        let mut zip = zip::ZipArchive::new(File::open(output).unwrap()).unwrap();
        assert!(zip.by_name("manifest.json").is_ok());
        assert!(zip.by_name("textures/stone.png").is_ok());
        assert!(zip.by_name("wrapper/readme.txt").is_err());
    }

    #[test]
    fn content_export_rejects_unparseable_pack_metadata() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("pack");
        fs::create_dir(&source).unwrap();
        fs::write(source.join("manifest.json"), b"{ broken").unwrap();
        let target = dir.path().join("export.mcpack");
        let format = Format::for_item(ContentKind::Behavior, "pack", true).unwrap();
        assert!(write_export(&source, true, &target, format).is_err());
    }

    #[test]
    fn content_export_uses_display_name_and_format_extension() {
        assert_eq!(
            export_filename("用户：包 / v1", "folder", "mcpack"),
            "用户：包 _ v1.mcpack"
        );
        assert_eq!(
            export_filename("image.JPEG", "image.JPEG", "jpeg"),
            "image.jpeg"
        );
        assert_eq!(export_filename("CON", "folder", "mcpack"), "_CON.mcpack");
    }
}
