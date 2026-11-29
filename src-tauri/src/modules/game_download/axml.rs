//! Binary AXML (`AndroidManifest.xml`) reader.
//!
//! Why this exists: the launcher's Android path must know the *real*
//! `package` / `versionName` / `versionCode` of an imported MCBE APK.
//! `versionName` is not cosmetic — it selects which native library set the
//! game runtime loads (see `CopperGameRuntimePreparer`). Trusting the
//! frontend for those values would let a wrong value reach `System.load`
//! ordering and crash with no actionable error.
//!
//! Only the subset needed for the manifest `<manifest>` element is parsed:
//! the string pool plus a linear scan of start-element chunks. Attribute
//! values are read from the typed value, so `versionCode` is an integer and
//! `versionName` a string without guessing from a raw index.

use crate::error::KernelError;

const RES_STRING_POOL_TYPE: u16 = 0x0001;
const RES_XML_START_ELEMENT_TYPE: u16 = 0x0102;

const POOL_FLAG_UTF8: u32 = 1 << 8;

const ANDROID_NAMESPACE: &str = "http://schemas.android.com/apk/res/android";

const TYPE_STRING: u8 = 0x03;
const TYPE_INT_DEC: u8 = 0x10;
const TYPE_INT_HEX: u8 = 0x11;

/// The identity fields CopperGolem needs from a manifest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AndroidManifestIdentity {
    pub package_name: String,
    pub version_name: String,
    pub version_code: u64,
}

fn invalid(message: impl Into<String>) -> KernelError {
    KernelError::InvalidArgument(message.into())
}

struct Reader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    fn remaining(&self) -> usize {
        self.data.len().saturating_sub(self.pos)
    }

    fn take(&mut self, len: usize) -> Result<&'a [u8], KernelError> {
        if self.remaining() < len {
            return Err(invalid("AndroidManifest.xml 意外截断"));
        }
        let slice = &self.data[self.pos..self.pos + len];
        self.pos += len;
        Ok(slice)
    }

    fn u16(&mut self) -> Result<u16, KernelError> {
        let b = self.take(2)?;
        Ok(u16::from_le_bytes([b[0], b[1]]))
    }

}

struct StringPool {
    strings: Vec<String>,
}

impl StringPool {
    fn parse(chunk: &[u8]) -> Result<Self, KernelError> {
        if chunk.len() < 28 {
            return Err(invalid("AndroidManifest.xml 字符串池头部损坏"));
        }
        let string_count = u32::from_le_bytes([chunk[8], chunk[9], chunk[10], chunk[11]]) as usize;
        let flags = u32::from_le_bytes([chunk[16], chunk[17], chunk[18], chunk[19]]);
        let strings_start = u32::from_le_bytes([chunk[20], chunk[21], chunk[22], chunk[23]]) as usize;
        let utf8 = flags & POOL_FLAG_UTF8 != 0;

        if string_count == 0 {
            return Ok(Self { strings: Vec::new() });
        }
        if strings_start < 28 || strings_start > chunk.len() {
            return Err(invalid("AndroidManifest.xml 字符串池偏移越界"));
        }

        if string_count > (strings_start - 28) / 4 {
            return Err(invalid("AndroidManifest.xml 字符串偏移表越界"));
        }
        let mut strings = Vec::with_capacity(string_count);
        for index in 0..string_count {
            let off_pos = 28 + index * 4;
            if off_pos + 4 > chunk.len() {
                return Err(invalid("AndroidManifest.xml 字符串偏移表越界"));
            }
            let offset = u32::from_le_bytes([
                chunk[off_pos],
                chunk[off_pos + 1],
                chunk[off_pos + 2],
                chunk[off_pos + 3],
            ]) as usize;
            let abs = strings_start
                .checked_add(offset)
                .ok_or_else(|| invalid("AndroidManifest.xml 字符串偏移溢出"))?;
            if abs >= chunk.len() {
                return Err(invalid("AndroidManifest.xml 字符串数据越界"));
            }
            strings.push(read_pool_string(chunk, abs, utf8)?);
        }
        Ok(Self { strings })
    }

