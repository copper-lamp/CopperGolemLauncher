//! Installed LIP thumbnails. A catalog logo is a pointer, not trusted image content.

use std::{
    io::{Cursor, Read},
    net::{IpAddr, Ipv4Addr, Ipv6Addr},
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};

use base64::Engine as _;
use reqwest::Url;
use sha2::{Digest, Sha256};

const RASTER_LIMIT: usize = 2 * 1024 * 1024;
const THUMBNAIL_EDGE: u32 = 96;
const THUMBNAIL_LIMIT: usize = 48 * 1024;
const DISK_MAX_ENTRIES: usize = 192;
const DISK_MAX_AGE: Duration = Duration::from_secs(7 * 24 * 3600);
const NETWORK_BUDGET: Duration = Duration::from_secs(5);

pub(super) async fn thumbnail(root: &Path, raw: &str, allow_fetch: bool) -> Option<String> {
    let url = vetted_url(raw)?;
    // LeviMC-generated icons are served from a fixed public path, not GitHub user
    // content. The WebView loads them only as images and honors its own HTTP cache.
    if official_svg(&url) {
        return Some(url.into());
    }
    let root = root.join("lip-thumbnails-v1");
    let filename = format!("{:x}.png", Sha256::digest(url.as_str().as_bytes()));
    let path = root.join(filename);
    let cached = tokio::task::spawn_blocking({
        let path = path.clone();
        move || read_thumbnail(&path)
    })
    .await
    .ok()
    .flatten();
    let bytes = match cached {
        Some(bytes) => bytes,
        None if allow_fetch => {
            static REQUESTS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(4);
            let bytes = tokio::time::timeout(NETWORK_BUDGET, async {
                let _permit = REQUESTS.acquire().await.ok()?;
                download(url).await
            })
            .await
            .ok()
            .flatten()?;
            tokio::task::spawn_blocking(move || {
                let png = rasterize(&bytes)?;
                write_thumbnail(&root, &path, &png);
                Some(png)
            })
            .await
            .ok()
            .flatten()?
        }
        None => return None,
    };
    Some(format!(
        "data:image/png;base64,{}",
        base64::engine::general_purpose::STANDARD.encode(bytes)
    ))
}

fn vetted_url(raw: &str) -> Option<Url> {
    if raw.len() > 2048 {
        return None;
    }
    let url = Url::parse(raw).ok()?;
    if url.scheme() != "https"
        || url.port().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
    {
        return None;
    }
    let allowed = match url.host_str()? {
        "levimc.org" => official_svg(&url),
        "raw.githubusercontent.com"
        | "avatars.githubusercontent.com"
        | "user-images.githubusercontent.com"
        | "private-user-images.githubusercontent.com"
        | "objects.githubusercontent.com"
        | "cdn.modrinth.com" => true,
        "github.com" => {
            let parts = url.path().trim_start_matches('/');
            parts.strip_suffix(".png").is_some_and(|owner| {
                !owner.is_empty()
                    && owner
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
            })
        }
        _ => false,
    };
    allowed.then_some(url)
}

fn official_svg(url: &Url) -> bool {
    url.host_str() == Some("levimc.org")
        && url.query().is_none()
        && url
            .path()
            .strip_prefix("/mods/icons/")
            .and_then(|path| path.strip_suffix(".svg"))
            .is_some_and(|stem| {
                stem.len() == 16 && stem.bytes().all(|byte| byte.is_ascii_hexdigit())
            })
}

/// Resolve and pin every redirect target. IP literals and arbitrary domains are
/// rejected before resolution, and a DNS answer containing non-public IPs is rejected.
async fn download(mut url: Url) -> Option<Vec<u8>> {
    for _ in 0..3 {
        // Do not fetch proxy/mirror URLs: they would defeat IP pinning.
        let host = url.host_str()?;
        let addresses: Vec<_> = tokio::net::lookup_host((host, 443)).await.ok()?.collect();
        if addresses.is_empty() || addresses.iter().any(|address| !public_ip(address.ip())) {
            return None;
        }
        let client = reqwest::Client::builder()
            .no_proxy()
            .resolve_to_addrs(host, &addresses)
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(2))
            .build()
            .ok()?;
        let mut response = client.get(url.clone()).send().await.ok()?;
        if response.status().is_redirection() {
            url = vetted_url(
                url.join(
                    response
                        .headers()
                        .get(reqwest::header::LOCATION)?
                        .to_str()
                        .ok()?,
                )
                .ok()?
                .as_str(),
            )?;
            if official_svg(&url) {
                return None;
            }
            continue;
        }
        if !response.status().is_success()
            || response
                .content_length()
                .is_some_and(|length| length > RASTER_LIMIT as u64)
        {
            return None;
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.ok()? {
            if chunk.len() > RASTER_LIMIT.saturating_sub(bytes.len()) {
                return None;
            }
            bytes.extend_from_slice(&chunk);
        }
        return Some(bytes);
    }
    None
}

fn public_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => public_v4(ip),
        IpAddr::V6(ip) => public_v6(ip),
    }
}

fn public_v4(ip: Ipv4Addr) -> bool {
    let [a, b, c, _] = ip.octets();
    !matches!(
        (a, b, c),
        (0 | 10 | 127 | 224..=255, _, _)
            | (100, 64..=127, _)
            | (169, 254, _)
            | (172, 16..=31, _)
            | (192, 0, 0 | 2)
            | (192, 88, 99)
            | (192, 168, _)
            | (198, 18 | 19, _)
            | (198, 51, 100)
            | (203, 0, 113)
    )
}

