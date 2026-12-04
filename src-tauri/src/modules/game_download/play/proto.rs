//! Minimal protobuf wire-format codec for the handful of Google Play messages.
//!
//! Only varint / length-delimited / fixed32 / fixed64 are needed. Unknown fields
//! are preserved in the decoded tree so callers can walk the large, growing
//! Play schema by field number instead of generated message types.

const VARINT: u32 = 0;
const FIXED64: u32 = 1;
const BYTES: u32 = 2;
const START_GROUP: u32 = 3;
const END_GROUP: u32 = 4;
const FIXED32: u32 = 5;

#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Varint(u64),
    Bytes(Vec<u8>),
    Fixed64(u64),
    Fixed32(u32),
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Message {
    fields: Vec<(u32, Value)>,
}

impl Message {
    pub fn parse(data: &[u8]) -> Result<Self, String> {
        let mut pos = 0usize;
        let mut message = Message::default();
        while pos < data.len() {
            let key = read_varint(data, &mut pos)?;
            let field = (key >> 3) as u32;
            let wire = (key & 7) as u32;
            let value = match wire {
                VARINT => Value::Varint(read_varint(data, &mut pos)?),
                FIXED64 => {
                    if pos + 8 > data.len() {
                        return Err("truncated fixed64".into());
                    }
                    let mut bytes = [0u8; 8];
                    bytes.copy_from_slice(&data[pos..pos + 8]);
                    pos += 8;
                    Value::Fixed64(u64::from_le_bytes(bytes))
                }
                BYTES => {
                    let length = read_varint(data, &mut pos)? as usize;
                    if pos + length > data.len() {
                        return Err("truncated bytes field".into());
                    }
                    let value = data[pos..pos + length].to_vec();
                    pos += length;
                    Value::Bytes(value)
                }
                FIXED32 => {
                    if pos + 4 > data.len() {
                        return Err("truncated fixed32".into());
                    }
                    let mut bytes = [0u8; 4];
                    bytes.copy_from_slice(&data[pos..pos + 4]);
                    pos += 4;
                    Value::Fixed32(u32::from_le_bytes(bytes))
                }
                START_GROUP => {
                    skip_group(data, &mut pos, field)?;
                    continue;
                }
                END_GROUP => return Err("unexpected end-group".into()),
                other => return Err(format!("unsupported wire type {other}")),
            };
            message.fields.push((field, value));
        }
        Ok(message)
    }

    fn first(&self, number: u32) -> Option<&Value> {
        self.fields
            .iter()
            .find(|(field, _)| *field == number)
            .map(|(_, value)| value)
    }

    pub fn has(&self, number: u32) -> bool {
        self.first(number).is_some()
    }

    pub fn int64(&self, number: u32) -> u64 {
        match self.first(number) {
            Some(Value::Varint(value)) => *value,
            Some(Value::Fixed64(value)) => *value,
            Some(Value::Fixed32(value)) => u64::from(*value),
            _ => 0,
        }
    }

    pub fn int64_or(&self, number: u32, fallback: u64) -> u64 {
        if self.has(number) {
            self.int64(number)
        } else {
            fallback
        }
    }

    pub fn bool(&self, number: u32) -> bool {
        self.int64(number) != 0
    }

    pub fn string(&self, number: u32) -> String {
        match self.first(number) {
            Some(Value::Bytes(bytes)) => String::from_utf8_lossy(bytes).into_owned(),
            _ => String::new(),
        }
    }

    pub fn message(&self, number: u32) -> Message {
        match self.first(number) {
            Some(Value::Bytes(bytes)) => Message::parse(bytes).unwrap_or_default(),
            _ => Message::default(),
        }
    }

    pub fn messages(&self, number: u32) -> Vec<Message> {
        self.fields
            .iter()
            .filter(|(field, _)| *field == number)
            .filter_map(|(_, value)| match value {
                Value::Bytes(bytes) => Message::parse(bytes).ok(),
                _ => None,
            })
            .collect()
    }

