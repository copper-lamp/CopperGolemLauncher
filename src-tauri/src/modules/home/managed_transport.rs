// SPDX-License-Identifier: GPL-3.0-only
//! BMCBL XUser v1 transport: one frame to the exact suspended child.
use crate::error::KernelError;
use sha2::{Digest, Sha256};
use std::{
    ffi::c_void,
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    path::{Path, PathBuf},
    ptr,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use windows::Win32::Foundation::{HANDLE, WAIT_TIMEOUT};
use windows::Win32::System::Threading::WaitForSingleObject;

const MAX_PAYLOAD: usize = 256 * 1024;
const HEADER_SIZE: usize = 80;
const DLL: &[u8] = include_bytes!(env!("COPPER_BLOADER_DLL"));

#[link(name = "kernel32")]
unsafe extern "system" {
    fn CreateNamedPipeW(
        name: *const u16,
        open_mode: u32,
        pipe_mode: u32,
        max_instances: u32,
        out_size: u32,
        in_size: u32,
        timeout: u32,
        security: *mut SecurityAttributes,
    ) -> *mut c_void;
    fn ConnectNamedPipe(pipe: *mut c_void, overlapped: *mut c_void) -> i32;
    fn GetNamedPipeClientProcessId(pipe: *mut c_void, pid: *mut u32) -> i32;
    fn WriteFile(
        pipe: *mut c_void,
        bytes: *const c_void,
        len: u32,
        written: *mut u32,
        overlapped: *mut c_void,
    ) -> i32;
    fn LocalFree(handle: *mut c_void) -> *mut c_void;
    fn GetLastError() -> u32;
}

#[repr(C)]
struct SecurityAttributes {
    length: u32,
    descriptor: *mut c_void,
    inherit: i32,
}
#[link(name = "advapi32")]
unsafe extern "system" {
    fn ConvertStringSecurityDescriptorToSecurityDescriptorW(
        text: *const u16,
        revision: u32,
        descriptor: *mut *mut c_void,
        size: *mut u32,
    ) -> i32;
}

fn pipe_name(pid: u32) -> String {
    format!(r"\\.\pipe\BMCBL.XUser.{pid}")
}

fn failure(stage: &str) -> KernelError {
    KernelError::Module(format!("managed XUser startup failed: {stage}"))
        .with_code("game", "managed_bridge_failed")
}

pub(super) fn validate_payload(bytes: &[u8]) -> Result<(), KernelError> {
    if bytes.is_empty() || bytes.len() > MAX_PAYLOAD {
        Err(failure("invalid session length"))
    } else {
        Ok(())
    }
}

/// Keep the upstream DLL name; reuse identical bytes and atomically replace a stale
/// copy. Windows denies replacement of a loaded image; never force-unload it.
pub(super) fn deploy(hook_path: &Path) -> Result<PathBuf, KernelError> {
    let dir = hook_path
        .parent()
        .ok_or_else(|| failure("missing hook directory"))?;
    let path = dir.join("BLoader.dll");
    if let Ok(existing) = std::fs::read(&path) {
        if existing == DLL {
            return Ok(path);
        }
    }
    let tmp = dir.join(format!(".bloader-{}.tmp", uuid::Uuid::new_v4()));
    let result = (|| {
        use std::io::Write;
        let mut file = std::fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&tmp)?;
        file.write_all(DLL)?;
        file.sync_all()?;
        drop(file);
        std::fs::rename(&tmp, &path)
    })();
    if let Err(error) = result {
        let _ = std::fs::remove_file(&tmp);
        if std::fs::read(&path).is_ok_and(|bytes| bytes == DLL) {
            return Ok(path);
        }
        log::warn!("[home/managed] BLoader deployment failed: {error}");
        return Err(failure("cannot update BLoader.dll; close the instance and retry"));
    }
    Ok(path)
}

pub(super) struct Pipe {
    handle: OwnedHandle,
    pid: u32,
}
impl Pipe {
    pub(super) fn create(pid: u32) -> Result<Self, KernelError> {
        let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<_>>();
        let name = wide(&pipe_name(pid));
        // Upstream owner/system-only ACL; remote clients rejected, no second instance.
        let sddl = wide("D:P(A;;GA;;;SY)(A;;GA;;;OW)");
        let mut descriptor = ptr::null_mut();
        unsafe {
            if ConvertStringSecurityDescriptorToSecurityDescriptorW(
                sddl.as_ptr(),
                1,
                &mut descriptor,
                ptr::null_mut(),
            ) == 0
            {
                return Err(failure("pipe security descriptor"));
            }
            let mut attributes = SecurityAttributes {
                length: std::mem::size_of::<SecurityAttributes>() as u32,
                descriptor,
                inherit: 0,
            };
            // PIPE_ACCESS_OUTBOUND | FILE_FLAG_FIRST_PIPE_INSTANCE; byte, NOWAIT, local only.
            let raw = CreateNamedPipeW(
                name.as_ptr(),
                0x0000_0002 | 0x0008_0000,
                0x0000_0001 | 0x0000_0008,
                1,
                (HEADER_SIZE + MAX_PAYLOAD) as u32,
                0,
                0,
                &mut attributes,
            );
            let _ = LocalFree(descriptor);
            if raw.is_null() || raw as isize == -1 {
                return Err(failure("create pipe"));
            }
            Ok(Self {
                handle: OwnedHandle::from_raw_handle(raw),
                pid,
            })
        }
    }