fn public_v6(ip: Ipv6Addr) -> bool {
    let [a, b, ..] = ip.segments();
    (0x2000..=0x3fff).contains(&a)
        && a != 0x2002
        && a != 0x3fff
        && !(a == 0x2001 && (b < 0x0200 || b == 0x0db8))
}

fn rasterize(bytes: &[u8]) -> Option<Vec<u8>> {
    use image::{ImageFormat, ImageReader, Limits};
    let format = image::guess_format(bytes).ok()?;
    if !matches!(
        format,
        ImageFormat::Png | ImageFormat::Jpeg | ImageFormat::Gif | ImageFormat::WebP
    ) {
        return None;
    }
    let mut reader = ImageReader::with_format(Cursor::new(bytes), format);
    let mut limits = Limits::default();
    limits.max_image_width = Some(4096);
    limits.max_image_height = Some(4096);
    limits.max_alloc = Some(48 * 1024 * 1024);
    reader.limits(limits);
    let image = reader.decode().ok()?;
    let image = image.thumbnail(THUMBNAIL_EDGE, THUMBNAIL_EDGE);
    let mut out = Cursor::new(Vec::new());
    image.write_to(&mut out, ImageFormat::Png).ok()?;
    let png = out.into_inner();
    (png.len() <= THUMBNAIL_LIMIT).then_some(png)
}

fn read_thumbnail(path: &Path) -> Option<Vec<u8>> {
    let meta = std::fs::symlink_metadata(path).ok()?;
    if !meta.is_file()
        || meta.len() > THUMBNAIL_LIMIT as u64
        || meta.modified().ok()?.elapsed().ok()? >= DISK_MAX_AGE
    {
        return None;
    }
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .ok()?
        .take(THUMBNAIL_LIMIT as u64 + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    (bytes.len() <= THUMBNAIL_LIMIT && bytes.starts_with(b"\x89PNG\r\n\x1a\n")).then_some(bytes)
}

fn write_thumbnail(root: &Path, path: &Path, bytes: &[u8]) {
    static CACHE: parking_lot::Mutex<()> = parking_lot::Mutex::new(());
    let _guard = CACHE.lock();
    if std::fs::create_dir_all(root).is_err() {
        return;
    }
    let Ok(items) = std::fs::read_dir(root) else {
        return;
    };
    let mut entries: Vec<(SystemTime, PathBuf)> = Vec::new();
    for item in items.flatten() {
        let Ok(meta) = item.path().symlink_metadata() else {
            continue;
        };
        if !meta.is_file() {
            continue;
        }
        let Some(modified) = meta.modified().ok() else {
            continue;
        };
        if modified.elapsed().is_ok_and(|age| age < DISK_MAX_AGE)
            && meta.len() <= THUMBNAIL_LIMIT as u64
        {
            entries.push((modified, item.path()));
        } else {
            let _ = std::fs::remove_file(item.path());
        }
    }
    entries.sort_unstable();
    let overflow = entries
        .len()
        .saturating_add(1)
        .saturating_sub(DISK_MAX_ENTRIES);
    for (_, old) in entries.into_iter().take(overflow) {
        if std::fs::remove_file(old).is_err() {
            return;
        }
    }
    let tmp = root.join(format!("{}.tmp", uuid::Uuid::new_v4()));
    if std::fs::write(&tmp, bytes).is_ok() {
        let _ = std::fs::rename(&tmp, path);
    }
    let _ = std::fs::remove_file(tmp);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vetted_images_reject_arbitrary_and_private_network_origins() {
        for raw in [
            "https://127.0.0.1/logo.png",
            "https://[::1]/logo.png",
            "https://raw.githubusercontent.com.evil.example/logo.png",
            "https://raw.githubusercontent.com:444/a.png",
            "https://name:pass@raw.githubusercontent.com/a.png",
            "http://raw.githubusercontent.com/a.png",
            "https://levimc.org/other.svg",
            "https://levimc.org/mods/icons/1234567890abcdef.svg?redirect=a",
        ] {
            assert!(vetted_url(raw).is_none(), "{raw}");
        }
        assert!(vetted_url("https://raw.githubusercontent.com/o/p/HEAD/logo.png").is_some());
        assert!(
            vetted_url("https://levimc.org/mods/icons/1234567890abcdef.svg")
                .as_ref()
                .is_some_and(official_svg)
        );
        for address in [
            "127.0.0.1",
            "192.168.10.3",
            "10.20.30.40",
            "100.64.0.1",
            "169.254.169.254",
            "::ffff:127.0.0.1",
            "fc00::1",
            "fe80::1",
            "::1",
            "2002:7f00:1::",
        ] {
            assert!(!public_ip(address.parse().unwrap()), "{address}");
        }
        assert!(public_ip("185.199.109.133".parse().unwrap()));
    }

    #[test]
    fn thumbnail_is_bounded_png_not_untrusted_svg() {
        assert!(rasterize(b"<svg></svg>").is_none());
        let mut raw = Cursor::new(Vec::new());
        image::DynamicImage::new_rgb8(300, 200)
            .write_to(&mut raw, image::ImageFormat::Png)
            .unwrap();
        let png = rasterize(raw.get_ref()).unwrap();
        assert!(png.len() <= THUMBNAIL_LIMIT);
        assert_eq!(
            image::load_from_memory(&png).unwrap().width(),
            THUMBNAIL_EDGE
        );
    }
}
