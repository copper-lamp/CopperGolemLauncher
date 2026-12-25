//! Windows x86-64 process creation for trusted native modules. A job tracks
//! ordinary descendants; it is not a filesystem, token, or security sandbox.

use std::ffi::c_void;
use std::fs::File;
use std::io;
use std::mem::{size_of, size_of_val};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::Path;
use windows::Win32::Foundation::{
    DUPLICATE_SAME_ACCESS, DuplicateHandle, ERROR_INSUFFICIENT_BUFFER, HANDLE, WAIT_FAILED,
    WAIT_OBJECT_0, WAIT_TIMEOUT,
};
use windows::Win32::System::JobObjects::{
    CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
    JOBOBJECT_BASIC_ACCOUNTING_INFORMATION, JobObjectBasicAccountingInformation,
    JobObjectExtendedLimitInformation, QueryInformationJobObject, SetInformationJobObject,
    TerminateJobObject,
};
use windows::Win32::System::Memory::{GetProcessHeap, HEAP_FLAGS, HeapAlloc, HeapFree};
use windows::Win32::System::Pipes::CreatePipe;
use windows::Win32::System::SystemInformation::GetSystemWindowsDirectoryW;
use windows::Win32::System::Threading::{
    CREATE_NO_WINDOW, CREATE_UNICODE_ENVIRONMENT, CreateProcessW, DeleteProcThreadAttributeList,
    EXTENDED_STARTUPINFO_PRESENT, GetCurrentProcess, GetExitCodeProcess,
    InitializeProcThreadAttributeList, LPPROC_THREAD_ATTRIBUTE_LIST,
    PROC_THREAD_ATTRIBUTE_HANDLE_LIST, PROC_THREAD_ATTRIBUTE_JOB_LIST, PROCESS_INFORMATION,
    STARTF_USESTDHANDLES, STARTUPINFOEXW, STARTUPINFOW, UpdateProcThreadAttribute,
    WaitForSingleObject,
};
use windows::core::{PCWSTR, PWSTR};

const TERMINATED_EXIT_CODE: u32 = 1;

pub(super) struct NativeChild {
    job: OwnedHandle,
    process: OwnedHandle,
}

impl NativeChild {
    /// Spawn a previously verified installed executable, with no arguments.
    /// Returns blocking host stdin (writer), stdout (reader), stderr (reader).
    /// Console applications start without a console; GUI windows are not restricted.
    pub(super) fn spawn(
        exe: &Path,
        install_dir: &Path,
        data_dir: &Path,
    ) -> io::Result<(Self, File, File, File)> {
        let application = absolute_wide_path(exe)?;
        // The install root is read-only by package contract, not by this job.
        // Use it for relative resources, never the writable module data root.
        // Keep load-time private DLLs beside the image; unqualified loads still
        // follow Windows loader rules. We neither add a PATH nor change the host
        // process's DLL configuration. Modules needing other DLL directories
        // should use explicit paths / appropriate loader flags themselves.
        let cwd = absolute_wide_path(install_dir)?;
        let environment = child_environment(data_dir)?;
        let mut command_line = Vec::with_capacity(application.len() + 2);
        // lpApplicationName fixes the image; quoting here only provides argv[0].
        command_line.push(b'"' as u16);
        command_line.extend_from_slice(&application[..application.len() - 1]);
        command_line.extend([b'"' as u16, 0]);

        let job = create_kill_on_close_job()?;
        let (stdin_read, stdin_write) = anonymous_pipe()?;
        let (stdout_read, stdout_write) = anonymous_pipe()?;
        let (stderr_read, stderr_write) = anonymous_pipe()?;
        // The host ends and job are never inheritable. Only these temporary
        // duplicates are marked inheritable and listed on this creation call.
        // Other host launchers should also use explicit lists: an unrelated
        // concurrent launch with blanket inheritance could inherit these ends.
        let stdin_child = inheritable_duplicate(&stdin_read)?;
        let stdout_child = inheritable_duplicate(&stdout_write)?;
        let stderr_child = inheritable_duplicate(&stderr_write)?;
        drop((stdin_read, stdout_write, stderr_write));

        let handles = [raw(&stdin_child), raw(&stdout_child), raw(&stderr_child)];
        let jobs = [raw(&job)];
        // Declared after the value arrays so the attribute list is deleted first.
        let attributes = AttributeList::new(2)?;
        // SAFETY: Both arrays and the handles they contain outlive the list.
        unsafe {
            attributes.set_handles(PROC_THREAD_ATTRIBUTE_HANDLE_LIST, &handles)?;
            attributes.set_handles(PROC_THREAD_ATTRIBUTE_JOB_LIST, &jobs)?;
        }

        let startup = STARTUPINFOEXW {
            StartupInfo: STARTUPINFOW {
                cb: size_of::<STARTUPINFOEXW>() as u32,
                dwFlags: STARTF_USESTDHANDLES,
                hStdInput: handles[0],
                hStdOutput: handles[1],
                hStdError: handles[2],
                ..Default::default()
            },
            lpAttributeList: attributes.list,
        };
        let mut process_info = PROCESS_INFORMATION::default();
        // SAFETY: All buffers, attribute values and handles remain valid for the
        // call. StartupInfo is the first field of the repr(C) extended structure.
        // JOB_LIST assigns the job before any child code can run. If it is not
        // supported or assignment fails (e.g. host job restrictions), fail closed.
        win32(unsafe {
            CreateProcessW(
                PCWSTR(application.as_ptr()),
                PWSTR(command_line.as_mut_ptr()),
                None,
                None,
                true,
                EXTENDED_STARTUPINFO_PRESENT | CREATE_NO_WINDOW | CREATE_UNICODE_ENVIRONMENT,
                Some(environment.as_ptr().cast()),
                PCWSTR(cwd.as_ptr()),
                (&raw const startup).cast::<STARTUPINFOW>(),
                &mut process_info,
            )
        })?;
        // SAFETY: Success transfers ownership of both handles to the caller.
        let (process, primary_thread) = unsafe {
            (
                OwnedHandle::from_raw_handle(process_info.hProcess.0),
                OwnedHandle::from_raw_handle(process_info.hThread.0),
            )
        };
        drop(primary_thread);
        drop(attributes);
        // Do not keep writers/readers alive on the host side of the child pipes.
        drop((stdin_child, stdout_child, stderr_child));

        Ok((
            Self { job, process },
            File::from(stdin_write),
            File::from(stdout_read),
            File::from(stderr_read),
        ))
    }

