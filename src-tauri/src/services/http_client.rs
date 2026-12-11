//! 内核统一 HTTP 客户端构造。
//!
//! 出站请求默认应用代理策略，提升在需要代理的网络（登录、游戏与内容下载的海外源）下的可达性。
//! 代理优先级：环境变量代理（`HTTPS_PROXY/HTTP_PROXY/ALL_PROXY`，含小写变体） → 直连。
//! 各模块复用本构造，避免各自构建客户端而绕过代理设置。

use std::time::Duration;

use reqwest::{Client, ClientBuilder};

/// 构建代理感知的内核 HTTP 客户端（带默认 UA）。
pub fn build_client(timeout: Duration) -> Client {
    client_builder(timeout)
        .user_agent(concat!("copper-golem/", env!("CARGO_PKG_VERSION")))
        .build()
        .expect("failed to build reqwest client")
}

/// 构建不走代理的直连客户端，用于代理不可达时的认证回退。
pub fn direct_client(timeout: Duration) -> Client {
    Client::builder()
        .timeout(timeout)
        .connect_timeout(std::time::Duration::from_secs(3))
        .redirect(reqwest::redirect::Policy::limited(10))
        .user_agent(concat!("copper-golem/", env!("CARGO_PKG_VERSION")))
        .build()
        .expect("failed to build direct reqwest client")
}

/// 把 Windows 系统代理注入环境变量，供读环境变量的下游（子进程、系统组件）一并生效。
/// 仅当未显式配置环境变量代理时注入，避免覆盖用户显式设置。应在启动早期、单线程阶段调用。
///
/// 注意：本函数**不能**让 reqwest 走系统代理。本项目 reqwest 关闭了默认特性（`default-features = false`），
/// 其环境变量代理支持未启用；reqwest 客户端必须经 [`client_builder`] 或 [`resolved_proxy`] 显式应用代理。
pub fn inject_system_proxy_env() {
    if env_proxy().is_some() {
        return;
    }
    #[cfg(windows)]
    if let Some(url) = windows_system_proxy() {
        unsafe {
            // 同时写入大小写变体与 `ALL_PROXY`：明文 `http://` 目标只认 `HTTP_PROXY`/`ALL_PROXY`，
            // 只写 `HTTPS_PROXY` 会让 CDN 下载等 http 请求绕过代理。
            std::env::set_var("HTTPS_PROXY", &url);
            std::env::set_var("HTTP_PROXY", &url);
            std::env::set_var("ALL_PROXY", &url);
        }
    }
}

/// 解析当前生效的代理地址（`http://host:port`），供需要显式应用代理的组件复用（如下载引擎）。
///
/// 优先级：环境变量代理 → Windows 系统代理 → Android 系统 / Wi-Fi 代理 → `None`（直连）。
pub fn resolved_proxy() -> Option<String> {
    env_proxy()
        .or_else(windows_system_proxy)
        .or_else(android_system_proxy)
}

/// 应用代理策略后的 `ClientBuilder`，调用方可再叠加 UA / 连接参数。
pub fn client_builder(timeout: Duration) -> ClientBuilder {
    let builder = Client::builder()
        .timeout(timeout)
        .connect_timeout(std::time::Duration::from_secs(3))
        .redirect(reqwest::redirect::Policy::limited(10));
    apply_proxy(builder)
}

/// 应用代理策略：优先显式环境变量代理，其次 Windows 系统代理（IE/Clash 写注册表），缺失则直连。
fn apply_proxy(mut builder: ClientBuilder) -> ClientBuilder {
    if let Some(url) = resolved_proxy() {
        if let Ok(p) = reqwest::Proxy::all(url) {
            builder = builder.proxy(p);
        }
    }
    builder
}

/// 读取环境变量中的代理地址（无值返回 `None` → 继续回退）。
fn env_proxy() -> Option<String> {
    for var in [
        "HTTPS_PROXY",
        "https_proxy",
        "HTTP_PROXY",
        "http_proxy",
        "ALL_PROXY",
        "all_proxy",
    ] {
        if let Ok(v) = std::env::var(var) {
            let v = v.trim();
            if !v.is_empty() {
                return Some(v.to_string());
            }
        }
    }
    None
}

