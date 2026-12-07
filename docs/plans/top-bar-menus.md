# Plan: working Mark, Commands and Net menus and the Σ Sizes button

Status: **todo**, not started.

## Problem

In `ui/src/lib/shell/TopBar.svelte` the top-bar menus **Mark**, **Commands** and **Net** are inert placeholders: `const MENUS = ['Mark', 'Commands', 'Net']` is rendered as `<button class="placeholder">` with no handler. The toolbar's **Σ Sizes** button has no `onclick` either. Clicking any of them does nothing.

## Constraints found during research

- **500-line file guard.** `bun run guard` (`scripts/check-file-size.ts`) fails any code file over 500 lines. `ui/src/App.svelte` is at 491 lines and `ui/src/lib/panes/view.svelte.ts` at 494.
  - Do **not** add methods to `PaneView`. Build the new commands from what it already exposes:
    - "Unselect all" is `view.select([])`. It clears the whole selection, including entries the filter hides.
    - "Calculate folder sizes" loops `row` from `0` to `view.count - 1` and calls `view.sizes.measure(entry.name)` for each `entry.kind === 'dir'`.
      - `entryAt` returns `undefined` for `..`.
      - `measure()` skips folders already known, running or queued, and does nothing on a pane with no local folder (a server pane).
  - `App.svelte` must lose lines as well as gain them (see A3).
- **The pane commands are not keymap Actions.** `+`, `-`, `*` and Ctrl/Cmd+A are pane keys in `ui/src/lib/panes/keys.ts`. Don't add them to `ACTIONS` in `shortcuts.ts`: they would be handled twice and show up in the keymap dialog. The menus show their keys as fixed hints.
- **Disconnect is already safe on a local pane.** `remote.disconnect` shows "This pane is not on a server.", so the menu item needs no disabled state.

## Acceptance criteria

- [ ] The top bar shows Files, Mark, Commands, Net, View, Settings.
- [ ] Mark, Commands and Net open popups that behave like Files:
  - `aria-haspopup="menu"` and `aria-expanded` are set.
  - Opening one closes any other.
  - The popup closes on Escape, on a shortcut and on a click outside.
  - Choosing an item closes the menu and acts on the active pane.
- [ ] **Mark**:
  - Select all (Ctrl+A) selects every visible entry.
  - Unselect all clears the selection.
  - Invert selection (`*`) inverts the visible files only.
  - Select by pattern… (`+`) and Unselect by pattern… (`-`) open the mask prompt, focused, with `*` selected.
  - Compare folders gives the same result as Files ▸ Compare folders.
- [ ] **Commands**:
  - Items: Open terminal here, Command palette, Hotlist, Transfers, Flat view, Find files…, Calculate folder sizes.
  - Each does what its key or palette command does, and its keys come from `keysFor`.
- [ ] **Net**:
  - Connect to server… opens the connect dialog.
  - Disconnect from the server disconnects the active pane, or shows the "not on a server" notice.
  - Devices… opens the Devices dialog.
  - Send clipboard to a device… does what Ctrl+Shift+Y does.
- [ ] **Σ Sizes** queues every visible folder of the active pane: one `pane_folder_size` job at a time. It does nothing on a server pane.
- [ ] The palette lists Select all, Unselect all, Invert selection, Select by pattern…, Unselect by pattern… and Calculate folder sizes, and runs them the same way as the menus.
- [ ] Below 1100px, Mark, Commands and Net still hide; Files, View and Settings stay. Rename the `.placeholder` class to `.wide-only` and update its comment.
- [ ] `bun run check`, `bun run test`, `bun run guard` and `bun run dup` pass.

**Non-goals:**
- new keymap bindings
- changing `invert()` (it stays files-only)
- disabling menu items by state
- moving focus back to the list after a menu action
- native macOS menu entries
- backend or IPC changes

## Defaults chosen (change before starting if you disagree)

1. The Settings menu and Hidden button run through one `onCommand` prop. This keeps `App.svelte` under 500 lines; labels and behaviour stay the same.
2. "Invert selection" inverts files only, like `*`.
3. Mark, Commands and Net hide below 1100px. Everything in them stays reachable by keys and the palette.
4. Focus stays on the menu button after an item is picked, as it does with Files today.

