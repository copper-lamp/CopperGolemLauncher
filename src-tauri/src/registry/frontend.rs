//! 附加模块前端产物的运行期装配支持：自定义协议服务 + 前端入口列举。
//!
//! # 为什么需要
//!
//! 内置模块的前端包在编译期被内核静态 `import`（`frontend/src/modules/index.ts`），
//! 附加模块在**运行期**才出现在磁盘上，无法静态 import。故：
//!
//! 1. 内核注册自定义协议 `cglmod`，把 `<modules_dir>/<id>/frontend/**` 暴露为
//!    HTTP 资源（Windows/安卓形如 `http://cglmod.localhost/<id>/register.js`，
//!    其它平台形如 `cglmod://localhost/<id>/register.js`）；
//! 2. 前端 Shell 启动后向 `modules_frontends` 取入口清单，逐个以 `<script>`
//!    注入执行；模块脚本经宿主桥 `window.__COPPER_HOST__` 调用 `registerModule`。
//!
//! # 安全
//!
//! 协议处理器把「模块 id → 目录」的解析限制在 `modules_dir` 内，并复用
//! [`crate::registry::package::safe_relative_path`] 拒绝穿越 / 绝对路径 / 保留名。

use std::borrow::Cow;
use std::path::Path;

use serde::Serialize;
use tauri::Manager;

use crate::registry::modules::is_valid_module_id;
use crate::registry::package::safe_relative_path;
use crate::state::KernelContext;

/// 自定义协议名（前端 URL 的 scheme）。
pub const SCHEME: &str = "cglmod";

/// 当前平台的自定义协议 URL 前缀。
///
/// Windows / 安卓的 WebView 把自定义协议映射到 `http://<scheme>.localhost`；
/// 其它平台保留原 scheme。前端无需区分平台——URL 由内核返回。
#[cfg(any(target_os = "windows", target_os = "android"))]
const URL_PREFIX: &str = "http://cglmod.localhost";
#[cfg(not(any(target_os = "windows", target_os = "android")))]
const URL_PREFIX: &str = "cglmod://localhost";

/// 一个附加模块的前端入口（供前端 Shell 注入）。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "snake_case")]
pub struct AddonFrontendView {
    pub display_name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub contributions: Option<super::manifest::AddonContributions>,
    /// 模块完整 id。
    pub id: String,
    /// i18n 命名空间（单段）。
    pub namespace: String,
    /// 入口脚本 URL（对应清单 `frontend.register`）。
    pub entry_url: String,
    /// 需随入口一并加载的样式表 URL（模块 `frontend/` 下的全部 `.css`）。
    pub style_urls: Vec<String>,
    /// Derived from actual manifest event declarations, not frontend self-report.
    pub frontend_events: Vec<String>,
    /// Extension points declared by the manifest; the host arbitrates exclusive ownership.
    pub extensions: Vec<String>,
    pub sdk_version: Option<u32>,
    #[serde(rename = "nativeBackend", skip_serializing_if = "Option::is_none")]
    pub native_backend: Option<bool>,
    /// Installation identity for generation reconciliation, not an activation token.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub install_id: Option<String>,
}

