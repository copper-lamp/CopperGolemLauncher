//! In-process Android native backend sample.
//!
//! The host cannot `exec` an installed file from the Android application
//! sandbox, so it `dlopen`s this library and drives it through the versioned
//! function table in `copper_native_module_protocol::inprocess`. Frames are the
//! same length-prefixed messages a desktop child process exchanges, so the
//! request handling below mirrors `fixtures/native-module-sample`.
//!
//! Rules this sample follows because the host has no isolation, no kill and no
//! unload:
//!
//! - every entry point is wrapped in `catch_unwind` so no panic crosses the ABI;
//! - no allocation is transferred across the boundary (frames are borrowed for
//!   the duration of a call);
//! - nothing is written to stdout or stderr, and no global signal handler is
//!   installed;
//! - callbacks never block: delayed work runs on its own thread and answers
//!   through the host callback.
//!
//! Build for the host with symbol hiding and 16 KB page alignment, for example:
//!
//! ```text
//! RUSTFLAGS="-C symbol-visibility=hidden -C link-arg=-Wl,-z,max-page-size=16384" \
//!   cargo build --release --target aarch64-linux-android
//! ```

use copper_native_module_protocol::{
    client::{CallError, DESCRIBE_SDK},
    core_services::PollEventsRequest,
    decode_len, decode_payload, encode_frame,
    inprocess::{EntryV1, HostV1, ModuleV1, ABI_VERSION, ENTRY_SYMBOL},
    Outcome, WireMessage, IPC_VERSION,
};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    ffi::{c_int, c_void, CStr},
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    panic::{catch_unwind, AssertUnwindSafe},
    path::{Path, PathBuf},
    ptr,
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        mpsc, Arc, Mutex,
    },
    thread,
    time::Duration,
};

const MODULE_ID: &str = "copper-lamp.native-sample";
const NOTE_FILE: &str = "sample-note.txt";
const MAX_NOTE_BYTES: usize = 16 * 1024;
const MAX_DELAY_MS: u64 = 10_000;
const MAX_DELAYS: usize = 16;

fn failure(code: &str, message: &str) -> Outcome {
    Outcome::Error { code: code.into(), message: message.into() }
}

fn success(value: Value) -> Outcome {
    Outcome::Ok { value }
}

fn write_note(dir: &Path, id: &str, note: &str) -> io::Result<()> {
    // Neither the wire request ID nor note content can select a path.
    if !id.bytes().all(|byte| byte.is_ascii_hexdigit() || byte == b'-') || id.len() != 36 {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "invalid request ID"));
    }
    let temporary = dir.join(format!(".note-{}-{id}.tmp", std::process::id()));
    let mut file = OpenOptions::new().create_new(true).write(true).open(&temporary)?;
    let result = (|| {
        file.write_all(note.as_bytes())?;
        file.sync_all()?;
        drop(file);
        fs::rename(&temporary, dir.join(NOTE_FILE))
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result
}

fn read_note(dir: &Path) -> io::Result<Option<String>> {
    let file = match File::open(dir.join(NOTE_FILE)) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let mut note = String::new();
    file.take(MAX_NOTE_BYTES as u64 + 1).read_to_string(&mut note)?;
    if note.len() > MAX_NOTE_BYTES {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "note exceeds sample limit"));
    }
    Ok(Some(note))
}

/// Host callbacks kept for the lifetime of the session.
#[derive(Clone, Copy)]
struct Host {
    context: *mut c_void,
    deliver_frame: unsafe extern "C" fn(*mut c_void, *const u8, usize),
    session_closed: unsafe extern "C" fn(*mut c_void),
}

// SAFETY: the host keeps its context alive for the whole process and the
// callbacks are plain function pointers; the module only passes the context
// back to them.
unsafe impl Send for Host {}
unsafe impl Sync for Host {}

type Delays = Mutex<HashMap<String, mpsc::Sender<()>>>;

struct Session {
    host: Host,
    session: String,
    data_dir: PathBuf,
    delays: Delays,
    next_host_id: AtomicU64,
    pending_describe: Mutex<HashMap<String, String>>,
    closed: AtomicBool,
}

impl Session {
    /// Send one complete frame to the host. Never blocks.
    fn send(&self, message: &WireMessage) -> bool {
        if self.closed.load(Ordering::Acquire) {
            return false;
        }
        let Ok(frame) = encode_frame(message) else { return false };
        // SAFETY: the context and callback come from the host table and stay
        // valid for the process; `frame` outlives the call.
        unsafe { (self.host.deliver_frame)(self.host.context, frame.as_ptr(), frame.len()) };
        true
    }

    fn respond(&self, id: String, outcome: Outcome) {
        self.send(&WireMessage::Response { session: self.session.clone(), id, outcome });
    }

