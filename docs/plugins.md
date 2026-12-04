# Plugins

A plugin adds one column to the detailed view of the panes. It is a WebAssembly component: for a file it gets the name,
the size and, if it asks for them, the first bytes, and it answers with a short text. This page is for people who write
plugins, and ends with why plugins run inside the app.

Plugins are off until you turn them on in **Settings > Plugins**, and a plugin file you did not choose is never run.

## What a plugin sees, and what it cannot do

For each file a plugin is asked about, it gets:

- the file's **name** only (never the folder it is in),
- the file's **full size** in bytes,
- the **head**: the first bytes of the file, as many as the plugin declared in `head-bytes` (at most 64 MiB; 0 means only
  the name and size). A file shorter than that gives a shorter head.

That is all. A plugin has **no imports**: there is no WASI and no function of the app, so it has no files, no network,
no clock and no randomness. A component that imports anything is refused ("the plugin asks for access the app does not
give"). A call cannot keep anything for the next one: every call runs in a fresh instance.

Only **local regular files** get values. Folders, archive entries, remote files (SFTP, FTP, paired devices), cloud
placeholders and links get an empty cell, and a file that cannot be read gets one too.

## The interface

The interface is this WIT, `wit/column.wit` in the `pairpane_plugins` crate:

```wit
package pairpane:plugin@0.1.0;

world column {
  enum sort-kind { none, number, text }
  record info { id: string, name: string, version: string, label: string, width: u16, head-bytes: u32, sort: sort-kind }
  variant sort-key { number(f64), text(string) }
  record cell { text: string, sort: option<sort-key> }
  export describe: func() -> info;
  export value: func(name: string, size: u64, head: list<u8>) -> option<cell>;
}
```

- `describe` says who the plugin is. It runs once for each version of the file while the app runs.
- `value` gives the cell for one file, or `none` when the plugin has nothing to show for it.
- `sort` in `info` says how the column sorts: `none` (it cannot), `number` or `text`. A cell's `sort` key must be of
  that kind. A key of the wrong kind, a number that is not finite, or a sort text over 256 bytes is dropped, not an
  error. A cell with no key sorts last.
- **Versioning.** The package is `pairpane:plugin@0.1.0`. A change that an existing plugin could not live with gets a
  new version number, and the app then refuses a plugin built for another one ("this file is not a Pairpane plugin")
  rather than guess. While the major number is 0, a change of the minor number counts as such a change.

### Rules for what a plugin says

| Field | Rule |
| --- | --- |
| `id` | `^[a-z0-9][a-z0-9-]{0,31}$`. It is the plugin's identity: two plugins with the same id cannot both be turned on. |
| `name` | 1 to 64 characters, not blank. |
| `version` | Up to 32 characters; may be empty. |
| `label` | The column header: 1 to 24 characters, not blank. |
| `width` | Pixels. Values outside 40 to 320 are clamped to that range. |
| `head-bytes` | At most 64 MiB (67 108 864). |
| `text` (cell) | At most 256 bytes. A longer one is refused, not cut. |

In every text a plugin gives, control characters (C0, DEL and C1), invisible characters (the soft hyphen, zero-width
characters, U+061C, U+180E, U+2060 to U+2064, U+FEFF and the tag characters), the line and paragraph separators and the
Unicode direction overrides (U+2028 to U+202E and U+2066 to U+206F) become U+FFFD. The length rule is applied after that. A `describe` that breaks a
rule gives "the plugin describes itself in a way the app cannot use".

## Limits

| What | Limit |
| --- | --- |
| Plugin file | 16 MiB, checked before the file is compiled |
| Plugins in the folder | 32 listed (and at most 32 turned on) |
| Head | the declared `head-bytes`, at most 64 MiB |
| Memory of a call | min(head + 32 MiB, 96 MiB), counting the plugin's own start |
| Instances, memories, tables | at most 8, 4 and 8 per call |
| Table elements | at most 10 000 per table |
| Time | 500 ms for `value`, 1 s for `describe` |
| WebAssembly stack | 256 KiB |
| Data handed back to the app | 4 MiB per call (a string over that makes the call fail) |
| Cell text and sort text | 256 bytes each |

A batch of files for one plugin is at most 64 names, and the app stops a batch before the next file once it has used
2 s or read 64 MiB (the first file always runs). Two plugin calls run at the same time at most.

## What the user sees when it goes wrong

A failure is shown with one of these fixed texts. Nothing the plugin or the engine says, and no path, is passed on.

| Text | When |
| --- | --- |
| the plugin file is too big | The file is over 16 MiB. It is not compiled. |
| this file is not a Pairpane plugin | Not a WebAssembly component (garbage, text, a plain core module) or not the `column` world. |
| the plugin asks for access the app does not give | The component has imports. |
| the plugin describes itself in a way the app cannot use | `describe` broke a rule above. |
| the plugin took too long | Over 500 ms for a value, over 1 s for `describe`. |
| the plugin used too much memory | Over the memory budget and then trapped. A refused `memory.grow` returns -1 to the plugin; a plugin that copes with that and returns gets its value shown. |
| the plugin's value is too long | The cell text is over 256 bytes (after control characters were replaced). |
| the plugin failed | A trap, a stack overflow, a string over 4 MiB, more instances or tables than allowed, or a plugin that could not be set up. |
| the plugin was stopped | The app was closing and ended the call. Not shown as a problem of the plugin. |
| changed since you enabled it | The file's hash is not the one that was turned on (see below). |
| two plugins have the id X; remove one | Two files describe themselves with the same id; neither can be turned on until one is removed. |
| Plugins are not available on this system | The engine could not start here (see the last section). |

## Installing and turning on

Plugins live in the `plugins` folder inside Pairpane's configuration folder, the one `settings.json` is in:

- Linux: `~/.config/com.mspiechowicz.pairpane/plugins/`
- macOS: `~/Library/Application Support/com.mspiechowicz.pairpane/plugins/`
- Windows: `%APPDATA%\com.mspiechowicz.pairpane\plugins\`

Put a `.wasm` file there, or use **Settings > Plugins > Add plugin…**, which asks for a file, checks that it loads, and
copies it in as `<id>.wasm` (an id that is installed with other contents is refused: remove the installed one first).
**Open plugins folder** opens the folder in your file manager. Only regular files are looked at; a link, folder or file
that is not a regular one in it is left out, but the folder itself may be a link.

Each plugin is listed with its name, version, file, column label, whether it reads the first N bytes of each file or
only the name and size, a short hash (the whole one in the tooltip) and any problem. A plugin is **off** until you tick
it; the column `plugin:<id>` then appears in the detailed layout and fills for the rows in view and near it, and it
sorts if the plugin said it can.

What is turned on is the plugin's id and the SHA-256 of its file, kept in `state.json` with the rest of the session. If
the file changes (a new version, or a replaced file), its hash no longer matches: it is shown off with "changed since
you enabled it", and it does not run until you tick it again. Describing a plugin that is off (to show its name) is the
one thing that runs without your tick, once for each version of the file while the app runs, in the same sandbox.

## An example plugin (Rust)

This plugin shows the number of lines of the first 64 KiB of a text file. It is an example, **not built by CI**; check
the `wit-bindgen` version against the current release.

`Cargo.toml`:

```toml
[package]
name = "line-count"
version = "0.1.0"
edition = "2024"

[lib]
crate-type = ["cdylib"]

[dependencies]
wit-bindgen = "0.46" # an example version: use the current one
```

`wit/column.wit` is the WIT above. `src/lib.rs`:

```rust
wit_bindgen::generate!({ path: "wit/column.wit", world: "column" });

struct LineCount;

impl Guest for LineCount {
    fn describe() -> Info {
        Info {
            id: "line-count".into(),
            name: "Line count".into(),
            version: "0.1.0".into(),
            label: "Lines".into(),
            width: 80,
            head_bytes: 64 * 1024,
            sort: SortKind::Number,
        }
    }

    fn value(_name: String, _size: u64, head: Vec<u8>) -> Option<Cell> {
        // Only a file that looks like text.
        if head.is_empty() || head.contains(&0) {
            return None;
        }
        let lines = head.iter().filter(|&&b| b == b'\n').count();
        Some(Cell { text: lines.to_string(), sort: Some(SortKey::Number(lines as f64)) })
    }
}

export!(LineCount);
```

Build it for `wasm32-unknown-unknown` and make a component of the module with `wasm-tools`:

```sh
rustup target add wasm32-unknown-unknown
cargo build --release --target wasm32-unknown-unknown
wasm-tools component new target/wasm32-unknown-unknown/release/line_count.wasm -o line-count.wasm
```

Do **not** build for `wasm32-wasip2`: that target adds WASI imports to the component, and a component with imports is
refused. Then copy `line-count.wasm` into the plugins folder (or use **Add plugin…**) and tick it.

## Why plugins run in the app's process

Pairpane's rule is that decoding untrusted data runs out of process, in a confined helper (thumbnails, for one). Plugins
are the exception, and the one the header of `crates/pairpane_core/src/view/columns/mod.rs` points to: they run in the
app, on Wasmtime (compiled to native code with Cranelift, in process, with signal-based traps off).

The trust boundary is the WebAssembly sandbox and what surrounds it:

- A plugin has no imports at all, so there is nothing for it to call out to.
- Memory, time, tables, stack and output are all limited (see the limits above), and the text of every failure is fixed.
- What a plugin returns is checked before it is shown, and a call is stopped by a clock that is also watched for
  shutdown, so quitting stops a running plugin within about 10 ms.
- Code runs only for plugins you turned on, plus one `describe` for each version of a file in the folder when the folder
  is listed (opening **Settings > Plugins** lists it). With no plugin on, nothing plugin-related starts with the app: no
  scan, no compile, no timer thread.
- A plugin file is compiled in the app each time; compiled code is never kept on disk or loaded from disk.

Plugins would move to a helper process if a class of escapes from the Wasmtime sandbox turned up that limits cannot
cover, or if plugins needed WASI (files, network), which would need a much wider boundary than this one.

Two platform notes:

- **macOS signing (issue #5).** Native code made at run time needs the hardened runtime to allow it. Wasmtime makes its
  code executable with `mprotect` and does not use `MAP_JIT`, so `com.apple.security.cs.allow-jit` alone is not enough:
  a signed build needs `com.apple.security.cs.allow-unsigned-executable-memory` (to be confirmed on a signed build).
- **Systems that forbid run-time code**, such as SELinux with `deny_execmem`, make the engine fail to start (the app
  compiles a tiny probe the first time plugins are needed). Settings then says "Plugins are not available on this
  system", and everything else works as before.

Two trade-offs of this set-up are known:

- Traps are found by explicit bounds checks rather than signal handlers, so the app's own signal handling is left alone.
  In this mode Wasmtime turns off Cranelift's Spectre hardening of memory and table bounds checks. A plugin has no clock,
  no threads and no shared memory to time a speculative read with, and its only output is a short cell text shown on
  this computer, so this is accepted.
- Compiling a plugin file has no time limit and cannot be stopped. It runs on background threads: a listing compiles one
  file at a time, and turning a plugin on or adding one may compile at the same time as a listing (at most three at
  once). Only the plugins that are turned on keep their compiled code; the others keep only their description. `describe`
  and `value` calls are stopped by their time limits and when the app quits.