/// 列举可用的附加模块前端入口（已启用、且磁盘上确实存在入口脚本）。
pub fn list_frontends(kernel: &KernelContext) -> Vec<AddonFrontendView> {
    let modules_dir = kernel.paths().modules_dir().clone();
    let Ok(entries) = std::fs::read_dir(&modules_dir) else {
        return Vec::new();
    };

    let mut out = Vec::new();
    for entry in entries.flatten() {
        let dir = entry.path();
        if !dir.is_dir() {
            continue;
        }
        let Some(id) = dir.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if !is_valid_module_id(id) {
            continue;
        }
        if let Some((manifest, install_id, styles)) = super::native_install::v5_frontend_assets(kernel, id) {
            let prefix = format!("{URL_PREFIX}/v5/{id}/{install_id}/");
            out.push(AddonFrontendView {
                id: id.to_owned(), namespace: manifest.i18n_namespace.clone(), display_name: manifest.display_name.clone(),
                entry_url: format!("{prefix}{}", manifest.frontend.register),
                style_urls: styles.into_iter().map(|path| format!("{prefix}{path}")).collect(),
                frontend_events: Vec::new(), extensions: Vec::new(),
                sdk_version: manifest.frontend.sdk_version, native_backend: Some(manifest.is_native()),
                install_id: Some(install_id), contributions: Some(manifest.contributions),
            });
            continue;
        }
        let Some(manifest) = kernel.modules().active_addon_manifest(kernel, id) else {
            continue;
        };
        if manifest.is_v5() { continue; }
        let Ok(dir) = crate::registry::modules::resolve_addon_dir(&modules_dir, id) else {
            continue;
        };
        let register = manifest.frontend.register.trim();
        let Some(relative) = safe_relative_path(register) else {
            continue;
        };
        let frontend_dir = dir.join("frontend");
        if resolve_asset(&dir, &relative).is_none() {
            continue;
        }

        let style_urls = collect_styles(&frontend_dir)
            .into_iter()
            .map(|rel| format!("{URL_PREFIX}/{id}/{rel}"))
            .collect();

        let install_id = if manifest.is_native() {
            super::native_install::install_view(kernel, id).map(|receipt| receipt.approval_id)
        } else {
            None
        };

        out.push(AddonFrontendView {
            id: id.to_string(),
            display_name: manifest.display_name.clone(),
            contributions: None,
            namespace: manifest.i18n_namespace.clone(),
            entry_url: format!("{URL_PREFIX}/{id}/{}", register.replace('\\', "/")),
            style_urls,
            sdk_version: manifest.frontend.sdk_version,
            native_backend: manifest.is_native().then_some(true),
            install_id,
            frontend_events: manifest.events.subscribe.iter().chain(manifest.events.publish.iter()).map(|name| name.replace('.', "-")).collect(),
            extensions: manifest.extensions.clone(),
        });
    }

    out.sort_by(|a, b| a.id.cmp(&b.id));
    out
}

/// 递归收集 `<frontend>/` 下的全部 `.css`，返回 **URL 风格**的相对路径
/// （分隔符统一为正斜杠，可直接拼进 `cglmod` URL）。
fn collect_styles(frontend_dir: &Path) -> Vec<String> {
    fn walk(base: &Path, dir: &Path, out: &mut Vec<String>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(kind) = entry.file_type() else { continue };
            if kind.is_dir() {
                walk(base, &path, out);
            } else if kind.is_file() && path.extension().and_then(|e| e.to_str()) == Some("css") {
                if let Ok(rel) = path.strip_prefix(base) {
                    out.push(rel.to_string_lossy().replace('\\', "/"));
                }
            }
        }
    }
    let mut out = Vec::new();
    walk(frontend_dir, frontend_dir, &mut out);
    out.sort();
    out
}

