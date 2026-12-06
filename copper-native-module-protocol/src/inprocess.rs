//! In-process (dlopen) ABI for hosts that cannot supervise a child process.
//!
//! Android refuses to `exec` a file from the application sandbox, so a native
//! backend is loaded into the host process instead. The wire protocol does not
//! change: both directions still exchange complete length-prefixed frames
//! ([`crate::encode_frame`] / [`crate::decode_payload`]), so a module can share
//! its message handling with the desktop child-process entry point.
//!
//! The host resolves [`ENTRY_SYMBOL`] and calls it once per session:
//!
//! ```text
//! int copper_native_module_v1(const copper_host_v1* host, copper_module_v1* out);
//! ```
//!
//! Returning non-zero, leaving `out->deliver_frame` unset, or reporting a
//! different `abi_version` is a load failure. On success the host owns the
//! returned table for the rest of the process: there is no unload, no kill and
//! no crash isolation. A module must therefore:
//!
//! - never let a panic cross the ABI boundary (`catch_unwind` around every entry);
//! - never transfer allocator ownership across the boundary;
//! - never call `dlclose` on itself, register signal handlers, or fork/exec;
//! - keep its callbacks non-blocking, and never write protocol data to stdout or
//!   stderr (the host collects no module output in-process).
//!
//! Frames handed to [`HostV1::deliver_frame`] and [`ModuleV1::deliver_frame`]
//! are complete messages: a 4-byte little-endian payload length followed by the
//! JSON payload, at most [`MAX_FRAME_BYTES`] bytes in total.

use std::ffi::{c_char, c_int, c_void};

/// Version of the function tables below. Bumped only when their layout changes.
pub const ABI_VERSION: u32 = 1;

/// The single exported entry symbol a module must provide.
pub const ENTRY_SYMBOL: &str = "copper_native_module_v1";

/// Largest complete frame (prefix included) either side may pass.
pub const MAX_FRAME_BYTES: usize = crate::MAX_FRAME_LEN + 4;

/// Host services handed to the module at session start.
///
/// Every pointer stays valid for the whole process: the module may keep the
/// table and call it from its own threads until it returns from `close`.
#[repr(C)]
pub struct HostV1 {
    /// Always [`ABI_VERSION`].
    pub abi_version: u32,
    /// NUL-terminated module id from the manifest.
    pub module_id: *const c_char,
    /// NUL-terminated identity of this session generation.
    pub session: *const c_char,
    /// NUL-terminated absolute path of the module's private data directory.
    /// Replaces the [`crate::DATA_DIR_ENV`] environment variable, which an
    /// in-process backend cannot receive.
    pub data_dir: *const c_char,
    /// Opaque host context; pass it back unchanged to the callbacks below.
    pub context: *mut c_void,
    /// Module -> host: one complete frame. Must not block.
    pub deliver_frame: unsafe extern "C" fn(context: *mut c_void, frame: *const u8, len: usize),
    /// The module stopped on its own. The host treats it as an ordinary backend
    /// exit; the module must not send further frames afterwards.
    pub session_closed: unsafe extern "C" fn(context: *mut c_void),
}

/// Module services the host fills in at session start.
#[repr(C)]
pub struct ModuleV1 {
    /// Must be [`ABI_VERSION`].
    pub abi_version: u32,
    /// Module-owned session handle; the host passes it back unchanged.
    pub session: *mut c_void,
    /// Host -> module: one complete frame. Return 0 to accept, non-zero to reject
    /// (the host then treats the generation as broken). Must not block.
    pub deliver_frame: Option<unsafe extern "C" fn(session: *mut c_void, frame: *const u8, len: usize) -> c_int>,
    /// Cooperative shutdown. The host cannot force termination, so a module that
    /// ignores this call keeps its threads until the process exits.
    pub close: Option<unsafe extern "C" fn(session: *mut c_void)>,
}

/// Signature of [`ENTRY_SYMBOL`].
pub type EntryV1 = unsafe extern "C" fn(host: *const HostV1, out: *mut ModuleV1) -> c_int;

#[cfg(test)]
mod tests {
    use super::*;
    use std::mem::{align_of, size_of};

    #[test]
    fn tables_have_a_stable_c_layout() {
        // An absent optional callback must still occupy a full pointer slot.
        assert_eq!(size_of::<Option<unsafe extern "C" fn(*mut c_void)>>(), size_of::<usize>());
        assert_eq!(MAX_FRAME_BYTES, crate::MAX_FRAME_LEN + 4);
        if size_of::<usize>() != 8 {
            return; // The in-process ABI is only defined for 64-bit hosts.
        }
        // Field offsets are part of the ABI: a module compiled against another
        // revision of this file must not silently read a different field.
        assert_eq!(size_of::<HostV1>(), 7 * size_of::<usize>());
        assert_eq!(align_of::<HostV1>(), align_of::<*const c_char>());
        assert_eq!(size_of::<ModuleV1>(), 4 * size_of::<usize>());
        assert_eq!(align_of::<ModuleV1>(), align_of::<*mut c_void>());
    }
}
