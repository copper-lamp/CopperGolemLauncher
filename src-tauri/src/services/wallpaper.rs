//! Native-owned wallpaper folder and last selection. No IPC accepts paths or file names.
use std::{
    cmp::Ordering,
    ffi::OsString,
    fs::{self, File, Metadata, OpenOptions},
    io::{self, Cursor, Read},
    path::{Component, Path, PathBuf},
};

use base64::{engine::general_purpose::STANDARD, Engine};
use image::{ImageDecoder, ImageFormat, ImageReader, Limits};
use serde::{Deserialize, Serialize};

use crate::{error::KernelError, services::settings::SettingsService};

pub(crate) const DIRECTORY_KEY: &str = "appearance.wallpaper_directory";
const MAX_FILE_BYTES: u64 = 16 * 1024 * 1024;
const MAX_DECODE_BYTES: u64 = 96 * 1024 * 1024;
const MAX_EDGE: u32 = 8192;
const MAX_SCAN_ENTRIES: usize = 20_000;
const MAX_DECODE_ATTEMPTS: usize = 8;

#[derive(Clone, Deserialize, Serialize)]
struct Directory {
    display: String,
    canonical: PathBuf,
    #[serde(default)]
    last_name: Option<String>,
}

#[derive(Default, Serialize)]
pub(crate) struct DirectoryStatus {
    path: Option<String>,
    count: usize,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum WallpaperOrder {
    Sequential,
    Random,
}

#[derive(Serialize)]
pub(crate) struct WallpaperImage {
    url: String,
}

#[derive(Default)]
pub(crate) struct WallpaperSession {
    current: Option<OsString>,
}

impl WallpaperSession {
    pub(crate) fn status(&self, settings: &SettingsService) -> DirectoryStatus {
        let Some(dir) = settings.get::<Directory>(DIRECTORY_KEY) else {
            return DirectoryStatus::default();
        };
        let count = candidates(&dir).map_or(0, |entries| entries.len());
        DirectoryStatus {
            path: Some(dir.display),
            count,
        }
    }

    pub(crate) fn choose(
        &mut self,
        settings: &SettingsService,
        path: &Path,
    ) -> Result<DirectoryStatus, KernelError> {
        if !path.is_absolute() {
            return Err(invalid_path().into());
        }
        let display = path.to_str().ok_or_else(invalid_path)?.to_owned();
        let canonical = path.canonicalize()?;
        // Reject paths that cannot be persisted without a lossy conversion.
        canonical.to_str().ok_or_else(invalid_path)?;
        let last_name = settings
            .get::<Directory>(DIRECTORY_KEY)
            .filter(|dir| dir.canonical == canonical)
            .and_then(|dir| dir.last_name);
        let dir = Directory {
            display,
            canonical,
            last_name,
        };
        let count = candidates(&dir)?.len();
        settings.set_wallpaper_directory(&dir)?;
        self.current = None;
        Ok(DirectoryStatus {
            path: Some(dir.display),
            count,
        })
    }

    pub(crate) fn clear(
        &mut self,
        settings: &SettingsService,
    ) -> Result<DirectoryStatus, KernelError> {
        settings.set_wallpaper_directory(&Option::<Directory>::None)?;
        self.current = None;
        Ok(DirectoryStatus::default())
    }

    pub(crate) fn path_to_open(&self, settings: &SettingsService) -> Result<String, KernelError> {
        let dir = settings
            .get::<Directory>(DIRECTORY_KEY)
            .ok_or_else(invalid_path)?;
        checked_root(&dir)?;
        if Path::new(&dir.display).canonicalize()? != dir.canonical {
            return Err(invalid_path().into());
        }
        Ok(dir.display)
    }

