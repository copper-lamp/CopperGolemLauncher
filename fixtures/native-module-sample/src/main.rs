use copper_native_module_protocol::{
    client::{host_request_id, CallError, DESCRIBE_SDK},
    core_services::PollEventsRequest,
    MAX_IN_FLIGHT,
    read_frame, write_frame, Outcome, WireMessage, DATA_DIR_ENV, IPC_VERSION,
};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    env,
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    process::ExitCode,
    sync::{mpsc, Arc, Mutex},
    thread,
    time::Duration,
};

const MODULE_ID: &str = "copper-lamp.native-sample";
const NOTE_FILE: &str = "sample-note.txt";
const MAX_NOTE_BYTES: usize = 16 * 1024;
const MAX_DELAY_MS: u64 = 10_000;
const MAX_DELAYS: usize = 16;

fn failure(code: &str, message: &str) -> Outcome {
    Outcome::Error {
        code: code.into(),
        message: message.into(),
    }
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

type Delays = Arc<Mutex<HashMap<String, mpsc::Sender<()>>>>;
type Output = Arc<Mutex<io::Stdout>>;

fn start_delay(delays: &Delays, output: &Output, session: &str, id: &str, ms: u64) -> Result<(), Outcome> {
    let mut pending = delays.lock().unwrap();
    if pending.len() >= MAX_DELAYS || pending.contains_key(id) {
        return Err(failure("sample_busy", "Too many pending sample delays"));
    }
    let (cancel, wait) = mpsc::channel();
    pending.insert(id.to_owned(), cancel);
    let (delays, output) = (Arc::clone(delays), Arc::clone(output));
    let (session, id_owned) = (session.to_owned(), id.to_owned());
    if thread::Builder::new()
        .name("sample-delay".into())
        .spawn(move || {
            let elapsed = wait.recv_timeout(Duration::from_millis(ms)) == Err(mpsc::RecvTimeoutError::Timeout);
            // Cancellation removes the ID first. Late frames are also ignored by the host.
            let mut pending = delays.lock().unwrap();
            if elapsed && pending.remove(&id_owned).is_some() {
                let result = write_frame(
                    &mut *output.lock().unwrap(),
                    &WireMessage::Response {
                        session,
                        id: id_owned,
                        outcome: success(json!({ "delayMs": ms })),
                    },
                );
                if result.is_err() {
                    eprintln!("native sample: could not send delayed response");
                }
            }
        })
        .is_err()
    {
        pending.remove(id);
        return Err(failure("sample_busy", "Could not start sample delay"));
    }
    Ok(())
}

fn run() -> io::Result<ExitCode> {
    let mut input = io::stdin().lock();
    let output = Arc::new(Mutex::new(io::stdout()));
    let Some(WireMessage::Hello { version, module_id, session }) = read_frame(&mut input)? else {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "expected host hello"));
    };
    if version != IPC_VERSION || module_id != MODULE_ID || session.is_empty() {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "invalid host hello"));
    }
    let data_dir = env::var_os(DATA_DIR_ENV)
        .map(PathBuf::from)
        .filter(|path| path.is_absolute() && path.is_dir())
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "host data directory unavailable"))?;
    write_frame(
        &mut *output.lock().unwrap(),
        &WireMessage::Ready { version, module_id, session: session.clone() },
    )?;

    let delays = Delays::default();
    let mut pending_describe = HashMap::<String, String>::new();
    let mut sequence = 0u64;
    while let Some(message) = read_frame(&mut input)? {
        match message {
            WireMessage::Request { session: incoming, id, method, params } if incoming == session => {
                let outcome = match method.as_str() {
                    "sample.echo" => success(params),
                    "sample.sdk.describe" => {
                        if pending_describe.len() >= MAX_IN_FLIGHT {
                            failure("sample_busy", "Too many pending capability queries")
                        } else if let Ok(params) = serde_json::from_value::<PollEventsRequest>(params) {
                            sequence = sequence.checked_add(1).ok_or_else(|| io::Error::other("host request IDs exhausted"))?;
                            let host_id = host_request_id(sequence);
                            match DESCRIBE_SDK.request(&session, &host_id, &params) {
                                Ok(request) => {
                                    pending_describe.insert(host_id, id);
                                    write_frame(&mut *output.lock().unwrap(), &request)?;
                                    continue;
                                }
                                Err(_) => failure("sample_host_failed", "Could not encode capability query"),
                            }
                        } else {
                            failure("sample_invalid_params", "Expected an empty object")
                        }
                    },
                    "sample.data.write" => match params.get("note").and_then(Value::as_str) {
                        Some(note) if note.len() <= MAX_NOTE_BYTES => match write_note(&data_dir, &id, note) {
                            Ok(()) => success(json!({ "stored": true })),
                            Err(_) => failure("sample_data_write_failed", "Could not write the module's private note"),
                        },
                        _ => failure("sample_invalid_params", "Expected a note up to 16 KiB"),
                    },
                    "sample.data.read" => match read_note(&data_dir) {
                        Ok(note) => success(json!({ "note": note })),
                        Err(_) => failure("sample_data_read_failed", "Could not read the module's private note"),
                    },
                    "sample.delay" => match params.get("delayMs").and_then(Value::as_u64) {
                        Some(ms) if (1..=MAX_DELAY_MS).contains(&ms) => {
                            match start_delay(&delays, &output, &session, &id, ms) {
                                Ok(()) => continue,
                                Err(error) => error,
                            }
                        }
                        _ => failure("sample_invalid_params", "Expected delayMs between 1 and 10000"),
                    },
                    "sample.exit" => return Ok(ExitCode::from(23)),
                    _ => failure("sample_unknown_method", "Unknown sample method"),
                };
                write_frame(&mut *output.lock().unwrap(), &WireMessage::Response {
                    session: session.clone(), id, outcome,
                })?;
            }
            reply @ WireMessage::HostResponse { .. } => {
                let WireMessage::HostResponse { session: incoming, id, .. } = &reply else { unreachable!() };
                if incoming != &session { return Err(io::Error::new(io::ErrorKind::InvalidData, "unexpected host session")); }
                let host_id = id.clone();
                if let Some(id) = pending_describe.remove(&host_id) {
                    let outcome = match DESCRIBE_SDK.response(&session, &host_id, reply) {
                        Ok(description) => match serde_json::to_value(description) {
                            Ok(value) => success(value),
                            Err(_) => failure("sample_host_failed", "Could not encode capability description"),
                        },
                        Err(CallError::Host { code, message }) => Outcome::Error { code, message },
                        Err(_) => failure("sample_host_failed", "Invalid capability reply"),
                    };
                    write_frame(&mut *output.lock().unwrap(), &WireMessage::Response {
                        session: session.clone(), id, outcome,
                    })?;
                }
            }
            WireMessage::Cancel { session: incoming, id } if incoming == session => {
                pending_describe.retain(|_, caller| caller != &id);
                // Dropping the sender wakes only this request's delay thread.
                delays.lock().unwrap().remove(&id);
            }
            WireMessage::Shutdown { session: incoming } if incoming == session => break,
            _ => return Err(io::Error::new(io::ErrorKind::InvalidData, "unexpected host frame")),
        }
    }
    Ok(ExitCode::SUCCESS)
}

fn main() -> ExitCode {
    match run() {
        Ok(code) => code,
        Err(error) => {
            eprintln!("native sample: backend failed ({:?})", error.kind());
            ExitCode::FAILURE
        }
    }
}
