//! The launcher owns exactly one Android image, independent of the desktop folder setting.
use std::io::Write;

use super::*;

const ACTIVE: &str = "current";
const STAGING: &str = ".import-";

pub(crate) struct ManagedWallpaper(PathBuf);

impl ManagedWallpaper {
    pub(crate) fn new(private_root: &Path) -> Self {
        Self(private_root.join("wallpaper"))
    }

    fn clean_staging(&self) -> io::Result<()> {
        let entries = match fs::read_dir(&self.0) {
            Ok(entries) => entries,
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(err) => return Err(err),
        };
        for entry in entries {
            let entry = entry?;
            if entry.file_name().to_string_lossy().starts_with(STAGING) && entry.file_type()?.is_file() {
                fs::remove_file(entry.path())?;
            }
        }
        Ok(())
    }

    pub(crate) fn status(&self) -> Result<DirectoryStatus, KernelError> {
        self.clean_staging()?;
        let count = match fs::symlink_metadata(self.0.join(ACTIVE)) {
            Ok(meta) => usize::from(eligible(&meta)),
            Err(err) if err.kind() == io::ErrorKind::NotFound => 0,
            Err(err) => return Err(err.into()),
        };
        Ok(DirectoryStatus { path: None, count })
    }

    pub(crate) fn next(&self) -> Result<Option<WallpaperImage>, KernelError> {
        if self.status()?.count == 0 {
            return Ok(None);
        }
        let mut bytes = Vec::new();
        File::open(self.0.join(ACTIVE))?.take(MAX_FILE_BYTES + 1).read_to_end(&mut bytes)?;
        Ok(Some(image_url(&bytes, checked_mime(&bytes)?)))
    }

    pub(crate) fn import(&self, encoded: &str) -> Result<WallpaperImage, KernelError> {
        if encoded.len() as u64 > MAX_FILE_BYTES.div_ceil(3) * 4 {
            return Err(invalid_image());
        }
        let bytes = STANDARD.decode(encoded).map_err(|_| invalid_image())?;
        let mime = checked_mime(&bytes)?;
        self.clean_staging()?;
        fs::create_dir_all(&self.0)?;
        let mut staged = tempfile::Builder::new().prefix(STAGING).tempfile_in(&self.0)?;
        staged.write_all(&bytes)?;
        staged.as_file().sync_all()?;
        // Same-directory atomic replace: the old file is unlinked only after the copy is ready.
        staged.persist(self.0.join(ACTIVE)).map_err(|err| err.error)?;
        Ok(image_url(&bytes, mime))
    }

    pub(crate) fn clear(&self) -> Result<DirectoryStatus, KernelError> {
        self.clean_staging()?;
        match fs::remove_file(self.0.join(ACTIVE)) {
            Ok(()) => Ok(DirectoryStatus::default()),
            Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(DirectoryStatus::default()),
            Err(err) => Err(err.into()),
        }
    }
}

fn invalid_image() -> KernelError {
    KernelError::InvalidArgument("Unsupported, damaged, or oversized wallpaper image".into())
        .with_code("wallpaper", "wallpaper_invalid_image")
}

fn checked_mime(bytes: &[u8]) -> Result<&'static str, KernelError> {
    if bytes.len() as u64 > MAX_FILE_BYTES {
        return Err(invalid_image());
    }
    let format = image::guess_format(bytes).map_err(|_| invalid_image())?;
    let mime = match format {
        ImageFormat::Png => "image/png",
        ImageFormat::Jpeg => "image/jpeg",
        ImageFormat::WebP => "image/webp",
        ImageFormat::Gif => "image/gif",
        ImageFormat::Bmp => "image/bmp",
        _ => return Err(invalid_image()),
    };
    valid_raster(bytes, format).then_some(mime).ok_or_else(invalid_image)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png(pixel: u8) -> Vec<u8> {
        let mut bytes = Cursor::new(Vec::new());
        image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(2, 2, image::Rgb([pixel, 0, 0])))
            .write_to(&mut bytes, ImageFormat::Png).unwrap();
        bytes.into_inner()
    }

    #[test]
    fn managed_wallpaper_replaces_one_file_and_removes_it() {
        let root = tempfile::tempdir().unwrap();
        let store = ManagedWallpaper::new(root.path());
        assert_eq!(store.status().unwrap().count, 0);
        let original = png(12);
        store.import(&STANDARD.encode(&original)).unwrap();
        assert!(store.import(&STANDARD.encode(b"invalid")).is_err());
        assert_eq!(fs::read(store.0.join(ACTIVE)).unwrap(), original);
        fs::write(store.0.join(".import-interrupted"), b"partial").unwrap();
        let reopened = ManagedWallpaper::new(root.path());
        assert_eq!(reopened.next().unwrap().unwrap().url, image_url(&original, "image/png").url);
        assert!(!store.0.join(".import-interrupted").exists());
        let replacement = png(34);
        store.import(&STANDARD.encode(&replacement)).unwrap();
        assert_eq!(fs::read(store.0.join(ACTIVE)).unwrap(), replacement);
        assert_eq!(fs::read_dir(&store.0).unwrap().count(), 1);
        assert_eq!(store.clear().unwrap().count, 0);
        assert_eq!(store.clear().unwrap().count, 0);
        assert!(store.next().unwrap().is_none());
        assert_eq!(fs::read_dir(&store.0).unwrap().count(), 0);
    }
}