    fn start_delay(self: &Arc<Self>, id: &str, ms: u64) -> Result<(), Outcome> {
        let mut pending = self.delays.lock().map_err(|_| failure("sample_busy", "Sample state is poisoned"))?;
        if pending.len() >= MAX_DELAYS || pending.contains_key(id) {
            return Err(failure("sample_busy", "Too many pending sample delays"));
        }
        let (cancel, wait) = mpsc::channel();
        pending.insert(id.to_owned(), cancel);
        drop(pending);
        let session = Arc::clone(self);
        let id_owned = id.to_owned();
        if thread::Builder::new()
            .name("sample-delay".into())
            .spawn(move || {
                let elapsed = wait.recv_timeout(Duration::from_millis(ms)) == Err(mpsc::RecvTimeoutError::Timeout);
                // Cancellation removes the ID first. Late frames are also ignored by the host.
                let removed = session.delays.lock().map(|mut pending| pending.remove(&id_owned).is_some()).unwrap_or(false);
                if elapsed && removed {
                    session.respond(id_owned, success(json!({ "delayMs": ms })));
                }
            })
            .is_err()
        {
            if let Ok(mut pending) = self.delays.lock() {
                pending.remove(id);
            }
            return Err(failure("sample_busy", "Could not start sample delay"));
        }
        Ok(())
    }

    fn describe_host(&self, id: &str, params: Value) -> Result<(), Outcome> {
        let request: PollEventsRequest = serde_json::from_value(params)
            .map_err(|_| failure("sample_invalid_params", "Expected an empty object"))?;
        let seq = self.next_host_id.fetch_add(1, Ordering::Relaxed);
        let host_id = format!("{:08x}-0000-4000-8000-{:012x}", seq >> 48, seq & 0xffff_ffff_ffff);
        let frame = DESCRIBE_SDK.request(&self.session, &host_id, &request)
            .map_err(|_| failure("sample_host_failed", "Could not encode capability query"))?;
        {
            let mut pending = self.pending_describe.lock().map_err(|_| failure("sample_busy", "Sample state is poisoned"))?;
            if pending.len() >= copper_native_module_protocol::MAX_IN_FLIGHT {
                return Err(failure("sample_busy", "Too many pending capability queries"));
            }
            pending.insert(host_id.clone(), id.to_owned());
        }
        if self.send(&frame) { return Ok(()); }
        if let Ok(mut pending) = self.pending_describe.lock() { pending.remove(&host_id); }
        Err(failure("sample_host_failed", "Could not send capability query"))
    }

    fn handle_request(self: &Arc<Self>, id: String, method: String, params: Value) {
        let outcome = match method.as_str() {
            "sample.echo" => success(params),
            "sample.sdk.describe" => match self.describe_host(&id, params) {
                Ok(()) => return,
                Err(error) => error,
            },
            "sample.data.write" => match params.get("note").and_then(Value::as_str) {
                Some(note) if note.len() <= MAX_NOTE_BYTES => match write_note(&self.data_dir, &id, note) {
                    Ok(()) => success(json!({ "stored": true })),
                    Err(_) => failure("sample_data_write_failed", "Could not write the module's private note"),
                },
                _ => failure("sample_invalid_params", "Expected a note up to 16 KiB"),
            },
            "sample.data.read" => match read_note(&self.data_dir) {
                Ok(note) => success(json!({ "note": note })),
                Err(_) => failure("sample_data_read_failed", "Could not read the module's private note"),
            },
            "sample.delay" => match params.get("delayMs").and_then(Value::as_u64) {
                Some(ms) if (1..=MAX_DELAY_MS).contains(&ms) => {
                    match self.start_delay(&id, ms) {
                        Ok(()) => return,
                        Err(error) => error,
                    }
                }
                _ => failure("sample_invalid_params", "Expected delayMs between 1 and 10000"),
            },
            "sample.exit" => {
                // The in-process equivalent of a child process exiting: tell the
                // host the session is over. The library itself stays mapped.
                self.closed.store(true, Ordering::Release);
                // SAFETY: see `send`.
                unsafe { (self.host.session_closed)(self.host.context) };
                return;
            }
            _ => failure("sample_unknown_method", "Unknown sample method"),
        };
        self.respond(id, outcome);
    }