    pub(crate) fn next(
        &mut self,
        settings: &SettingsService,
        order: WallpaperOrder,
    ) -> Option<WallpaperImage> {
        let mut dir = settings.get::<Directory>(DIRECTORY_KEY)?;
        let mut entries = candidates(&dir).ok()?;
        let saved = dir
            .last_name
            .as_deref()
            .map(OsString::from)
            .filter(is_direct_child);
        let current = self.current.as_ref().or(saved.as_ref());
        match order {
            WallpaperOrder::Sequential => {
                let start = current.map_or(0, |name| {
                    entries.partition_point(|candidate| natural_name_order(candidate, name).is_le())
                });
                entries.rotate_left(start);
            }
            WallpaperOrder::Random => {
                // Keep the current image only as a last resort if other candidates fail.
                if let Some(index) = entries.iter().position(|name| Some(name) == current) {
                    let current = entries.swap_remove(index);
                    shuffle(&mut entries);
                    entries.push(current);
                } else {
                    shuffle(&mut entries);
                }
            }
        }
        for name in entries.into_iter().take(MAX_DECODE_ATTEMPTS) {
            if let Some(image) = load_image(&dir, &name) {
                let last_name = name.to_str().map(str::to_owned);
                if dir.last_name != last_name {
                    dir.last_name = last_name;
                    if let Err(error) = settings.set_wallpaper_directory(&dir) {
                        log::warn!("Could not persist the last wallpaper selection: {error}");
                    }
                }
                self.current = Some(name);
                return Some(image);
            }
        }
        None
    }
}

fn invalid_path() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidInput,
        "Wallpaper folder or file is unavailable",
    )
}

fn checked_root(dir: &Directory) -> io::Result<&Path> {
    let root = dir.canonical.as_path();
    let meta = fs::symlink_metadata(root)?;
    if !root.is_absolute() || !meta.is_dir() || linked(&meta) || root.canonicalize()? != root {
        return Err(invalid_path());
    }
    Ok(root)
}

fn candidates(dir: &Directory) -> io::Result<Vec<OsString>> {
    let root = checked_root(dir)?;
    let mut entries = Vec::new();
    for (index, entry) in fs::read_dir(root)?.enumerate() {
        if index == MAX_SCAN_ENTRIES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Wallpaper folder contains too many entries",
            ));
        }
        let Ok(entry) = entry else { continue };
        let name = entry.file_name();
        if extension_format(&name).is_some()
            && entry.file_type().is_ok_and(|kind| kind.is_file())
            && entry.metadata().is_ok_and(|meta| eligible(&meta))
        {
            entries.push(name);
        }
    }
    entries.sort_unstable_by(natural_name_order);
    Ok(entries)
}

fn linked(meta: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        meta.file_attributes() & 0x400 != 0 // FILE_ATTRIBUTE_REPARSE_POINT
    }
    #[cfg(not(windows))]
    {
        meta.file_type().is_symlink()
    }
}

fn eligible(meta: &Metadata) -> bool {
    meta.is_file() && !linked(meta) && meta.len() > 0 && meta.len() <= MAX_FILE_BYTES
}

fn extension_format(name: &OsString) -> Option<(ImageFormat, &'static str)> {
    let extension = Path::new(name).extension()?.to_str()?.to_ascii_lowercase();
    Some(match extension.as_str() {
        "png" => (ImageFormat::Png, "image/png"),
        "jpg" | "jpeg" => (ImageFormat::Jpeg, "image/jpeg"),
        "webp" => (ImageFormat::WebP, "image/webp"),
        "gif" => (ImageFormat::Gif, "image/gif"),
        "bmp" => (ImageFormat::Bmp, "image/bmp"),
        "avif" => (ImageFormat::Avif, "image/avif"),
        _ => return None,
    })
}

fn is_direct_child(name: &OsString) -> bool {
    let mut parts = Path::new(name).components();
    matches!(parts.next(), Some(Component::Normal(part)) if part == name.as_os_str())
        && parts.next().is_none()
}

