use std::{
    path::Path,
    sync::{Mutex, OnceLock},
};

use jni::{
    objects::{GlobalRef, JClass, JString, JValue},
    JNIEnv,
};
use tauri::Manager;
use tokio::sync::oneshot;

use super::{run_writer, KernelError};

type PendingResult = Option<(String, oneshot::Sender<String>)>;
static BRIDGE: OnceLock<GlobalRef> = OnceLock::new();
static OPERATION: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
static RESULT: Mutex<PendingResult> = Mutex::new(None);

#[no_mangle]
pub extern "system" fn Java_com_copperlamp_coppergolem_NativeSavePicker_nativeRegister(
    env: JNIEnv,
    _class: JClass,
    bridge: JClass,
) {
    if let Ok(reference) = env.new_global_ref(bridge) {
        let _ = BRIDGE.set(reference);
    }
}

#[no_mangle]
pub extern "system" fn Java_com_copperlamp_coppergolem_NativeSavePicker_nativeResult(
    mut env: JNIEnv,
    _class: JClass,
    id: JString,
    status: JString,
) {
    let Ok(id) = env.get_string(&id).map(String::from) else {
        return;
    };
    let Ok(status) = env.get_string(&status).map(String::from) else {
        return;
    };
    let Ok(mut slot) = RESULT.lock() else {
        return;
    };
    if slot.as_ref().is_some_and(|(pending, _)| pending == &id) {
        if let Some((_, send)) = slot.take() {
            let _ = send.send(status);
        }
    }
}

fn call(method: &str, arguments: &[&str]) -> Result<(), KernelError> {
    let bridge = BRIDGE
        .get()
        .ok_or_else(|| KernelError::Config("Android save picker is not ready".into()))?;
    let vm = crate::platform::android::android_vm()
        .ok_or_else(|| KernelError::Config("Android Java VM is not ready".into()))?;
    let jni_error = |err| KernelError::Config(format!("Android save picker bridge failed: {err}"));
    let mut env = vm.attach_current_thread().map_err(jni_error)?;
    let strings = arguments
        .iter()
        .map(|arg| env.new_string(arg))
        .collect::<Result<Vec<_>, _>>()
        .map_err(jni_error)?;
    let values: Vec<_> = strings.iter().map(|arg| JValue::Object(arg)).collect();
    let signature = format!("({})V", "Ljava/lang/String;".repeat(arguments.len()));
    if let Err(err) = env.call_static_method(bridge, method, signature, &values) {
        if env.exception_check().unwrap_or(false) {
            let _ = env.exception_clear();
        }
        return Err(jni_error(err));
    }
    Ok(())
}

struct Request(String);

impl Request {
    async fn invoke(&self, method: &str, args: &[&str]) -> Result<String, KernelError> {
        let (send, receive) = oneshot::channel();
        *RESULT
            .lock()
            .map_err(|_| KernelError::Config("Android save picker result lock failed".into()))? =
            Some((self.0.clone(), send));
        let args: Vec<_> = std::iter::once(self.0.as_str())
            .chain(args.iter().copied())
            .collect();
        call(method, &args)?;
        receive
            .await
            .map_err(|_| KernelError::Config("Android save picker closed unexpectedly".into()))
    }
}

impl Drop for Request {
    fn drop(&mut self) {
        if let Ok(mut slot) = RESULT.lock() {
            if slot.as_ref().is_some_and(|(id, _)| id == &self.0) {
                *slot = None;
            }
        }
        let _ = call("discard", &[&self.0]);
    }
}

pub(super) async fn save(
    app: &tauri::AppHandle,
    suggested_name: String,
    mime_type: &str,
    write: impl FnOnce(&Path) -> Result<(), KernelError> + Send + 'static,
) -> Result<bool, KernelError> {
    let _operation = OPERATION
        .try_lock()
        .map_err(|_| KernelError::Conflict("An Android export is already in progress".into()))?;
    let request = Request(uuid::Uuid::new_v4().to_string());
    match request
        .invoke("pick", &[&suggested_name, mime_type])
        .await?
        .as_str()
    {
        "cancelled" => return Ok(false),
        "picked" => {}
        _ => {
            return Err(KernelError::Config(
                "Could not open or finish the Android save picker".into(),
            ))
        }
    }
    let cache = app
        .path()
        .app_cache_dir()
        .map_err(|err| KernelError::Config(err.to_string()))?;
    let request_id = request.0.clone();
    let staged = run_writer(move || {
        let staging = cache.join("native-save");
        std::fs::create_dir_all(&staging)?;
        let file = tempfile::Builder::new()
            .prefix(&request_id)
            .tempfile_in(staging)?
            .into_temp_path();
        write(&file)?;
        Ok(file)
    })
    .await?;
    let path = staged
        .to_str()
        .ok_or_else(|| KernelError::Config("Invalid Android export staging path".into()))?;
    if request.invoke("publish", &[path]).await? != "saved" {
        return Err(KernelError::Config(
            "Could not write to the Android document provider".into(),
        ));
    }
    Ok(true)
}
