use std::{collections::{BTreeMap, HashMap}, fs::{self, File}, io::{self, Read, Seek, SeekFrom}, path::Path};

use zip::{CompressionMethod, ZipArchive};

use crate::error::KernelError;
use super::{invalid, portable};

pub const MAX_BYTES: u64 = 512 * 1024 * 1024;
pub const MAX_EXPANDED: u64 = 2 * 1024 * 1024 * 1024;

struct Entry { index: usize, directory: bool, size: u64 }

pub struct Archive {
    zip: ZipArchive<File>,
    entries: BTreeMap<String, Entry>,
}

fn u16_at(bytes: &[u8], offset: usize) -> u16 {
    u16::from_le_bytes(bytes[offset..offset + 2].try_into().unwrap())
}

fn u32_at(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap())
}

impl Archive {
    pub fn open(path: &Path) -> Result<Self, KernelError> {
        let mut raw = File::open(path)?;
        let mut zip = ZipArchive::new(raw.try_clone()?).map_err(|e| invalid("ZIP", e))?;
        if zip.offset() != 0 || zip.len() > 25_000 {
            return Err(invalid("ZIP", "unexpected prefix or too many entries"));
        }
        let mut entries = BTreeMap::new();
        let mut names: HashMap<String, (String, bool)> = HashMap::new();
        let mut spans = Vec::new();
        let mut expanded = 0_u64;
        let central = zip.central_directory_start();
        let mut next_central = central;
        for index in 0..zip.len() {
            let file = zip.by_index(index).map_err(|e| invalid("ZIP", e))?;
            let raw_name = file.name_raw();
            let name = std::str::from_utf8(raw_name).map_err(|e| invalid("ZIP path", e))?;
            let directory = file.is_dir();
            let path = if directory { name.strip_suffix('/').unwrap_or(name) } else { name };
            if !portable(path) || name != file.name() || file.encrypted() ||
                !matches!(file.compression(), CompressionMethod::Stored | CompressionMethod::Deflated)
            {
                return Err(invalid("ZIP", format!("unsupported entry {name:?}")));
            }
            let mode = file.unix_mode().unwrap_or(0) & 0o170000;
            if mode != 0 && mode != if directory { 0o040000 } else { 0o100000 } {
                return Err(invalid("ZIP", format!("non-regular entry {name:?}")));
            }
            let size = file.size();
            expanded = expanded.checked_add(size).filter(|n| *n <= MAX_EXPANDED)
                .ok_or_else(|| invalid("ZIP", "expanded size exceeds limit"))?;
            if directory && size != 0 { return Err(invalid("ZIP", "directory has data")); }
            let mut end = path.len();
            loop {
                let part = &path[..end];
                let is_dir = directory || end != path.len();
                let key = super::path_key(part);
                if let Some((existing, old_dir)) = names.get(&key) {
                    if existing != part || *old_dir != is_dir {
                        return Err(invalid("ZIP", format!("conflicting paths {existing:?} and {part:?}")));
                    }
                } else {
                    names.insert(key, (part.into(), is_dir));
                }
                match part.rfind('/') { Some(i) => end = i, None => break }
            }
            if entries.insert(path.into(), Entry { index, directory, size }).is_some() {
                return Err(invalid("ZIP", format!("duplicate entry {name:?}")));
            }
            // zip::ZipArchive indexes by name. Verify that its index accounts for every
            // central entry in order, including duplicates it might have collapsed.
            if file.central_header_start() != next_central {
                return Err(invalid("ZIP", "duplicate or inconsistent central entries"));
            }
            let mut c = [0_u8; 46];
            raw.seek(SeekFrom::Start(next_central))?;
            raw.read_exact(&mut c)?;
            if &c[..4] != b"PK\x01\x02" || u16_at(&c, 34) != 0 || u32_at(&c, 38) & 0x400 != 0 {
                return Err(invalid("ZIP", "invalid central header, multi-disk entry or reparse attribute"));
            }
            next_central += 46 + u64::from(u16_at(&c, 28)) + u64::from(u16_at(&c, 30)) + u64::from(u16_at(&c, 32));
            let start = file.header_start();
            let mut local = [0_u8; 30];
            raw.seek(SeekFrom::Start(start))?;
            raw.read_exact(&mut local)?;
            let local_flags = u16_at(&local, 6);
            let mut local_name = vec![0; u16_at(&local, 26).into()];
            raw.read_exact(&mut local_name)?;
            let data = start + 30 + local_name.len() as u64 + u64::from(u16_at(&local, 28));
            let end = data.checked_add(file.compressed_size()).filter(|n| *n <= central)
                .ok_or_else(|| invalid("ZIP", "entry data overlaps central directory"))?;
            if &local[..4] != b"PK\x03\x04" || local_flags != u16_at(&c, 8) ||
                u16_at(&local, 8) != u16_at(&c, 10) || local_name != raw_name || data != file.data_start()
            {
                return Err(invalid("ZIP", format!("inconsistent local header for {name:?}")));
            }
            if local_flags & 8 == 0 {
                let agrees = |local_size, size| u64::from(local_size) == size || local_size == u32::MAX;
                if u32_at(&local, 14) != file.crc32() || !agrees(u32_at(&local, 18), file.compressed_size()) || !agrees(u32_at(&local, 22), size) {
                    return Err(invalid("ZIP", format!("inconsistent entry size or CRC for {name:?}")));
                }
            }
            spans.push((start, end));
        }
        raw.seek(SeekFrom::Start(next_central))?;
        let mut marker = [0; 4];
        raw.read_exact(&mut marker)?;
        if !matches!(&marker, b"PK\x05\x06" | b"PK\x06\x06") {
            return Err(invalid("ZIP", "unexpected central directory tail"));
        }
        spans.sort_unstable();
        if spans.windows(2).any(|pair| pair[0].1 > pair[1].0) {
            return Err(invalid("ZIP", "overlapping entries"));
        }
        Ok(Self { zip, entries })
    }

