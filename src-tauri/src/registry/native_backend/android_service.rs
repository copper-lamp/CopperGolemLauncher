//! Android extension control is bound to a private, per-generation service.
//! Binder controls only startup and death; bounded module frames use a socket.
use super::{transport::{self, Channel, Transport, INBOUND_CAPACITY}, NativeError};
use crate::registry::package::VerifiedNativeExecutable;
use copper_native_module_protocol::{inprocess::{EntryV1, HostV1, ModuleV1, MAX_FRAME_BYTES}, read_frame};
use jni::{objects::{GlobalRef, JClass, JObject, JString, JValue}, sys::{jboolean, jint, JNI_FALSE, JNI_TRUE}, JNIEnv, JavaVM};
use parking_lot::Mutex;
use std::{ffi::{c_void, CString}, io::{self, Read, Write}, net::Shutdown, os::{fd::FromRawFd, unix::net::UnixStream}, path::{Path, PathBuf}, sync::{Arc, OnceLock}, time::Duration};
use tokio::sync::mpsc;

const ABI: u32 = crate::registry::manifest::ANDROID_EXTENSION_SERVICE_ABI;
const ENTRY: &[u8] = b"copper_android_extension_v1\0";
const JAVA_CONNECTION: &str = "(Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;Ljava/lang/String;)Lcom/copperlamp/coppergolem/nativebackend/CopperNativeBackendConnection;";
static BRIDGE: OnceLock<(JavaVM, GlobalRef)> = OnceLock::new();

#[no_mangle]
pub extern "system" fn Java_com_copperlamp_coppergolem_nativebackend_CopperNativeBackendBridge_nativeRegisterBridge(
    env: JNIEnv, _class: JClass, bridge: JClass,
) {
    if let (Ok(vm), Ok(class)) = (env.get_java_vm(), env.new_global_ref(bridge)) {
        let _ = BRIDGE.set((vm, class));
    }
}

fn jni_call<T>(call: impl FnOnce(&mut JNIEnv, &JClass) -> jni::errors::Result<T>) -> io::Result<T> {
    let (vm, bridge) = BRIDGE.get().ok_or_else(|| io::Error::other("Android extension service bridge is unavailable"))?;
    let mut env = vm.attach_current_thread().map_err(io::Error::other)?;
    let class: &JClass = bridge.as_obj().into();
    let result = env.with_local_frame(16, |env| call(env, class));
    if env.exception_check().unwrap_or(false) { let _ = env.exception_clear(); }
    result.map_err(io::Error::other)
}

struct AndroidServiceTransport {
    connection: GlobalRef,
    image: PathBuf,
    socket: Mutex<UnixStream>,
}

fn request_stop(connection: &GlobalRef) {
    let _ = jni_call(|env, _| env.call_method(connection.as_obj(), "requestStop", "()V", &[]).map(|_| ()));
}

impl AndroidServiceTransport {
    fn exited(&self, grace: Duration) -> io::Result<bool> {
        let duration = grace.as_millis().min(i64::MAX as u128) as i64;
        let exited = jni_call(|env, _| env.call_method(self.connection.as_obj(), "awaitExit", "(J)Z", &[JValue::Long(duration)])?.z())?;
        if exited { let _ = std::fs::remove_file(&self.image); }
        Ok(exited)
    }
}

impl Drop for AndroidServiceTransport {
    fn drop(&mut self) {
        request_stop(&self.connection);
        // The service may still be reading the image while startup settles.
        // It is safe to unlink only once its generation has stopped.
        let _ = self.exited(Duration::ZERO);
    }
}

