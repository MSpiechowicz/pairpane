# Settings

Pairpane reads a few settings from `settings.json` in its configuration folder (on Linux
`~/.config/com.mspiechowicz.pairpane/`, on macOS `~/Library/Application Support/com.mspiechowicz.pairpane/`, on Windows
`%APPDATA%\com.mspiechowicz.pairpane\`). **Settings > Edit Settings…**
creates the file with the defaults if it is not there and opens it in Pairpane's built-in editor (saved there as UTF-8,
and only when it is still valid settings). Pairpane also writes it when you choose **Open with…** and keep the choice
(see below); it is read again every time it is needed, so a change applies at once.

```json
{
  "version": 1,
  "editor": { "program": "", "args": ["{file}"] }
}
```

The rest is set in the app: **Settings > Settings…** (or "Settings…" in the command palette) has the theme, the
columns the panes show, hidden files, the confirmations that can be turned off (moving to the Trash, the target of a
copy or move, quitting while transfers run; deleting for good always asks) and whether updates are looked for at
start. Those are kept with the session in Pairpane's own state file, not in `settings.json`, which only you write (and **Open with…**, below).

**Plugins** (WebAssembly plugins that add a column to the detailed view, a view to the file viewer or a read-only archive format, see [plugins.md](plugins.md)) are listed in **Settings >
Plugins**. Pairpane looks for `.wasm` files in the `plugins` folder inside the configuration folder above (on Linux
`~/.config/com.mspiechowicz.pairpane/plugins/`), and **Add plugin…** copies one there; **Open plugins folder** opens it. A
plugin is off until you tick it. Each plugin is listed with a line for what it adds. An archive plugin says "Opens .a, .b files
as read-only archives" and "Reads the whole archive, up to 64 MiB": until you tick it, those files are not archives to
Pairpane. Which plugins are on (each one's id and the hash of its file) is kept in `state.json`
with the rest of the session, so `settings.json` is unchanged; a plugin whose file changed is off again until you tick it.

Unknown keys, also in `editor` and in an `open` rule, are refused (a typo is reported instead of being ignored); a top-level `"$comment"` is allowed for notes.
The file may be at most 64 KiB, and it may be a link (for a dotfiles folder).

## External editor (F4)

With `editor.program` empty, F4 opens the built-in editor. With a program set, F4 starts it on the file under the
cursor:

- `program` is a bare name looked up on `PATH` (`code`, `zed`, `gedit`) or an absolute path. On macOS and Windows an
  absolute path is the safer choice: apps started from the Dock or the Start menu get a short `PATH`. On Windows give
  the `.exe` (for VS Code `C:\Users\you\AppData\Local\Programs\Microsoft VS Code\Code.exe`), not a `.cmd` wrapper.
- `args` are passed as they are, one argument each, without a shell. An argument that is exactly `{file}` is replaced
  by the file's absolute path; without one, the path is added as the last argument.
- The first time a program and its arguments are to be started, Pairpane asks you to allow it and remembers the answer
  (see "Allowed programs" below). A refusal holds until the settings file changes.

The **Files** menu's **Edit in built-in editor** uses the built-in editor even when an external one is set. Files over
8 MiB open in the external editor if one is set, and in the read-only viewer (F3) otherwise.

Examples:

```json
{ "version": 1, "editor": { "program": "code", "args": ["--wait", "{file}"] } }
{ "version": 1, "editor": { "program": "zed", "args": ["{file}"] } }
{ "version": 1, "editor": { "program": "/usr/bin/gedit", "args": ["--new-window", "{file}"] } }
```

### A terminal editor (vim, nano, helix)

Pairpane does not look for a terminal itself: start one that runs the editor, with the file as its own argument.

```json
{ "version": 1, "editor": { "program": "kitty", "args": ["vim", "--", "{file}"] } }
{ "version": 1, "editor": { "program": "gnome-terminal", "args": ["--", "vim", "--", "{file}"] } }
{ "version": 1, "editor": { "program": "wezterm", "args": ["start", "--", "hx", "{file}"] } }
```

Prefer terminals that take the command as separate arguments (`kitty CMD…`, `gnome-terminal -- CMD…`,
`wezterm start -- CMD…`, `alacritty -e CMD…`). Some terminals and wrappers (`xterm -e` with one argument,
`x-terminal-emulator -e` on some systems, `konsole -e` in some versions) join the rest of the line into one string and
split it again, so a file name with spaces or quotes is cut up, and a crafted file name could pass options to the editor.
Put `--` before `{file}` where the editor supports it, so a name can never be read as an option.

## Opening files (Enter)

Enter (and a double click) on a file opens it with the program you chose for its type. The `open` list holds the rules,
and a file with a rule needs `"version": 2` (Pairpane still reads version 1 files, which have no `open`; an older
Pairpane calls a version 2 file "not valid"). F4 is not affected: it stays the one editor of `editor` above.

```json
{
  "version": 2,
  "editor": { "program": "zed", "args": ["{file}"] },
  "open": [
    { "types": ["json", "md", "toml"], "program": "zed", "args": ["{file}"] },
    { "types": ["pdf"], "program": "okular", "args": ["--", "{file}"] },
    { "types": ["*"], "program": "zed", "args": ["{file}"] }
  ]
}
```

- `types` are file extensions without the dot (`json`, not `.json`), compared without regard to case: `pdf` also opens
  `REPORT.PDF`. The extension is the text after the last dot of the name, so `a.tar.gz` is `gz`; a name with no dot, or
  only a leading one (`Makefile`, `.bashrc`), has no extension. `"*"` matches any file, including those.
- The first rule in the list that matches the file wins, so put the catch-all last.
- `program` and `args` work as for the editor: a bare name looked up on `PATH` or an absolute path, one argument each,
  no shell, `{file}` replaced by the file's absolute path (added last when there is none). Put `--` before `{file}`
  where the program supports it.
- A file no rule matches is not opened: Enter says no program is set for its type (F3 views it, F4 edits it). Pairpane
  does not hand it to the system's opener (`xdg-open` and the like), which may go by what the file holds rather than its
  name and run it: a Windows program named `notes.json` would start under Wine. A rule that is not valid (no program, no
  types, a type with a dot) makes the whole file "not valid", and Enter says so.
- The first time a program and its arguments are to be started, Pairpane asks you to allow it, once for the same
  program and arguments whether they come from an `open` rule, from `editor` or from **Open with…**. See "Allowed
  programs" below. A refusal is kept only until the settings file changes, and then you are asked again.
- A program or a script (`.sh`, `.bat`, `.exe`, `.AppImage`, and the like) is never run by Enter, whatever the rules say:
  view it with F3 or edit it with F4.
- A rule cannot name the system's opener (`xdg-open`, `gio`, `kde-open`, `open`, `explorer` and the like): it would
  hand it any file, to be opened by what it holds.

### Open with…

**Files > Open with…** (Ctrl+Enter, or Enter on a file whose type has no rule) lists the programs that can open the
selected file, so that you need not write a rule by hand:

- **Installed applications** for the file's type (Linux). The type is taken from the file's extension, by the
  `mime/globs2` files of shared-mime-info (`/usr/share/mime`, `$XDG_DATA_HOME` and `$XDG_DATA_DIRS`), together with its
  `aliases` and `subclasses` files (so an application that lists `text/plain` is found for JSON); the file is never
  read. The applications are the `.desktop` entries in the `applications` folders of `$XDG_DATA_HOME` (`~/.local/share`)
  and `$XDG_DATA_DIRS` (`/usr/local/share:/usr/share`, and Flatpak's exports when they are listed there) whose
  `MimeType` has that type or a type it is a kind of. `mimeapps.list` (`~/.config`, `$XDG_CONFIG_DIRS`, then the
  `applications` folders; the file of each desktop in `$XDG_CURRENT_DESKTOP`, such as `gnome-mimeapps.list`, is read
  before the plain one) adds applications (`[Added Associations]`), takes them away (`[Removed Associations]`), and
  names the default for the type, which is first. An entry comes from the first folder that has it. Left out: entries
  that are `Hidden`, `NoDisplay` or `Terminal=true`, whose `TryExec` is not installed, that run a shell or `env`, that run
  Wine or Proton, or that also list a type of Windows or native programs (`application/x-ms-dos-executable`,
  `application/x-msdownload`, `application/vnd.microsoft.portable-executable`, `application/x-ms-shortcut`,
  `application/x-executable`, `application/x-sharedlib`). The entry's `Exec` is read as the Desktop Entry
  Specification says: `%f %F %u %U` become `{file}`, the other field codes are dropped, and `{file}` is added when
  there is none. `flatpak` is listed only as `flatpak run …`. Only the extension is used, so a file's name decides, as for Enter.
- **The programs of your `open` rules**, once each.
- **Other program…**: a program and its arguments that you type, written like a rule's (`{file}` for the file).
  macOS and Windows list this and the rules only.

**Which ones start without asking.** Only an application that is the system's alone, for a file of a kind that is data:
- Its `.desktop` file, its program and the `mime` files that gave it the type are all owned by root, not writable by the
  group or by others, with every folder above them the same (a link on the way must be root's too), and none of them in
  your home folder. A bare program name in such an entry is looked for in `/usr/bin`, `/bin`, `/usr/sbin`,
  `/usr/local/bin`, `/var/lib/flatpak/exports/bin` and `/snap/bin` only (never your `PATH`), the first file found
  counting, and it is started by that absolute path. A name whose extension is not ASCII never qualifies.
- The kind is a picture, sound, film, PDF, office or OpenDocument file, e-book, or plain text, Markdown, CSV or JSON
  (`image/*`, `audio/*`, `video/*`, `application/pdf`, `application/vnd.oasis.opendocument.*`,
  `application/vnd.openxmlformats-officedocument.*`, Word, Excel, PowerPoint and RTF, `application/epub+zip`,
  `text/plain`, `text/markdown`, `text/csv`, `application/json`), and neither it nor a kind it is a kind of runs code
  (scripts, programs, shared libraries, launchers, games, Flatpak files, browser add-ons).
- The program is not an interpreter or launcher (`python`, `perl`, `node`, `ruby`, `lua`, `php`, `gtk-launch`, `dex`,
  `systemd-run`, a terminal), and a `flatpak run` entry has no option that changes the sandbox (`--filesystem`,
  `--command`, `--talk-name`, `--socket`, `--env`, `--share`, `--allow` and the like).

Everything else (applications in `~/.local/share` or your own Flatpak exports, a type that came from a file you can write,
other kinds of file, the programs of your rules and what you type) is listed all the same, but is asked about first, once,
like any other program (see "Allowed programs"). `mimeapps.list` never makes an application start without asking. An
application that starts without asking is not recorded as allowed (nothing else gets to start for it), except when it is
saved as the rule for the type with the option below: then its program and arguments are recorded, so Enter does not ask.
Names that run code (`.sh`, `.py`, `.lua`, `.love`, `.xpi`, `.flatpakref` and the like) are never opened from here.

**Always open .ext files with this** (ticked by default, offered for a file that has an extension) saves a rule into
`settings.json` before the program starts, and after you have allowed it (a refusal saves nothing; so does a settings file
that is not valid or cannot be written, which is found before you are asked): it is put first in `open` with the extension
(in ASCII lower case) as its only type, and the program written is its absolute path (a name is looked for on your `PATH`), the extension is taken out of the other rules (a rule left with no types is removed), and `version` is set to 2.
Pairpane writes the whole file again, atomically (a crash leaves the old file or the new one; a link is followed, so a
dotfiles link stays): other keys and `"$comment"` are kept, but the text is formatted again (two-space indent), and the
keys of each object may be sorted. A file that is not valid settings is never written over: you are told why, and the
program is not started.

## Allowed programs

A program started from `editor`, an `open` rule or **Open with…** is asked about the first time, in a dialog Pairpane
shows (the page of the app cannot show or answer it); the dialog shows the program as an absolute path. A program written
as a bare name is looked for on your `PATH`, as a start would find it, and what is asked about, remembered and started is
the path found: one put earlier on the `PATH` later is another program, and is asked about.

A yes is kept: Pairpane will not ask again about that path with those arguments, in this run or the next, so you are not
made to confirm every time. For a program of the system (root's, in a folder only root can write) that is all there is to
it. A program anywhere else (one in your home folder, say) is remembered **until the program changes**: what is kept is the
file itself (on macOS and Linux its real path, device, inode, size and change times; on Windows its real path, size and
a SHA-256 of what it holds, read at each start), so a program that is replaced or rewritten is asked
about again, and Pairpane looks at the file once more right before it starts it. (Between that look and the system
starting the file there is a moment in which something that can write the folder could swap it; it starts once, and is
asked about at the next start.)

The answers are kept in `approved-programs.json` in the configuration folder, next to `settings.json`. Each entry is
signed (HMAC-SHA256) with a random key kept in your system's keychain (Secret Service, Keychain, Credential Manager; the
account is `approved-programs-key`, made when you first allow something). An entry that was edited, copied from
elsewhere or signed with another key is ignored and asked about again; so is the whole file when it is more than 64 KiB.
Without a keychain nothing is kept, the dialog says an answer is kept only until Pairpane is closed, and each program is
asked about once in a run. At most 256 programs are kept. A refusal is kept only until `settings.json` changes.

To make Pairpane forget them all, run **Forget allowed programs** from the command palette: the key in the keychain is
changed (so an old copy of the file no longer verifies) and the file is removed, and each program is asked about again.
It says the app is busy while a question is open, and asks you to unlock the keychain when it is locked (nothing is
removed then).

## The command line and Open terminal here

These two are not settings, but they use what your system says:

- **The command line** (the dock's `❯` field) runs what you type in your own shell (`$SHELL`, or `/bin/sh` when it is
  not set; `%ComSpec%` on Windows, which then looks for programs on the `PATH` only, not first in the folder) in the
  folder of the active pane. Its input is closed, and its output appears above the dock: up to 1 MiB, with colours and
  other terminal codes left out. **Stop** ends the command and everything it started (what ignores the polite request
  is killed two seconds later). The first command after each start of Pairpane is shown to you in a question: if you
  allow it, later commands run without asking until Pairpane ends; if not, the command line stays off until then.
- **Open terminal here** (in the command palette, and it can be given a key) opens a terminal in that folder: on Linux
  the one `$TERMINAL` names (a program name on the `PATH` or an absolute path; a value with arguments is not used),
  otherwise the first of `x-terminal-emulator`, `gnome-terminal`, `konsole`, `xfce4-terminal`, `kitty`, `alacritty`,
  `wezterm`, `foot` and `xterm` found in the system's folders (`/usr/bin`, `/bin`, `/usr/local/bin`); Terminal on
  macOS; a new console window of your shell on Windows. The first time a terminal program is to be started after
  Pairpane starts, you are asked to allow it, with its path shown.

## Flat view (Ctrl+B)

Ctrl+B lists every file below the active pane's folder, flat, by its path below it; Ctrl+B again goes back. Hidden
files are in it when the panes show them (it is made again when that changes). Links are not followed and not listed,
and what cannot be read (no permission, a name that is not valid text) is left out; the notice says how many. Past
100 000 files the list is cut. Ctrl+B or Esc stops a walk that takes long, and what was found so far is listed.


## Saved connections (SFTP, FTPS, FTP)

The Connect dialog (and the command palette, with "Connect to <name>") can keep a connection: its name, protocol (SFTP,
FTPS or FTP), host, port, user, key file (SFTP only) and start folder.

- They are kept in `sites.json` in the same folder as `settings.json`, written only by Pairpane (do not edit it by hand;
  the built-in editor refuses it). The file may be at most 64 KiB and hold at most 200 connections, and it is written
  atomically with owner-only permissions (0600). A file Pairpane cannot read, or one written by a newer version, is left
  as it is: the list shows why and nothing is saved until you move the file away.
- A list with only SFTP connections is written as `"version": 1`, as before. Saving an FTP or FTPS connection makes the
  file `"version": 2`. An older version of Pairpane shows a version 2 file as "written by a newer version" and never
  rewrites it, so after going back to an older version your saved connections are not listed (and none can be saved)
  until you move `sites.json` away or use the newer version again.
- `sites.json` never holds a password. A password is kept only in the system keychain (the macOS Keychain, the Windows
  Credential Manager or the Secret Service on Linux), under the service `com.mspiechowicz.pairpane` and the account
  `sftp-password-<id>-<binding>` for SFTP or `ftps-password-<id>-<binding>` for FTPS (the connection's id and a short code
  of its protocol, host, port and user), and only when you tick **Remember password** and the server accepted it. An SFTP
  password is sent only when the server asks for a password, after the SSH agent and your key files were tried; every
  password is sent only to the server it was saved for: a connection whose host, port or user were changed in
  `sites.json` by hand finds no saved password. On a system without a keychain a password is never saved, and never put
  in a file instead. A password typed for a server that was connected already is not saved.
- The password of a plain FTP connection is never saved (**Remember password** is not offered): it would travel
  unencrypted, so it is typed each time.
- SFTP host keys follow the same rules as any connection: an unknown key is asked about, a changed key is refused.
- Changing the host, port or user of a saved connection removes its saved password; forgetting a connection removes its
  saved password first.

### Plain FTP

Saving a plain FTP connection needs **Connect without encryption** to be ticked once, in the dialog. Connecting it from
the list or the command palette then asks nothing more. The acceptance is kept only while the protocol, host, port and
user stay the same; change one of them and tick it again. A plain FTP connection that has no acceptance in `sites.json`
(a hand-edited file) is refused before anything is sent: change the saved connection and tick the box.

### Trusted certificates (FTPS)

A saved FTPS connection can keep a certificate you decide to trust. When the server's certificate is refused because it is
not trusted, is for another name or has expired, and the connection has no certificate kept yet, Pairpane asks you in a
dialog showing the server, the connection's name, the reason and the certificate's SHA-256 fingerprint. Which problems can
be trusted is as the platform's verifier reports them: on some platforms a wrong certificate use or an unknown revocation
status is reported as not trusted and can then be trusted by hand, and a malformed certificate can be too (what you trust is
exactly that certificate, and the server must prove in the handshake that it holds its key). If you answer yes, the
fingerprint is written to `sites.json` (as `certificate`) and the connection is tried again once with it; if you answer no,
nothing is written and the connection is refused. The question comes before any password is sent, so it is asked on a
connection that has no password typed yet, never after one.

**Trusting a certificate forgets the connection's saved password.** If the connection has a saved password, the question
says so: when you answer yes, the password is removed from the system keychain (and `sites.json` stops saying it has one)
together with writing the certificate, so that the password is never sent to a server that was trusted only at that moment,
not then and not at a later connection. Whether the question warns about this is decided when it is asked: by whether a
password is saved at that moment. The connection asks for the password; you type it again (**Remember password** starts
ticked when the connection had a saved password before) and may untick or keep it, and the connections after that use the
certificate and the saved password together without a question. If the keychain cannot remove the password, the certificate
is not trusted, nothing is written, and the error says so. If a connection that says it has no saved password still has a
stale keychain entry (left by a crash while a password was being saved), trusting a certificate removes that entry too, as
well as it can, and never fails because of it. A certificate that the system reports as revoked is never offered and cannot
be kept (how a revocation is reported depends on the platform). If the file cannot be written, the certificate is trusted
for that connection only, and the saved password is gone by then, as the password is removed first and the certificate
written after: the password you type next signs in under it. This in-memory certificate is used once. It ends when the
connection is edited or forgotten, when the question is asked again, when an answered connection used it (a wrong password
gives it back for the next try, unless the connection was edited or forgotten meanwhile), and when the app is closed; after
that you are asked again. If the connection fails after you trusted the certificate, the error says that the certificate is
trusted from now on.

A password you type is saved only while the connection still has the certificate that the sign-in used (the one it had when
the connection began; none for a sign-in under a certificate that was only kept in memory). If another connection trusted a
certificate for the same saved connection meanwhile, the password is not saved and you are told the connection changed.

- A kept certificate is checked like an SSH host key: the server must present exactly that end-entity certificate (its
  SHA-256 fingerprint) and prove in the TLS handshake that it holds its key. The name, the dates and the chain are not
  checked. It applies to the control and the data connections of that connection.
- A certificate the system trusts is accepted whether or not one is kept: the kept certificate adds trust, it does not
  restrict the server to it. A different certificate that this computer does not trust either is refused without a
  question, and no password is sent. While a connection to a server is open under a certificate you trusted by hand,
  another connection to the same server without that certificate (or with a different one) is refused until the first is
  disconnected.
- To trust a different certificate, edit the connection and untick **Keep trusted certificate** (the editor shows the
  fingerprint), or change its protocol, host, port or user: the certificate is removed and you are asked again at the
  next connection. The page of the app cannot set a certificate; only the answer to the dialog does.
- Connections that are not saved (the Connect dialog without saving) never keep a certificate: an untrusted one is
  refused; save the connection to be able to trust it.

### Removing by hand

A password whose connection had its host, port or user changed in `sites.json` by hand is not found again by Pairpane:
remove its `sftp-password-…` or `ftps-password-…` entry in your keychain app. To remove everything by hand, quit
Pairpane, delete `sites.json` and the `sftp-password-…` and `ftps-password-…` entries of the service above in your
keychain app.


## Paired devices: sharing and the Inbox

A paired device (Devices screen) appears in the drive menu under "Paired devices" with its status (Checking…, Online,
Offline or Not paired). Choosing it opens its files in the active pane: you can browse, view (F3) and copy (F5) from it, and, where the device
allows writing, copy (F5) and move (F6) to it, rename, delete, create a folder and save from the editor there. Every
copied file is checked with BLAKE3 end to end; a file that did not arrive whole is removed, never left half written.
Files copied from a device, and files a device sends to this computer, get the same "downloaded from elsewhere" marker as
SFTP downloads (on macOS and Windows). Moving from a device
removes the originals only after the copy is verified.

A device with an older Pairpane still lets you browse and copy from it, but changes and moves are refused with "update
Pairpane on that device to change its files".

Uploads to and downloads from a device resume after a dropped connection: if it is back within about 30 seconds, the
transfer goes on from where it was and the file is still checked end to end; otherwise the copy fails as a lost
connection. On the computer that receives an upload, the partial file is kept for up to 60 seconds meanwhile, under its
final name (marked as downloaded from elsewhere on macOS and Windows; Linux has no such mark), and removed when that is over,
when the sending device is unpaired or its sharing changed, when the Inbox is moved, and when Pairpane quits. After a crash
or a power loss a partial file can remain, and it looks like a finished file. With a device whose Pairpane is older, a drop
still fails the copy. A few cases cannot be taken up again and end as a lost connection: the receiving computer had already
finished the file when the reply was lost (the file is there, but the copy reports a failure), the connection drops while
the receiving computer is flushing the finished file, and what was sent again does not arrive in time.

What a device can do on **this** computer is set per device: Devices screen, then **Sharing…**.

- **Inbox only** (the default): the Inbox is a drop box. The device can add new files and folders at its top level
  and inside folders it made there itself (not inside folders that were already there or that another device made).
  Files it sends there lose their "executable" permission, and on macOS and Linux nothing it makes there can be written by
  other users of this computer (on Windows, items take the Inbox folder's own permissions). It can rename,
  delete or replace only what it put there itself, and only until it has been idle for an hour, its own sharing was
  changed, the Inbox was moved, it was unpaired, or Pairpane was restarted; after that the items stay but the device can no longer change
  them. A device can own up to 1,000,000 new items at a time; past that it is told it is busy. Browsing never
  creates the Inbox; while it is missing the device sees it empty.
- **Selected folders**: folders added with the system folder picker, each **Read only** or **Read & write**. In a
  read & write folder the device can add, change and delete files and folders; in a read-only folder every change is
  refused (an upload with "Nothing was copied: the folder on the server cannot be written to", anything else with
  "this folder of the device is read-only"). Nothing can be put at the top of a device, only inside its folders. A
  folder saved as read & write by Pairpane 0.46 is read only until you allow writing again, and a device that had Full
  access there is back to Selected folders until you grant Full access again (neither was asked about then). When you add a folder as read & write, or switch one to read &
  write, Pairpane asks for confirmation (and warns when the folder holds Pairpane's own data folder, since the device
  could then change who is paired); if you decline, nothing is shared or changed. The Inbox always stays a drop
  box, whatever the access level.
- **Full access**: your home folder and the whole disk ("Computer" on macOS and Linux, one "Drive X" per drive on
  Windows), now with changes and deletions. Pairpane asks for confirmation. This is as powerful as letting the device
  run programs as you: it can, for example, change your startup files. Use it only for devices you fully trust. Network
  and other mounted disks under `/` are included. On macOS and Linux,
  the system's `/proc`, `/sys` and `/dev` are left out of every share (a shared folder or a home folder that is `/`
  does not have them either), and `/run` is left out of "Computer" (a folder you share from below `/run`, such as a
  mounted drive, is shown as you chose it). Another proc or sys mount, such as one inside a running chroot, is not
  recognised and is shown like any other folder.

A change applies to the next request of the device, also to transfers that are already running: if a device loses the
right to write while it is sending a file, the transfer stops, usually within about a second (later while the disk is busy writing), and the partial file is removed.
Unpairing a device removes its sharing and closes its connections. Links (symlinks, junctions) inside shared folders are never followed, and Pairpane's own link data
folder (the device key, the paired devices and the sharing settings) is never visible to a device, even with Full access.
Those hidden folders (the link data folder, and `/proc`, `/sys`, `/dev` and, under "Computer", `/run`) also can't be
written: a device can't create, delete, rename or change anything in them. With Full access, or a read & write folder
that holds them, a device can still rename a folder that holds them, which is part of why that much access is like
letting it run programs as you.

### The Inbox location

The Inbox is a `Pairpane` folder in your Downloads folder by default. Pairpane creates it, as a private folder, only when a device first sends a
file or makes a folder there, never by browsing. To use another folder, open Settings, then Devices, then Inbox, and choose **Change…**;
**Reset to default** goes back. Your home folder, a folder that holds it, and the top of a disk cannot be the Inbox
("That folder cannot be the Inbox."). Every paired device can see what is in the Inbox, so when the folder you
choose already has files in it, Pairpane asks first; if you decline, the Inbox is not changed. Do not choose a folder
whose files run on their own, such as a startup or autostart folder. The new location applies to the next request. If a link or a file is at the Inbox path,
it is not followed and the device's writes there fail.

### Free space

An upload or a new folder is refused when the disk it goes to would be left with less than 1 GiB or 2% of its size
free, whichever is larger, but never more than a tenth of the disk (so a small USB stick still takes files). Transfers
that run at the same time are counted together. A transfer that reaches this limit is stopped and its partial file
removed.

### Limits

- If a device loses its ownership in the middle of a job (idle for an hour, its sharing changed, the Inbox moved,
  Pairpane restarted), a partial
  `.pairpane-…part` file can remain in the Inbox.
- A device with write access can still fill the disk down to the free-space limit above.
- On Windows the walk to a folder is based on paths, not on open folders, so a folder swapped for a link at the same
  moment is not always caught as it is on macOS and Linux. Items are still told apart by their file identity (on FAT
  drives a shorter one that can be reused).
- What a device made is recognised by the item's identity and, on macOS and Linux, its creation time. On a file system
  that keeps no creation time, a file that takes the place of a removed one can be taken for it.
- The count of free inodes is not checked; a device can still make many small files until the disk is full of them.
- The name of a hidden item can show up as "already exists" when a device tries to create something with that name.
- Moving files out of a device's Inbox copies them, but the originals that this computer did not put there itself
  cannot be removed.
- A rename, delete or new folder that is already under way on a disk that hangs can still land after the device's access
  was taken away; every change is looked at again right before it starts.
- Choosing a folder that cannot be the Inbox (such as your home folder) may first ask whether to use it, and then refuse.
- A transfer that is cut off by a dropped connection starts again from the beginning; resuming is not there yet.

### Settings file and access

The settings are kept in `link-sharing.json` in the app's link data folder, next to `link-devices.json` (written only by
Pairpane, with owner-only permissions, 0600; do not edit it by hand). A file written by a newer Pairpane is left as it is
and every device falls back to Inbox only, and no new device can be paired until that version is used again; a damaged
file is set aside and the defaults are used. If the Inbox folder is itself a link, it is not followed and the Inbox shows
empty.

Only devices on your local network or VPN that you paired reach these files; an unknown key is refused. Files travel over
the link protocol `pairpane/files/1`.

## Paired devices: sending the clipboard

**Send clipboard to a device…** (Ctrl+Shift+Y, or "Send clipboard to <device>" in the Ctrl+K palette) sends what is on
the clipboard to a paired device. With one paired device it goes there at once; with several the palette lists only
the devices. Text, rich text (HTML with its plain text) and pictures are sent as the device's clipboard. Text and rich
text can be up to 16 MiB, a picture up to 64 MiB (as PNG). The shortcut does nothing while you type in a text field, and
it can be changed in the keymap.

Files and folders copied in a file manager are not sent as a clipboard: they are copied into the device's Inbox, as
ordinary transfers. "Sending N items to <device>…" says how many were queued; they show in the transfers panel, and a
name that the Inbox already holds is asked about there as in any copy. A cut is sent as a copy: the originals stay. One
job is made for each folder the items come from, in the order they first appear, and an item listed twice is sent once.
Nothing is queued, and the device is not connected to, when:

- some items are not files on this computer: a path that is not absolute, or that is not text, or that a pane
  would not open, or an address of another computer in the same list (sending only part of what you copied would be
  wrong), all with "Some items on the clipboard are not files on this computer." The check of the list of addresses is
  made on Linux only, and is best effort there: it is skipped when the list cannot be read in time, or is over 1 MiB, and
  the files that were read are then sent;
- an item is a whole disk ("A whole disk cannot be sent. Copy what is in it instead.");
- the items come from more than 16 folders ("Files from more than 16 folders cannot be sent at once.").

A device whose Pairpane is too old to take files is told to update ("Update Pairpane on <device> to send it files."); a
device that cannot be reached, or that does not have this computer paired, is told so as when its folders are opened. A
clipboard of files is not checked for a password marker (it is not sent as a clipboard), and the clipboard kept in step by
itself never sends files.

The receiving computer puts it on its clipboard and says where it came from: in the window when Pairpane is in front,
otherwise as a system notification. Neither shows what was sent. Control characters other than tab and line ends are
taken out of received text, so a pasted text cannot end a terminal's bracketed paste. A received picture is decoded in
the same confined helper process as thumbnails, never in Pairpane itself.

Whether a device may set this computer's clipboard is set per device: Devices screen, **Sharing…**, **Accept clipboard
from <device>** (on by default). A device that is turned away is told "<device> doesn't accept clipboard from this
computer.". A device with an older Pairpane is reported as needing an update.

- The choice is kept in `link-clipboard.json` in the link data folder (owner-only permissions, 0600). A damaged file is
  kept aside as `link-clipboard.json.bad-<time>` and every device is turned away until you turn one on again; a file
  written by a newer Pairpane is left as it is and every device is turned away, and changes are refused.
- On Linux the clipboard belongs to the program that copied: what a device sent stays on the clipboard while Pairpane
  runs (it keeps running in the tray while a device is paired), unless a clipboard manager keeps it after Pairpane
  quits.
- A picture on this computer's own clipboard is read and encoded as PNG in Pairpane itself, to send it (the system's
  picture format is decoded there too: PNG on Linux, TIFF on macOS, BMP or PNG on Windows).
- A clipboard write that has already started when the sending device gives up can still land; the sender is then told it
  failed.
- Clipboard content travels over the link protocol `pairpane/clip/1`.

### Keeping the clipboards in step

**Keep clipboard in step with <device>** (Devices screen, **Sharing…**, under **Accept clipboard from <device>**) copies
what you copy on this computer to that device by itself, without the shortcut. It is off by default.

- Both computers must turn it on for each other; if only one has, nothing is applied and nothing is shown. Turning it on
  also turns on **Accept clipboard from <device>**, and turning that off turns this off (the box is unavailable while
  accepting is off).
- Text, rich text and pictures are kept in step; files are not. Text with its HTML up to 1 MiB and a picture up to
  8 MiB (as PNG) go by themselves. A larger item is asked about first, in a card that stays until you answer ("Send this
  large clipboard (12 MB) to <device>?"): Send sends it, **Don't send** leaves it, and the same item is not asked about
  again (until Pairpane is restarted). While the window is not in front, a system notification says that a large
  clipboard was not sent; it does not show what it holds.
- Only items that a password manager marks as passwords are left out (never read, never sent). Not every password
  manager marks them, so do not rely on this for secrets. Where Pairpane cannot find out whether an item is marked (the
  system did not answer, or its answer was not understood), the item is treated as a password and not sent.
- What is on the clipboard when you turn it on or start Pairpane is not sent; only what you copy afterwards.
- An item that came from another device is never sent on, so two devices do not pass it back and forth and it does not
  travel from one device to a third.
- An item that arrives this way sets the clipboard without a notice or notification (an item sent with **Send
  clipboard to a device…** still says where it came from).
- A device with an older Pairpane that does not know this is skipped until the link is started again. A device that is
  not reachable, or that does not take this computer's clipboard (it turned that off, or does not have this computer
  paired), is left alone for a while (30 seconds, and 10 minutes, or until you change the choice here); when it can be
  reached again it gets the next item you copy, not the one that is on the clipboard then.
- While it is on for a device, Pairpane looks at this computer's clipboard about once a second, and decodes a picture on
  it in Pairpane itself to send it, as it does for a sent picture. It looks at nothing while no device has it on or the
  device link is not running.
- Limits of what Pairpane can see: on Linux with Wayland a picture is found by its PNG, and a picture whose PNG is over
  8 MiB is neither read nor asked about (send it by hand); formatted text (HTML) that has no plain text beside it is kept
  in step too, found by its HTML (up to 16 MiB, as the text is), and it is looked for about every 5 seconds, as a picture
  is. On Linux with X11 a picture, or formatted text alone, is not kept in step when the program that owns the clipboard
  does not say when it took it (no `TIMESTAMP`), as the text of such a program is. The text of a clipboard is read up to
  16 MiB for this (on X11, from such a program, it is asked of the program for at most that, in the forms the clipboard
  library asks for: UTF-8, plain text, Latin-1; a text that the program gives in pieces is taken as too large and not
  read; a program that takes longer than a fifth of a second to answer is not asked the same again for 5 seconds, so a
  slow one does not hold up the look at every second, and what it holds is not synced meanwhile); a text over 256 KiB is
  read again only every 5 seconds (so that a large text is not read all the time), which is the longest that a change of
  the clipboard can go unseen there, and a smaller one is seen within a second. On Wayland the program that owns the
  clipboard is waited for one second, and a program that holds the clipboard without ever giving what it has is skipped.
  Residual: the clipboard library that reads the item once a change is found has no such deadline or cap, so a program
  that stops in the middle of giving an item can hold the clipboard thread for as long as it takes, and an item that is
  swapped for a larger one between the two looks is read whole (and a picture decoded) before Pairpane finds that it is
  not the one it saw; it is then dropped, not sent.
- A device that you keep the clipboard in step with can replace your clipboard without telling you: an item it sends
  sets the clipboard with no notice. Turn this on only for devices you trust.
- The safeguard is your own choice of the computers you turn this on for: Pairpane on the other computer takes an item
  only when its owner turned this on for yours, but a modified Pairpane there could take what you send regardless of
  that, so turn it on only for computers you trust.
- A password that is sent by hand with **Send clipboard to a device…** is sent as asked, and the receiving computer
  keeps it out of its clipboard history where the system supports that. A device with an older Pairpane cannot take it
  and is reported as needing an update. Where Pairpane could not find out whether the item is a password, it is first
  sent as one, and if the device is too old for that it is sent as an ordinary item.