## Work packages

All frontend. Do them in order (A → B → C); they share the TopBar/App interface.

### A. Command layer

- [x] **A1** `ui/src/lib/palette/commands.ts`:
  - Add `'selectAll' | 'unselectAll' | 'invertSelection' | 'selectPattern' | 'unselectPattern' | 'measureFolders'` to `CommandId`.
  - Add `COMMANDS` entries: "Select all", "Unselect all", "Invert selection", "Select by pattern…", "Unselect by pattern…", "Calculate folder sizes".
- [x] **A2** New `ui/src/lib/panes/marking.ts` (or extend `ui/src/lib/shell/actions.ts`):
  - `type PaneCommand` (the six ids above) and `isPaneCommand(id)`.
  - `runPaneCommand(id, view)`, mapping to `selectAll()`, `select([])`, `invert()`, `beginMask('select' | 'deselect')` and `measureFolders(view)`.
  - `measureFolders(view)`: the row loop described under Constraints.
- [x] **A3** `ui/src/App.svelte`:
  - Split the command part of `takePicked` (from `toggleHidden` onward) into `runCommand(id)`, with an `isPaneCommand → runPaneCommand(id, panes[active].view)` branch before the `isAction` and `chooseFile` fallbacks.
  - On `<TopBar>`, replace `onCheckForUpdates`, `onDialog`, `onEditSettings`, `onQuit` and `onToggleHidden` with `onCommand={runCommand}`.
  - Keep `onFiles`, `onFind`, `onCompare` and `onSync`: `⇆ Compare` calls `comparison.quick()`, which is not `run('compare')`.

### B. Menu components

- [x] **B1** New `ui/src/lib/shell/topMenus.ts`:
  - `MARK_ITEMS`, `COMMANDS_ITEMS` and `NET_ITEMS`, each of type `readonly { id; label; keys? }[]`.
  - Mark's keys are fixed: `Ctrl+A`, `*`, `+`, `-`. For `+`, show only the `kbd` text, not `aria-keyshortcuts`, because "+" is the separator in that attribute.
  - Mark's Compare folders uses id `'compare'`.
  - Commands: `terminal`, `palette`, `hotlist`, `transfers`, `flatView`, `find`, `measureFolders`.
    - `'palette'` is excluded from `CommandId`, so widen the item type or handle it with `runAction('palette', actions)`.
  - Net: `connectSftp`, `disconnectSftp`, `devices`, `sendClipboard`.
- [x] **B2** New `ui/src/lib/shell/CommandMenu.svelte`:
  - A generic version of the FilesMenu markup: props `label`, `items`, `onChoose(id)`.
  - `role="menu"`; each item's keys are `item.keys ?? keysFor(item.id)`.
  - Reuse `.popup` / `.popup-item`. Don't copy FilesMenu, or jscpd (`bun run dup`) will flag it.
- [x] **B3** `ui/src/lib/shell/TopBar.svelte`:
  - Extend `Popup` with `'mark' | 'commands' | 'net'`.
  - Delete `MENUS` and the placeholder `{#each}`, and render the three popups between Files and View, with the `.wide-only` class.
  - Add an `onCommand` prop and a `choose(id)` that closes the menu first.
  - Settings items call `choose(...)`. Keep their labels exactly, because tests click them by name.
  - Hidden button → `onCommand('toggleHidden')`; Σ Sizes → `onCommand('measureFolders')`.
  - Update the `<style>` media rule.

### C. Tests (vitest, in the style of `FilesMenu.test.ts` and `App.tools.test.ts`)

- [x] **C1** `ui/src/lib/shell/CommandMenu.test.ts`:
  - Renders the three item lists.
  - Checks the menu names, items and `aria-keyshortcuts`: Find files… `Alt+F7`, Flat view `Ctrl+B`, Send clipboard `Ctrl+Shift+Y`, Select all `Ctrl+A`.
  - Clicking every item reports the ids in order.