    fn handle_frame(self: &Arc<Self>, frame: &[u8]) -> bool {
        let Some(prefix) = frame.first_chunk::<4>() else { return false; };
        if decode_len(*prefix).ok() != Some(frame.len() - 4) { return false; }
        let Ok(message) = decode_payload(&frame[4..]) else { return false; };
        match message {
            WireMessage::Hello { version, module_id, session } => {
                if version != IPC_VERSION || module_id != MODULE_ID || session.is_empty() {
                    return false;
                }
                self.send(&WireMessage::Ready { version, module_id, session })
            }
            WireMessage::Request { session, id, method, params } if session == self.session => {
                self.handle_request(id, method, params);
                true
            }
            reply @ WireMessage::HostResponse { .. } => {
                let WireMessage::HostResponse { session, id, .. } = &reply else { unreachable!() };
                if session != &self.session { return false; }
                let host_id = id.clone();
                let outer_id = self.pending_describe.lock().ok().and_then(|mut pending| pending.remove(&host_id));
                if let Some(outer_id) = outer_id {
                    let outcome = match DESCRIBE_SDK.response(&self.session, &host_id, reply) {
                        Ok(description) => match serde_json::to_value(description) {
                            Ok(value) => success(value),
                            Err(_) => failure("sample_host_failed", "Could not encode capability description"),
                        },
                        Err(CallError::Host { code, message }) => Outcome::Error { code, message },
                        Err(_) => failure("sample_host_failed", "Invalid capability reply"),
                    };
                    self.respond(outer_id, outcome);
                }
                true
            }
            WireMessage::Cancel { session, id } if session == self.session => {
                if let Ok(mut pending) = self.pending_describe.lock() {
                    pending.retain(|_, caller| caller != &id);
                }
                // Dropping the sender wakes only this request's delay thread.
                if let Ok(mut pending) = self.delays.lock() {
                    pending.remove(&id);
                }
                true
            }
            WireMessage::Shutdown { session } if session == self.session => {
                self.closed.store(true, Ordering::Release);
                true
            }
            _ => false,
        }
    }
}

/// Host -> module: one complete frame. Must not block.
unsafe extern "C" fn deliver_frame(session: *mut c_void, frame: *const u8, len: usize) -> c_int {
    // SAFETY: `session` is the handle this module returned from its entry call
    // and stays valid until `close`; the host promises `len` readable bytes.
    let result = catch_unwind(AssertUnwindSafe(|| {
        let Some(session) = (session as *const Arc<Session>).as_ref() else { return 1 };
        if frame.is_null() || len == 0 {
            return 1;
        }
        let bytes = std::slice::from_raw_parts(frame, len);
        if session.handle_frame(bytes) { 0 } else { 1 }
    }));
    result.unwrap_or(1)
}

/// Cooperative shutdown. The host cannot force termination.
unsafe extern "C" fn close(session: *mut c_void) {
    // SAFETY: consumes the strong reference handed to the host in the entry call.
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if session.is_null() {
            return;
        }
        let session = Arc::from_raw(session as *const Arc<Session>);
        session.closed.store(true, Ordering::Release);
        let cleared = session.delays.lock().map(|mut pending| pending.clear()).is_ok();
        drop(session);
        let _ = cleared;
    }));
}

unsafe extern "C" fn entry(host: *const HostV1, out: *mut ModuleV1) -> c_int {
    // SAFETY: both pointers are live for the duration of the call; the module
    // keeps the host table and its strings valid for the whole process.
    let result = catch_unwind(AssertUnwindSafe(|| {
        if host.is_null() || out.is_null() {
            return 1;
        }
        let host = &*host;
        if host.abi_version != ABI_VERSION {
            return 1;
        }
        let session_id = if host.session.is_null() { String::new() } else { CStr::from_ptr(host.session).to_string_lossy().into_owned() };
        let data_dir = if host.data_dir.is_null() { PathBuf::new() } else { PathBuf::from(CStr::from_ptr(host.data_dir).to_string_lossy().into_owned()) };
        if session_id.is_empty() || !data_dir.is_absolute() || !data_dir.is_dir() {
            return 1;
        }
        let session = Arc::new(Session {
            host: Host {
                context: host.context,
                deliver_frame: host.deliver_frame,
                session_closed: host.session_closed,
            },
            session: session_id,
            data_dir,
            delays: Delays::default(),
            next_host_id: AtomicU64::new(1),
            pending_describe: Mutex::new(HashMap::new()),
            closed: AtomicBool::new(false),
        });
        // One strong reference belongs to the host handle; delay threads keep
        // their own references and stop sending once `closed` is set.
        let handle = Arc::into_raw(Arc::clone(&session)) as *mut c_void;
        ptr::write(out, ModuleV1 {
            abi_version: ABI_VERSION,
            session: handle,
            deliver_frame: Some(deliver_frame),
            close: Some(close),
        });
        0
    }));
    result.unwrap_or(1)
}

/// The host resolves this symbol by name; keep it exported and unmangled.
#[no_mangle]
pub unsafe extern "C" fn copper_native_module_v1(host: *const HostV1, out: *mut ModuleV1) -> c_int {
    entry(host, out)
}

// The entry symbol name is part of the contract; a typo here must fail the build.
const _: () = assert!(ENTRY_SYMBOL.as_bytes().len() > 0);

// Keep the entry signature in sync with the protocol crate.
const _: fn() = || {
    let _: EntryV1 = copper_native_module_v1;
};
