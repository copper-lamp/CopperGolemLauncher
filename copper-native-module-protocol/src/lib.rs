//! Wire contract for supervised native Copper modules. No launcher dependencies.
pub mod android_sessions;
pub mod client;
pub mod core_services;
pub mod downloads;
#[cfg(not(target_arch = "wasm32"))]
pub mod inprocess;
pub mod wasm;
pub mod network;
pub mod instance_source;
pub mod providers;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::io::{self, Read, Write};

pub const IPC_VERSION: u32 = 1;
pub const MAX_FRAME_LEN: usize = 1024 * 1024;
pub const MAX_IN_FLIGHT: usize = 16;
pub const DATA_DIR_ENV: &str = "COPPER_MODULE_DATA_DIR";

#[derive(Clone, Serialize, Deserialize, Debug, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum WireMessage {
    Hello { version: u32, module_id: String, session: String },
    Ready { version: u32, module_id: String, session: String },
    Request { session: String, id: String, method: String, params: Value },
    Response { session: String, id: String, outcome: Outcome },
    Cancel { session: String, id: String },
    Shutdown { session: String },
    HostRequest { session: String, id: String, method: String, params: Value },
    HostResponse { session: String, id: String, outcome: Outcome },
}

#[derive(Clone, Serialize, Deserialize, Debug, PartialEq)]
#[serde(tag = "status", rename_all = "snake_case", deny_unknown_fields)]
pub enum Outcome {
    Ok { value: Value },
    Error { code: String, message: String },
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

pub fn decode_len(prefix: [u8; 4]) -> io::Result<usize> {
    let len = u32::from_le_bytes(prefix) as usize;
    if (1..=MAX_FRAME_LEN).contains(&len) {
        Ok(len)
    } else {
        Err(invalid("native module frame length out of range"))
    }
}

pub fn decode_payload(payload: &[u8]) -> io::Result<WireMessage> {
    if !(1..=MAX_FRAME_LEN).contains(&payload.len()) {
        return Err(invalid("native module frame length out of range"));
    }
    serde_json::from_slice(payload).map_err(|_| invalid("invalid native module frame JSON"))
}

pub fn encode_frame(message: &WireMessage) -> io::Result<Vec<u8>> {
    let mut frame = FrameWriter(vec![0; 4]);
    serde_json::to_writer(&mut frame, message)
        .map_err(|_| invalid("native module frame cannot be encoded within its size limit"))?;
    let len = (frame.0.len() - 4) as u32;
    frame.0[..4].copy_from_slice(&len.to_le_bytes());
    Ok(frame.0)
}

struct FrameWriter(Vec<u8>);
impl Write for FrameWriter {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() > MAX_FRAME_LEN + 4 - self.0.len() {
            return Err(invalid("native module frame length out of range"));
        }
        self.0.extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> { Ok(()) }
}

/// Returns None only at a frame boundary. Partial headers and payloads are errors.
pub fn read_frame(reader: &mut impl Read) -> io::Result<Option<WireMessage>> {
    let mut prefix = [0; 4];
    match reader.read_exact(&mut prefix[..1]) {
        Ok(()) => {},
        Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(error) => return Err(error),
    }
    reader.read_exact(&mut prefix[1..])?;
    let mut payload = vec![0; decode_len(prefix)?];
    reader.read_exact(&mut payload)?;
    decode_payload(&payload).map(Some)
}

pub fn write_frame(writer: &mut impl Write, message: &WireMessage) -> io::Result<()> {
    writer.write_all(&encode_frame(message)?)?;
    writer.flush()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shared_vectors_check_exact_bytes_in_both_directions() {
        let vectors: Vec<(String, WireMessage)> =
            serde_json::from_str(include_str!("../wire-vectors.json")).unwrap();
        for (hex, message) in vectors {
            let bytes: Vec<u8> = hex.as_bytes().chunks_exact(2).map(|pair| {
                u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap()
            }).collect();
            assert_eq!(encode_frame(&message).unwrap(), bytes);
            assert_eq!(read_frame(&mut &bytes[..]).unwrap(), Some(message));
        }
    }

    #[test]
    fn rejects_invalid_length_truncation_and_unknown_fields() {
        assert_eq!(read_frame(&mut &[][..]).unwrap(), None);
        for invalid in [0, (MAX_FRAME_LEN + 1) as u32, u32::MAX] {
            assert_eq!(decode_len(invalid.to_le_bytes()).unwrap_err().kind(), io::ErrorKind::InvalidData);
        }
        let frame = encode_frame(&WireMessage::Shutdown { session: "session".into() }).unwrap();
        for n in 1..frame.len() {
            assert_eq!(read_frame(&mut &frame[..n]).unwrap_err().kind(), io::ErrorKind::UnexpectedEof);
        }
        assert!(decode_payload(br#"{"type":"shutdown","session":"a","extra":true}"#).is_err());
        assert!(encode_frame(&WireMessage::Request {
            session: "a".into(), id: "b".into(), method: "echo".into(),
            params: Value::String("a".repeat(MAX_FRAME_LEN)),
        }).is_err());
    }
}
