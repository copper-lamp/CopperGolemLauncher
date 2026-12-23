//! Backend channels for native modules.
//!
//! Desktop hosts supervise a child process and speak the wire protocol over
//! private stdio pipes. Android refuses to `exec` an installed file from the
//! application sandbox, so the same frames travel over an in-memory channel to a
//! library the host has `dlopen`ed into its own process. Everything above this
//! module — handshake, in-flight limits, cancellation, timeouts, retirement — is
//! shared by both, which is what keeps desktop behaviour unchanged.
//!
//! The two transports differ in what the host can still do after something goes
//! wrong: a process can be killed and restarted, a mapped library cannot. Callers
//! must therefore consult [`already_loaded`] before starting a new generation of
//! an in-process backend.

use super::NativeError;
use copper_native_module_protocol::{read_frame, WireMessage, MAX_IN_FLIGHT};
use std::{io, path::Path, sync::Arc, time::Duration};
use tokio::sync::mpsc;

pub(super) type Inbound = mpsc::Receiver<io::Result<Option<WireMessage>>>;
pub(super) const INBOUND_CAPACITY: usize = MAX_IN_FLIGHT * 2;

/// A started backend: how to reach it, and how it reports that it is gone.
pub(super) struct Channel {
    pub transport: Arc<dyn Transport>,
    pub inbound: Inbound,
}

pub(super) trait Transport: Send + Sync {
    /// Non-blocking liveness probe: `false` once the backend can no longer serve.
    fn alive(&self) -> bool;
    /// Hand one complete framed message to the backend. Called from the host's
    /// writer thread only, so implementations may block on the backend.
    fn send_frame(&self, frame: &[u8]) -> Result<(), ()>;
    /// Stop the backend. Must not block: an in-process backend cannot be killed,
    /// so this only seals the channel and asks the library to close.
    fn terminate(&self);
    /// Bounded wait for a cooperative shutdown to finish.
    fn await_closed(&self, grace: Duration);
    /// Confirm forced process-tree exit where the transport can observe it.
    fn confirm_termination(&self, _grace: Duration) -> Option<io::Result<bool>> {
        None
    }
    /// Why the transport itself gave up, when it observed the reason.
    fn failure(&self) -> Option<NativeError> {
        None
    }
}

/// Whether the current build hosts native backends inside this process.
pub(super) fn in_process() -> bool {
    crate::services::registry::model::Platform::current()
        .is_some_and(|platform| platform.as_str() == "android-arm64")
}

/// Whether this process already hosts a generation of the module. Only an
/// in-process transport can answer yes: its library stays mapped until the
/// process exits, so no second generation of the same image can ever run.
pub(super) fn already_loaded(module_id: &str) -> bool {
    #[cfg(all(target_os = "android", target_arch = "aarch64"))]
    {
        super::android_inprocess::loaded_in_process(module_id)
    }
    #[cfg(not(all(target_os = "android", target_arch = "aarch64")))]
    {
        let _ = module_id;
        false
    }
}

/// The error every caller reports when an in-process module would need a second
/// generation. The code is part of the frontend contract.
pub(super) fn restart_required() -> NativeError {
    NativeError::new(
        "restart_required",
        "This native module already ran inside the launcher process; restart the launcher to load it again",
    )
}

pub(super) fn open(
    exe: &Path,
    install_dir: &Path,
    data_dir: &Path,
    module_id: &str,
    session: &str,
) -> Result<Channel, NativeError> {
    #[cfg(any(all(windows, any(target_arch = "x86_64", target_arch = "aarch64")), all(target_os = "linux", target_arch = "x86_64")))]
    {
        let _ = session;
        process::open(exe, install_dir, data_dir, module_id)
    }
    #[cfg(all(target_os = "android", target_arch = "aarch64"))]
    {
        super::android_inprocess::open(exe, install_dir, data_dir, module_id, session)
    }
    #[cfg(not(any(
        all(windows, any(target_arch = "x86_64", target_arch = "aarch64")),
        all(target_os = "linux", target_arch = "x86_64"),
        all(target_os = "android", target_arch = "aarch64")
    )))]
    {
        let _ = (exe, install_dir, data_dir, module_id, session);
        Err(NativeError::new("unsupported_platform", "A native backend is not available on this platform"))
    }
}

pub(super) fn thread(name: &str, run: impl FnOnce() + Send + 'static) -> Result<(), NativeError> {
    std::thread::Builder::new()
        .name(name.into())
        .spawn(run)
        .map(|_| ())
        .map_err(|_| NativeError::new("spawn_failed", "Could not start native pipe worker"))
}

#[cfg(any(all(windows, any(target_arch = "x86_64", target_arch = "aarch64")), all(target_os = "linux", target_arch = "x86_64")))]
mod process {
    use super::*;
    use crate::registry::native_backend::NativeChild;
    use parking_lot::Mutex;
    use std::fs::File;
    use std::io::Write;

    struct ProcessTransport {
        child: NativeChild,
        stdin: Mutex<File>,
    }

    impl Transport for ProcessTransport {
        fn alive(&self) -> bool {
            matches!(self.child.try_wait(), Ok(None))
        }

        fn send_frame(&self, frame: &[u8]) -> Result<(), ()> {
            let mut stdin = self.stdin.lock();
            stdin.write_all(frame).map_err(|_| ())?;
            stdin.flush().map_err(|_| ())
        }

        fn terminate(&self) {
            self.child.terminate();
        }

        #[cfg(windows)]
        fn confirm_termination(&self, grace: Duration) -> Option<io::Result<bool>> {
            let until = std::time::Instant::now() + grace;
            Some(loop {
                match self.child.tree_has_exited() {
                    Ok(false) if std::time::Instant::now() < until => {
                        std::thread::park_timeout(Duration::from_millis(10));
                    }
                    result => break result,
                }
            })
        }

        fn await_closed(&self, grace: Duration) {
            let until = std::time::Instant::now() + grace;
            while std::time::Instant::now() < until && matches!(self.child.try_wait(), Ok(None)) {
                std::thread::park_timeout(Duration::from_millis(10));
            }
        }
    }

    pub(super) fn open(exe: &Path, install_dir: &Path, data_dir: &Path, module_id: &str) -> Result<Channel, NativeError> {
        let (child, stdin, mut stdout, mut stderr) = NativeChild::spawn(exe, install_dir, data_dir).map_err(|error| {
            log::warn!("Native module process creation failed for {module_id}: {error}");
            NativeError::new("spawn_failed", "Native module process could not be created")
        })?;
        let (incoming, inbound) = mpsc::channel(INBOUND_CAPACITY);
        thread("cglm-pipe-read", move || loop {
            let next = read_frame(&mut stdout);
            let stop = !matches!(next, Ok(Some(_)));
            if incoming.blocking_send(next).is_err() || stop {
                break;
            }
        })?;
        // Raw stderr can contain secrets. Drain it with a fixed buffer and report only a measure.
        let diagnostic_id = module_id.to_owned();
        thread("cglm-stderr", move || {
            let mut bytes = [0; 4096];
            let mut count = 0_usize;
            while let Ok(len) = std::io::Read::read(&mut stderr, &mut bytes) {
                if len == 0 {
                    break;
                }
                count = count.saturating_add(len);
                bytes[..len].fill(0);
            }
            if count != 0 {
                log::debug!("Native module {diagnostic_id}: stderr discarded ({count} bytes)");
            }
        })?;
        Ok(Channel {
            transport: Arc::new(ProcessTransport { child, stdin: Mutex::new(stdin) }),
            inbound,
        })
    }
}
