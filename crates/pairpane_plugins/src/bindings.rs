//! The typed view of `wit/column.wit`: the types a plugin describes itself and answers with, and the calls into it.
//!
//! The world has no imports, so the generated code never reaches the host: there is nothing a plugin can call. Everything
//! here is crate-private; `validate` turns these raw types into the public, checked ones.

wasmtime::component::bindgen!({
    path: "wit/column.wit",
    world: "column",
});
