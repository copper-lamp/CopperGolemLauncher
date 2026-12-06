//! In-process Android backend channel.
//!
//! Android refuses to `exec` an installed file from the application sandbox, so
//! the verified shared object is `dlopen`ed into the launcher and the wire
//! protocol runs over a function table (see
//! `copper_native_module_protocol::inprocess`). The consequences are structural
//! and must stay visible in every caller:
//!
//! - **No crash isolation.** A fault in module code takes the launcher down.
//! - **No forced termination.** A stuck generation can only be sealed and
//!   reported; its threads keep running until the process exits.
//! - **No unload.** The library is never `dlclose`d, so a module can be started
//!   at most once per process. [`loaded_in_process`] is the authority for that.
//!
//! The host context and the library handle are therefore kept in a process-wide
//! registry rather than in the session: a module thread may still call back
//! after the session that started it has been dropped.

use super::{
    transport::{self, Channel, Transport, INBOUND_CAPACITY},
    NativeError,
};
use copper_native_module_protocol::{
    decode_len, decode_payload,
    inprocess::{EntryV1, HostV1, ModuleV1, ABI_VERSION, ENTRY_SYMBOL, MAX_FRAME_BYTES},
    WireMessage,
};
use libloading::{Library, Symbol};
use parking_lot::Mutex;
use std::{
    collections::HashSet,
    ffi::{c_void, CString},
    io,
    path::{Path, PathBuf},
    ptr,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, OnceLock,
    },
    time::Duration,
};
use tokio::sync::mpsc;

/// Module-owned session handle. The host never dereferences it: it only hands it
/// back to the library that produced it.
#[derive(Clone, Copy)]
struct SessionHandle(*mut c_void);

// SAFETY: the pointer belongs to a library that stays mapped for the rest of the
// process, is only ever passed back to that same library, and is never
// dereferenced by the host.
unsafe impl Send for SessionHandle {}

/// Module callbacks copied out of the module's table.
#[derive(Clone, Copy)]
struct ModuleTable {
    session: SessionHandle,
    deliver: unsafe extern "C" fn(*mut c_void, *const u8, usize) -> std::ffi::c_int,
    close: Option<unsafe extern "C" fn(*mut c_void)>,
}

struct InProcess {
    inbound: Mutex<Option<mpsc::Sender<io::Result<Option<WireMessage>>>>>,
    failure: Mutex<Option<NativeError>>,
    table: Mutex<Option<ModuleTable>>,
    /// Set by the host once the generation is sealed.
    closed: AtomicBool,
    close_requested: AtomicBool,
    /// Set by the detached close thread once the module returned from `close`.
    close_finished: AtomicBool,
    // Kept alive for the whole process: the module may read these at any time.
    module_id: CString,
    session: CString,
    data_dir: CString,
}

impl InProcess {
    fn push(&self, item: io::Result<Option<WireMessage>>) {
        let rejected = match self.inbound.lock().as_ref() {
            Some(sender) => sender.try_send(item).is_err(),
            None => false,
        };
        if rejected {
            // Frames cannot be dropped silently: an overflowing module is broken,
            // and a host that kept waiting would deadlock on answers it discarded.
            self.fail(NativeError::new(
                "protocol_error",
                "Native module exceeded its inbound frame limits",
            ));
        }
    }

    fn fail(&self, error: NativeError) {
        {
            let mut failure = self.failure.lock();
            if failure.is_none() {
                *failure = Some(error);
            }
        }
        self.seal();
    }

    /// Stop accepting frames and let the session loop observe the closure.
    fn seal(&self) {
        self.closed.store(true, Ordering::Release);
        self.inbound.lock().take();
    }