    pub(super) fn try_wait(&self) -> io::Result<Option<u32>> {
        // Use the signaled process handle, not the exit code's STILL_ACTIVE
        // sentinel: an exited process can itself return that numeric value.
        // SAFETY: The process handle stays owned and open throughout the calls.
        match unsafe { WaitForSingleObject(raw(&self.process), 0) } {
            WAIT_TIMEOUT => Ok(None),
            WAIT_OBJECT_0 => {
                let mut code = 0;
                win32(unsafe { GetExitCodeProcess(raw(&self.process), &mut code) })?;
                Ok(Some(code))
            }
            WAIT_FAILED => Err(io::Error::last_os_error()),
            _ => Err(io::Error::other("unexpected wait status for native process")),
        }
    }

    pub(super) fn tree_has_exited(&self) -> io::Result<bool> {
        let mut info = JOBOBJECT_BASIC_ACCOUNTING_INFORMATION::default();
        // SAFETY: This private job is still owned, and the output matches the info class.
        win32(unsafe {
            QueryInformationJobObject(
                raw(&self.job),
                JobObjectBasicAccountingInformation,
                (&mut info as *mut JOBOBJECT_BASIC_ACCOUNTING_INFORMATION).cast(),
                size_of_val(&info) as u32,
                None,
            )
        })?;
        Ok(info.ActiveProcesses == 0)
    }

    pub(super) fn terminate(&self) {
        // The root may have already exited while descendants still own pipes.
        // SAFETY: The job handle is owned and valid while self is borrowed.
        let _ = unsafe { TerminateJobObject(raw(&self.job), TERMINATED_EXIT_CODE) };
    }
}

impl Drop for NativeChild {
    fn drop(&mut self) {
        self.terminate();
        // OwnedHandle then closes the job. KILL_ON_JOB_CLOSE is the fallback
        // and also works if the host process exits without running Rust Drop.
    }
}

fn absolute_wide_path(path: &Path) -> io::Result<Vec<u16>> {
    if !path.is_absolute() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "native module launch paths must be absolute",
        ));
    }
    let mut wide: Vec<u16> = path.as_os_str().encode_wide().collect();
    if wide.iter().any(|&unit| unit == 0 || unit == b'"' as u16) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "native module launch path contains a NUL or quote",
        ));
    }
    wide.push(0);
    Ok(wide)
}

fn child_environment(data_dir: &Path) -> io::Result<Vec<u16>> {
    let data = absolute_wide_path(data_dir)?;
    let data = &data[..data.len() - 1];
    let mut windows_dir = vec![0u16; 260];
    loop {
        // SAFETY: The slice is writable and sized as reported to the API.
        let len = unsafe { GetSystemWindowsDirectoryW(Some(&mut windows_dir)) } as usize;
        if len == 0 {
            return Err(io::Error::last_os_error());
        }
        if len < windows_dir.len() {
            windows_dir.truncate(len);
            break;
        }
        windows_dir.resize(len, 0);
    }
    // Complete allowlist, in case-insensitive ordinal name order. Fetch the
    // Windows root from the OS rather than trusting the parent environment.
    let mut block = Vec::new();
    for (name, value) in [
        ("COPPER_MODULE_DATA_DIR", data),
        ("SystemRoot", windows_dir.as_slice()),
        ("TEMP", data),
        ("TMP", data),
        ("WINDIR", windows_dir.as_slice()),
    ] {
        block.extend(name.encode_utf16());
        block.push(b'=' as u16);
        block.extend_from_slice(value);
        block.push(0);
    }
    block.push(0);
    Ok(block)
}