- [x] **C2** `ui/src/lib/panes/marking.test.ts`, set up like `view.test.ts`:
  - `measureFolders` queues only folders, in display order, never `..`, and nothing on a remote pane.
  - Unselect all also clears a selection the filter hides.
  - The pattern commands set `maskMode`.
- [x] **C3** `ui/src/App.menus.test.ts`, using `appShown`, `listbox` and `key` from `ui/tests/app.ts`. The left pane has `a.pdf`, `b.txt` and `sub`. Cases:
  - Mark ▸ Select all selects every option and Unselect all clears them; the menu closes.
  - Mark ▸ Select by pattern… shows the "Select:" input focused; typing `*.txt` and pressing Enter selects only `b.txt`.
  - Palette ▸ Select by pattern… keeps the prompt open (see Risk 1).
  - Σ Sizes and Commands ▸ Calculate folder sizes send `pane_folder_size` with `{ pane: 'left', path: '/left', name: 'sub' }`.
  - Net ▸ Disconnect on a local pane shows the notice, and Net ▸ Connect to server… opens the connect dialog.
  - Commands ▸ Transfers toggles the panel.
- [x] **C4** Run the existing Settings-menu and Hidden tests (`ui/src/App.settings.test.ts` and others) unchanged, to confirm the `onCommand` change kept their behaviour.

### D. Dropdown row alignment (drive menu, hotlist)

The rows of the pane dropdowns are misaligned: the text sits at the top of each row while the selection dot is in the middle. The footer row ("Connect to server…") has a different rhythm from the top-bar menus.

Cause, in `ui/src/lib/shell/Dropdown.svelte`:
- `.option` is `display: flex; align-items: baseline; height: 28px`. Baseline alignment in a fixed-height row puts the text at the top, while the dot (`.marks .option::before`, `align-self: center`) is centred.
- Dropdown rows and the footer `.action` are 28px; top-bar menu items (`.popup-item` in `ui/src/app.css`) are 30px, centred.

- [x] **D1** `Dropdown.svelte` `.option`:
  - Set `align-items: center`, so the name, the dimmed label, the "free" text on the right and the dot share one centre line.
  - Make the height 30px, the same as `.popup-item`.
  - `align-self: center` on `::before` becomes redundant; remove it.
- [x] **D2** `.menu :global(.action)` (the footer button, e.g. "Connect to server…"):
  - Make it 30px.
  - Lay it out like a row: `display: flex; align-items: center`, same horizontal padding as `.option`.
  - Keep its small top gap as the separator from the list.
- [x] **D3** Check that `.remove` (22px, centred in `.item`) and `.heading` still look right. No row may grow when the remove button shows on hover.
- [ ] **D4** Verify by hand in `bun run dev`:
  - In the drive menu (Alt+F1) and the hotlist (Ctrl+D), every row is the same height.
  - The dot is level with the row's text.
  - The footer row lines up with the rows above it.
  - `bun run check` and the DriveMenu and HotlistMenu tests pass.

D does not depend on A–C and can be done first as a separate small PR.

### E. Command output panel position (dock command line)

A command typed in the dock's command line (e.g. `ls -l`) opens the output panel, and the panel's position looks random.

Current code, in `ui/src/lib/shell/CommandOutput.svelte` and rendered inside `Dock.svelte`:
- `.output` is `position: absolute; left: 8px; right: 8px; bottom: 48px; max-height: min(320px, 45vh)`, relative to `.dock`, which is 44px high.
- The anchor is a hard-coded `48px`, not the dock's real top edge.
- The panel's height depends on its content, so its top edge moves as output streams in (up to 45vh), and it is a different size every time.
- With no output, as for a refused command ("Not run"), the empty `<pre class="text">` still takes `min-height: 40px`, leaving a blank band between the header and the note.
- The panel spans the whole window width over both panes. It is not aligned with the command-line field it belongs to.