impl Transport for AndroidServiceTransport {
    fn alive(&self) -> bool {
        jni_call(|env, _| env.call_method(self.connection.as_obj(), "isAlive", "()Z", &[])?.z()).unwrap_or(false)
    }
    fn send_frame(&self, frame: &[u8]) -> Result<(), ()> {
        self.socket.lock().write_all(frame).map_err(|_| ())
    }
    fn terminate(&self) { request_stop(&self.connection); }
    fn await_closed(&self, grace: Duration) { let _ = self.exited(grace); }
    fn confirm_termination(&self, _grace: Duration) -> Option<io::Result<bool>> {
        Some(self.exited(Duration::from_secs(3)))
    }
}

pub(super) fn open(image: &mut VerifiedNativeExecutable, digest: &str, data: &Path, module_id: &str, session: uuid::Uuid) -> Result<Channel, NativeError> {
    let failure = |error: &dyn std::fmt::Display| {
        log::warn!("Android extension service startup failed for {module_id}: {error}");
        NativeError::new("service_start_failed", "Android extension service could not start")
    };
    let root: String = jni_call(|env, class| {
        let value = env.call_static_method(class, "imageRoot", "()Ljava/lang/String;", &[])?.l()?;
        let value = JString::from(value);
        let value = env.get_string(&value)?;
        Ok(value.into())
    }).map_err(|e| failure(&e))?;
    let image = image.stage_android_image(Path::new(&root), session, digest).map_err(|e| failure(&e))?;
    let opened = jni_call(|env, class| {
        let image = JObject::from(env.new_string(image.to_string_lossy())?);
        let id = JObject::from(env.new_string(module_id)?);
        let session = JObject::from(env.new_string(session.to_string())?);
        let data = JObject::from(env.new_string(data.to_string_lossy())?);
        let connection = env.call_static_method(class, "open", JAVA_CONNECTION, &[JValue::Object(&image), JValue::Object(&id), JValue::Object(&session), JValue::Object(&data)])?.l()?;
        env.new_global_ref(connection)
    });
    let connection = match opened {
        Ok(conn) => conn,
        Err(e) => { let _ = std::fs::remove_file(&image); return Err(failure(&e)); }
    };
    let fd = jni_call(|env, _| env.call_method(connection.as_obj(), "takeSocketFd", "(J)I", &[JValue::Long(4_000)])?.i());
    let fd = match fd {
        Ok(fd) if fd >= 0 => fd,
        _ => {
            request_stop(&connection);
            if jni_call(|env, _| env.call_method(connection.as_obj(), "awaitExit", "(J)Z", &[JValue::Long(3_000)])?.z()).unwrap_or(false) {
                let _ = std::fs::remove_file(&image);
            }
            return Err(failure(&"service socket unavailable"));
        }
    };
    // Kotlin transfers a detached socket descriptor exactly once.
    let socket = unsafe { UnixStream::from_raw_fd(fd) };
    let writer = Arc::new(AndroidServiceTransport { connection, image, socket: Mutex::new(socket) });
    let mut reader = writer.socket.lock().try_clone().map_err(|e| failure(&e))?;
    let (incoming, inbound) = mpsc::channel(INBOUND_CAPACITY);
    transport::thread("cglm-service-read", move || loop {
        let next = read_frame(&mut reader);
        let end = !matches!(next, Ok(Some(_)));
        if incoming.blocking_send(next).is_err() || end { break; }
    })?;
    Ok(Channel { transport: writer, inbound })
}

struct WorkerContext {
    output: mpsc::Sender<Vec<u8>>,
    socket: UnixStream,
}

unsafe extern "C" fn worker_deliver(context: *mut c_void, bytes: *const u8, len: usize) {
    if context.is_null() { return; }
    let context = unsafe { &*context.cast::<WorkerContext>() };
    if bytes.is_null() || !(5..=MAX_FRAME_BYTES).contains(&len)
        || context.output.try_send(unsafe { std::slice::from_raw_parts(bytes, len) }.to_vec()).is_err()
    {
        let _ = context.socket.shutdown(Shutdown::Both);
    }
}