/// 自定义协议处理器：把 `cglmod://.../<id>/<relative>` 映射到
/// `<modules_dir>/<id>/frontend/<relative>`。
pub fn serve_asset(
    ctx: &tauri::UriSchemeContext<'_, tauri::Wry>,
    request: tauri::http::Request<Vec<u8>>,
) -> tauri::http::Response<Cow<'static, [u8]>> {
    let origin = request.headers().get(tauri::http::header::ORIGIN);
    let not_found = || {
        asset_response(
            origin,
            tauri::http::StatusCode::NOT_FOUND,
            "text/plain",
            Cow::Borrowed(&b"not found"[..]),
            true,
        )
    };

    let kernel = ctx.app_handle().state::<KernelContext>();
    let modules_dir = kernel.paths().modules_dir().clone();

    let path = request.uri().path().trim_start_matches('/');
    if let Some(path) = path.strip_prefix("v5/") {
        let mut parts = path.splitn(3, '/');
        let (Some(id), Some(install), Some(path)) = (parts.next(), parts.next(), parts.next()) else { return not_found(); };
        if !is_valid_module_id(id) || install.len() != 36 || uuid::Uuid::parse_str(install).is_err() { return not_found(); }
        let Some(relative) = safe_relative_path(path) else { return not_found(); };
        return match super::native_install::resolve_frontend_generation(&kernel, id, install, &relative) {
            Ok(bytes) => asset_response(origin, tauri::http::StatusCode::OK, mime_for(&relative), Cow::Owned(bytes), true),
            Err(_) => not_found(),
        };
    }
    let mut parts = path.splitn(2, '/');
    let id = parts.next().unwrap_or("");
    let rest = parts.next().unwrap_or("");
    if !is_valid_module_id(id) || rest.is_empty() {
        return not_found();
    }
    let Some(relative) = safe_relative_path(rest) else {
        return not_found();
    };
    // 只允许读取模块的 frontend 目录。
    let Some(manifest) = kernel.modules().active_addon_manifest(&kernel, id) else {
        return not_found();
    };
    if manifest.is_v5() { return not_found(); }
    let Ok(dir) = crate::registry::modules::resolve_addon_dir(&modules_dir, id) else {
        return not_found();
    };
    let Some(file) = resolve_asset(&dir, &relative) else {
        return not_found();
    };
    match std::fs::read(&file) {
        Ok(bytes) => asset_response(
            origin,
            tauri::http::StatusCode::OK,
            mime_for(&relative),
            Cow::Owned(bytes),
            manifest.is_native(),
        ),
        Err(_) => not_found(),
    }
}

/// Canonicalize both boundaries. A symlink or junction cannot expose a
/// sibling slot, module metadata, or another directory on the machine.
pub(crate) fn resolve_asset(module_dir: &Path, relative: &Path) -> Option<std::path::PathBuf> {
    let module = std::fs::canonicalize(module_dir).ok()?;
    let frontend = std::fs::canonicalize(module_dir.join("frontend")).ok()?;
    if frontend != module.join("frontend") {
        return None;
    }
    let file = std::fs::canonicalize(frontend.join(relative)).ok()?;
    (file.starts_with(&frontend) && file.is_file()).then_some(file)
}

// Request-page origins, not the cglmod resource origin. Tauri 2.11.5 uses
// http://tauri.localhost on Windows/Android with the current default HTTP scheme,
// and tauri://localhost elsewhere. Only debug builds admit the configured Vite
// devUrl (tauri.conf.json); release does not grant local development servers.
fn allowed_asset_origin(origin: &tauri::http::HeaderValue) -> bool {
    match origin.to_str().ok() {
        Some("http://tauri.localhost" | "tauri://localhost") => true,
        #[cfg(debug_assertions)]
        Some("http://localhost:1420") => true,
        _ => false,
    }
}

fn asset_response(
    origin: Option<&tauri::http::HeaderValue>,
    status: tauri::http::StatusCode,
    content_type: &'static str,
    body: Cow<'static, [u8]>,
    no_store: bool,
) -> tauri::http::Response<Cow<'static, [u8]>> {
    let mut response = tauri::http::Response::builder()
        .status(status)
        .header(tauri::http::header::CONTENT_TYPE, content_type)
        .header(tauri::http::header::VARY, "Origin")
        .header("X-Content-Type-Options", "nosniff");
    // Native packages can reuse resource URLs, including relative imports.
    // A miss during a slot transition must not hide a later successful load.
    // A package asset must not become a privileged standalone document.
    if no_store && matches!(content_type, "text/html" | "image/svg+xml") {
        response = response.header("Content-Security-Policy", "sandbox; default-src 'none'; frame-ancestors 'none'");
    }
    if no_store || cfg!(debug_assertions) {
        response = response.header(tauri::http::header::CACHE_CONTROL, "no-store");
    }
    if let Some(origin) = origin.filter(|value| allowed_asset_origin(value)) {
        response = response.header(tauri::http::header::ACCESS_CONTROL_ALLOW_ORIGIN, origin);
    }
    response.body(body).expect("构造模块资源响应")
}

