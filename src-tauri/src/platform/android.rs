//! Android host bridge.
//!
//! Ownership split, and the reason for it:
//!
//! - The **Java host** owns Activity lifecycle, native library loading and
//!   `AssetManager` mounting. `libminecraftpe.so` cannot be unloaded once
//!   loaded, so this state is process-wide and must not be duplicated in Rust.
//! - **Rust** owns validation, the instance registry and the event channel.
//!   It never touches native code; it only hands the Java host a validated
//!   instance name and version.
//!
//! Exit reporting goes the other way through a file mailbox instead of the
//! event bus: the Java host writes `<data>/game_exit.json` and the kernel
//! drains it via `take_exit_record`. See `game::CopperGameExitRecord` for why
//! a broadcast/event round-trip cannot be relied on here.

use serde_json::json;

#[cfg(target_os = "android")]
use std::sync::{OnceLock, RwLock};
#[cfg(target_os = "android")]
use jni::{objects::{GlobalRef, JClass, JObject, JString, JValue}, JNIEnv, JavaVM};


use crate::error::KernelError;
use crate::registry::events::EventBus;

pub const PREPARE_EVENT: &str = "android-game-prepare";

/// One live owner per module. The module registry serializes publication and
/// retirement; this independent lock is also used by main-looper JNI callbacks.
#[cfg(any(target_os = "android", test))]
#[derive(Default)]
struct SystemGenerations(std::collections::HashMap<String, String>);

#[cfg(any(target_os = "android", test))]
impl SystemGenerations {
    fn enable(&mut self, module: &str, generation: &str) -> bool {
        match self.0.entry(module.to_owned()) {
            std::collections::hash_map::Entry::Vacant(slot) => {
                slot.insert(generation.to_owned());
                true
            }
            std::collections::hash_map::Entry::Occupied(slot) => slot.get() == generation,
        }
    }

    fn allows(&self, module: &str, generation: &str) -> bool {
        self.0.get(module).is_some_and(|current| current == generation)
    }

    fn invalidate(&mut self, module: &str, generation: &str) {
        if self.allows(module, generation) {
            self.0.remove(module);
        }
    }
}

#[cfg(target_os = "android")]
static SYSTEM_GENERATIONS: OnceLock<parking_lot::Mutex<SystemGenerations>> = OnceLock::new();

#[cfg(target_os = "android")]
fn system_generations() -> &'static parking_lot::Mutex<SystemGenerations> {
    SYSTEM_GENERATIONS.get_or_init(Default::default)
}

#[cfg(target_os = "android")]
pub(crate) fn can_publish_generation(module: &str, previous: Option<&str>) -> bool {
    system_generations().lock().0.get(module).map(String::as_str) == previous
}

#[cfg(target_os = "android")]
pub(crate) fn enable_system_generation(module: &str, generation: &str) -> bool {
    system_generations().lock().enable(module, generation)
}

#[cfg(target_os = "android")]
pub(crate) fn system_generation_active(module: &str, generation: &str) -> bool {
    system_generations().lock().allows(module, generation)
}

#[cfg(target_os = "android")]
#[no_mangle]
pub extern "system" fn Java_com_copperlamp_coppergolem_game_CopperGameHostBridge_nativeSystemGenerationActive(
    mut env: JNIEnv,
    _class: JClass,
    module: JString,
    generation: JString,
) -> jni::sys::jboolean {
    let Ok(module) = env.get_string(&module).map(String::from) else { return 0; };
    let Ok(generation) = env.get_string(&generation).map(String::from) else { return 0; };
    u8::from(system_generation_active(&module, &generation))
}

#[cfg(target_os = "android")]
static ANDROID_VM: OnceLock<JavaVM> = OnceLock::new();
#[cfg(target_os = "android")]
static ANDROID_HOST: OnceLock<RwLock<Option<GlobalRef>>> = OnceLock::new();
#[cfg(target_os = "android")]
static ANDROID_BRIDGE: OnceLock<GlobalRef> = OnceLock::new();

/// Process-wide JavaVM for platform bridges that live outside this module.
#[cfg(target_os = "android")]
pub(crate) fn android_vm() -> Option<&'static JavaVM> {
    ANDROID_VM.get()
}

#[cfg(target_os = "android")]
pub(crate) fn register_android_vm(vm: &JavaVM) {
    // SAFETY: this pointer is owned by the process-wide JVM and remains valid for its lifetime.
    match unsafe { JavaVM::from_raw(vm.get_java_vm_pointer()) } {
        Ok(vm) => { let _ = ANDROID_VM.set(vm); }
        Err(error) => log::error!("[android-launch] unable to retain JavaVM: {error}"),
    }
}

#[cfg(target_os = "android")]
#[no_mangle]
pub extern "system" fn Java_com_copperlamp_coppergolem_game_CopperGameHostBridge_nativeRegisterBridge(
    env: JNIEnv,
    _class: JClass,
    bridge: JClass,
) {
    match env.new_global_ref(&bridge) {
        Ok(reference) => {
            if ANDROID_BRIDGE.set(reference).is_err() {
                log::warn!("[android-launch] game host bridge already registered");
            }
        }
        Err(error) => log::error!("[android-launch] unable to retain game host bridge class: {error}"),
    }
}

