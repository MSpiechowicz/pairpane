//! The typed views of the two worlds of `wit/plugin.wit`: the types a plugin describes itself and answers with, and the
//! calls into it. Each world gets a module of its own, because both name a `describe` and an `info` of their own.
//!
//! Neither world has imports, so the generated code never reaches the host: there is nothing a plugin can call. Everything
//! here is crate-private; `validate` turns these raw types into the public, checked ones.

/// The `column` world: one content column, with a short text for each file.
pub(crate) mod column {
    wasmtime::component::bindgen!({
        path: "wit/plugin.wit",
        world: "column",
    });
}

/// The `viewer` world: a view of a whole file, as text or as a picture.
pub(crate) mod viewer {
    wasmtime::component::bindgen!({
        path: "wit/plugin.wit",
        world: "viewer",
    });
}