    fn request_close(self: &Arc<Self>) {
        if self.close_requested.swap(true, Ordering::AcqRel) {
            return;
        }
        let Some(table) = *self.table.lock() else {
            self.close_finished.store(true, Ordering::Release);
            return;
        };
        // A library that blocks in `close` must not block a host thread: nothing
        // can interrupt it, and the generation is already sealed.
        let context = Arc::clone(self);
        let spawned = std::thread::Builder::new()
            .name("cglm-inprocess-close".into())
            .spawn(move || {
                // Destructuring moves the whole table into the thread; capturing
                // `table.session.0` directly would move a raw pointer instead.
                let ModuleTable { session, close, .. } = table;
                if let Some(close) = close {
                    // SAFETY: the table and handle come from this module's own
                    // entry call and remain valid for the process lifetime.
                    unsafe { close(session.0) };
                }
                context.close_finished.store(true, Ordering::Release);
            });
        if spawned.is_err() {
            self.close_finished.store(true, Ordering::Release);
        }
    }
}

struct Registry {
    /// Never dropped: dropping a `Library` would `dlclose` module code that host
    /// callbacks may still point at.
    libraries: Vec<Library>,
    modules: HashSet<String>,
    paths: HashSet<PathBuf>,
    /// Keeps host contexts valid for module threads that outlive their session.
    contexts: Vec<Arc<InProcess>>,
}

impl Default for Registry {
    fn default() -> Self {
        Self {
            libraries: Vec::new(),
            modules: HashSet::new(),
            paths: HashSet::new(),
            contexts: Vec::new(),
        }
    }
}

fn registry() -> &'static Mutex<Registry> {
    static REGISTRY: OnceLock<Mutex<Registry>> = OnceLock::new();
    REGISTRY.get_or_init(|| Mutex::new(Registry::default()))
}

/// Whether a generation of this module has already been mapped into the process.
pub(super) fn loaded_in_process(module_id: &str) -> bool {
    registry().lock().modules.contains(module_id)
}

fn record(module_id: &str, path: PathBuf, library: Library, context: Arc<InProcess>) {
    let mut registry = registry().lock();
    registry.modules.insert(module_id.to_owned());
    registry.paths.insert(path);
    registry.libraries.push(library);
    registry.contexts.push(context);
}

unsafe extern "C" fn host_deliver(context: *mut c_void, frame: *const u8, len: usize) {
    // SAFETY: `context` is the pointer the host put in `copper_host_v1`, and the
    // registry keeps that allocation alive for the whole process.
    let Some(state) = (context as *const InProcess).as_ref() else {
        return;
    };
    if frame.is_null() || !(4..=MAX_FRAME_BYTES).contains(&len) {
        state.fail(NativeError::new("protocol_error", "Native module frame length is out of range"));
        return;
    }
    // SAFETY: the module promises `len` readable bytes for the duration of the call.
    let bytes = unsafe { std::slice::from_raw_parts(frame, len) };
    let prefix = [bytes[0], bytes[1], bytes[2], bytes[3]];
    let message = decode_len(prefix)
        .ok()
        .filter(|payload| payload + 4 == len)
        .and_then(|payload| decode_payload(&bytes[4..4 + payload]).ok());
    match message {
        Some(message) => state.push(Ok(Some(message))),
        None => state.fail(NativeError::new("protocol_error", "Native module sent an invalid frame")),
    }
}

unsafe extern "C" fn host_session_closed(context: *mut c_void) {
    // SAFETY: see `host_deliver`; a null context is ignored rather than trusted.
    if let Some(state) = (context as *const InProcess).as_ref() {
        // An ordinary backend exit: no failure reason, the session loop reports it.
        state.seal();
    }
}

struct InProcessTransport {
    context: Arc<InProcess>,
}

impl Transport for InProcessTransport {
    fn alive(&self) -> bool {
        !self.context.closed.load(Ordering::Acquire)
    }

    fn send_frame(&self, frame: &[u8]) -> Result<(), ()> {
        if frame.len() > MAX_FRAME_BYTES {
            return Err(());
        }
        // Copy the table out first: no host lock may be held while module code runs.
        let Some(table) = *self.context.table.lock() else {
            return Err(());
        };
        // SAFETY: the handle and callback come from this module's entry call and
        // stay valid for the process lifetime; `frame` is a complete message that
        // outlives the call.
        let status = unsafe { (table.deliver)(table.session.0, frame.as_ptr(), frame.len()) };
        if status == 0 {
            Ok(())
        } else {
            Err(())
        }
    }