#[cfg(target_os = "android")]
#[no_mangle]
pub extern "system" fn Java_com_copperlamp_coppergolem_game_CopperGameHostBridge_nativeRegisterHost(
    env: JNIEnv,
    _class: JClass,
    host: JObject,
) {
    match env.new_global_ref(host) {
        Ok(reference) => {
            let slot = ANDROID_HOST.get_or_init(|| RwLock::new(None));
            if let Ok(mut current) = slot.write() { *current = Some(reference); }
        }
        Err(error) => log::error!("[android-launch] unable to retain host Activity: {error}"),
    }
}

#[cfg(target_os = "android")]
#[no_mangle]
pub extern "system" fn Java_com_copperlamp_coppergolem_game_CopperGameHostBridge_nativeClearHost(
    env: JNIEnv,
    _class: jni::objects::JClass,
    host: JObject,
) {
    let Some(slot) = ANDROID_HOST.get() else { return; };
    let Ok(mut current) = slot.write() else { return; };
    let Some(reference) = current.as_ref() else { return; };
    match env.is_same_object(host, reference.as_obj()) {
        Ok(true) => *current = None,
        Ok(false) => {},
        Err(error) => log::warn!("[android-launch] host identity check failed: {error}"),
    }
}

#[cfg(target_os = "android")]
pub(crate) fn system_consent(kind: &str, requester: &str, generation: &str, prompt: bool) -> Result<i32, String> {
    let vm = ANDROID_VM.get().ok_or("Android VM unavailable")?;
    let bridge = ANDROID_BRIDGE.get().ok_or("Android host unavailable")?;
    let mut env = vm.attach_current_thread().map_err(|e| e.to_string())?;
    let kind = env.new_string(kind).map_err(|e| e.to_string())?;
    let requester = env.new_string(requester).map_err(|e| e.to_string())?;
    let generation = env.new_string(generation).map_err(|e| e.to_string())?;
    let result = env.call_static_method(bridge, "systemConsent", "(Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;Z)I",
        &[JValue::Object(&kind), JValue::Object(&requester), JValue::Object(&generation), JValue::Bool(u8::from(prompt))]);
    if matches!(result, Err(jni::errors::Error::JavaException)) {
        let _ = env.exception_clear();
    }
    result.and_then(|v| v.i()).map_err(|e| e.to_string())
}

#[cfg(target_os = "android")]
pub(crate) fn system_session(method: &str, owner: &str, generation: &str, params: serde_json::Value) -> Result<serde_json::Value, String> {
    let vm = ANDROID_VM.get().ok_or("Android VM unavailable")?;
    let bridge = ANDROID_BRIDGE.get().ok_or("Android host unavailable")?;
    let mut env = vm.attach_current_thread().map_err(|e| e.to_string())?;
    let method = env.new_string(method).map_err(|e| e.to_string())?;
    let owner = env.new_string(owner).map_err(|e| e.to_string())?;
    let generation = env.new_string(generation).map_err(|e| e.to_string())?;
    let params = env.new_string(params.to_string()).map_err(|e| e.to_string())?;
    let result = env.call_static_method(bridge, "systemSession", "(Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;)Ljava/lang/String;",
        &[JValue::Object(&method), JValue::Object(&owner), JValue::Object(&generation), JValue::Object(&params)]);
    if matches!(&result, Err(jni::errors::Error::JavaException)) {
        let _ = env.exception_clear();
    }
    let result = JString::from(result.and_then(|v| v.l()).map_err(|e| e.to_string())?);
    let text: String = env.get_string(&result).map_err(|e| e.to_string())?.into();
    serde_json::from_str(&text).map_err(|e| e.to_string())
}

#[cfg(target_os = "android")]
pub(crate) fn invalidate_system_generation(owner: &str, generation: &str) {
    system_generations().lock().invalidate(owner, generation);
    let (Some(vm), Some(bridge)) = (ANDROID_VM.get(), ANDROID_BRIDGE.get()) else { return; };
    let Ok(mut env) = vm.attach_current_thread() else { return; };
    let Ok(owner) = env.new_string(owner) else { return; };
    let Ok(generation) = env.new_string(generation) else { return; };
    if env.call_static_method(bridge, "revokeSystemSessions", "(Ljava/lang/String;Ljava/lang/String;)V",
        &[JValue::Object(&owner), JValue::Object(&generation)]).is_err() {
        let _ = env.exception_clear();
        log::warn!("[android-session] unable to revoke extension sessions");
    }
}

