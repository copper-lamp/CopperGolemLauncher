//! Bounded diagnostic facts only; never serialize an error message or an identifier.
use crate::error::KernelError;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Stage {
    GameLaunch,
    DirectLaunch,
    DownloadPackage,
    PreparePackage,
    InstallInstance,
    AccountLogin,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Cause {
    Unknown,
    Network,
    Timeout,
    Proxy,
    Server,
    AccountMismatch,
    Configuration,
    WebNetwork,
    Tls,
    WebBlocked,
    WebPasskey,
    PermissionDenied,
    MissingFile,
    DiskFull,
    Io,
    HttpStatus,
    InvalidData,
    Dependency,
    Internal,
    Entitlement,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub(super) struct Version {
    parts: [u16; 4],
    len: u8,
}
impl Version {
    pub(super) fn parse(s: &str) -> Option<Self> {
        let mut parts = [0; 4];
        if s.len() > 23 {
            return None;
        }
        let mut len = 0;
        for part in s.split('.') {
            if len == parts.len() || part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            parts[len] = part.parse().ok()?;
            len += 1;
        }
        Some(Self {
            parts,
            len: len as u8,
        })
    }
    pub(super) fn dotted(self) -> String {
        self.parts
            .iter()
            .take(usize::from(self.len))
            .map(u16::to_string)
            .collect::<Vec<_>>()
            .join(".")
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub(super) struct Context {
    pub stage: Stage,
    pub cause: Cause,
    pub http_status: Option<u16>,
    pub game_version: Option<Version>,
    pub os_version: Option<Version>,
}
impl Context {
    pub(super) fn new(
        stage: Stage,
        cause: Cause,
        status: Option<u16>,
        version: Option<&str>,
    ) -> Self {
        Self {
            stage,
            cause,
            http_status: status.filter(|n| (100..=599).contains(n)),
            game_version: version.and_then(Version::parse).filter(|v| v.len >= 2),
            os_version: None,
        }
    }
}

pub(super) fn classify(mut error: &KernelError) -> Option<(Cause, Option<u16>)> {
    use Cause::*;
    loop {
        match error {
            KernelError::Coded { source, .. } | KernelError::Startup { source, .. } => {
                error = source
            }
            KernelError::Cancelled(_) => return None,
            KernelError::Http(e) => {
                let status = e.status().map(|s| s.as_u16());
                return Some((
                    if e.is_timeout() {
                        Timeout
                    } else if status.is_some() {
                        HttpStatus
                    } else if e.is_decode() {
                        InvalidData
                    } else if e.is_connect() {
                        Network
                    } else {
                        Unknown
                    },
                    status,
                ));
            }
            _ => {
                return Some((
                    match error {
                        KernelError::Io(e) => match e.kind() {
                            std::io::ErrorKind::PermissionDenied => PermissionDenied,
                            std::io::ErrorKind::NotFound => MissingFile,
                            std::io::ErrorKind::TimedOut => Timeout,
                            std::io::ErrorKind::StorageFull => DiskFull,
                            std::io::ErrorKind::InvalidData => InvalidData,
                            _ => Io,
                        },
                        KernelError::StoreEntitlement(_) => Entitlement,
                        KernelError::Serde(_) => InvalidData,
                        KernelError::Config(_) => Configuration,
                        KernelError::Database(_) | KernelError::Secret(_) => Internal,
                        _ => Unknown,
                    },
                    None,
                ))
            }
        }
    }
}

// Called off the producer path, only when persisting opted-in errors.
pub(super) fn os_version() -> Option<Version> {
    static VERSION: std::sync::OnceLock<Option<Version>> = std::sync::OnceLock::new();
    *VERSION.get_or_init(read_os_version)
}

#[cfg(windows)]
fn read_os_version() -> Option<Version> {
    #[repr(C)]
    struct OsVersion {
        size: u32,
        major: u32,
        minor: u32,
        build: u32,
        platform: u32,
        service_pack: [u16; 128],
    }
    #[link(name = "ntdll")]
    extern "system" {
        fn RtlGetVersion(info: *mut OsVersion) -> i32;
    }
    let mut info = OsVersion {
        size: std::mem::size_of::<OsVersion>() as u32,
        major: 0,
        minor: 0,
        build: 0,
        platform: 0,
        service_pack: [0; 128],
    };
    // SAFETY: the repr(C) layout is RTL_OSVERSIONINFOW and size is initialized.
    if unsafe { RtlGetVersion(&mut info) } != 0 {
        return None;
    }
    Version::parse(&format!("{}.{}.{}", info.major, info.minor, info.build))
}

#[cfg(target_os = "android")]
fn read_os_version() -> Option<Version> {
    extern "C" {
        fn __system_property_get(
            name: *const libc::c_char,
            value: *mut libc::c_char,
        ) -> libc::c_int;
    }
    let mut buf = [0u8; 92];
    // SAFETY: the key is nul-terminated and the buffer is Android PROP_VALUE_MAX bytes.
    let len = unsafe {
        __system_property_get(
            b"ro.build.version.release\0".as_ptr().cast(),
            buf.as_mut_ptr().cast(),
        )
    };
    Version::parse(std::str::from_utf8(buf.get(..usize::try_from(len).ok()?)?).ok()?)
}

#[cfg(not(any(windows, target_os = "android")))]
fn read_os_version() -> Option<Version> {
    None
}