- [ ] **E1** Reproduce first in `bun run dev`. Run a short command, a long-output command and a refused one, at a few window sizes and with the Transfers panel open. Note where the panel lands each time, and confirm which of the causes above (or another) makes it jump.
- [x] **E2** Anchor the panel to the dock itself: `bottom: calc(100% + 4px)` instead of `48px`.
- [x] **E3** Give it a stable size:
  - a fixed height (e.g. `min(320px, 45vh)`) rather than one that grows, so the top edge doesn't move while output arrives
  - or, if a growing panel is preferred, keep growing but never shrink while a command is shown.
- [x] **E4** Leave out the empty `<pre>` when there is no output and the status is `failed`, so a refused command shows just its header and note.
- [x] **E5** Decide the horizontal extent: full width (as now) or aligned to the command-line field (`.shell` in `Dock.svelte`). Default: keep full width.
- [x] **E6** Check stacking against the other floating layers: `.floats` in `App.svelte`, the Transfers panel and toasts. The panel uses `z-index: 20`; top-bar popups use 30.
- [x] **E7** Tests in `ui/src/lib/shell/Dock.test.ts`:
  - a failed command renders no `.text` block
  - the panel is still found by `aria-label="Command output"`.
  - Then `bun run check`.

E does not depend on A–D.

### F. "Edit Settings…" does nothing (Linux AppImage)

Settings ▸ Edit Settings… shows no error and opens nothing.

**Root cause (confirmed on the installed AppImage, KDE, default JSON app Kate):**
- `settings_open` (`src-tauri/src/commands/edit.rs`) creates `settings.json` correctly, then calls `app.opener().open_path(file, None)`.
- The opener runs `xdg-open` with the app's own environment, so the AppImage's variables leak into it, and from there into Kate: `APPDIR`, `APPIMAGE`, `OWD`, `PERLLIB`, `XDG_DATA_DIRS` and, above all, `LD_LIBRARY_PATH=/tmp/.mount_…/usr/lib/…`.
- Kate then loads the AppImage's bundled libraries and dies at once:
  `kate: /tmp/.mount_…/usr/lib/liblzma.so.5: version 'XZ_5.4' not found (required by /usr/lib/libKF6Archive.so.6)`
- `xdg-open` itself exits 0, so the UI gets no error and shows nothing.
- With a clean environment, `kate` starts fine.

**The same bug hits every `opener().open_path` call:**
- `src-tauri/src/commands/edit.rs:495`: `settings_open` (Edit Settings…)
- `src-tauri/src/commands/items.rs:324`: `ops_mkfile` (New file opens the new file in its default app)
- `src-tauri/src/commands/plugins/install.rs:315`: `plugins_open_folder` (opens the plugins folder in the file manager)

The command line and "Open terminal here" already avoid this: `crates/pairpane_core/src/shell/env.rs` has `apply_appimage_env(&mut Command)`, which strips the AppImage runtime variables and mount folders.

- [x] **F1** Add one helper, e.g. `open_with_default(path)` in `src-tauri/src/commands/` (or in `pairpane_core::process`):
  - Linux: spawn `xdg-open <path>` with `apply_appimage_env(&mut command)`, stdio null, detached (reap it on a thread, or use the existing `process::spawn`).
  - macOS and Windows: keep `app.opener().open_path`; there is no AppImage there.
- [x] **F2** Replace the three `opener().open_path` call sites with the helper.
- [x] **F3** The external editor (F4 with `editor.program` set) leaks too:
  - `src-tauri/src/commands/edit.rs:350` builds `Command::new(program)` with the app's whole environment, and `process::spawn` does not clean it (only `process::command` uses `env_clear`).
  - Checked with Zed (`zeditor`, Arch): under the AppImage's `LD_LIBRARY_PATH`, `/usr/lib/zed/zed-editor` resolves `libglib`, `libgio`, `libgobject`, `libxkbcommon`, `libsqlite3`, `libzstd`, `libmount`, … from `/tmp/.mount_…/usr/lib` instead of `/usr/lib`.
  - Fix: call `apply_appimage_env(&mut command)` there as well. Keep the rest of the user's environment, which an editor needs (`DISPLAY`, `WAYLAND_DISPLAY`, `HOME`, …).
  - Also check anything the updater or "open URL" code starts.
