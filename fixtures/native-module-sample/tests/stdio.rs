use copper_native_module_protocol::{
    read_frame, write_frame, Outcome, WireMessage, DATA_DIR_ENV, IPC_VERSION,
};
use serde_json::{json, Value};
use std::{
    env, fs,
    io::BufReader,
    path::{Path, PathBuf},
    process::{Child, ChildStdin, Command, Stdio},
    sync::mpsc,
    thread,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

const MODULE: &str = "copper-lamp.native-sample";
const LIMIT: Duration = Duration::from_secs(5);

struct Directory(PathBuf);
impl Drop for Directory {
    fn drop(&mut self) { let _ = fs::remove_dir_all(&self.0); }
}

struct Sample {
    child: Child,
    input: ChildStdin,
    output: mpsc::Receiver<std::io::Result<WireMessage>>,
    session: String,
}
impl Drop for Sample {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
impl Sample {
    fn spawn(data: &Path, session: &str) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_copper-native-module-sample"))
            .env(DATA_DIR_ENV, data)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn().unwrap();
        let input = child.stdin.take().unwrap();
        let mut output = BufReader::new(child.stdout.take().unwrap());
        let (send, recv) = mpsc::channel();
        thread::spawn(move || loop {
            match read_frame(&mut output) {
                Ok(Some(message)) => if send.send(Ok(message)).is_err() { break; },
                Ok(None) => break,
                Err(error) => { let _ = send.send(Err(error)); break; }
            }
        });
        let mut sample = Self { child, input, output: recv, session: session.into() };
        sample.send(WireMessage::Hello { version: IPC_VERSION, module_id: MODULE.into(), session: session.into() });
        assert_eq!(sample.receive(), WireMessage::Ready { version: IPC_VERSION, module_id: MODULE.into(), session: session.into() });
        sample
    }

    fn send(&mut self, message: WireMessage) { write_frame(&mut self.input, &message).unwrap(); }

    fn request(&mut self, request: u8, method: &str, params: Value) -> String {
        let id = format!("00000000-0000-4000-8000-{request:012}");
        self.send(WireMessage::Request { session: self.session.clone(), id: id.clone(), method: method.into(), params });
        id
    }

    fn receive(&self) -> WireMessage { self.output.recv_timeout(LIMIT).unwrap().unwrap() }

    fn assert_response(&self, id: String, value: Value) {
        assert_eq!(self.receive(), WireMessage::Response { session: self.session.clone(), id, outcome: Outcome::Ok { value } });
    }

    fn assert_exit(&mut self, code: i32) {
        let deadline = Instant::now() + LIMIT;
        loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                assert_eq!(status.code(), Some(code));
                return;
            }
            assert!(Instant::now() < deadline, "sample did not exit");
            thread::sleep(Duration::from_millis(10));
        }
    }
}

#[test]
fn echoes_cancels_and_persists_private_data_across_real_processes() {
    let data = env::temp_dir().join(format!("copper-native-test-{}-{}", std::process::id(), SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()));
    fs::create_dir(&data).unwrap();
    let data = Directory(data);
    let mut sample = Sample::spawn(&data.0, "sample-test-one");
    let payload = json!({ "text": "回显", "list": [false, 42] });
    let id = sample.request(1, "sample.echo", payload.clone());
    sample.assert_response(id, payload);
    let id = sample.request(2, "sample.data.read", Value::Null);
    sample.assert_response(id, json!({ "note": null }));
    for (request, note) in [(3, "first"), (4, "private data")] {
        let id = sample.request(request, "sample.data.write", json!({ "note": note }));
        sample.assert_response(id, json!({ "stored": true }));
    }
    assert_eq!(fs::read_to_string(data.0.join("sample-note.txt")).unwrap(), "private data");
    let id = sample.request(5, "sample.delay", json!({ "delayMs": 400 }));
    sample.send(WireMessage::Cancel { session: sample.session.clone(), id });
    let id = sample.request(6, "sample.delay", json!({ "delayMs": 650 }));
    sample.assert_response(id, json!({ "delayMs": 650 }));
    sample.request(7, "sample.exit", Value::Null);
    sample.assert_exit(23);
    assert!(matches!(sample.output.recv_timeout(LIMIT), Err(mpsc::RecvTimeoutError::Disconnected)));

    let mut restarted = Sample::spawn(&data.0, "sample-test-two");
    let id = restarted.request(8, "sample.data.read", Value::Null);
    restarted.assert_response(id, json!({ "note": "private data" }));
    restarted.send(WireMessage::Shutdown { session: restarted.session.clone() });
    restarted.assert_exit(0);
}