    fn get(&self, index: u32) -> Result<&str, KernelError> {
        self.strings
            .get(index as usize)
            .map(|s| s.as_str())
            .ok_or_else(|| invalid(format!("AndroidManifest.xml 字符串索引越界: {index}")))
    }
}

fn read_pool_string(chunk: &[u8], offset: usize, utf8: bool) -> Result<String, KernelError> {
    let mut reader = Reader::new(&chunk[offset..]);
    if utf8 {
        read_utf8_string(&mut reader)
    } else {
        read_utf16_string(&mut reader)
    }
}

/// UTF-8 pool entry: char count (1–2 bytes), byte count (1–2 bytes), bytes, NUL.
fn read_utf8_string(reader: &mut Reader<'_>) -> Result<String, KernelError> {
    let _char_len = read_utf8_length(reader)?;
    let byte_len = read_utf8_length(reader)?;
    let bytes = reader.take(byte_len)?;
    String::from_utf8(bytes.to_vec()).map_err(|_| invalid("AndroidManifest.xml 字符串不是合法 UTF-8"))
}

/// UTF-16 pool entry: unit count (1–2 units), UTF-16LE units, NUL unit.
fn read_utf16_string(reader: &mut Reader<'_>) -> Result<String, KernelError> {
    let first = reader.u16()?;
    let unit_len = if first & 0x8000 != 0 {
        let second = reader.u16()?;
        (((first & 0x7FFF) as usize) << 16) | second as usize
    } else {
        first as usize
    };
    let bytes = reader.take(unit_len * 2)?;
    let units: Vec<u16> = bytes
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect();
    String::from_utf16(&units).map_err(|_| invalid("AndroidManifest.xml 字符串不是合法 UTF-16"))
}

/// UTF-8 pool length prefix: 1 byte, or 2 bytes when the high bit is set.
///
/// The two-byte form packs `(first & 0x7F) << 8 | second`, so the second
/// byte is read positionally — going through a `u16` peek here would pick up
/// the byte order and the first byte again.
fn read_utf8_length(reader: &mut Reader<'_>) -> Result<usize, KernelError> {
    let first = reader.take(1)?[0];
    if first & 0x80 == 0 {
        return Ok(first as usize);
    }
    let second = reader.take(1)?[0];
    Ok((((first & 0x7F) as usize) << 8) | second as usize)
}

/// Read `package` / `versionName` / `versionCode` from a binary manifest.
pub fn read_identity(manifest_xml: &[u8]) -> Result<AndroidManifestIdentity, KernelError> {
    if manifest_xml.len() < 8 {
        return Err(invalid("AndroidManifest.xml 为空"));
    }
    let file_type = u16::from_le_bytes([manifest_xml[0], manifest_xml[1]]);
    if file_type != RES_STRING_POOL_TYPE && file_type != 0x0003 {
        return Err(invalid("AndroidManifest.xml 不是二进制 AXML 格式"));
    }

    let mut pool: Option<StringPool> = None;
    let mut pos = 8usize;

    while pos + 8 <= manifest_xml.len() {
        let header = &manifest_xml[pos..pos + 8];
        let chunk_type = u16::from_le_bytes([header[0], header[1]]);
        let header_size = u16::from_le_bytes([header[2], header[3]]) as usize;
        let chunk_size = u32::from_le_bytes([header[4], header[5], header[6], header[7]]) as usize;
        if header_size < 8 || chunk_size < header_size || chunk_size > manifest_xml.len() - pos {
            break;
        }
        let body = &manifest_xml[pos..pos + chunk_size];
        let body_start = header_size;

        match chunk_type {
            RES_STRING_POOL_TYPE => {
                pool = Some(StringPool::parse(body)?);
            }
            RES_XML_START_ELEMENT_TYPE => {
                let pool_ref = pool
                    .as_ref()
                    .ok_or_else(|| invalid("AndroidManifest.xml 缺少字符串池"))?;
                let element = parse_start_element(body, body_start, pool_ref)?;
                if let Some(identity) = element {
                    return Ok(identity);
                }
            }
            _ => {}
        }
        pos += chunk_size;
    }

    Err(invalid("AndroidManifest.xml 中未找到 <manifest> 元素"))
}

