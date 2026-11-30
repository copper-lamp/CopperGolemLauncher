//! Linux x86-64 process creation for trusted native modules. A private process
//! group tracks ordinary descendants; this is not an OS sandbox. Descendants
//! that deliberately leave the group and abrupt host death are not covered.

use std::ffi::CString;
use std::fs::{self, File};
use std::io;
use std::mem::MaybeUninit;
use std::os::fd::OwnedFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::ptr;

pub(super) struct NativeChild {
    child: Child,
}

impl NativeChild {
    /// Spawn a previously verified installed executable, with no arguments.
    /// Returns blocking host stdin (writer), stdout (reader), stderr (reader).
    pub(super) fn spawn(
        exe: &Path,
        install_dir: &Path,
        data_dir: &Path,
    ) -> io::Result<(Self, File, File, File)> {
        let application = absolute_cstring(exe)?;
        absolute_cstring(install_dir)?;
        let data = absolute_cstring(data_dir)?;
        let cwd = fs::canonicalize(install_dir)?;
        // The package verifier hands us a canonical image inside the install
        // root. These checks do not lock trusted install contents against edits.
        if !exe.starts_with(&cwd) || fs::canonicalize(exe)? != exe || !fs::metadata(exe)?.is_file() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "native module image must be a canonical file inside the install directory",
            ));
        }
        require_waitable_children()?;
        let environment = [
            env_entry(copper_native_module_protocol::DATA_DIR_ENV, &data),
            env_entry("TMPDIR", &data),
        ];

        let mut command = Command::new(exe);
        command
            .current_dir(cwd)
            .env_clear()
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        // SAFETY: The hook uses only async-signal-safe operations and stack
        // data or data allocated in the parent. Command sets up stdio and the
        // working directory first and reports any hook or exec error to spawn.
        unsafe {
            command.pre_exec(move || {
                // A new session makes the child a process group leader and
                // prevents unrelated processes in the host session joining it.
                if libc::setsid() == -1 {
                    return Err(io::Error::last_os_error());
                }
                // Keep Command's internal spawn-error pipe usable until exec,
                // but do not leak any host descriptors past exec. If the
                // kernel lacks CLOSE_RANGE_CLOEXEC, do not start the module.
                if libc::syscall(
                    libc::SYS_close_range,
                    3u32,
                    u32::MAX,
                    libc::CLOSE_RANGE_CLOEXEC,
                ) == -1
                {
                    return Err(io::Error::last_os_error());
                }
                let argv = [application.as_ptr(), ptr::null()];
                let envp = [environment[0].as_ptr(), environment[1].as_ptr(), ptr::null()];
                // Unlike execvp, execve neither searches PATH nor runs a shell
                // when the image is not an executable format.
                libc::execve(application.as_ptr(), argv.as_ptr(), envp.as_ptr());
                Err(io::Error::last_os_error())
            });
        }
        let mut process = Self {
            child: command.spawn()?,
        };
        // Own the child before extracting the pipes, so any error terminates
        // its whole group. Conversion transfers, rather than duplicates, FDs.
        let (Some(stdin), Some(stdout), Some(stderr)) = (
            process.child.stdin.take(),
            process.child.stdout.take(),
            process.child.stderr.take(),
        ) else {
            return Err(io::Error::other("native module stdio pipes are missing"));
        };
        Ok((
            process,
            File::from(OwnedFd::from(stdin)),
            File::from(OwnedFd::from(stdout)),
            File::from(OwnedFd::from(stderr)),
        ))
    }

    pub(super) fn try_wait(&self) -> io::Result<Option<u32>> {
        // Do not reap the leader here. Its PID must remain reserved until
        // termination, even if the leader exited before its descendants.
        observe_exit(self.pid())
    }

    pub(super) fn terminate(&self) {
        if let Err(error) = self.terminate_group() {
            log::warn!("Could not terminate native module process group: {error}");
        }
    }

    fn pid(&self) -> libc::pid_t {
        // A Linux PID returned by std::process::Child is positive and fits pid_t.
        self.child.id() as libc::pid_t
    }

    fn terminate_group(&self) -> io::Result<()> {
        // Reject lost ownership (e.g. an unexpected ECHILD) before using a
        // numeric group ID. The host must not change SIGCHLD auto-reaping or
        // reap children owned by this type; only Drop reaps this leader.
        self.try_wait()?;
        // SAFETY: The unreaped session leader reserves this positive group ID.
        // Negating it signals the private process group, not just its leader.
        if unsafe { libc::kill(-self.pid(), libc::SIGKILL) } == -1 {
            let error = io::Error::last_os_error();
            if error.raw_os_error() != Some(libc::ESRCH) {
                return Err(error);
            }
        }
        Ok(())
    }
}