/// Check the launcher main looper after revocation, including asynchronous
/// worker teardown. The caller may retry only until its deadline.
#[cfg(target_os = "android")]
pub(crate) fn system_generation_reclaimed(owner: &str, generation: &str) -> Result<bool, String> {
    // Without a registered bridge this process cannot have started any sessions.
    let Some(bridge) = ANDROID_BRIDGE.get() else { return Ok(true); };
    let vm = ANDROID_VM.get().ok_or("Android VM unavailable")?;
    let mut env = vm.attach_current_thread().map_err(|e| e.to_string())?;
    let owner = env.new_string(owner).map_err(|e| e.to_string())?;
    let generation = env.new_string(generation).map_err(|e| e.to_string())?;
    let result = env.call_static_method(bridge, "systemSessionsReclaimed", "(Ljava/lang/String;Ljava/lang/String;)Z",
        &[JValue::Object(&owner), JValue::Object(&generation)]);
    if matches!(&result, Err(jni::errors::Error::JavaException)) {
        let _ = env.exception_clear();
    }
    result.and_then(|v| v.z()).map_err(|e| e.to_string())
}

fn encode_uri_query_component(value: &str) -> String {
    value.bytes().fold(String::new(), |mut encoded, byte| {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            encoded.push(byte as char);
        } else {
            encoded.push('%');
            encoded.push_str(&format!("{byte:02X}"));
        }
        encoded
    })
}

/// Build the Bedrock quick-connect URI without allowing query delimiters into the host.
///
/// The host is deliberately encoded as a query component: Android receives the same
/// URI through `Intent.setData`, while the game remains launched from the isolated
/// instance directory by the existing prepare activity.
pub fn minecraft_connect_uri(address: &str, port: u16) -> Result<String, KernelError> {
    let address = address.trim();
    if address.is_empty() || address.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err(KernelError::InvalidArgument("服务器地址无效".into()));
    }
    if port == 0 {
        return Err(KernelError::InvalidArgument("服务器端口无效".into()));
    }
    Ok(format!(
        "minecraft://connect?serverUrl={}&serverPort={port}",
        encode_uri_query_component(address)
    ))
}

#[cfg(target_os = "android")]
fn launch_host_prepare(
    instance: &str,
    instance_dir: Option<&std::path::Path>,
    activation_uri: Option<&str>,
    native_mods: bool,
) -> Result<(), KernelError> {
    let host = ANDROID_HOST
        .get_or_init(|| RwLock::new(None))
        .read()
        .map_err(|_| KernelError::Config("Android 启动器状态锁已损坏".into()))?
        .clone()
        .ok_or_else(|| KernelError::Config("Android 启动器界面尚未就绪，无法启动游戏".into()))?;
    let vm = ANDROID_VM.get().ok_or_else(|| KernelError::Config("Android Java 虚拟机尚未就绪".into()))?;
    let mut env = vm.attach_current_thread().map_err(|error| KernelError::Config(format!("连接 Android 游戏启动器失败: {error}")))?;
    let value = env.new_string(instance).map_err(|error| KernelError::Config(format!("创建 Android 实例名失败: {error}")))?;
    let bridge = ANDROID_BRIDGE.get().ok_or_else(|| KernelError::Config("Android 游戏启动桥尚未注册".into()))?;
    let uri = activation_uri
        .map(|raw| env.new_string(raw))
        .transpose()
        .map_err(|error| KernelError::Config(format!("创建 Android 快速进入参数失败: {error}")))?;
    let directory = instance_dir.map(|dir| env.new_string(dir.to_string_lossy())).transpose()
        .map_err(|error| KernelError::Config(format!("创建 Android 实例目录参数失败: {error}")))?;
    let null_uri = JObject::null();
    let args = vec![
        JValue::Object(&value),
        match uri.as_ref() {
            Some(uri) => JValue::Object(uri),
            None => JValue::Object(&null_uri),
        },
        JValue::Bool(u8::from(native_mods)),
        directory.as_ref().map_or(JValue::Object(&null_uri), |dir| JValue::Object(dir)),
    ];
    env.call_static_method(bridge, "prepare", "(Ljava/lang/String;Ljava/lang/String;ZLjava/lang/String;)V", &args)
        .map_err(|error| KernelError::Config(format!("请求 Android 启动界面失败: {error}")))?;
    Ok(())
}

/// 打开 Microsoft 授权页。
///
/// Android 上交给原生宿主按 Custom Tabs → 系统浏览器 → 应用内 WebView 的顺序
/// 逐级回退；`in_app` 为 true 时跳过前两级，直接使用应用内页面。桌面端不使用
/// 这个入口（见命令层的 `tauri_plugin_opener` 分支）。
#[cfg(target_os = "android")]
pub fn open_auth_url(url: &str, in_app: bool) -> Result<(), KernelError> {
    if !url.starts_with("https://") {
        return Err(KernelError::InvalidArgument("授权链接必须使用 HTTPS".into()));
    }
    let vm = ANDROID_VM
        .get()
        .ok_or_else(|| KernelError::Config("Android Java 虚拟机尚未就绪".into()))?;
    let bridge = ANDROID_BRIDGE
        .get()
        .ok_or_else(|| KernelError::Config("Android 登录桥尚未注册".into()))?;
    let mut env = vm
        .attach_current_thread()
        .map_err(|error| KernelError::Config(format!("连接 Android 登录界面失败: {error}")))?;
    let value = env
        .new_string(url)
        .map_err(|error| KernelError::Config(format!("创建 Android 授权链接失败: {error}")))?;
    let method = if in_app { "openAuthUrlInApp" } else { "openAuthUrl" };
    env.call_static_method(bridge, method, "(Ljava/lang/String;)V", &[JValue::Object(&value)])
        .map_err(|error| KernelError::Config(format!("请求 Android 打开授权页失败: {error}")))?;
    Ok(())
}

