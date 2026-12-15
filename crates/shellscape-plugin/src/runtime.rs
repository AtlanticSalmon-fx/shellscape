//! The wasmtime side: one engine, modules compiled on first use, a fresh
//! sandboxed instance per call.

use std::collections::HashMap;
use std::path::Path;

use wasmtime::{Caller, Config, Engine, Linker, Module, Store, StoreLimits, StoreLimitsBuilder};

/// Instructions (roughly) a single call may run: well under a second.
const FUEL: u64 = 500_000_000;
/// Largest linear memory an instance may grow to.
const MAX_MEMORY: usize = 64 << 20;
/// Largest result a plugin may hand back.
const MAX_OUTPUT: usize = 16 << 20;
/// Largest module file we compile.
const MAX_MODULE: u64 = 32 << 20;

struct State {
    limits: StoreLimits,
    plugin: String,
}

pub(crate) struct Runtime {
    engine: Engine,
    modules: HashMap<String, Module>,
}

impl Runtime {
    pub(crate) fn new() -> Self {
        let mut config = Config::new();
        config.consume_fuel(true);
        let engine = Engine::new(&config).expect("wasmtime engine");
        log::info!("plugin runtime started");
        Runtime {
            engine,
            modules: HashMap::new(),
        }
    }

    pub(crate) fn compiled(&self) -> usize {
        self.modules.len()
    }

    fn module(&mut self, id: &str, path: &Path) -> Result<Module, String> {
        if let Some(m) = self.modules.get(id) {
            return Ok(m.clone());
        }
        let size = std::fs::metadata(path)
            .map_err(|e| format!("{}: {e}", path.display()))?
            .len();
        if size > MAX_MODULE {
            return Err(format!(
                "{}: module too large ({size} bytes)",
                path.display()
            ));
        }
        let bytes = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let started = std::time::Instant::now();
        let module = Module::new(&self.engine, &bytes).map_err(|e| format!("compile: {e:#}"))?;
        log::info!("plugin {id}: compiled in {:?}", started.elapsed());
        self.modules.insert(id.to_owned(), module.clone());
        Ok(module)
    }

    /// Run `export(ptr, len) -> i64` with `input` copied into the module's
    /// memory. The result packs `ptr << 32 | len`; `0` means "nothing".
    pub(crate) fn call(
        &mut self,
        id: &str,
        path: &Path,
        export: &str,
        input: &[u8],
    ) -> Result<Vec<u8>, String> {
        let module = self.module(id, path)?;
        let mut store = Store::new(
            &self.engine,
            State {
                limits: StoreLimitsBuilder::new()
                    .memory_size(MAX_MEMORY)
                    .instances(1)
                    .tables(4)
                    .memories(1)
                    .build(),
                plugin: id.to_owned(),
            },
        );
        store.limiter(|s| &mut s.limits);
        store.set_fuel(FUEL).map_err(|e| format!("{e:#}"))?;

        let mut linker: Linker<State> = Linker::new(&self.engine);
        linker
            .func_wrap(
                "shellscape",
                "log",
                |mut caller: Caller<'_, State>, ptr: i32, len: i32| {
                    let Some(mem) = caller.get_export("memory").and_then(|e| e.into_memory())
                    else {
                        return;
                    };
                    let data = mem.data(&caller);
                    let (start, len) = (ptr as u32 as usize, (len as u32 as usize).min(4096));
                    if let Some(bytes) = data.get(start..start.saturating_add(len)) {
                        let text = String::from_utf8_lossy(bytes).into_owned();
                        log::info!("plugin {}: {text}", caller.data().plugin);
                    }
                },
            )
            .map_err(|e| format!("{e:#}"))?;

        let instance = linker
            .instantiate(&mut store, &module)
            .map_err(|e| format!("instantiate: {e:#}"))?;
        let memory = instance
            .get_memory(&mut store, "memory")
            .ok_or("module exports no memory")?;
        let alloc = instance
            .get_typed_func::<i32, i32>(&mut store, "ss_alloc")
            .map_err(|_| "module exports no ss_alloc(i32) -> i32".to_string())?;
        let func = instance
            .get_typed_func::<(i32, i32), i64>(&mut store, export)
            .map_err(|_| format!("module exports no {export}(i32, i32) -> i64"))?;

        let len = i32::try_from(input.len()).map_err(|_| "input too large")?;
        let ptr = alloc
            .call(&mut store, len)
            .map_err(|e| trap(&store, "ss_alloc", e))?;
        memory
            .write(&mut store, ptr as u32 as usize, input)
            .map_err(|_| "ss_alloc returned memory out of bounds".to_string())?;
        let packed = func
            .call(&mut store, (ptr, len))
            .map_err(|e| trap(&store, export, e))?;
        if packed == 0 {
            return Ok(Vec::new());
        }
        let (out_ptr, out_len) = (
            (packed as u64 >> 32) as usize,
            (packed as u64 as u32) as usize,
        );
        if out_len > MAX_OUTPUT {
            return Err(format!(
                "{export} returned {out_len} bytes, more than allowed"
            ));
        }
        memory
            .data(&store)
            .get(out_ptr..out_ptr.saturating_add(out_len))
            .map(<[u8]>::to_vec)
            .ok_or_else(|| format!("{export} returned memory out of bounds"))
    }
}

fn trap(store: &Store<State>, export: &str, e: wasmtime::Error) -> String {
    if store.get_fuel().is_ok_and(|f| f == 0) {
        format!("{export} ran too long and was stopped")
    } else {
        format!("{export} failed: {e:#}")
    }
}