/// 按扩展名给出 Content-Type（未知回退 `application/octet-stream`）。
fn mime_for(path: &Path) -> &'static str {
    match path.extension().and_then(|e| e.to_str()) {
        Some("js") | Some("mjs") => "text/javascript",
        Some("css") => "text/css",
        Some("json") => "application/json",
        Some("html") => "text/html",
        Some("svg") => "image/svg+xml",
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("webp") => "image/webp",
        Some("gif") => "image/gif",
        Some("woff2") => "font/woff2",
        _ => "application/octet-stream",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn asset_cors_allows_only_launcher_page_origins() {
        use tauri::http::header::{ACCESS_CONTROL_ALLOW_ORIGIN, VARY};
        use tauri::http::{HeaderValue, StatusCode};

        for origin in ["http://tauri.localhost", "tauri://localhost"] {
            assert!(allowed_asset_origin(&HeaderValue::from_str(origin).unwrap()));
        }
        assert_eq!(
            allowed_asset_origin(&HeaderValue::from_static("http://localhost:1420")),
            cfg!(debug_assertions),
        );
        for origin in [
            "null",
            "http://cglmod.localhost",
            "http://localhost:1421",
            "http://127.0.0.1:1420",
            "http://localhost:1420.evil.example",
            "https://evil.example",
        ] {
            let origin = HeaderValue::from_str(origin).unwrap();
            assert!(!allowed_asset_origin(&origin));
            let response = asset_response(Some(&origin), StatusCode::OK, "text/javascript", Cow::Borrowed(b"export {}"), false);
            assert!(response.headers().get(ACCESS_CONTROL_ALLOW_ORIGIN).is_none());
            assert_eq!(response.headers()[VARY], "Origin");
        }
        let origin = HeaderValue::from_static("http://tauri.localhost");
        for status in [StatusCode::OK, StatusCode::NOT_FOUND] {
            let response = asset_response(Some(&origin), status, "text/javascript", Cow::Borrowed(b"export {}"), false);
            assert_eq!(response.status(), status);
            assert_eq!(response.headers()[ACCESS_CONTROL_ALLOW_ORIGIN], origin);
            assert_eq!(response.headers()[VARY], "Origin");
        }
        let response = asset_response(None, StatusCode::OK, "text/javascript", Cow::Borrowed(b"export {}"), false);
        assert!(response.headers().get(ACCESS_CONTROL_ALLOW_ORIGIN).is_none());
    }

    #[test]
    fn explicit_no_store_applies_to_success_and_miss() {
        use tauri::http::{header::CACHE_CONTROL, StatusCode};

        for status in [StatusCode::OK, StatusCode::NOT_FOUND] {
            let response = asset_response(None, status, "text/plain", Cow::Borrowed(b""), true);
            assert_eq!(response.headers()[CACHE_CONTROL], "no-store");
        }
        let legacy = asset_response(None, StatusCode::OK, "text/plain", Cow::Borrowed(b""), false);
        assert_eq!(legacy.headers().contains_key(CACHE_CONTROL), cfg!(debug_assertions));
    }

    #[test]
    fn mime_covers_expected_extensions() {
        assert_eq!(mime_for(Path::new("a.js")), "text/javascript");
        assert_eq!(mime_for(Path::new("a.css")), "text/css");
        assert_eq!(mime_for(Path::new("a.json")), "application/json");
        assert_eq!(mime_for(Path::new("a.bin")), "application/octet-stream");
    }

    #[test]
    fn collect_styles_is_recursive_and_sorted() {
        let dir = std::env::temp_dir().join(format!("cgl-fe-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("assets")).unwrap();
        std::fs::write(dir.join("x.css"), b"").unwrap();
        std::fs::write(dir.join("assets/y.css"), b"").unwrap();
        std::fs::write(dir.join("register.js"), b"").unwrap();

        let styles = collect_styles(&dir);
        assert_eq!(styles, vec!["assets/y.css".to_string(), "x.css".to_string()]);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