fn load_image(dir: &Directory, name: &OsString) -> Option<WallpaperImage> {
    let root = checked_root(dir).ok()?;
    if !is_direct_child(name) {
        return None;
    }
    let path = root.join(name);
    if !eligible(&fs::symlink_metadata(&path).ok()?) {
        return None;
    }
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
    let file = options.open(&path).ok()?;
    let meta = file.metadata().ok()?;
    if !eligible(&meta) || verify_open_file(&file, &path).is_err() {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(MAX_FILE_BYTES + 1).read_to_end(&mut bytes).ok()?;
    if bytes.len() as u64 > MAX_FILE_BYTES {
        return None;
    }
    let (format, mime) = extension_format(name)?;
    if image::guess_format(&bytes).ok()? != format {
        return None;
    }
    // AVIF is decoded by the WebView sandbox on desktop.
    if format != ImageFormat::Avif && !valid_raster(&bytes, format) {
        return None;
    }
    Some(image_url(&bytes, mime))
}

fn image_url(bytes: &[u8], mime: &str) -> WallpaperImage {
    WallpaperImage { url: format!("data:{mime};base64,{}", STANDARD.encode(bytes)) }
}

fn valid_raster(bytes: &[u8], format: ImageFormat) -> bool {
    let mut reader = ImageReader::with_format(Cursor::new(bytes), format);
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_EDGE);
    limits.max_image_height = Some(MAX_EDGE);
    limits.max_alloc = Some(MAX_DECODE_BYTES);
    reader.limits(limits);
    let Ok(decoder) = reader.into_decoder() else { return false };
    let (width, height) = decoder.dimensions();
    width > 0 && height > 0
        && u64::from(width) * u64::from(height) * 4 <= MAX_DECODE_BYTES
        && decoder.total_bytes() <= MAX_DECODE_BYTES
        && image::DynamicImage::from_decoder(decoder).is_ok()
}

#[cfg(any(target_os = "android", test))]
pub(crate) mod managed;

#[cfg(any(target_os = "linux", target_os = "android"))]
fn verify_open_file(file: &File, path: &Path) -> io::Result<()> {
    use std::os::{fd::AsRawFd, unix::fs::MetadataExt};
    if fs::read_link(format!("/proc/self/fd/{}", file.as_raw_fd()))? != path
        || file.metadata()?.nlink() != 1
    {
        return Err(invalid_path());
    }
    Ok(())
}

#[cfg(target_os = "macos")]
fn verify_open_file(file: &File, path: &Path) -> io::Result<()> {
    use std::{
        ffi::CStr,
        os::{
            fd::AsRawFd,
            unix::{ffi::OsStrExt, fs::MetadataExt},
        },
    };
    let mut buffer = [0; libc::PATH_MAX as usize];
    if unsafe { libc::fcntl(file.as_raw_fd(), libc::F_GETPATH, buffer.as_mut_ptr()) } == -1 {
        return Err(io::Error::last_os_error());
    }
    let actual = unsafe { CStr::from_ptr(buffer.as_ptr()) };
    if actual.to_bytes() != path.as_os_str().as_bytes() || file.metadata()?.nlink() != 1 {
        return Err(invalid_path());
    }
    Ok(())
}

#[cfg(windows)]
fn verify_open_file(file: &File, path: &Path) -> io::Result<()> {
    use std::os::windows::{ffi::OsStringExt, io::AsRawHandle};
    use windows::Win32::{
        Foundation::HANDLE,
        Storage::FileSystem::{
            GetFileInformationByHandle, GetFinalPathNameByHandleW, BY_HANDLE_FILE_INFORMATION,
            FILE_NAME_NORMALIZED,
        },
    };
    let handle = HANDLE(file.as_raw_handle());
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    unsafe { GetFileInformationByHandle(handle, &mut info) }.map_err(|_| invalid_path())?;
    let mut buffer = vec![0; 32768];
    let len =
        unsafe { GetFinalPathNameByHandleW(handle, &mut buffer, FILE_NAME_NORMALIZED) } as usize;
    if info.nNumberOfLinks != 1
        || len == 0
        || len >= buffer.len()
        || PathBuf::from(OsString::from_wide(&buffer[..len])) != path
    {
        return Err(invalid_path());
    }
    Ok(())
}

#[cfg(not(any(
    windows,
    target_os = "linux",
    target_os = "android",
    target_os = "macos"
)))]
fn verify_open_file(_: &File, _: &Path) -> io::Result<()> {
    Err(invalid_path())
}

fn shuffle(entries: &mut [OsString]) {
    for i in (1..entries.len()).rev() {
        let mut bytes = [0u8; 4];
        if getrandom::getrandom(&mut bytes).is_err() {
            return;
        }
        let index = u32::from_ne_bytes(bytes) as usize % (i + 1);
        entries.swap(i, index);
    }
}