- [x] **F4** Tests:
  - a unit test that the Linux command built by the helper has no `APPDIR`, `APPIMAGE` or `OWD`, and that its `LD_LIBRARY_PATH` and `XDG_DATA_DIRS` have no mount folders (reuse the fixtures in `crates/pairpane_core/src/shell/tests.rs`)
  - the existing `App.settings.test.ts` and `App.editor.test.ts` still pass.
- [ ] **F5** Verify on a real AppImage build:
  - Edit Settings… opens `settings.json` in the default editor.
  - New file (Shift+F4) opens the new file.
  - Plugins ▸ open folder opens the file manager.

F does not depend on A–E. It is the most user-visible bug here, so do it first.

### G. Toast (notice card) redesign

The notice card in the bottom right, e.g. "Both panes show the same folder.", looks heavy and alarming for what it says.

Current design, `ui/src/lib/shell/Toast.svelte`, shown from `App.svelte` in `.floats`:
- `w-80 p-4` card: the text on one line, then a separate row with a full-size `.btn` "Close" (and "Undo"). Most of the card is padding and button.
- `error` paints the **whole message red** (`text-danger`). Notices that are only hints use `error = true` and look like failures: "Both panes show the same folder." comes from `compare/controller.svelte.ts:43`.
- There is no icon or kind marker, and nothing shows that the card closes by itself after 8s.

Target design (default; can be mocked up first, see G5):
- [x] **G1** Compact single row:
  - a small kind icon on the left (info ⓘ / success ✓ / error !)
  - the message (normal text colour, wrapping up to ~3 lines)
  - an icon-only close button `×` (`aria-label="Close"`, 24px) on the right
  - Undo as a text-style accent button next to the message, not a boxed `.btn`.
  - Padding about 10px 12px; width `min(360px, calc(100vw - 24px))`.
- [x] **G2** Kinds, not a red text:
  - Replace `error: boolean` with `kind: 'info' | 'success' | 'error'`, or keep `error` and add `info`.
  - Error: a red icon and a thin left accent (`border-left: 3px solid var(--danger)`), text stays `--text`.
  - Info: an accent-coloured icon.
  - Update `files.say(...)` call sites that pass `error = true` for hints, starting with the compare "same folder" message (`compare/controller.svelte.ts`), which becomes info.
- [x] **G3** A thin time bar along the bottom edge for the 8s lifetime. It pauses with the clock on hover or focus (CSS animation with `animation-play-state: paused`), and is hidden under `prefers-reduced-motion`.
- [x] **G4** Keep behaviour and accessibility:
  - `aria-live="polite"`, `aria-label="Notice"`.
  - Undo never takes focus.
  - Names written out by `displayName`.
  - The close button's accessible name stays "Close", so `Toast.test.ts` keeps working.
  - Extend `Toast.test.ts`: the kind icon and class per kind, error text not `text-danger`.
- [ ] **G5** Optional: before building, make 2–3 clickable HTML mockups (compact row / row with accent stripe / current layout tightened) and pick one.
- [ ] **G6** Check the look next to `UpdateCard` and `TransfersPanel` in `.floats` (same radius, border, shadow) in both light and dark themes.

G does not depend on A–F.

### H. Enter opens a file, with a program chosen per file type

Enter (and double click) only opens `..`, folders and archives. On any other file it does nothing (`PaneView.opens` / `open` in `ui/src/lib/panes/view.svelte.ts`, `keys.ts`).

**Requirement (user, 2026-12-07):** the user must be able to say which program opens which kind of file: `.json` in Zed, `.pdf` in a PDF editor they have, and so on. The system default applies only where they set nothing.

The settings today:
- `crates/pairpane_core/src/settings.rs` has one `editor: { program, args }`, the program F4 starts for every file.
- `Settings` is `#[serde(deny_unknown_fields)]`, so a new key makes **older** versions of Pairpane call the file "not valid". Bump `version` and keep the reader tolerant of the old form, as the saved-sites file does with `"version": 2`.

Proposed settings (defaults; to confirm before H starts):

```json
{
  "version": 2,
  "editor": { "program": "zeditor", "args": ["{file}"] },
  "open": [
    { "types": ["json", "md", "toml"], "program": "zeditor", "args": ["{file}"] },
    { "types": ["pdf"], "program": "okular", "args": ["--", "{file}"] }
  ]
}
```