#[cfg(not(target_os = "android"))]
#[allow(dead_code)]
pub fn open_auth_url(_url: &str, _in_app: bool) -> Result<(), KernelError> {
    Err(KernelError::Config("当前平台不支持应用内授权页".into()))
}

/// 内置授权码登录的结果文件，相对数据目录。
///
/// Android WebView 把重定向 URL（或错误码）写入该文件，Rust 侧轮询读取。
/// 与 `game_exit.json` 使用同一套 Activity → Rust 邮箱模式，避免反向 JNI。
pub const AUTH_WEB_RESULT_FILE: &str = "auth_web_result.json";

/// 打开内置授权码登录页。
///
/// 与设备码授权页不同，这个页面需要把最终重定向 URL 写回结果文件，供 Rust
/// 校验 state 并换取令牌。
#[cfg(target_os = "android")]
pub fn open_auth_web(
    url: &str,
    redirect_uri: &str,
    result_file: &str,
) -> Result<(), KernelError> {
    if !url.starts_with("https://") || !redirect_uri.starts_with("https://") {
        return Err(KernelError::InvalidArgument("授权链接必须使用 HTTPS".into()));
    }
    let vm = ANDROID_VM
        .get()
        .ok_or_else(|| KernelError::Config("Android Java 虚拟机尚未就绪".into()))?;
    let bridge = ANDROID_BRIDGE
        .get()
        .ok_or_else(|| KernelError::Config("Android 登录桥尚未注册".into()))?;
    let mut env = vm
        .attach_current_thread()
        .map_err(|error| KernelError::Config(format!("连接 Android 登录界面失败: {error}")))?;
    let url_value = env
        .new_string(url)
        .map_err(|error| KernelError::Config(format!("创建 Android 授权链接失败: {error}")))?;
    let redirect_value = env
        .new_string(redirect_uri)
        .map_err(|error| KernelError::Config(format!("创建 Android 重定向地址失败: {error}")))?;
    let result_value = env
        .new_string(result_file)
        .map_err(|error| KernelError::Config(format!("创建 Android 登录结果路径失败: {error}")))?;
    let args = [
        JValue::Object(&url_value),
        JValue::Object(&redirect_value),
        JValue::Object(&result_value),
    ];
    env.call_static_method(
        bridge,
        "openWebLogin",
        "(Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;)V",
        &args,
    )
    .map_err(|error| KernelError::Config(format!("请求 Android 打开内置登录页失败: {error}")))?;
    Ok(())
}

#[cfg(not(target_os = "android"))]
#[allow(dead_code)]
pub fn open_auth_web(
    _url: &str,
    _redirect_uri: &str,
    _result_file: &str,
) -> Result<(), KernelError> {
    Err(KernelError::Config("当前平台不支持内置登录页".into()))
}

/// Ask the Java host to start an instance.
///
/// `version_name` is passed through because the native library load order is
/// selected from it; an empty value is rejected rather than defaulted, so a
/// manifest that failed to parse surfaces as an error instead of a wrong
/// library set.
pub fn request_prepare(
    events: &EventBus,
    instance: &str,
    package_name: &str,
    version_name: &str,
) -> Result<(), KernelError> {
    request_prepare_with_activation(events, instance, package_name, version_name, None, true, None)
}

/// 请求 Java 宿主启动实例，并可附带一条 Bedrock 激活 URI（快速进入世界或服务器）。
///
/// URI 只作为同一启动 Intent 的 `data` 透传到游戏 Activity，由 Mojang 的
/// `processIntent` 解析；实例目录与原生库加载顺序仍完全由宿主从实例推导。
///
/// `native_mods` 控制宿主是否加载实例 `mods/` 下的原生模组；关闭时既不加载
/// Preloader，也不触碰模组目录。
pub fn request_prepare_with_activation(
    events: &EventBus,
    instance: &str,
    package_name: &str,
    version_name: &str,
    activation_uri: Option<&str>,
    native_mods: bool,
    instance_dir: Option<&std::path::Path>,
) -> Result<(), KernelError> {
    if instance.is_empty() || package_name.is_empty() {
        return Err(KernelError::InvalidArgument("Android 游戏启动参数为空".into()));
    }
    if version_name.is_empty() {
        return Err(KernelError::InvalidArgument(
            "Android 实例缺少版本号，无法确定原生库加载顺序".into(),
        ));
    }
    if let Some(uri) = activation_uri {
        if !uri.starts_with("minecraft://") || uri.chars().any(|c| c.is_control() || c.is_whitespace()) {
            return Err(KernelError::InvalidArgument("快速进入目标无效".into()));
        }
    }
    #[cfg(target_os = "android")]
    launch_host_prepare(instance, instance_dir, activation_uri, native_mods)?;
    #[cfg(not(target_os = "android"))]
    let _ = instance_dir;

    events.publish(
        PREPARE_EVENT,
        json!({
            "instance_name": instance,
            "package_name": package_name,
            "version_name": version_name,
            "activation_uri": activation_uri,
            "native_mods": native_mods,
        }),
    );
    Ok(())
}

