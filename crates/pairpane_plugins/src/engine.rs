//! The Wasmtime engine and the two things made from it: [`Host`], which loads plugin files, and [`Plugin`], one loaded
//! plugin (a content column, a viewer or an archive reader) that answers for files.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use wasmtime::component::{Component, InstancePre, Linker};
use wasmtime::{Config, Engine, Module, Strategy};

use crate::bindings::archive::ArchivePre;
use crate::bindings::column::ColumnPre;
use crate::bindings::viewer::ViewerPre;
use crate::error::{LoadError, RunError, Unavailable};
use crate::run::{Call, CallState, HOSTCALL_FUEL, VIEW_HOSTCALL_FUEL, invoke};
use crate::ticker::Ticker;
use crate::types::{Cell, Info, Kind, Limits, MAX_PLUGIN_BYTES, View};
use crate::validate;

/// The deepest the plugin's own WebAssembly stack may get; deeper recursion traps. Small, so a runaway recursion ends
/// quickly and fits any thread the app runs plugins on.
const MAX_WASM_STACK: usize = 256 * 1024;

/// Virtual address space set aside for each linear memory, more than the largest budget (192 MiB, a viewer's), so a memory
/// never has to move while it grows. Only address space: nothing is committed until a plugin uses it.
const MEMORY_RESERVATION: u64 = 256 * 1024 * 1024;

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
    /// Raised by [`Host::stop`]: every call that runs on this engine ends (the epoch clock notices it).
    stop: Arc<AtomicBool>,
}

impl Shared {
    pub(crate) fn engine(&self) -> &Engine {
        &self.engine
    }

    pub(crate) fn stop(&self) -> &Arc<AtomicBool> {
        &self.stop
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
                stop: Arc::default(),
            }),
        })
    }

    /// Stops every call of every plugin of this host, for good: a call that runs ends as `RunError::Cancelled` (or
    /// `LoadError::Failed` for a `describe`) within about 10 ms, as if its own `cancel` was raised. For the app that is
    /// exiting; there is no way back.
    pub fn stop(&self) {
        self.shared.stop.store(true, Ordering::Relaxed);
    }

    /// Compiles a plugin file and asks it to describe itself.
    ///
    /// The file is refused when it is over 16 MiB (before compiling), is not a component of the `pairpane:plugin/column`,
    /// `pairpane:plugin/viewer` or `pairpane:plugin/archive` world, imports anything, or describes itself badly.
    /// Compiling has no time limit of its own, so call this from a thread that may block.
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
        let pre = Pre::of(instance)?;
        let info = pre.describe(&self.shared, limits, cancel)?;

        Ok(Plugin {
            shared: Arc::clone(&self.shared),
            pre,
            info,
            limits: *limits,
        })
    }
}

/// A compiled plugin, ready to be instantiated, of whichever world it turned out to be.
#[derive(Clone)]
pub(crate) enum Pre {
    Column(ColumnPre<CallState>),
    Viewer(ViewerPre<CallState>),
    Archive(ArchivePre<CallState>),
}

impl Pre {
    /// Finds the world of a compiled component: a column, else a viewer, else an archive reader. Wasmtime checks the
    /// exports of a world when making its `Pre`, so a component of another world is an error there, never a panic.
    fn of(instance: InstancePre<CallState>) -> Result<Self, LoadError> {
        if let Ok(pre) = ColumnPre::new(instance.clone()) {
            return Ok(Self::Column(pre));
        }

        if let Ok(pre) = ViewerPre::new(instance.clone()) {
            return Ok(Self::Viewer(pre));
        }

        ArchivePre::new(instance)
            .map(Self::Archive)
            .map_err(|_| LoadError::NotAPlugin)
    }