unsafe extern "C" fn worker_closed(context: *mut c_void) {
    if !context.is_null() {
        let _ = unsafe { &*context.cast::<WorkerContext>() }.socket.shutdown(Shutdown::Both);
    }
}

fn run_worker(mut reader: UnixStream, image: &Path, module_id: CString, session: CString, data: CString) -> io::Result<()> {
    let mut writer = reader.try_clone()?;
    let (output, mut frames) = mpsc::channel::<Vec<u8>>(INBOUND_CAPACITY);
    // The backend may retain callback pointers, even after a failed close. The
    // service exits its entire process when this function returns; retain these
    // allocations and the loaded image until that exit, not in the launcher.
    let context = Box::leak(Box::new(WorkerContext { output, socket: reader.try_clone()? }));
    std::thread::Builder::new().name("cglm-worker-write".into()).spawn(move || {
        while let Some(bytes) = frames.blocking_recv() {
            if writer.write_all(&bytes).is_err() { break; }
        }
        let _ = writer.shutdown(Shutdown::Both);
    })?;
    let library = Box::leak(Box::new(unsafe { libloading::Library::new(image) }.map_err(io::Error::other)?));
    let entry = unsafe { library.get::<EntryV1>(ENTRY) }.map_err(io::Error::other)?;
    let host = Box::leak(Box::new(HostV1 {
        abi_version: ABI, module_id: module_id.into_raw(), session: session.into_raw(), data_dir: data.into_raw(),
        context: (context as *mut WorkerContext).cast(), deliver_frame: worker_deliver, session_closed: worker_closed,
    }));
    let mut table = ModuleV1 { abi_version: 0, session: std::ptr::null_mut(), deliver_frame: None, close: None };
    if unsafe { entry(host, &mut table) } != 0 || table.abi_version != ABI {
        return Err(io::Error::other("extension refused the service ABI"));
    }
    let deliver = table.deliver_frame.ok_or_else(|| io::Error::other("extension did not expose its frame handler"))?;
    loop {
        let mut prefix = [0u8; 4];
        match reader.read_exact(&mut prefix[..1]) {
            Ok(()) => (),
            Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => break,
            Err(e) => return Err(e),
        }
        reader.read_exact(&mut prefix[1..])?;
        let length = copper_native_module_protocol::decode_len(prefix)?;
        let mut frame = vec![0; length + 4];
        frame[..4].copy_from_slice(&prefix);
        reader.read_exact(&mut frame[4..])?;
        if unsafe { deliver(table.session, frame.as_ptr(), frame.len()) } != 0 { break; }
    }
    if let Some(close) = table.close { unsafe { close(table.session); } }
    Ok(())
}

#[no_mangle]
pub extern "system" fn Java_com_copperlamp_coppergolem_nativebackend_CopperNativeBackendWorker_nativeRun(
    mut env: JNIEnv, _class: JClass, fd: jint, image: JString, module_id: JString, session: JString, data: JString,
) -> jboolean {
    if fd < 0 || BRIDGE.get().is_some() { return JNI_FALSE; }
    // This exported entry runs on the service's dedicated worker, never through
    // the launcher bridge. Kotlin has detached and transferred fd to us.
    let socket = unsafe { UnixStream::from_raw_fd(fd) };
    let mut string = |value: &JString| -> Option<String> { Some(env.get_string(value).ok()?.into()) };
    let Some((image, module_id, session, data)) = string(&image).zip(string(&module_id)).zip(string(&session).zip(string(&data))).map(|((a,b),(c,d))| (a,b,c,d)) else { return JNI_FALSE; };
    let (Ok(module_id), Ok(session), Ok(data)) = (CString::new(module_id), CString::new(session), CString::new(data)) else { return JNI_FALSE; };
    match run_worker(socket, Path::new(&image), module_id, session, data) {
        Ok(()) => JNI_TRUE,
        Err(error) => {
            log::warn!("Android extension worker stopped during initialization or transport: {error}");
            JNI_FALSE
        }
    }
}