/// Probe the game Activity's POSIX record lock without taking or deleting it.
#[cfg(target_os = "android")]
pub(crate) fn game_session_running(bridge: &std::path::Path, instance: &str) -> std::io::Result<bool> {
    use sha2::{Digest, Sha256};
    use std::{fs::File, io, os::fd::AsRawFd};
    let key = format!("{:x}", Sha256::digest(instance.as_bytes()));
    let file = match File::open(bridge.join("game-sessions").join(key)) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error),
    };
    // FileChannel.tryLock uses POSIX record locking; flock is a separate lock namespace.
    let mut lock: libc::flock = unsafe { std::mem::zeroed() };
    lock.l_type = libc::F_WRLCK as _;
    lock.l_whence = libc::SEEK_SET as _;
    loop {
        // SAFETY: fd is live and F_GETLK writes a flock into the provided buffer.
        if unsafe { libc::fcntl(file.as_raw_fd(), libc::F_GETLK, &mut lock) } != -1 {
            return Ok(lock.l_type != libc::F_UNLCK as libc::c_short);
        }
        let error = io::Error::last_os_error();
        if error.kind() != io::ErrorKind::Interrupted { return Err(error); }
    }
}

/// Exit record written by the Java host, relative to the data root.
pub const EXIT_RECORD_FILE: &str = "game_exit.json";

/// SAF pick result written by the Java host, relative to the data root.
pub const APK_PICK_RESULT_FILE: &str = "apk_pick_result.json";

/// SAF copy progress written by the Java host, relative to the data root.
///
/// Unlike the result mailbox this file is a **snapshot**, not a message: the
/// host overwrites it every chunk and the UI polls it, so reading must not
/// remove it (see [`read_apk_pick_progress`]).
pub const APK_PICK_PROGRESS_FILE: &str = "apk_pick_progress.json";

/// Cancellation mailbox: Rust writes it, the Java copy loop polls it.
pub const APK_PICK_CANCEL_FILE: &str = "apk_pick_cancel.json";

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExitRecord {
    pub instance_name: String,
    pub reason: String,
    #[serde(default)]
    pub exited_at: i64,
}

/// Result of a system file-picker round trip performed by the Java host.
///
/// `tauri-plugin-dialog` on Android resolves to a `content://` URI and does
/// not materialise a file, so the host streams the picked content into a unique
/// transaction directory under the managed versions root. That transaction
/// becomes the final instance directory after validation; the kernel never
/// reads a `content://` URI or accepts a path outside the managed root.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ApkPickResult {
    pub request_id: String,
    /// Absolute path inside app-private storage; empty on failure.
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub display_name: String,
    #[serde(default)]
    pub icon_png: Option<String>,
    #[serde(default)]
    pub version_name: Option<String>,
    #[serde(default)]
    pub error: String,
}

impl ApkPickResult {
    pub fn is_ok(&self) -> bool {
        self.error.is_empty() && !self.path.is_empty()
    }
}

/// Drain the exit mailbox: read the record and remove it in one step.
///
/// Take semantics matter — the Java host may write again for the next session,
/// and a read-without-delete would replay an old exit into the UI.
pub fn take_exit_record(data_root: &std::path::Path) -> Result<Option<ExitRecord>, KernelError> {
    match take_json::<ExitRecord>(data_root, EXIT_RECORD_FILE)? {
        Some(record) if !record.instance_name.is_empty() => Ok(Some(record)),
        _ => Ok(None),
    }
}

/// Copy progress of the SAF -> app-private transfer, as last written by the host.
///
/// Fields mirror the Kotlin `ApkPickProgress` record. `bytes_total` is `0`
/// when the provider does not report a size (some cloud providers do not), in
/// which case the UI shows an indeterminate bar instead of a fake percentage.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ApkPickProgress {
    #[serde(default)]
    pub request_id: String,
    #[serde(default)]
    pub phase: String,
    #[serde(default)]
    pub bytes_done: u64,
    #[serde(default)]
    pub bytes_total: u64,
}

/// A request id is a UUID with dashes; anything else is rejected before it can
/// be used as a path segment.
pub fn valid_apk_request_id(request_id: &str) -> bool {
    request_id.len() == 36
        && request_id.as_bytes().iter().enumerate().all(|(index, byte)| {
            if [8, 13, 18, 23].contains(&index) { *byte == b'-' } else { byte.is_ascii_hexdigit() }
        })
}