impl Drop for NativeChild {
    fn drop(&mut self) {
        // Signal before releasing the leader's PID, including when the leader
        // already exited and ordinary descendants still hold the stdio pipes.
        if let Err(error) = self.terminate_group() {
            log::warn!("Could not terminate native module process group: {error}");
            // Do not wait on a child that we cannot prove is still ours,
            // or that may still be running after a failed signal.
            if !matches!(self.try_wait(), Ok(Some(_))) {
                return;
            }
        }
        if let Err(error) = self.child.wait() {
            log::warn!("Could not reap native module process: {error}");
        }
    }
}

fn observe_exit(pid: libc::pid_t) -> io::Result<Option<u32>> {
    loop {
        // SAFETY: An all-zero siginfo_t is valid, and waitid fills it in
        // when there is an exited child matching this PID.
        let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
        let result = unsafe {
            libc::waitid(
                libc::P_PID,
                pid as libc::id_t,
                &mut info,
                libc::WEXITED | libc::WNOHANG | libc::WNOWAIT,
            )
        };
        if result == -1 {
            let error = io::Error::last_os_error();
            if error.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(error);
        }
        // SAFETY: Linux waitid sets si_pid to zero if no child is ready;
        // otherwise this WEXITED event carries the SIGCHLD payload.
        return unsafe {
            match info.si_pid() {
                0 => Ok(None),
                observed if observed == pid => match info.si_code {
                    libc::CLD_EXITED => Ok(Some(info.si_status() as u32)),
                    libc::CLD_KILLED | libc::CLD_DUMPED => {
                        Ok(Some(128 + info.si_status() as u32))
                    }
                    _ => Err(io::Error::other("unexpected native child exit status")),
                },
                _ => Err(io::Error::other("waitid reported an unrelated native child")),
            }
        };
    }
}

fn absolute_cstring(path: &Path) -> io::Result<CString> {
    if !path.is_absolute() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "native module launch paths must be absolute",
        ));
    }
    CString::new(path.as_os_str().as_bytes()).map_err(|_| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "native module launch path contains a NUL",
        )
    })
}

fn env_entry(name: &str, value: &std::ffi::CStr) -> CString {
    let mut entry = name.as_bytes().to_vec();
    entry.push(b'=');
    entry.extend_from_slice(value.to_bytes());
    CString::new(entry).expect("fixed environment name and C string value contain no NUL")
}

fn require_waitable_children() -> io::Result<()> {
    let mut action = MaybeUninit::<libc::sigaction>::uninit();
    // SAFETY: A null new action requests a read-only query; the out pointer
    // refers to storage of the correct size and alignment.
    if unsafe { libc::sigaction(libc::SIGCHLD, ptr::null(), action.as_mut_ptr()) } == -1 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: The successful call filled in the disposition.
    let action = unsafe { action.assume_init() };
    if action.sa_sigaction == libc::SIG_IGN || action.sa_flags & libc::SA_NOCLDWAIT != 0 {
        return Err(io::Error::other(
            "native module process groups require waitable child processes",
        ));
    }
    // Waiting on this process's own PID must fail with ECHILD. Probe the
    // exact wait operation we will need before launching the module, in case
    // the host kernel policy blocks waitid.
    // SAFETY: getpid takes no arguments and returns the current process ID.
    match observe_exit(unsafe { libc::getpid() }) {
        Err(error) if error.raw_os_error() == Some(libc::ECHILD) => Ok(()),
        Err(error) => Err(error),
        Ok(_) => Err(io::Error::other("waitid unexpectedly accepted the host PID")),
    }
}
