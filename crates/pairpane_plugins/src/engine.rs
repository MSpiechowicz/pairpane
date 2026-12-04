//! The Wasmtime engine and the two things made from it: [`Host`], which loads plugin files, and [`Plugin`], one loaded
//! plugin that answers for files.

use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use wasmtime::component::{Component, Linker};
use wasmtime::{Config, Engine, Module, Strategy};

use crate::bindings::ColumnPre;
use crate::error::{LoadError, RunError, Unavailable};
use crate::run::{CallState, invoke};
use crate::ticker::Ticker;
use crate::types::{Cell, Info, Limits, MAX_PLUGIN_BYTES};
use crate::validate;

/// The deepest the plugin's own WebAssembly stack may get; deeper recursion traps. Small, so a runaway recursion ends
/// quickly and fits any thread the app runs plugins on.
const MAX_WASM_STACK: usize = 256 * 1024;

/// Virtual address space set aside for each linear memory, more than the largest budget (96 MiB), so a memory never has
/// to move while it grows.
const MEMORY_RESERVATION: u64 = 128 * 1024 * 1024;

/// The smallest WebAssembly module that has code: one empty function. Compiling it makes Wasmtime map executable memory,
/// which is what some systems forbid (SELinux `deny_execmem`, a macOS process without the JIT entitlement). Made by hand so
/// the probe needs no text-format parser at run time:
/// the header, a type section (`() -> ()`), a function section (one function of that type) and a code section (one body
/// with no locals that only ends).
const PROBE: &[u8] = &[
    0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00, // magic and version
    0x01, 0x04, 0x01, 0x60, 0x00, 0x00, // type section: one function type
    0x03, 0x02, 0x01, 0x00, // function section: one function of type 0
    0x0a, 0x04, 0x01, 0x02, 0x00, 0x0b, // code section: one body, no locals, `end`
];

/// What the engine and the epoch thread of one [`Host`] are, shared by it and every [`Plugin`] it loaded.
pub(crate) struct Shared {
    engine: Engine,
    pub(crate) ticker: Ticker,
}

impl Shared {
    pub(crate) fn engine(&self) -> &Engine {
        &self.engine
    }
}

/// Loads plugins. Creating one is cheap and starts no thread; the epoch thread starts with the first call of a plugin.
#[derive(Clone)]
pub struct Host {
    shared: Arc<Shared>,
}

impl Host {
    /// Starts the engine. Fails with [`Unavailable`] when Wasmtime refuses its settings or this platform, or when it
    /// cannot make code it can run (see [`PROBE`]); the app then shows that plugins are not available.
    ///
    /// `Engine::new` never touches executable memory, so on a system that forbids it the failure only shows when
    /// something is compiled: a tiny module is compiled here, once, so that a plugin file is never blamed for it
    /// (`NotAPlugin`). Nothing runs this until the first thing that needs the engine does.
    pub fn new() -> Result<Self, Unavailable> {
        let mut config = Config::new();
        config
            .strategy(Strategy::Cranelift)
            .epoch_interruption(true)
            .wasm_component_model(true)
            .max_wasm_stack(MAX_WASM_STACK)
            .wasm_backtrace_max_frames(None)
            .consume_fuel(false)
            .wasm_memory64(false)
            .wasm_gc(false)
            // No signal handlers: the app shares its process with a web view that has its own, and a plugin's faults are
            // caught by explicit checks in the generated code instead.
            .signals_based_traps(false)
            .memory_reservation(MEMORY_RESERVATION)
            .memory_guard_size(0);

        let engine = Engine::new(&config).map_err(|_| Unavailable)?;
        Module::new(&engine, PROBE).map_err(|_| Unavailable)?;

        Ok(Self {
            shared: Arc::new(Shared {
                ticker: Ticker::new(engine.clone()),
                engine,
            }),
        })
    }

    /// Compiles a plugin file and asks it to describe itself.
    ///
    /// The file is refused when it is over 16 MiB (before compiling), is not a component of the `pairpane:plugin/column`
    /// world, imports anything, or describes itself badly. Compiling has no time limit of its own, so call this from a
    /// thread that may block.
    pub fn load(&self, bytes: &[u8], limits: &Limits) -> Result<Plugin, LoadError> {
        self.load_until(bytes, limits, &Arc::new(AtomicBool::new(false)))
    }

    /// [`Host::load`] where `cancel` also stops the `describe` call (within about 10 ms of it being set; it ends as
    /// `LoadError::Failed`). Compiling itself cannot be stopped: Wasmtime has no way to interrupt it, so a cancel that
    /// comes while a file compiles is noticed only when the compile ends.
    pub fn load_until(&self, bytes: &[u8], limits: &Limits, cancel: &Arc<AtomicBool>) -> Result<Plugin, LoadError> {
        if bytes.len() > MAX_PLUGIN_BYTES {
            return Err(LoadError::TooBig);
        }

        let engine = self.shared.engine();
        let component = Component::new(engine, bytes).map_err(|_| LoadError::NotAPlugin)?;

        if component.component_type().imports(engine).len() > 0 {
            return Err(LoadError::HasImports);
        }

        let linker = Linker::<CallState>::new(engine);
        let instance = linker.instantiate_pre(&component).map_err(|_| LoadError::Failed)?;
        let pre = ColumnPre::new(instance).map_err(|_| LoadError::NotAPlugin)?;

        let raw = invoke(
            &self.shared,
            &pre,
            limits.describe_time,
            limits.work_memory,
            cancel,
            |column, store| column.call_describe(store),
        )?;

        Ok(Plugin {
            shared: Arc::clone(&self.shared),
            pre,
            info: validate::info(raw)?,
            limits: *limits,
        })
    }
}

/// One loaded plugin. It is `Send + Sync`: calls may come from any thread, and each call has a store of its own.
#[derive(Clone)]
pub struct Plugin {
    shared: Arc<Shared>,
    pre: ColumnPre<CallState>,
    info: Info,
    limits: Limits,
}

impl Plugin {
    /// What the plugin said about itself when it was loaded.
    pub fn info(&self) -> &Info {
        &self.info
    }

    /// The value for one file, or `None` when the plugin has nothing to show for it.
    ///
    /// `name` is the file name only (never a folder path), `size` the full size of the file and `head` the start of it.
    /// The plugin never sees more than the `head_bytes` it declared, so a longer `head` is cut to that. `cancel` is
    /// checked about every 10 ms while the plugin runs; once it is set the call ends with `RunError::Cancelled`. It is an
    /// `Arc` because Wasmtime's callback outlives this borrow.
    pub fn value(
        &self,
        name: &str,
        size: u64,
        head: &[u8],
        cancel: &Arc<AtomicBool>,
    ) -> Result<Option<Cell>, RunError> {
        let declared = usize::try_from(self.info.head_bytes).unwrap_or(usize::MAX);
        let head = &head[..head.len().min(declared)];
        let memory = head
            .len()
            .saturating_add(self.limits.work_memory)
            .min(self.limits.max_memory);

        let raw = invoke(
            &self.shared,
            &self.pre,
            self.limits.value_time,
            memory,
            cancel,
            |column, store| column.call_value(store, name, size, head),
        )?;

        raw.map(|cell| validate::cell(cell, self.info.sort, &self.limits))
            .transpose()
    }
}