fn apk_pick_dir(root: &std::path::Path, request_id: &str) -> Result<std::path::PathBuf, KernelError> {
    if !valid_apk_request_id(request_id) {
        return Err(KernelError::InvalidArgument("APK 导入请求 ID 无效".into()));
    }
    Ok(root.join(request_id))
}

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct ApkPickRequest {
    request_id: String,
    transaction_path: std::path::PathBuf,
}

/// Keep control files on internal storage and reserve the payload on the instance volume.
pub fn prepare_apk_pick(root: &std::path::Path, versions: &std::path::Path, request_id: &str) -> Result<(), KernelError> {
    let mailbox = apk_pick_dir(root, request_id)?;
    let import_root = versions.join(".import");
    std::fs::create_dir_all(root)?;
    prune_apk_pick_requests(root);
    std::fs::create_dir_all(&import_root)?;
    let transaction_path = import_root.canonicalize()?.join(request_id);
    let record = serde_json::to_vec(&ApkPickRequest { request_id: request_id.into(), transaction_path: transaction_path.clone() })?;
    std::fs::create_dir(&mailbox)?;
    if let Err(error) = std::fs::create_dir(&transaction_path) {
        let _ = std::fs::remove_dir(&mailbox);
        return Err(error.into());
    }
    if let Err(error) = std::fs::write(mailbox.join("request.json"), record) {
        let _ = std::fs::remove_dir(&transaction_path);
        let _ = std::fs::remove_dir_all(&mailbox);
        return Err(error.into());
    }
    Ok(())
}

fn prune_apk_pick_requests(root: &std::path::Path) {
    let Ok(entries) = std::fs::read_dir(root) else { return; };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(id) = name.to_str().filter(|id| valid_apk_request_id(id)) else { continue; };
        let Ok(meta) = std::fs::symlink_metadata(entry.path()) else { continue; };
        if !meta.is_dir() || !meta.modified().ok().and_then(|time| time.elapsed().ok())
            .is_some_and(|age| age >= std::time::Duration::from_secs(6 * 60 * 60)) {
            continue;
        }
        if let Err(error) = discard_apk_pick(root, id) {
            log::warn!("[android] 无法清理过期 APK 导入事务 {id}: {error}");
        }
    }
}