/// Attributes of one start-element chunk.
struct StartElement {
    name: String,
    attributes: Vec<(Option<String>, String, u8, u32)>,
}

fn parse_start_element(
    body: &[u8],
    body_start: usize,
    pool: &StringPool,
) -> Result<Option<AndroidManifestIdentity>, KernelError> {
    if body.len() < body_start + 20 {
        return Err(invalid("AndroidManifest.xml 元素节点损坏"));
    }
    let attribute_start = u16::from_le_bytes([
        body[body_start + 8],
        body[body_start + 9],
    ]) as usize;
    let attribute_size = u16::from_le_bytes([
        body[body_start + 10],
        body[body_start + 11],
    ]) as usize;
    let attribute_count = u16::from_le_bytes([
        body[body_start + 12],
        body[body_start + 13],
    ]) as usize;

    let element = read_element(body, body_start, attribute_start, attribute_size, attribute_count, pool)?;
    if element.name != "manifest" {
        return Ok(None);
    }

    let mut identity = AndroidManifestIdentity {
        package_name: String::new(),
        version_name: String::new(),
        version_code: 0,
    };
    let mut version_code_major = 0u64;
    for (ns, attr_name, data_type, data) in element.attributes {
        match (ns.as_deref(), attr_name.as_str(), data_type) {
            (None, "package", TYPE_STRING) => {
                identity.package_name = pool.get(data)?.to_string();
            }
            (Some(ANDROID_NAMESPACE), "versionName", TYPE_STRING) => {
                identity.version_name = pool.get(data)?.to_string();
            }
            (Some(ANDROID_NAMESPACE), "versionCode", TYPE_INT_DEC | TYPE_INT_HEX) => {
                identity.version_code = u64::from(data);
            }
            (Some(ANDROID_NAMESPACE), "versionCodeMajor", TYPE_INT_DEC | TYPE_INT_HEX) => {
                version_code_major = u64::from(data);
            }
            _ => {}
        }
    }
    identity.version_code |= version_code_major << 32;
    if identity.package_name.is_empty() {
        return Err(invalid("AndroidManifest.xml 的 <manifest> 缺少 package"));
    }
    Ok(Some(identity))
}

#[allow(clippy::too_many_arguments)]
fn read_element(
    body: &[u8],
    body_start: usize,
    attribute_start: usize,
    attribute_size: usize,
    attribute_count: usize,
    pool: &StringPool,
) -> Result<StartElement, KernelError> {
    let name = pool
        .get(u32::from_le_bytes([
            body[body_start + 4],
            body[body_start + 5],
            body[body_start + 6],
            body[body_start + 7],
        ]))?
        .to_string();

    if attribute_count == 0 {
        return Ok(StartElement { name, attributes: Vec::new() });
    }

    if attribute_start < 20 || attribute_size < 20 {
        return Err(invalid("AndroidManifest.xml 属性布局损坏"));
    }
    let base = body_start
        .checked_add(attribute_start)
        .ok_or_else(|| invalid("AndroidManifest.xml 属性偏移溢出"))?;
    if base > body.len() || attribute_count > (body.len() - base) / attribute_size {
        return Err(invalid("AndroidManifest.xml 属性区越界"));
    }

    let mut attributes = Vec::with_capacity(attribute_count as usize);
    for index in 0..attribute_count as usize {
        let at = base + index * attribute_size;
        let ns_index = u32::from_le_bytes([body[at], body[at + 1], body[at + 2], body[at + 3]]);
        let name_index = u32::from_le_bytes([body[at + 4], body[at + 5], body[at + 6], body[at + 7]]);
        // raw_value at +8 is intentionally unused: typed values are authoritative.
        let data_type = body[at + 15];
        let data = u32::from_le_bytes([body[at + 16], body[at + 17], body[at + 18], body[at + 19]]);

        let ns = if ns_index == 0xFFFFFFFF {
            None
        } else {
            // ResXMLTree_attribute.ns is a string-pool index for the URI.
            // A namespace declaration's prefix is never used as this key.
            Some(pool.get(ns_index)?.to_string())
        };
        attributes.push((ns, pool.get(name_index)?.to_string(), data_type, data));
    }
    Ok(StartElement { name, attributes })
}

