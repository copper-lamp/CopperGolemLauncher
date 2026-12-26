//! CGLM WASM ABI 1. No WASI, ambient imports, native pointers or shared memory.
use copper_native_module_protocol::{encode_frame, read_frame, WireMessage, MAX_FRAME_LEN, MAX_IN_FLIGHT};
use std::io::{self, Read, Write};
use wasmi::{Config, Engine, Linker, Memory, Module, Store, StoreLimits, StoreLimitsBuilder, TypedFunc};

const MAX_IMAGE: usize = super::package::MAX_WASM_IMAGE as usize;
const LINEAR_MEMORY: usize = 256 << 20;
const TABLE_ELEMENTS: usize = 131_072;
const INIT_FUEL: u64 = 50_000_000;
const CALL_FUEL: u64 = 500_000_000;

fn engine() -> Engine {
    let mut config = Config::default();
    let defaults = wasmi::StackLimits::default();
    let limits = wasmi::StackLimits::new(defaults.initial_value_stack_height,
        defaults.maximum_value_stack_height * 8, 4096).expect("valid extension stack limits");
    config.consume_fuel(true).set_stack_limits(limits).wasm_memory64(false).wasm_multi_memory(false);
    Engine::new(&config)
}

// Installation must not allocate the guest’s initial memory in the launcher.
pub(super) fn validate(bytes: &[u8]) -> io::Result<()> {
    use wasmparser::{Parser, Payload};
    use wasmi::{core::ValType, ExternType};
    if bytes.len() > MAX_IMAGE { return Err(invalid("image exceeds 64 MiB")); }
    for part in Parser::new(0).parse_all(bytes) {
        match part.map_err(invalid)? {
            Payload::StartSection { .. } => return Err(invalid("start section not allowed")),
            Payload::MemorySection(memories) => {
                if memories.count() != 1 { return Err(invalid("expected one memory")); }
                for memory in memories {
                    if memory.map_err(invalid)?.initial > (LINEAR_MEMORY / 65536) as u64 { return Err(invalid("initial memory exceeds 256 MiB")); }
                }
            }
            Payload::TableSection(tables) => {
                if tables.count() > 1 { return Err(invalid("only one table allowed")); }
                for table in tables {
                    if table.map_err(invalid)?.ty.initial > TABLE_ELEMENTS as u64 { return Err(invalid("initial table exceeds 131072 elements")); }
                }
            }
            _ => {}
        }
    }
    let module = Module::new(&engine(), bytes).map_err(invalid)?;
    if module.imports().next().is_some() || !matches!(module.get_export("memory"), Some(ExternType::Memory(_))) {
        return Err(invalid("unexpected imports or missing exported memory"));
    }
    for (name, result) in [("cglm_input_v1", ValType::I32), ("cglm_dispatch_v1", ValType::I64)] {
        let Some(ExternType::Func(ty)) = module.get_export(name) else { return Err(invalid(name)); };
        if ty.params() != [ValType::I32] || ty.results() != [result] { return Err(invalid(name)); }
    }
    Ok(())
}
fn invalid(reason: impl std::fmt::Display) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, format!("WASM: {reason}"))
}

pub(super) struct Guest {
    store: Store<StoreLimits>,
    memory: Memory,
    input: TypedFunc<i32, i32>,
    dispatch: TypedFunc<i32, i64>,
}

impl Guest {
    pub(super) fn load(bytes: &[u8]) -> io::Result<Self> {
        if bytes.len() > MAX_IMAGE { return Err(invalid("size")); }
        let engine = engine();
        let module = Module::new(&engine, bytes).map_err(invalid)?;
        if module.imports().next().is_some() { return Err(invalid("imports")); }
        let limits = StoreLimitsBuilder::new().memory_size(LINEAR_MEMORY).table_elements(TABLE_ELEMENTS)
            .instances(1).memories(1).tables(1).build();
        let mut store = Store::new(&engine, limits);
        store.limiter(|limits| limits);
        store.set_fuel(INIT_FUEL).map_err(invalid)?;
        let instance = Linker::new(&engine).instantiate(&mut store, &module).map_err(invalid)?
            .ensure_no_start(&mut store).map_err(invalid)?;
        let memory = instance.get_memory(&store, "memory").ok_or_else(|| invalid("memory"))?;
        let input = instance.get_typed_func(&store, "cglm_input_v1").map_err(invalid)?;
        let dispatch = instance.get_typed_func(&store, "cglm_dispatch_v1").map_err(invalid)?;
        Ok(Self { store, memory, input, dispatch })
    }

    fn deliver(&mut self, msg: &WireMessage, writer: &mut impl Write) -> io::Result<()> {
        let payload = serde_json::to_vec(msg).map_err(invalid)?;
        if payload.len() > MAX_FRAME_LEN { return Err(invalid("input")); }
        self.store.set_fuel(CALL_FUEL).map_err(invalid)?;
        let len = payload.len() as i32;
        let offset = self.input.call(&mut self.store, len).map_err(invalid)? as u32 as usize;
        self.memory.write(&mut self.store, offset, &payload).map_err(invalid)?;
        let result = self.dispatch.call(&mut self.store, len).map_err(invalid)? as u64;
        let start = (result >> 32) as usize;
        let size = result as u32 as usize;
        if size > MAX_FRAME_LEN { return Err(invalid("output")); }
        let data = self.memory.data(&self.store).get(start..start.checked_add(size).ok_or_else(|| invalid("range"))?)
            .ok_or_else(|| invalid("range"))?;
        let replies: Vec<WireMessage> = serde_json::from_slice(data).map_err(invalid)?;
        if replies.len() > MAX_IN_FLIGHT + 1 { return Err(invalid("batch")); }
        for reply in replies { writer.write_all(&encode_frame(&reply)?)?; }
        writer.flush()
    }
}

pub(crate) fn run(bytes: &[u8], mut input: impl Read, mut output: impl Write) -> io::Result<()> {
    let mut guest = Guest::load(bytes)?;
    while let Some(msg) = read_frame(&mut input)? {
        guest.deliver(&msg, &mut output)?;
        if matches!(msg, WireMessage::Shutdown { .. }) { break; }
    }
    Ok(())
}

#[cfg(windows)]
pub(crate) fn stdio_worker() -> io::Result<()> {
    let mut stdin = io::stdin().lock();
    let mut prefix = [0; 4];
    stdin.read_exact(&mut prefix)?;
    let size = u32::from_le_bytes(prefix) as usize;
    if !(8..=MAX_IMAGE).contains(&size) { return Err(invalid("size")); }
    let mut image = vec![0; size];
    stdin.read_exact(&mut image)?;
    run(&image, stdin, io::stdout().lock())
}