    /// Calls `describe` under the describe limits and checks the answer.
    fn describe(&self, shared: &Shared, limits: &Limits, cancel: &Arc<AtomicBool>) -> Result<Info, LoadError> {
        let call = Call {
            time: limits.describe_time,
            memory: limits.work_memory,
            fuel: HOSTCALL_FUEL,
        };

        match self {
            Self::Column(pre) => {
                let raw = invoke(shared, &call, cancel, |store| {
                    pre.instantiate(&mut *store)?.call_describe(store)
                })?;
                validate::info(raw)
            }
            Self::Viewer(pre) => {
                let raw = invoke(shared, &call, cancel, |store| {
                    pre.instantiate(&mut *store)?.call_describe(store)
                })?;
                validate::viewer_info(raw)
            }
            Self::Archive(pre) => {
                let raw = invoke(shared, &call, cancel, |store| {
                    pre.instantiate(&mut *store)?.call_describe(store)
                })?;
                validate::archive_info(raw)
            }
        }
    }
}

/// One loaded plugin. It is `Send + Sync`: calls may come from any thread, and each call has a store of its own.
#[derive(Clone)]
pub struct Plugin {
    pub(crate) shared: Arc<Shared>,
    pub(crate) pre: Pre,
    info: Info,
    pub(crate) limits: Limits,
}

impl Plugin {
    /// What the plugin said about itself when it was loaded.
    pub fn info(&self) -> &Info {
        &self.info
    }

    /// The value for one file, or `None` when the plugin has nothing to show for it. A viewer or an archive reader has no values: for
    /// one this is `RunError::Failed`.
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
        let (Pre::Column(pre), Kind::Column { head_bytes, sort, .. }) = (&self.pre, &self.info.kind) else {
            return Err(RunError::Failed);
        };

        let declared = usize::try_from(*head_bytes).unwrap_or(usize::MAX);
        let head = &head[..head.len().min(declared)];
        let call = Call {
            time: self.limits.value_time,
            memory: head
                .len()
                .saturating_add(self.limits.work_memory)
                .min(self.limits.max_memory),
            fuel: HOSTCALL_FUEL,
        };

        let raw = invoke(&self.shared, &call, cancel, |store| {
            pre.instantiate(&mut *store)?.call_value(store, name, size, head)
        })?;

        raw.map(|cell| validate::cell(cell, *sort, &self.limits)).transpose()
    }

    /// What a viewer shows for one whole file, or `None` when it has nothing to show for it. A column or an archive reader cannot show a
    /// file: for one this is `RunError::Failed`.
    ///
    /// `name` is the file name only (never a folder path) and `data` the whole file. A file over `Limits::max_view_input`
    /// is refused with `RunError::InputTooBig` without running the plugin. The call gets the input plus
    /// `Limits::view_memory` of memory (at most `Limits::max_view_memory`), `Limits::view_time` to finish, and may hand
    /// the host at most 65 MiB. The answer is checked: a text or a picture over its limit is `OutputTooBig`, a picture
    /// whose pixels do not match its size is `BadPicture`. `cancel` is checked about every 10 ms while the plugin runs;
    /// once it is set the call ends with `RunError::Cancelled`. It is an `Arc` because Wasmtime's callback outlives this
    /// borrow.
    pub fn view(&self, name: &str, data: &[u8], cancel: &Arc<AtomicBool>) -> Result<Option<View>, RunError> {
        let Pre::Viewer(pre) = &self.pre else {
            return Err(RunError::Failed);
        };

        if data.len() > self.limits.max_view_input {
            return Err(RunError::InputTooBig);
        }

        let call = Call {
            time: self.limits.view_time,
            memory: data
                .len()
                .saturating_add(self.limits.view_memory)
                .min(self.limits.max_view_memory),
            fuel: VIEW_HOSTCALL_FUEL,
        };

        let raw = invoke(&self.shared, &call, cancel, |store| {
            pre.instantiate(&mut *store)?.call_view(store, name, data)
        })?;

        raw.map(|output| validate::view(output, &self.limits)).transpose()
    }
}