    fn terminate(&self) {
        self.context.seal();
        self.context.request_close();
    }

    fn await_closed(&self, grace: Duration) {
        self.context.request_close();
        let until = std::time::Instant::now() + grace;
        while std::time::Instant::now() < until && !self.context.close_finished.load(Ordering::Acquire) {
            std::thread::park_timeout(Duration::from_millis(10));
        }
    }

    fn failure(&self) -> Option<NativeError> {
        self.context.failure.lock().clone()
    }
}

/// Load a verified shared object and start one session generation.
pub(super) fn open(
    exe: &Path,
    install_dir: &Path,
    data_dir: &Path,
    module_id: &str,
    session: &str,
) -> Result<Channel, NativeError> {
    let _ = install_dir;
    let invalid = |what: &str| {
        log::warn!("Native module in-process load failed for {module_id}: {what}");
        NativeError::new("spawn_failed", "Native module library could not be loaded")
    };
    let cstring = |value: &std::ffi::OsStr| {
        CString::new(value.as_encoded_bytes()).map_err(|_| invalid("path contains a NUL"))
    };
    let path = std::fs::canonicalize(exe).map_err(|error| invalid(&error.to_string()))?;
    let root = std::fs::canonicalize(install_dir).map_err(|error| invalid(&error.to_string()))?;
    if !path.starts_with(&root) {
        return Err(invalid("image is outside the install directory"));
    }
    if loaded_in_process(module_id) {
        return Err(transport::restart_required());
    }
    let (incoming, inbound) = mpsc::channel(INBOUND_CAPACITY);
    let context = Arc::new(InProcess {
        inbound: Mutex::new(Some(incoming)),
        failure: Mutex::new(None),
        table: Mutex::new(None),
        closed: AtomicBool::new(false),
        close_requested: AtomicBool::new(false),
        close_finished: AtomicBool::new(false),
        module_id: CString::new(module_id).map_err(|_| invalid("module id contains a NUL"))?,
        session: CString::new(session).map_err(|_| invalid("session contains a NUL"))?,
        data_dir: cstring(data_dir.as_os_str())?,
    });
    // SAFETY: loading a library runs its initializers. The image was verified
    // against the install receipt and made read-only immediately before; this is
    // the same trust the desktop launch spends on a child process.
    let library = unsafe { Library::new(&path) }.map_err(|error| invalid(&error.to_string()))?;
    let entry: Symbol<EntryV1> = unsafe { library.get(ENTRY_SYMBOL.as_bytes()) }
        .map_err(|error| invalid(&error.to_string()))?;
    let host = HostV1 {
        abi_version: ABI_VERSION,
        module_id: context.module_id.as_ptr(),
        session: context.session.as_ptr(),
        data_dir: context.data_dir.as_ptr(),
        context: Arc::as_ptr(&context) as *mut c_void,
        deliver_frame: host_deliver,
        session_closed: host_session_closed,
    };
    let mut table = ModuleV1 {
        abi_version: 0,
        session: ptr::null_mut(),
        deliver_frame: None,
        close: None,
    };
    // SAFETY: both pointers refer to live, correctly sized host memory for the
    // duration of the call, and the module's own contract forbids unwinding out.
    let status = unsafe { entry(&host, &mut table) };
    let deliver = if status == 0 && table.abi_version == ABI_VERSION {
        table.deliver_frame
    } else {
        None
    };
    if let Some(deliver) = deliver {
        *context.table.lock() = Some(ModuleTable {
            session: SessionHandle(table.session),
            deliver,
            close: table.close,
        });
    }
    // The library is mapped whether or not the module accepted the host: record
    // it before returning so a retry cannot start a second generation.
    record(module_id, path, library, context.clone());
    if deliver.is_none() {
        context.seal();
        return Err(NativeError::new(
            "spawn_failed",
            "Native module library rejected the host ABI",
        ));
    }
    Ok(Channel {
        transport: Arc::new(InProcessTransport { context }),
        inbound,
    })
}