    pub(super) fn send(
        &self,
        payload: &[u8],
        process: HANDLE,
        worker: HANDLE,
        deadline: Instant,
    ) -> Result<(), KernelError> {
        validate_payload(payload)?;
        let raw = self.handle.as_raw_handle();
        loop {
            Self::check_alive(process, worker, deadline)?;
            let connected = unsafe {
                if ConnectNamedPipe(raw, ptr::null_mut()) != 0 {
                    true
                } else {
                    match GetLastError() {
                        535 => true,
                        536 => false,
                        _ => return Err(failure("pipe connection")),
                    }
                }
            };
            if connected {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        let mut client = 0u32;
        if unsafe { GetNamedPipeClientProcessId(raw, &mut client) } == 0 || client != self.pid {
            return Err(failure("pipe client identity mismatch"));
        }
        let header = make_header(self.pid, std::process::id(), payload)?;
        for bytes in [&header[..], payload] {
            let mut offset = 0;
            while offset < bytes.len() {
                Self::check_alive(process, worker, deadline)?;
                let mut count = 0;
                let ok = unsafe {
                    WriteFile(
                        raw,
                        bytes[offset..].as_ptr().cast(),
                        (bytes.len() - offset) as u32,
                        &mut count,
                        ptr::null_mut(),
                    )
                };
                if ok == 0 {
                    return Err(failure("pipe write"));
                }
                if count == 0 {
                    std::thread::sleep(Duration::from_millis(5));
                }
                offset += count as usize;
            }
        }
        // Do not call FlushFileBuffers (unbounded). The initializer exit result
        // confirms reading, validation and hook installation before this pipe closes.
        Ok(())
    }
    fn check_alive(process: HANDLE, worker: HANDLE, deadline: Instant) -> Result<(), KernelError> {
        if Instant::now() >= deadline {
            return Err(failure("transport timeout"));
        }
        if unsafe { WaitForSingleObject(process, 0) } != WAIT_TIMEOUT
            || unsafe { WaitForSingleObject(worker, 0) } != WAIT_TIMEOUT
        {
            return Err(failure("process or initializer exited before transfer"));
        }
        Ok(())
    }
}

fn make_header(
    pid: u32,
    parent_pid: u32,
    payload: &[u8],
) -> Result<[u8; HEADER_SIZE], KernelError> {
    validate_payload(payload)?;
    let issued = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| failure("invalid clock"))?
        .as_secs();
    let mut header = [0; HEADER_SIZE];
    header[..8].copy_from_slice(b"BMCBLXU1");
    header[8..12].copy_from_slice(&1u32.to_le_bytes());
    header[12..16].copy_from_slice(&pid.to_le_bytes());
    header[16..20].copy_from_slice(&parent_pid.to_le_bytes());
    header[24..32].copy_from_slice(&issued.to_le_bytes());
    header[32..40].copy_from_slice(&issued.saturating_add(60).to_le_bytes());
    header[40..44].copy_from_slice(&(payload.len() as u32).to_le_bytes());
    header[48..80].copy_from_slice(&Sha256::digest(payload));
    Ok(header)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn v1_framing_and_bounds() {
        let payload = b"test bytes";
        assert_eq!(
            pipe_name(123).as_bytes(),
            &[
                92, 92, 46, 92, 112, 105, 112, 101, 92, 66, 77, 67, 66, 76, 46, 88, 85, 115, 101,
                114, 46, 49, 50, 51
            ]
        );
        let h = make_header(123, 456, payload).unwrap();
        assert_eq!(&h[..8], b"BMCBLXU1");
        assert_eq!(u32::from_le_bytes(h[8..12].try_into().unwrap()), 1);
        assert_eq!(u32::from_le_bytes(h[12..16].try_into().unwrap()), 123);
        assert_eq!(u32::from_le_bytes(h[16..20].try_into().unwrap()), 456);
        assert_eq!(&h[48..80], &Sha256::digest(payload)[..]);
        assert!(validate_payload(&[]).is_err());
        assert!(validate_payload(&vec![0; MAX_PAYLOAD + 1]).is_err());
    }
}