#[cfg(test)]
pub(crate) fn test_manifest(package: &str, version: &str) -> Vec<u8> {
    fn chunk(id: u16, header_len: u16, body: Vec<u8>) -> Vec<u8> {
        let mut data = Vec::new();
        data.extend(id.to_le_bytes());
        data.extend(header_len.to_le_bytes());
        data.extend(((8 + body.len()) as u32).to_le_bytes());
        data.extend(body);
        data
    }

    let strings = [
        "manifest", "package", package, "android", ANDROID_NAMESPACE,
        "versionCode", "versionName", version, "urn:other", "wrong",
    ];
    let mut pool = Vec::new();
    for field in [strings.len() as u32, 0, POOL_FLAG_UTF8, 28 + 4 * strings.len() as u32, 0] {
        pool.extend(field.to_le_bytes());
    }
    let mut text = Vec::new();
    for s in strings {
        pool.extend((text.len() as u32).to_le_bytes());
        text.extend([s.len() as u8, s.len() as u8]);
        text.extend(s.as_bytes());
        text.push(0);
    }
    pool.extend(text);
    while pool.len() % 4 != 0 {
        pool.push(0);
    }

    let mut xml = chunk(RES_STRING_POOL_TYPE, 28, pool);
    // START_NAMESPACE stores prefix first, URI second. Attributes store the URI.
    let ns = [1u32, u32::MAX, 3, 4];
    xml.extend(chunk(0x0100, 16, ns.into_iter().flat_map(u32::to_le_bytes).collect()));
    let mut manifest = Vec::new();
    for field in [1u32, u32::MAX, u32::MAX, 0] {
        manifest.extend(field.to_le_bytes());
    }
    for field in [20u16, 20, 4, 0, 0, 0] {
        manifest.extend(field.to_le_bytes());
    }
    for (ns, key, kind, value) in [
        (u32::MAX, 1u32, TYPE_STRING, 2u32),
        (4, 5, TYPE_INT_DEC, 982_605_203),
        (4, 6, TYPE_STRING, 7),
        (8, 6, TYPE_STRING, 9),
    ] {
        for field in [ns, key, u32::MAX] {
            manifest.extend(field.to_le_bytes());
        }
        manifest.extend([8, 0, 0, kind]);
        manifest.extend(value.to_le_bytes());
    }
    xml.extend(chunk(RES_XML_START_ELEMENT_TYPE, 16, manifest));
    chunk(0x0003, 8, xml)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_android_namespaced_version_attributes() {
        let expected = AndroidManifestIdentity {
            package_name: "com.mojang.minecraftpe".into(),
            version_name: "1.26.52.3".into(),
            version_code: 982_605_203,
        };
        assert_eq!(
            read_identity(&test_manifest(&expected.package_name, &expected.version_name)).unwrap(),
            expected,
        );
    }

    #[test]
    fn rejects_empty_and_non_axml() {
        assert!(read_identity(&[]).is_err());
        assert!(read_identity(&[0x02, 0x00, 0x0C, 0x00, 0, 0, 0, 0]).is_err());
        assert!(read_identity(&[0x03, 0x00, 0x08, 0x00, 0x08, 0, 0, 0]).is_err());
    }

    #[test]
    fn reads_utf8_length_encoding() {
        // single byte length 5
        let mut reader = Reader::new(&[5, 1, 2, 3, 4, 5]);
        assert_eq!(read_utf8_length(&mut reader).unwrap(), 5);
        // two byte length: 0x80|1, 0x02 -> (1 << 8) | 2
        let mut reader = Reader::new(&[0x81, 0x02]);
        assert_eq!(read_utf8_length(&mut reader).unwrap(), 258);
    }

    #[test]
    fn reads_utf16_length_encoding() {
        let bytes: Vec<u8> = "ab".encode_utf16().flat_map(|u| u.to_le_bytes()).collect();
        let mut input = vec![2, 0];
        input.extend_from_slice(&bytes);
        input.extend_from_slice(&[0, 0]);
        let mut reader = Reader::new(&input);
        assert_eq!(read_utf16_string(&mut reader).unwrap(), "ab");
    }
}
