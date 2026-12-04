# Plugins

A plugin adds one column to the detailed view of the panes, or one view to the file viewer. It is a WebAssembly
component. A **column** plugin gets, for a file, the name, the size and, if it asks for them, the first bytes, and it
answers with a short text. A **viewer** plugin gets the name and the whole file, and answers with a text or a picture.
This page is for people who write plugins, and ends with why plugins run inside the app.

Plugins are off until you turn them on in **Settings > Plugins**, and a plugin file you did not choose is never run.

## What a column plugin sees, and what it cannot do

For each file a plugin is asked about, it gets:

- the file's **name** only (never the folder it is in),
- the file's **full size** in bytes,
- the **head**: the first bytes of the file, as many as the plugin declared in `head-bytes` (at most 64 MiB; 0 means only
  the name and size). A file shorter than that gives a shorter head.

That is all. A plugin (of either kind) has **no imports**: there is no WASI and no function of the app, so it has no files, no network,
no clock and no randomness. A component that imports anything is refused ("the plugin asks for access the app does not
give"). A call cannot keep anything for the next one: every call runs in a fresh instance.

Only **local regular files** get values. Folders, archive entries, remote files (SFTP, FTP, paired devices), cloud
placeholders and links get an empty cell, and a file that cannot be read gets one too.

## The interface

The interface is this WIT, `wit/plugin.wit` in the `pairpane_plugins` crate. It has two worlds, one for each kind of
plugin. A plugin is built for exactly one of them:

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

world viewer {
  record viewer-info { id: string, name: string, version: string, label: string, extensions: list<string> }
  record image { width: u32, height: u32, rgba: list<u8> }
  variant output { text(string), image(image) }
  export describe: func() -> viewer-info;
  export view: func(name: string, data: list<u8>) -> option<output>;
}
```

- `describe` says who the plugin is. It runs once for each version of the file while the app runs.
- `value` (column) gives the cell for one file, or `none` when the plugin has nothing to show for it.
- `view` (viewer) gives a text or a picture for one file, or `none` when the plugin has nothing to show for it. There
  is no error text in the interface: a plugin that cannot show a file says `none`.
- `sort` in the column's `info` says how the column sorts: `none` (it cannot), `number` or `text`. A cell's `sort` key must be of
  that kind. A key of the wrong kind, a number that is not finite, or a sort text over 256 bytes is dropped, not an
  error. A cell with no key sorts last.
- **Versioning.** The package is `pairpane:plugin@0.1.0`. A change that an existing plugin could not live with gets a
  new version number, and the app then refuses a plugin built for another one ("this file is not a Pairpane plugin")
  rather than guess. A component that is neither the `column` nor the `viewer` world is refused the same way. While the major number is 0, a change of the minor number counts as such a change.

### Rules for what a plugin says

| Field | Rule |
| --- | --- |
| `id` | `^[a-z0-9][a-z0-9-]{0,31}$`. It is the plugin's identity: two plugins with the same id cannot both be turned on. |
| `name` | 1 to 64 characters, not blank. |
| `version` | Up to 32 characters; may be empty. |
| `label` | The column header, or the name of the view button: 1 to 24 characters, not blank. |
| `width` | Pixels. Values outside 40 to 320 are clamped to that range. |
| `head-bytes` | At most 64 MiB (67 108 864). |
| `text` (cell) | At most 256 bytes. A longer one is refused, not cut. |
| `extensions` (viewer) | 1 to 16 entries, none twice. Each is 1 to 16 characters of `a-z` and `0-9`, with `.`, `-` or `_` allowed inside (not first or last). No dot at the start and no capitals. |

In every text a plugin gives, control characters (C0, DEL and C1), invisible characters (the soft hyphen, zero-width
characters, U+061C, U+180E, U+2060 to U+2064, U+FEFF and the tag characters), the line and paragraph separators and the
Unicode direction overrides (U+2028 to U+202E and U+2066 to U+206F) become U+FFFD. The length rule is applied after that.
This is for names, labels, versions and cell texts. The text a viewer returns is not cleaned (see below). A `describe`
that breaks a rule gives "the plugin describes itself in a way the app cannot use".

## Viewer plugins

A viewer plugin adds a view of a file to the file viewer (F3 and Quick View), in the toolbar, named by its `label`.

**Input.** `view` gets the file's **name** (never the folder) and the **whole file**, at most 64 MiB. A file over
64 MiB is not offered to a plugin. It works for everything the viewer can open: local files, archive entries and remote
files (SFTP, FTP, paired devices). The plugin sees only the bytes, as for a column: no imports, no files, no clock.

**Output.** A viewer returns `none` (nothing to show), a text, or a picture:

- A **text** is at most 8 MiB (8 388 608 bytes). It is shown as the content of a file is: it is **not cleaned** (no
  U+FFFD replacement) and its line breaks are kept; only its length is checked. It scrolls and wraps like other text.
- A **picture** has `width` and `height` of 1 to 16 384 each, at most 16 777 216 pixels in all (a 4096 by 4096 picture),
  and `rgba` has exactly `width * height * 4` bytes: red, green, blue, alpha, row by row from the top left. The picture
  is drawn on a canvas.

A text or a picture that breaks a rule is refused, never cut or adjusted:

| What the plugin returned | Text shown |
| --- | --- |
| a text over 8 MiB | the plugin's view is too big |
| a side over 16 384, or over 16 777 216 pixels | the plugin's view is too big |
| a side of 0, or `rgba` of the wrong length | the plugin's picture is not usable |
| a file over 64 MiB (the plugin does not run) | the file is too big for the plugin |
| `none` | the plugin has nothing to show for this file |

**Extensions.** The plugin lists the file name endings it shows in `extensions`, without the dot, such as `ppm` or
`tar.gz`. A file name matches when its lowercase form ends with a dot and one of the extensions, and something comes
before that dot. So `A.PPM` matches `ppm`, `x.tar.gz` matches both `tar.gz` and `gz`, and a hidden file `.ppm` does not
match `ppm`. Only the end of the name counts.

**Choosing.** When more than one enabled viewer matches a file, the one with the **longest matching extension** wins,
and a tie goes to the lowest id. Only that plugin gets a button; the others are not offered for that file.

**Default.** A plugin view opens by default **only where the app would otherwise show hex** (a file it takes for binary).
Files with a built-in view (text, images, archives and so on) keep it, and the plugin button is there to switch to the
plugin's view. When the plugin's view is the default and the plugin fails or has nothing to show, the viewer falls back
to hex. If you pick the plugin view yourself, a failure shows its text from the table above or from the error table
below.

**Quick View.** Quick View works for local files only. It opens the plugin view where it would show hex, in the same way.

**One at a time.** The app runs one viewer call at a time. A second one waits and asks again a few times, for about 8 s
in all; if the first still runs by then, the file opens as hex (the plugin's own view then says why). Closing the viewer, moving Quick View to another file or quitting the app stops a running view within about
10 ms (plus the read of the file, which is in pieces of 4 MiB).

Nothing in the plugin's output can be searched, shown as hex or read in another encoding: it is the plugin's view of the
file, and the file itself is still one button away.

## Limits

| What | Column | Viewer |
| --- | --- | --- |
| Plugin file | 16 MiB, checked before the file is compiled | same |
| Plugins in the folder | 32 listed (and at most 32 turned on) | same |
| Input | the declared `head-bytes`, at most 64 MiB | the whole file, at most 64 MiB |
| Memory of a call | min(head + 32 MiB, 96 MiB), counting the plugin's own start | min(file + 96 MiB, 192 MiB), counting the plugin's own start; with files of at most 64 MiB that is at most 160 MiB |
| Instances, memories, tables | at most 8, 4 and 8 per call | same |
| Table elements | at most 10 000 per table | same |
| Time | 500 ms for `value`, 1 s for `describe` | 2 s for `view`, 1 s for `describe` |
| WebAssembly stack | 256 KiB | same |
| Data handed back to the app | 4 MiB per call (a string over that makes the call fail) | 65 MiB for `view`, 4 MiB for `describe` |
| Output | cell text and sort text, 256 bytes each | text 8 MiB; picture sides 1 to 16 384, at most 16 777 216 pixels |
| Extensions | none | 1 to 16, each 1 to 16 characters |
| Calls at the same time | 2 | 1 |
| Address space reserved for a memory | 256 MiB (virtual, not used memory) | same |

A batch of files for one plugin is at most 64 names, and the app stops a batch before the next file once it has used
2 s or read 64 MiB (the first file always runs). Two column calls run at the same time at most, and one viewer call.
Each viewer call has a fresh instance, as a column call has.

## What the user sees when it goes wrong

A failure is shown with one of these fixed texts. Nothing the plugin or the engine says, and no path, is passed on.

| Text | When |
| --- | --- |
| the plugin file is too big | The file is over 16 MiB. It is not compiled. |
| this file is not a Pairpane plugin | Not a WebAssembly component (garbage, text, a plain core module) or neither the `column` nor the `viewer` world. |
| the plugin asks for access the app does not give | The component has imports. |
| the plugin describes itself in a way the app cannot use | `describe` broke a rule above. |
| the plugin took too long | Over 500 ms for a value, over 2 s for a view, over 1 s for `describe`. |
| the plugin used too much memory | Over the memory budget and then trapped. A refused `memory.grow` returns -1 to the plugin; a plugin that copes with that and returns gets its value shown. |
| the plugin's value is too long | The cell text is over 256 bytes (after control characters were replaced). |
| the plugin's view is too big | A viewer's text is over 8 MiB, or its picture has a side over 16 384 or more than 16 777 216 pixels. |
| the plugin's picture is not usable | A viewer's picture has a side of 0, or `rgba` is not `width * height * 4` bytes. |
| the file is too big for the plugin | The file is over 64 MiB; the viewer plugin did not run. |
| the plugin failed | A trap, a stack overflow, a string over 4 MiB (a viewer: an answer over 65 MiB), more instances or tables than allowed, or a plugin that could not be set up. |
| the plugin was stopped | The app was closing and ended the call. Not shown as a problem of the plugin. |
| changed since you enabled it | The file's hash is not the one that was turned on (see below). |
| two plugins have the id X; remove one | Two files describe themselves with the same id; neither can be turned on until one is removed. |
| Plugins are not available on this system | The engine could not start here (see the last section). |

The app adds a few fixed texts of its own:

| Text | When |
| --- | --- |
| the plugin has nothing to show for this file | The viewer answered `none`. |
| the plugin does not show files | A view was asked of a column plugin. |
| the plugin does not add a column | A column was asked of a viewer plugin. |
| the plugin does not show this kind of file | The plugin is not on, or its extensions do not match the file name. |
| this view cannot be shown by a plugin | The view is itself a plugin's output. |

## Installing and turning on

Plugins live in the `plugins` folder inside Pairpane's configuration folder, the one `settings.json` is in:

- Linux: `~/.config/com.mspiechowicz.pairpane/plugins/`
- macOS: `~/Library/Application Support/com.mspiechowicz.pairpane/plugins/`
- Windows: `%APPDATA%\com.mspiechowicz.pairpane\plugins\`

Put a `.wasm` file there, or use **Settings > Plugins > Add plugin…**, which asks for a file, checks that it loads, and
copies it in as `<id>.wasm` (an id that is installed with other contents is refused: remove the installed one first).
**Open plugins folder** opens the folder in your file manager. Only regular files are looked at; a link, folder or file
that is not a regular one in it is left out, but the folder itself may be a link.

Each plugin is listed with its name, version, file, a line for what it adds, a short hash (the whole one in the
tooltip) and any problem. For a column plugin the line gives the column label and says whether it reads the first N bytes
of each file or only the name and size. For a viewer plugin it says "Adds the view <label> for .a, .b files" and "Reads
the whole file it shows, up to 64 MiB". A plugin is **off** until you tick it. For a column plugin the column
`plugin:<id>` then appears in the detailed layout and fills for the rows in view and near it, and it sorts if the plugin
said it can. A viewer plugin adds no column: its view button appears in the file viewer for files its extensions match.
The ids are unique across both kinds.

What is turned on is the plugin's id and the SHA-256 of its file, kept in `state.json` with the rest of the session. If
the file changes (a new version, or a replaced file), its hash no longer matches: it is shown off with "changed since
you enabled it", and it does not run until you tick it again. Describing a plugin that is off (to show its name) is the
one thing that runs without your tick, once for each version of the file while the app runs, in the same sandbox.

## An example column plugin (Rust)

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

`wit/plugin.wit` is the WIT above. `src/lib.rs`:

```rust
wit_bindgen::generate!({ path: "wit/plugin.wit", world: "column" });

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

## An example viewer plugin (Rust)

This plugin shows a netpbm `P6` picture (`.ppm`) as a picture. It is an example, **not built by CI**; check the
`wit-bindgen` version against the current release. `Cargo.toml` is the same as above (with another name, such as
`ppm-view`). `wit/plugin.wit` is the WIT above, and `world: "viewer"` selects the viewer world. `src/lib.rs`:

```rust
wit_bindgen::generate!({ path: "wit/plugin.wit", world: "viewer" });

const MAX_SIDE: usize = 16_384;
const MAX_PIXELS: usize = 16 * 1024 * 1024;

struct PpmView;

impl Guest for PpmView {
    fn describe() -> ViewerInfo {
        ViewerInfo {
            id: "ppm-view".into(),
            name: "PPM picture".into(),
            version: "0.1.0".into(),
            label: "Picture".into(),
            extensions: vec!["ppm".into()],
        }
    }

    fn view(_name: String, data: Vec<u8>) -> Option<Output> {
        let (width, height, pixels) = parse_p6(&data)?;
        let mut rgba = Vec::with_capacity(width * height * 4);
        for rgb in pixels.chunks_exact(3) {
            rgba.extend_from_slice(rgb);
            rgba.push(255);
        }
        Some(Output::Image(Image { width: width as u32, height: height as u32, rgba }))
    }
}

/// Reads "P6", the width, the height and the maximum value 255, each after white space, then the single white space byte
/// before the pixels. Returns the sides and the pixel bytes, or `None` for anything else.
fn parse_p6(data: &[u8]) -> Option<(usize, usize, &[u8])> {
    let mut at = 0;
    let mut word = || {
        while data.get(at)?.is_ascii_whitespace() {
            at += 1;
        }
        let start = at;
        while !data.get(at)?.is_ascii_whitespace() {
            at += 1;
        }
        Some(&data[start..at])
    };
    let number = |text: &[u8]| std::str::from_utf8(text).ok()?.parse::<usize>().ok();

    if word()? != b"P6" {
        return None;
    }
    let width = number(word()?)?;
    let height = number(word()?)?;
    if number(word()?)? != 255 {
        return None;
    }
    // `word` stopped on the single white space byte after the maximum value; the pixels follow it.
    let body = data.get(at + 1..)?;

    let pixels = width.checked_mul(height)?;
    if width == 0 || height == 0 || width > MAX_SIDE || height > MAX_SIDE || pixels > MAX_PIXELS {
        return None;
    }
    body.get(..pixels.checked_mul(3)?).map(|body| (width, height, body))
}

export!(PpmView);
```

Build it the same way as the column plugin, then copy `ppm-view.wasm` into the plugins folder (or use **Add plugin…**) and
tick it:

```sh
cargo build --release --target wasm32-unknown-unknown
wasm-tools component new target/wasm32-unknown-unknown/release/ppm_view.wasm -o ppm-view.wasm
```

A `.ppm` file is binary to the app, so with the plugin on it opens as a picture by default. Do not build for
`wasm32-wasip2` here either.

## Why plugins run in the app's process

Pairpane's rule is that decoding untrusted data runs out of process, in a confined helper (thumbnails, for one). Plugins
are the exception, and the one the header of `crates/pairpane_core/src/view/columns/mod.rs` points to: they run in the
app, on Wasmtime (compiled to native code with Cranelift, in process, with signal-based traps off).

The trust boundary is the WebAssembly sandbox and what surrounds it:

- A plugin has no imports at all, so there is nothing for it to call out to.
- Memory, time, tables, stack and output are all limited (see the limits above), and the text of every failure is fixed.
  A viewer sees the whole file (up to 64 MiB) and may return up to 64 MiB of picture, so its limits are larger than a
  column's: up to 160 MiB of memory for a call (the file plus 96 MiB), and the app holds copies of the file and of the
  answer as well, about 350 MiB at the peak of one call (a text handed over as Latin-1 or UTF-16 is made UTF-8 before it
  is checked, which can double it). Only one viewer call runs at a time, so that peak is not multiplied. The address
  space reserved for a plugin's memory is 256 MiB; it is virtual and costs nothing until it is used.
- What a plugin returns is checked before it is shown, and a call is stopped by a clock that is also watched for
  shutdown, so quitting stops a running plugin within about 10 ms.
- Code runs only for plugins you turned on (a viewer runs only when you open a matching file), plus one `describe` for each version of a file in the folder when the folder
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
  no threads and no shared memory to time a speculative read with, and its only output is a cell text, a text
  or a picture shown on this computer, so this is accepted. A viewer sees more (the whole file) but has the same lack of
  a clock and threads, so the note still holds.
- Compiling a plugin file has no time limit and cannot be stopped. It runs on background threads: a listing compiles one
  file at a time, and turning a plugin on or adding one may compile at the same time as a listing (at most three at
  once). Only the plugins that are turned on keep their compiled code; the others keep only their description. `describe`
  and `value` calls are stopped by their time limits and when the app quits.