fn create_kill_on_close_job() -> io::Result<OwnedHandle> {
    // SAFETY: A null name and null security attributes create a private,
    // non-inheritable job and transfer ownership of its handle on success.
    let job_handle = win32(unsafe { CreateJobObjectW(None, PCWSTR::null()) })?;
    // SAFETY: The successful call returned a new handle owned by this process.
    let job = unsafe { OwnedHandle::from_raw_handle(job_handle.0) };
    let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    // No breakaway flags; descendants created normally stay in the job.
    // SAFETY: The info class, length and pointed-to structure agree.
    win32(unsafe {
        SetInformationJobObject(
            raw(&job),
            JobObjectExtendedLimitInformation,
            (&limits as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
            size_of_val(&limits) as u32,
        )
    })?;
    Ok(job)
}

fn anonymous_pipe() -> io::Result<(OwnedHandle, OwnedHandle)> {
    let (mut reader, mut writer) = (HANDLE::default(), HANDLE::default());
    // SAFETY: Both outputs are valid. Default attributes make both ends
    // non-inheritable; on success we take ownership of both handles.
    unsafe {
        win32(CreatePipe(&mut reader, &mut writer, None, 0))?;
        Ok((
            OwnedHandle::from_raw_handle(reader.0),
            OwnedHandle::from_raw_handle(writer.0),
        ))
    }
}

fn inheritable_duplicate(handle: &OwnedHandle) -> io::Result<OwnedHandle> {
    let mut child_end = HANDLE::default();
    // SAFETY: Both process arguments are permitted pseudo-handles, the source
    // stays open, and success transfers ownership of the resulting duplicate.
    unsafe {
        let host = GetCurrentProcess();
        win32(DuplicateHandle(
            host,
            raw(handle),
            host,
            &mut child_end,
            0,
            true,
            DUPLICATE_SAME_ACCESS,
        ))?;
        Ok(OwnedHandle::from_raw_handle(child_end.0))
    }
}

fn raw(handle: &OwnedHandle) -> HANDLE {
    HANDLE(handle.as_raw_handle())
}

fn win32<T>(result: windows::core::Result<T>) -> io::Result<T> {
    result.map_err(|err| {
        // windows 0.58's From<Error> for io::Error leaves the HRESULT encoded;
        // recover the underlying Win32 code to preserve ErrorKind/raw_os_error.
        let code = err.code().0 as u32;
        if code & 0xffff_0000 == 0x8007_0000 {
            io::Error::from_raw_os_error((code & 0xffff) as i32)
        } else {
            io::Error::other(err)
        }
    })
}

struct AttributeList {
    heap: HANDLE,
    list: LPPROC_THREAD_ATTRIBUTE_LIST,
    initialized: bool,
}

impl AttributeList {
    fn new(count: u32) -> io::Result<Self> {
        let mut bytes = 0;
        // SAFETY: The null list requests the required allocation size.
        let query = win32(unsafe {
            InitializeProcThreadAttributeList(
                LPPROC_THREAD_ATTRIBUTE_LIST(std::ptr::null_mut()),
                count,
                0,
                &mut bytes,
            )
        });
        match query {
            Err(err)
                if err.raw_os_error() == Some(ERROR_INSUFFICIENT_BUFFER.0 as i32)
                    && bytes != 0 => {}
            Err(err) => return Err(err),
            Ok(()) => {
                return Err(io::Error::other(
                    "attribute list size query unexpectedly succeeded",
                ));
            }
        }
        // SAFETY: GetProcessHeap takes no arguments.
        let heap = win32(unsafe { GetProcessHeap() })?;
        // SAFETY: The process heap is valid and supplies alignment for the list.
        let storage = unsafe { HeapAlloc(heap, HEAP_FLAGS(0), bytes) };
        if storage.is_null() {
            return Err(io::Error::from(io::ErrorKind::OutOfMemory));
        }
        let mut attributes = Self {
            heap,
            list: LPPROC_THREAD_ATTRIBUTE_LIST(storage),
            initialized: false,
        };
        // SAFETY: The allocation is aligned, alive and sized as requested above.
        win32(unsafe { InitializeProcThreadAttributeList(attributes.list, count, 0, &mut bytes) })?;
        attributes.initialized = true;
        Ok(attributes)
    }

    /// The handle array and its handles must remain valid until this list is dropped.
    unsafe fn set_handles(&self, key: u32, handles: &[HANDLE]) -> io::Result<()> {
        // SAFETY: Self owns an initialized list; the caller keeps the values alive.
        win32(unsafe {
            UpdateProcThreadAttribute(
                self.list,
                0,
                key as usize,
                Some(handles.as_ptr().cast::<c_void>()),
                size_of_val(handles),
                None,
                None,
            )
        })
    }
}

impl Drop for AttributeList {
    fn drop(&mut self) {
        // SAFETY: The list is deleted at most once, before freeing its storage,
        // and both allocations and frees use the same process heap.
        unsafe {
            if self.initialized {
                DeleteProcThreadAttributeList(self.list);
            }
            let _ = HeapFree(self.heap, HEAP_FLAGS(0), Some(self.list.0));
        }
    }
}