    /// Walks a chain of nested messages, e.g. `path(&[2, 4])`.
    pub fn path(&self, path: &[u32]) -> Message {
        let mut current = self.clone();
        for number in path {
            current = current.message(*number);
        }
        current
    }
}

fn read_varint(data: &[u8], pos: &mut usize) -> Result<u64, String> {
    let mut result = 0u64;
    for shift in (0..64).step_by(7) {
        let byte = *data.get(*pos).ok_or("truncated varint")?;
        *pos += 1;
        result |= u64::from(byte & 0x7F) << shift;
        if byte & 0x80 == 0 {
            return Ok(result);
        }
    }
    Err("varint too long".into())
}

fn skip_group(data: &[u8], pos: &mut usize, group: u32) -> Result<(), String> {
    loop {
        let key = read_varint(data, pos)?;
        let field = (key >> 3) as u32;
        let wire = (key & 7) as u32;
        if wire == END_GROUP && field == group {
            return Ok(());
        }
        match wire {
            VARINT => {
                read_varint(data, pos)?;
            }
            FIXED64 => *pos += 8,
            BYTES => {
                let length = read_varint(data, pos)? as usize;
                *pos += length;
            }
            FIXED32 => *pos += 4,
            START_GROUP => skip_group(data, pos, field)?,
            other => return Err(format!("unsupported wire type {other}")),
        }
        if *pos > data.len() {
            return Err("truncated group".into());
        }
    }
}

/// Message writer; nested messages are passed as already-encoded bytes.
#[derive(Debug, Default)]
pub struct Writer {
    out: Vec<u8>,
}

impl Writer {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn int64(mut self, field: u32, value: u64) -> Self {
        self.tag(field, VARINT);
        self.varint(value);
        self
    }

    pub fn bool(self, field: u32, value: bool) -> Self {
        self.int64(field, u64::from(value))
    }

    pub fn string(self, field: u32, value: &str) -> Self {
        if value.is_empty() {
            return self;
        }
        self.bytes(field, value.as_bytes())
    }

    pub fn strings<I, S>(mut self, field: u32, values: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        for value in values {
            self = self.string(field, value.as_ref());
        }
        self
    }

    pub fn bytes(mut self, field: u32, value: &[u8]) -> Self {
        self.tag(field, BYTES);
        self.varint(value.len() as u64);
        self.out.extend_from_slice(value);
        self
    }

    pub fn message(self, field: u32, message: &Writer) -> Self {
        self.bytes(field, &message.out)
    }

    pub fn into_bytes(self) -> Vec<u8> {
        self.out
    }

    fn tag(&mut self, field: u32, wire: u32) {
        self.varint((u64::from(field) << 3) | u64::from(wire));
    }

    fn varint(&mut self, mut value: u64) {
        while value & !0x7F != 0 {
            self.out.push(((value & 0x7F) as u8) | 0x80);
            value >>= 7;
        }
        self.out.push(value as u8);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writer_and_parser_roundtrip_nested_messages() {
        let inner = Writer::new().string(1, "hello").int64(2, 42);
        let bytes = Writer::new()
            .int64(1, 7)
            .message(2, &inner)
            .bool(3, true)
            .into_bytes();

        let message = Message::parse(&bytes).expect("parse");
        assert_eq!(message.int64(1), 7);
        assert!(message.bool(3));
        assert_eq!(message.path(&[2]).string(1), "hello");
        assert_eq!(message.path(&[2]).int64(2), 42);
    }

    #[test]
    fn repeated_and_defaults() {
        let bytes = Writer::new()
            .message(5, &Writer::new().string(1, "a"))
            .message(5, &Writer::new().string(1, "b"))
            .into_bytes();
        let message = Message::parse(&bytes).expect("parse");
        assert_eq!(message.messages(5).len(), 2);
        assert_eq!(message.messages(5)[1].string(1), "b");
        assert_eq!(message.int64_or(99, 1), 1);
        assert_eq!(message.message(99).int64(1), 0);
    }

    #[test]
    fn truncated_input_is_rejected() {
        assert!(Message::parse(&[0x0A, 0x05, 0x01]).is_err());
    }
}