- `open` is a list of rules, matched by extension, case-insensitive, without the dot. The first rule that matches wins. `"*"` may be used as a catch-all.
- With no matching rule, Enter uses the system's default program for the type: the AppImage-safe `open_path` from F1, `xdg-open` on Linux.
- `editor` (F4) stays as it is. **Open question:** should F4 also follow `open` per type, or stay "the one editor"? Default: F4 stays one editor, Enter follows `open`.

Tasks:
- [x] **H1** Settings:
  - `open: Vec<OpenRule { types, program, args }>` in `settings.rs`, reusing `argv` (`{file}` substitution) and the program checks of `ExternalEditor`.
  - `version` 2, still reading version 1 files.
  - Tests in `settings/tests.rs`: matching order, case, catch-all, a bad rule refused with a clear message.
- [x] **H2** Launch: one backend command, e.g. `file_open(pane, name)`.
  - It picks the rule and starts the program like the external editor: `apply_appimage_env`, stdio null, reaped.
  - Each program+args is approved once per run. Reuse `edit/approval.rs`, so a settings file changed behind the user's back cannot start something silently.
  - Without a rule it calls `open::open_path`.
  - Programs and scripts are never run by Enter: reuse the check `ops_mkfile` makes, and offer F3/F4 instead.
  - Remote, device and archive panes: download to a temp copy first, as F3 does, or refuse with a notice. Decide in the plan step.
- [x] **H3** UI:
  - Enter or double click on a plain file calls `file_open`.
  - Shift+Enter opens in the F4 editor.
  - A notice when nothing could open it.
  - Folders and archives are unchanged.