/// 读取 Windows 系统代理（`Internet Settings` 注册表）。
/// Clash 等「系统代理」开启时会写入 `ProxyEnable=1` 与 `ProxyServer`，reqwest 默认不读取它。
#[cfg(windows)]
fn windows_system_proxy() -> Option<String> {
    use windows::core::HSTRING;
    use windows::Win32::Foundation::ERROR_SUCCESS;
    use windows::Win32::System::Registry::{
        RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RRF_RT_REG_SZ,
    };

    const KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Internet Settings";
    let sub_key = HSTRING::from(KEY);

    // 系统代理开关（ProxyEnable）。
    let mut enabled = 0u32;
    let mut size = std::mem::size_of::<u32>() as u32;
    let rc = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            &sub_key,
            &HSTRING::from("ProxyEnable"),
            RRF_RT_REG_DWORD,
            Some(std::ptr::null_mut()),
            Some((&mut enabled as *mut u32).cast()),
            Some(&mut size),
        )
    };
    if rc != ERROR_SUCCESS || enabled == 0 {
        return None;
    }

    // 代理服务器值（REG_SZ，如 `127.0.0.1:7890` 或 `http=...;https=...;ftp=...`）。
    let mut size = 0u32;
    let rc = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            &sub_key,
            &HSTRING::from("ProxyServer"),
            RRF_RT_REG_SZ,
            Some(std::ptr::null_mut()),
            Some(std::ptr::null_mut()),
            Some(&mut size),
        )
    };
    if rc != ERROR_SUCCESS || size == 0 {
        return None;
    }
    // size 含结尾 NUL，按 char 宽凑足 2 的倍数并留安全余量。
    let mut buf = vec![0u16; (size as usize / 2) + 2];
    let mut actual = (buf.len() * 2) as u32;
    unsafe {
        let _ = RegGetValueW(
            HKEY_CURRENT_USER,
            &sub_key,
            &HSTRING::from("ProxyServer"),
            RRF_RT_REG_SZ,
            Some(std::ptr::null_mut()),
            Some(buf.as_mut_ptr().cast()),
            Some(&mut actual),
        );
    };
    let text = String::from_utf16_lossy(&buf).trim_end_matches('\0').to_string();
    parse_proxy_server(&text)
}

/// 把 `ProxyServer` 值解析成 `http://host:port` 全协议代理 URL。
#[cfg(windows)]
fn parse_proxy_server(raw: &str) -> Option<String> {
    let raw = raw.trim();
    if raw.is_empty() {
        return None;
    }
    if raw.contains(';') {
        for part in raw.split(';') {
            if let Some((scheme, addr)) = part.split_once('=') {
                if scheme.trim().eq_ignore_ascii_case("https") && !addr.trim().is_empty() {
                    return Some(format!("http://{}", addr.trim()));
                }
            }
        }
        // 无协议段时的兜底取第一段。
        let first = raw.split(';').next()?.trim();
        let addr = first.split_once('=').map(|(_, v)| v.trim()).unwrap_or(first);
        return if addr.is_empty() { None } else { Some(format!("http://{addr}")) };
    }
    Some(format!("http://{raw}"))
}

/// 非 Windows：无系统代理注册表，直接返回 None。
#[cfg(not(windows))]
fn windows_system_proxy() -> Option<String> {
    None
}

/// Android：读取系统 / Wi-Fi HTTP 代理。
///
/// 值由 Kotlin 在 Activity 启动时推入内核（见 `CopperNetworkBridge`），
/// 这里只读进程内缓存，不做 JNI 反向调用。没有代理时返回 None。
#[cfg(target_os = "android")]
fn android_system_proxy() -> Option<String> {
    crate::platform::android::system_proxy()
}

/// 非 Android：没有 Android 系统代理。
#[cfg(not(target_os = "android"))]
fn android_system_proxy() -> Option<String> {
    None
}
/// 公开元数据的两条传输路线；不改系统设置，也不复用带账号凭据的客户端。
pub(crate) fn public_transports() -> Vec<(bool, Client)> {
    use std::sync::{Mutex, OnceLock};
    const TIMEOUT: Duration = Duration::from_secs(30);
    static DIRECT: OnceLock<Client> = OnceLock::new();
    static PROXY: OnceLock<Mutex<Option<(String, Client)>>> = OnceLock::new();
    let direct = DIRECT.get_or_init(|| Client::builder().no_proxy()
        .connect_timeout(Duration::from_secs(3)).timeout(TIMEOUT).build()
        .expect("public direct HTTP client"));
    let mut routes = Vec::with_capacity(2);
    if let Some(url) = resolved_proxy() {
        let mut cached = PROXY.get_or_init(Default::default).lock().unwrap_or_else(|e| e.into_inner());
        if cached.as_ref().is_none_or(|(old, _)| old != &url) {
            *cached = reqwest::Proxy::all(&url).ok().and_then(|proxy| Client::builder()
                .no_proxy().proxy(proxy).connect_timeout(Duration::from_secs(3)).timeout(TIMEOUT)
                .build().ok()).map(|client| (url, client));
        }
        if let Some((_, client)) = &*cached { routes.push((true, client.clone())); }
    }
    routes.push((false, direct.clone()));
    routes
}