    pub fn shader_layout(&self) -> bool {
        let populated = |prefix: &str| self.entries.iter().any(|(name, entry)| {
            name.starts_with(prefix) && !entry.directory && entry.size > 0
        });
        if populated("shaders/") { return true; }
        let mut roots = self.names().filter_map(|name| name.split('/').next());
        roots.next().is_some_and(|root| {
            roots.all(|name| name == root) && populated(&format!("{root}/shaders/"))
        })
    }

    pub fn expanded_size(&self) -> u64 {
        self.entries.values().map(|entry| entry.size).sum()
    }

    pub fn verify(&mut self) -> Result<(), KernelError> {
        let names: Vec<_> = self.files().map(str::to_owned).collect();
        for name in names { self.stream(&name, MAX_EXPANDED, io::sink())?; }
        Ok(())
    }

    pub fn files(&self) -> impl Iterator<Item = &str> {
        self.entries.iter().filter(|(_, entry)| !entry.directory).map(|(name, _)| name.as_str())
    }

    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.entries.keys().map(String::as_str)
    }

    pub fn bytes(&mut self, name: &str, limit: u64) -> Result<Vec<u8>, KernelError> {
        let mut bytes = Vec::new();
        self.stream(name, limit, &mut bytes)?;
        Ok(bytes)
    }

    pub(super) fn stream(&mut self, name: &str, limit: u64, mut output: impl io::Write) -> Result<(), KernelError> {
        let entry = self.entries.get(name).filter(|x| !x.directory)
            .ok_or_else(|| invalid("ZIP", format!("missing regular file {name:?}")))?;
        if entry.size > limit { return Err(invalid("ZIP", format!("size limit for {name:?}"))); }
        let file = self.zip.by_index(entry.index).map_err(|e| invalid("ZIP", e))?;
        if io::copy(&mut file.take(entry.size + 1), &mut output)? != entry.size {
            return Err(invalid("ZIP", format!("invalid expanded size for {name:?}")));
        }
        Ok(())
    }

    pub fn tree(&mut self, prefix: &str, dest: &Path) -> Result<(), KernelError> {
        let names: Vec<String> = self.files().filter(|name| name.starts_with(prefix)).map(str::to_owned).collect();
        if names.is_empty() { return Err(invalid("ZIP", format!("empty resource at {prefix:?}"))); }
        fs::create_dir(dest)?;
        for name in names {
            let path = dest.join(&name[prefix.len()..]);
            fs::create_dir_all(path.parent().expect("resource file has parent"))?;
            let file = fs::OpenOptions::new().write(true).create_new(true).open(&path)?;
            self.stream(&name, MAX_EXPANDED, file)?;
        }
        Ok(())
    }
}