- [x] **H4** Optional "Open with…" (a file's context or Files menu): list the programs the system offers for the type (`.desktop` entries for the MIME type on Linux), plus "Always use for .ext", which writes a rule to `open`.
  - Pairpane never writes `settings.json` today (`docs/settings.md`), so this needs a decision; without it, H ships with settings-file rules only.
- [x] **H5** `docs/settings.md`: the `open` rules, with examples (Zed for JSON, a PDF program, a catch-all) and the approval prompt. Keymap dialog text for Enter / Shift+Enter.
- [x] **H6** Tests:
  - Enter on a file sends `file_open`.
  - An executable is not run.
  - A rule beats the system default.
  - Folder and archive behaviour unchanged.
  - The AppImage env is cleaned for rule programs too (unit test like `xdg_open_is_given_the_path_as_its_only_argument`).

Depends on F1 (done). Before coding, settle: F4 per type or not, H4 in or out, and how remote panes behave.

### H7. Decisions after the security reviews (2026-12-07)

- **Rules only (user).** Enter never hands a file to the system's opener. `xdg-open` and `gio` can go by a file's content, so a Windows program named `notes.json` would start under Wine with no dialog (security review, reproduced on GNOME-family desktops). A file with no rule answers `noProgram`. Done in the working tree, together with H1–H3.
- **Approvals are kept for good (user: "forcing user to always approve something is really bad UX").** Each program and its arguments is asked about once, ever.
- **Open with… (user):**
  - It lists the installed apps for the type, the programs already in the rules, and "Other program…".
  - It is in the Files menu and the command palette, with Ctrl+Enter.
  - Enter on a type with no program opens it.
  - "Always open .ext files with this" is ticked by default and saves an `open` rule.

Tasks:
- [x] **H8** Permanent approvals (`src-tauri/src/commands/edit/approval.rs`):
  - Allowed (program, args) pairs are saved in `approved-programs.json` in the config folder.
  - Each entry is signed with HMAC-SHA256. The 32-byte key is kept in the OS keyring (the crates already used for saved sites: `keyring`, `hmac`, `sha2`) and made on first use.
  - At start, entries with a bad signature are dropped.
  - With no keyring, Pairpane asks once per run as now.
  - A refusal stays per run.
  - The file is added to the `protected` list in `edit.rs`, so a save from the page cannot write it.
  - A palette command "Forget allowed programs" clears it.
  - Tests: an entry kept across a new `Approved`; a forged or edited entry is ignored; no keyring falls back to per run.
- [x] **H9** Programs for a type (Linux first): `file_open_with_list(path, name)` returns `[{ id, name, program, args, source: app | rule, default }]`.
  - MIME by extension only, from the shared-mime-info `globs2` files. No content sniffing.
  - Apps come from the `applications` folders of the XDG data dirs: entries whose `MimeType` has the type.
  - `Exec` field codes: `%f %F %u %U` become `{file}`, and `%i %c %k` are dropped.
  - Hidden and `Terminal=true` entries are left out, and so are handlers of Windows programs (an entry whose Exec runs wine, or that is listed for `application/x-ms-dos-executable` and similar types).
  - The default from `mimeapps.list` comes first.
  - macOS and Windows: rules only for now.
- [x] **H10** `file_open_with(path, name, choice, always)`:
  - `choice` is either an `id` from the list H9 returned in this run, which is started without a dialog because it is an installed app for that type and Pairpane listed it, or `{ program, args }` typed in "Other", which gets the permanent approval of H8.
  - `always` writes a rule for the extension first in `open`. Pairpane writes `settings.json` for the first time: other keys and `$comment` are kept, `version` is set to 2, and the write is atomic.
  - The program is started like a rule's program.
- [x] **H11** UI: `OpenWithDialog.svelte`, the Files menu item "Open with…", the palette command `openWith` with Ctrl+Enter, and Enter on `noProgram` opening the dialog. Tests in the style of `App.openFile.test.ts`.
- [x] **H12** `docs/settings.md`, a fresh correctness review and a fresh full-scope security review (it must cover H1–H3 too), then push to main.

## Verification

- [ ] `bun run test`. For a focused run: `bunx vitest run --config ui/vitest.config.ts ui/src/App.menus.test.ts ui/src/lib/shell ui/src/lib/panes ui/src/lib/palette`
- [ ] `bun run check` (svelte-check, fails on warnings)
- [ ] `bun run guard`: `App.svelte` and `TopBar.svelte` are under 500 lines
- [ ] `bun run dup`
- [ ] By hand (`bun run dev`):
  - each menu at full width
  - the menus hide below 1100px
  - Σ Sizes fills the Size column one folder at a time

## Risks

1. **The pattern prompt may close straight away when opened from the palette.** `Modal.svelte` gives focus back when it closes, which can blur the new mask input, and its `onblur` calls `cancelMask()` (`PaneFooter.svelte`).
   - If C3 fails, delay `beginMask` until the palette has closed (`tick().then(...)`).
   - If that doesn't work, leave the pattern commands out of the palette.
2. **New palette labels may reorder results in existing tests** (`ui/src/lib/palette/model*.test.ts`). Run them.
3. **Archive panes are unchecked.** Find out whether `FolderSizes`' folder callback returns `undefined` inside an archive (the `PaneView` constructor in `view.svelte.ts`). If it doesn't, Σ Sizes would send real `pane_folder_size` calls for archive subfolders, so guard against that.
4. **Focus stays on the top-bar button after a menu action**, so keyboard users must click or Tab back to the list. This is an accepted non-goal.

### I. Flaky tests seen on CI (2026-12-07)

Three timing-based tests failed once each on CI while their code was unchanged, then passed on a rerun. Make them independent of timing, as #112 did for two others:

- [x] **I1** macOS: `src-tauri/src/clipboard/sink_tests.rs:276`, `a_clipboard_that_stopped_being_wanted_while_it_waited_for_its_turn_is_not_written`. Got `Ok(())`, expected `Err(NotWanted)`.
- [x] **I2** Windows: `crates/pairpane_remote/src/tests/ftp/save.rs:46`, `a_server_that_cannot_give_the_mode_is_refused_and_the_old_file_stays`.
- [x] **I3** Windows: `crates/pairpane_link/src/link_files_upload_tests.rs:26`, `files_upload_revoke_tests::a_disk_that_hangs_does_not_keep_an_upload_that_was_given_up`.
