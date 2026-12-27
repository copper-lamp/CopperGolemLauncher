//! Dependency-free (no WASI) ABI adapter for all typed `client::Method` calls.
use crate::{WireMessage, MAX_FRAME_LEN, MAX_IN_FLIGHT};
pub const IPC_VERSION: u32 = 2;

pub trait Extension: Default {
    /// Called before Ready. Reject incompatible configuration by returning false.
    fn initialize(&mut self, _module: &str, _session: &str) -> bool { true }
    /// Schedule host calls without blocking; HostResponse arrives on a later turn.
    fn on_message(&mut self, msg: WireMessage) -> Vec<WireMessage>;
}

#[derive(Default)]
pub struct Runtime<T> {
    guest: T,
    session: Option<String>,
    input: Vec<u8>,
    output: Vec<u8>,
}

impl<T: Extension> Runtime<T> {
    pub fn input(&mut self, len: usize) -> i32 {
        assert!((1..=MAX_FRAME_LEN).contains(&len));
        self.input.resize(len, 0);
        self.input.as_mut_ptr() as i32
    }

    pub fn dispatch(&mut self, len: usize) -> i64 {
        assert_eq!(self.input.len(), len);
        let frame = crate::decode_payload(&self.input).expect("invalid IPC frame");
        self.input.fill(0);
        let batch = match frame {
            WireMessage::Hello { version: IPC_VERSION, module_id, session } if self.session.is_none() => {
                assert!(self.guest.initialize(&module_id, &session));
                self.session = Some(session.clone());
                vec![WireMessage::Ready { version: IPC_VERSION, module_id, session }]
            }
            other => {
                let session = match &other {
                    WireMessage::Request { session, .. } | WireMessage::HostResponse { session, .. }
                    | WireMessage::Cancel { session, .. } | WireMessage::Shutdown { session } => session,
                    _ => panic!("invalid direction"),
                };
                assert_eq!(self.session.as_ref(), Some(session));
                self.guest.on_message(other)
            }
        };
        assert!(batch.len() <= MAX_IN_FLIGHT + 1);
        self.output.clear();
        serde_json::to_writer(&mut self.output, &batch).expect("encode reply");
        assert!(self.output.len() <= MAX_FRAME_LEN);
        ((self.output.as_ptr() as u32 as i64) << 32) | self.output.len() as i64
    }
}

/// Export ABI 1 from a wasm32-unknown-unknown cdylib. One store per generation.
#[macro_export]
macro_rules! export_wasm {
    ($ty:ty) => {
        std::thread_local! {
            static CGLM: std::cell::RefCell<$crate::wasm::Runtime<$ty>> = Default::default();
        }
        #[unsafe(no_mangle)]
        pub extern "C" fn cglm_input_v1(len: i32) -> i32 {
            CGLM.with(|r| r.borrow_mut().input(len as usize))
        }
        #[unsafe(no_mangle)]
        pub extern "C" fn cglm_dispatch_v1(len: i32) -> i64 {
            CGLM.with(|r| r.borrow_mut().dispatch(len as usize))
        }
    };
}