fn natural_name_order(left: &OsString, right: &OsString) -> Ordering {
    let lower_left = left.to_string_lossy().to_lowercase();
    let lower_right = right.to_string_lossy().to_lowercase();
    let (mut a, mut b) = (lower_left.as_bytes(), lower_right.as_bytes());
    while let (Some(&x), Some(&y)) = (a.first(), b.first()) {
        if x.is_ascii_digit() && y.is_ascii_digit() {
            let (a_digits, a_rest) =
                a.split_at(a.iter().take_while(|c| c.is_ascii_digit()).count());
            let (b_digits, b_rest) =
                b.split_at(b.iter().take_while(|c| c.is_ascii_digit()).count());
            let a_integer = a_digits.trim_ascii_start_zeros();
            let b_integer = b_digits.trim_ascii_start_zeros();
            let order = a_integer
                .len()
                .cmp(&b_integer.len())
                .then_with(|| a_integer.cmp(b_integer));
            if !order.is_eq() {
                return order;
            }
            (a, b) = (a_rest, b_rest);
        } else {
            let order = x.cmp(&y);
            if !order.is_eq() {
                return order;
            }
            a = &a[1..];
            b = &b[1..];
        }
    }
    a.len().cmp(&b.len()).then_with(|| left.cmp(right))
}

trait TrimAsciiZeros {
    fn trim_ascii_start_zeros(&self) -> &[u8];
}

impl TrimAsciiZeros for [u8] {
    fn trim_ascii_start_zeros(&self) -> &[u8] {
        &self[self.iter().take_while(|&&c| c == b'0').count()..]
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wallpaper_naturally_sorts_numeric_names() {
        let mut names = ["10.PNG", "2.PNG", "image99.png", "image11.png"].map(OsString::from);
        names.sort_unstable_by(natural_name_order);
        assert_eq!(
            names,
            ["2.PNG", "10.PNG", "image11.png", "image99.png"].map(OsString::from)
        );
    }

    #[test]
    fn wallpaper_counts_avif_and_checks_its_signature() {
        let temp = tempfile::tempdir().unwrap();
        let canonical = temp.path().canonicalize().unwrap();
        let dir = Directory {
            display: canonical.to_string_lossy().into_owned(),
            canonical,
            last_name: None,
        };
        // Signature-only fixture: pixel decoding is owned by the WebView.
        fs::write(
            dir.canonical.join("image.AVIF"),
            b"\x00\x00\x00\x18ftypavif\x00\x00\x00\x00mif1avif",
        )
        .unwrap();
        fs::write(dir.canonical.join("fake.avif"), b"not an image").unwrap();
        assert!(candidates(&dir).unwrap().contains(&"image.AVIF".into()));
        assert!(load_image(&dir, &"image.AVIF".into())
            .unwrap()
            .url
            .starts_with("data:image/avif;base64,"));
        assert!(load_image(&dir, &"fake.avif".into()).is_none());
    }

    #[test]
    fn wallpaper_reads_only_verified_raster_children() {
        let dir = tempfile::tempdir().unwrap();
        let canonical = dir.path().canonicalize().unwrap();
        let dir = Directory {
            display: canonical.to_string_lossy().into_owned(),
            canonical,
            last_name: None,
        };
        let outside = tempfile::tempdir().unwrap();
        let outside_image = outside.path().join("outside.bmp");
        image::RgbImage::from_pixel(2, 2, image::Rgb([255, 0, 0]))
            .save(&outside_image)
            .unwrap();
        fs::copy(&outside_image, dir.canonical.join("valid.bmp")).unwrap();
        fs::hard_link(&outside_image, dir.canonical.join("linked.bmp")).unwrap();
        fs::write(dir.canonical.join("fake.png"), b"not an image").unwrap();
        fs::write(dir.canonical.join("fake.svg"), b"<svg></svg>").unwrap();
        assert!(load_image(&dir, &"valid.bmp".into())
            .unwrap()
            .url
            .starts_with("data:image/bmp;base64,"));
        assert!(load_image(&dir, &"linked.bmp".into()).is_none());
        assert!(load_image(&dir, &"fake.png".into()).is_none());
        assert!(load_image(&dir, &"fake.svg".into()).is_none());
        assert!(load_image(&dir, &"../outside.bmp".into()).is_none());
        assert!(load_image(&dir, &outside_image.into_os_string()).is_none());
    }
}