pub fn apk_pick_transaction(root: &std::path::Path, request_id: &str) -> Result<Option<std::path::PathBuf>, KernelError> {
    let mailbox = apk_pick_dir(root, request_id)?;
    let record = match std::fs::read(mailbox.join("request.json")) {
        Ok(raw) => serde_json::from_slice::<ApkPickRequest>(&raw)?,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let path = record.transaction_path;
    if record.request_id != request_id || !path.is_absolute()
        || path.file_name().and_then(|name| name.to_str()) != Some(request_id)
        || path.parent().and_then(std::path::Path::file_name).and_then(|name| name.to_str()) != Some(".import")
    {
        return Err(KernelError::InvalidArgument("APK 导入事务路径无效".into()));
    }
    Ok(Some(path))
}

/// Use the original reservation even if settings changed while the picker was open.
pub fn discard_apk_pick(root: &std::path::Path, request_id: &str) -> Result<(), KernelError> {
    if let Some(path) = apk_pick_transaction(root, request_id)? {
        remove_apk_pick_dir(&path)?;
    }
    remove_apk_pick_dir(&apk_pick_dir(root, request_id)?)
}

fn remove_apk_pick_dir(path: &std::path::Path) -> Result<(), KernelError> {
    match std::fs::remove_dir_all(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
    }
}

pub fn take_apk_pick_result(root: &std::path::Path, request_id: &str) -> Result<Option<ApkPickResult>, KernelError> {
    let mailbox = apk_pick_dir(root, request_id)?;
    Ok(take_json::<ApkPickResult>(&mailbox, APK_PICK_RESULT_FILE)?
        .filter(|result| result.request_id == request_id))
}

pub fn read_apk_pick_progress(root: &std::path::Path, request_id: &str) -> Result<Option<ApkPickProgress>, KernelError> {
    let path = apk_pick_dir(root, request_id)?.join(APK_PICK_PROGRESS_FILE);
    let Ok(raw) = std::fs::read(&path) else { return Ok(None); };
    Ok(serde_json::from_slice::<ApkPickProgress>(&raw).ok()
        .filter(|progress| progress.request_id == request_id))
}

pub fn request_apk_pick_cancel(root: &std::path::Path, request_id: &str) -> Result<(), KernelError> {
    let mailbox = apk_pick_dir(root, request_id)?;
    let body = serde_json::to_vec(&json!({ "requestId": request_id }))?;
    let temp = mailbox.join(format!("{APK_PICK_CANCEL_FILE}.tmp"));
    std::fs::write(&temp, body)?;
    std::fs::rename(&temp, mailbox.join(APK_PICK_CANCEL_FILE))?;
    Ok(())
}

fn take_json<T: serde::de::DeserializeOwned>(
    data_root: &std::path::Path,
    file_name: &str,
) -> Result<Option<T>, KernelError> {
    let path = data_root.join(file_name);
    if !path.is_file() {
        return Ok(None);
    }
    let raw = std::fs::read(&path)?;
    // Remove first: a half-written or unparsable record must not be replayed.
    let _ = std::fs::remove_file(&path);
    Ok(serde_json::from_slice::<T>(&raw).ok())
}

/// Android 系统 / Wi-Fi HTTP 代理。
///
/// 由 Kotlin 在 Activity 启动时通过 `CopperNetworkBridge.nativeSetSystemProxy`
/// 推入。方向刻意是 Kotlin → Rust：Rust 线程反向 `FindClass` 在非 Java 线程上
/// 不可靠，失败还会留下 pending exception，可能让后续 JNI 调用直接中止进程。
#[cfg(target_os = "android")]
static ANDROID_SYSTEM_PROXY: std::sync::RwLock<Option<String>> =
    std::sync::RwLock::new(None);

/// Kotlin → Rust：更新系统代理。`null` 或空字符串表示直连。
#[cfg(target_os = "android")]
#[no_mangle]
pub extern "system" fn Java_com_copperlamp_coppergolem_network_CopperNetworkBridge_nativeSetSystemProxy(
    mut env: JNIEnv,
    _class: JClass,
    proxy: JString,
) {
    let value = if proxy.is_null() {
        None
    } else {
        env.get_string(&proxy)
            .ok()
            .map(|value| String::from(value).trim().to_string())
            .filter(|value| !value.is_empty())
    };
    if let Ok(mut slot) = ANDROID_SYSTEM_PROXY.write() {
        *slot = value;
    }
}

/// 读取 Kotlin 推入的 Android 系统代理。
#[cfg(target_os = "android")]
pub(crate) fn system_proxy() -> Option<String> {
    ANDROID_SYSTEM_PROXY
        .read()
        .ok()
        .and_then(|value| value.clone())
}

/// 把已下载的 APK 交给系统安装器（覆盖安装，保留应用数据）。
///
/// 这是移动端唯一可行的更新通道：内核不能替换自身 APK，只能把文件交给
/// PackageInstaller。真正的 content URI 由 Kotlin 侧的 FileProvider 生成
/// （见 CopperApkInstaller），Rust 只传文件路径，避免两边各拼一次 authority。
///
/// 前置条件：调用方必须已确认文件存在且位于专用更新目录（FileProvider 的
/// file_paths.xml 里声明了该 files-path），否则 getsUriForFile 会抛异常。
#[cfg(target_os = "android")]
pub fn install_apk(path: &std::path::Path) -> Result<(), KernelError> {
    let vm = ANDROID_VM
        .get()
        .ok_or_else(|| KernelError::Updater("Android Java 虚拟机尚未就绪".into()))?;
    let mut env = vm
        .attach_current_thread()
        .map_err(|error| KernelError::Updater(format!("连接 Android 运行时失败: {error}")))?;
    let value = env
        .new_string(path.to_string_lossy().as_ref())
        .map_err(|error| KernelError::Updater(format!("创建安装路径失败: {error}")))?;
    // 这里必须直接传类名：jni 只为「可转成 JNIString 的类名」和 `&GlobalRef` 实现了
    // `Desc<JClass>`，先 find_class 拿到 JClass 再传反而不满足 call_static_method 的约束。
    let result = env
        .call_static_method(
            "com/copperlamp/coppergolem/CopperApkInstaller",
            "install",
            "(Ljava/lang/String;)Z",
            &[JValue::Object(&value)],
        )
        .map_err(|error| KernelError::Updater(format!("请求系统安装器失败: {error}")))?;
    let opened = result.z().map_err(|error| KernelError::Updater(format!("安装结果无效: {error}")))?;
    if !opened {
        return Err(KernelError::Updater(
            "系统没有接受这次安装请求，请确认已允许安装未知来源应用".into(),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn android_generation_fence_rejects_unpublished_and_retired_owners() {
        let mut state = SystemGenerations::default();
        assert!(!state.allows("vpn", "old"));
        assert!(state.enable("vpn", "old"));
        assert!(!state.enable("vpn", "new"));
        assert!(state.enable("voice", "separate"));
        state.invalidate("vpn", "old");
        assert!(state.enable("vpn", "new"));
        state.invalidate("vpn", "old");
        assert!(!state.allows("vpn", "old"));
        assert!(state.allows("vpn", "new"));
        assert!(state.allows("voice", "separate"));
        assert!(!state.allows("voice", "new"));
    }

    #[test]
    fn minecraft_connect_uri_encodes_host_and_rejects_invalid_input() {
        assert_eq!(
            minecraft_connect_uri("play.example.com", 19132).unwrap(),
            "minecraft://connect?serverUrl=play.example.com&serverPort=19132"
        );
        assert_eq!(
            minecraft_connect_uri("2001:db8::1", 19132).unwrap(),
            "minecraft://connect?serverUrl=2001%3Adb8%3A%3A1&serverPort=19132"
        );
        assert!(minecraft_connect_uri("play example.com", 19132).is_err());
        assert!(minecraft_connect_uri("play.example.com", 0).is_err());
    }

    #[test]
    fn rejects_empty_prepare_request() {
        let events = EventBus::new();
        assert!(request_prepare(&events, "", "com.mojang.minecraftpe", "1.21.130.20").is_err());
        assert!(request_prepare(&events, "v", "", "1.21.130.20").is_err());
    }

    #[test]
    fn rejects_missing_version_name() {
        let events = EventBus::new();
        assert!(request_prepare(&events, "v", "com.mojang.minecraftpe", "").is_err());
    }

    #[test]
    fn take_exit_record_consumes_once() {
        let dir = std::env::temp_dir().join(format!("copper_android_exit_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        assert!(take_exit_record(&dir).unwrap().is_none());

        std::fs::write(
            dir.join(EXIT_RECORD_FILE),
            br#"{"instanceName":"demo","reason":"normal","exitedAt":42}"#,
        )
        .unwrap();
        let record = take_exit_record(&dir).unwrap().expect("record present");
        assert_eq!(record.instance_name, "demo");
        assert_eq!(record.reason, "normal");
        assert_eq!(record.exited_at, 42);
        // 第二次取不到，保证不重放
        assert!(take_exit_record(&dir).unwrap().is_none());
    }

    #[test]
    fn take_exit_record_drops_malformed() {
        let dir = std::env::temp_dir().join(format!("copper_android_exit_bad_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(EXIT_RECORD_FILE), b"{not json").unwrap();
        assert!(take_exit_record(&dir).unwrap().is_none());
        assert!(!dir.join(EXIT_RECORD_FILE).exists());
    }

    #[test]
    fn apk_pick_keeps_mailbox_and_payload_on_separate_roots() {
        let dir = tempfile::tempdir().unwrap();
        let bridge = dir.path().join("bridge");
        let versions = dir.path().join("configured-game-root/versions");
        let id = "123e4567-e89b-12d3-a456-426614174010";
        let other = "123e4567-e89b-12d3-a456-426614174011";
        prepare_apk_pick(&bridge, &versions, id).unwrap();
        prepare_apk_pick(&bridge, &versions, other).unwrap();
        let staged = apk_pick_transaction(&bridge, id).unwrap().unwrap();
        assert_eq!(staged, versions.canonicalize().unwrap().join(".import").join(id));
        request_apk_pick_cancel(&bridge, id).unwrap();
        assert!(bridge.join(id).join(APK_PICK_CANCEL_FILE).is_file());
        assert!(!bridge.join(other).join(APK_PICK_CANCEL_FILE).exists());
        discard_apk_pick(&bridge, id).unwrap();
        assert!(!staged.exists());
        assert!(!bridge.join(id).exists());
        assert!(apk_pick_transaction(&bridge, other).unwrap().unwrap().is_dir());
    }

    #[test]
    fn take_apk_pick_result_matches_request_id() {
        let dir = std::env::temp_dir().join(format!("copper_android_pick_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let request_id = "123e4567-e89b-12d3-a456-426614174000";
        let other_request_id = "123e4567-e89b-12d3-a456-426614174001";
        assert!(take_apk_pick_result(&dir, request_id).unwrap().is_none());
        assert!(take_apk_pick_result(&dir, "").is_err());
        std::fs::create_dir(dir.join(request_id)).unwrap();

        std::fs::write(
            dir.join(request_id).join(APK_PICK_RESULT_FILE),
            br#"{"requestId":"123e4567-e89b-12d3-a456-426614174000","path":"/data/versions/.import/req-1/source.apk","displayName":"a.apk"}"#,
        )
        .unwrap();
        let result = take_apk_pick_result(&dir, request_id).unwrap().expect("picked");
        assert!(result.is_ok());
        assert_eq!(result.display_name, "a.apk");

        // 另一个 requestId 不得领取同一份结果
        std::fs::write(
            dir.join(request_id).join(APK_PICK_RESULT_FILE),
            br#"{"requestId":"123e4567-e89b-12d3-a456-426614174000","path":"/data/versions/.import/req-1/source.apk"}"#,
        )
        .unwrap();
        assert!(take_apk_pick_result(&dir, other_request_id).unwrap().is_none());
    }

    #[test]
    fn apk_pick_result_reports_failure() {
        let dir =
            std::env::temp_dir().join(format!("copper_android_pick_err_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let request_id = "123e4567-e89b-12d3-a456-426614174002";
        std::fs::create_dir(dir.join(request_id)).unwrap();
        std::fs::write(
            dir.join(request_id).join(APK_PICK_RESULT_FILE),
            br#"{"requestId":"123e4567-e89b-12d3-a456-426614174002","error":"permission denied"}"#,
        )
        .unwrap();
        let result = take_apk_pick_result(&dir, request_id).unwrap().expect("picked");
        assert!(!result.is_ok());
        assert_eq!(result.error, "permission denied");
    }
}
