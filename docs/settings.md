# Settings

Pairpane reads a few settings from `settings.json` in its configuration folder (on Linux
`~/.config/com.mspiechowicz.pairpane/`, on macOS `~/Library/Application Support/com.mspiechowicz.pairpane/`, on Windows
`%APPDATA%\com.mspiechowicz.pairpane\`). **Settings > Edit Settings…**
creates the file with the defaults if it is not there and opens it in your system's editor for JSON files. Pairpane
never writes it after that; it is read again every time it is needed, so a change applies at once.

```json
{
  "version": 1,
  "editor": { "program": "", "args": ["{file}"] }
}
```

The rest is set in the app: **Settings > Settings…** (or "Settings…" in the command palette) has the theme, the
columns the panes show, hidden files, the confirmations that can be turned off (moving to the Trash, the target of a
copy or move, quitting while transfers run; deleting for good always asks) and whether updates are looked for at
start. Those are kept with the session in Pairpane's own state file, not in `settings.json`, which only you write.

Unknown keys are refused (a typo is reported instead of being ignored); a top-level `"$comment"` is allowed for notes.
The file may be at most 64 KiB, and it may be a link (for a dotfiles folder).

## External editor (F4)

With `editor.program` empty, F4 opens the built-in editor. With a program set, F4 starts it on the file under the
cursor:

- `program` is a bare name looked up on `PATH` (`code`, `zed`, `gedit`) or an absolute path. On macOS and Windows an
  absolute path is the safer choice: apps started from the Dock or the Start menu get a short `PATH`. On Windows give
  the `.exe` (for VS Code `C:\Users\you\AppData\Local\Programs\Microsoft VS Code\Code.exe`), not a `.cmd` wrapper.
- `args` are passed as they are, one argument each, without a shell. An argument that is exactly `{file}` is replaced
  by the file's absolute path; without one, the path is added as the last argument.
- The first time a program and its arguments are to be started in a run, Pairpane asks you to allow it. A refusal holds
  until the settings file changes.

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
Offline or Not paired). Choosing it opens its files in the active pane: you can browse, view (F3) and copy (F5) from it.
Copied files are checked with BLAKE3 end to end and get the same "downloaded from elsewhere" marker as SFTP downloads.
In this version a device is read-only: F6 (move) from a device, and any change there (upload, delete, rename, new folder,
saving from the editor), are refused with "A paired device does not take changes yet."; copy instead of moving.

What a device sees on **this** computer is set per device: Devices screen, then **Sharing…**.

- **Inbox only** (the default): the Inbox, `~/Downloads/Pairpane`. Browsing never creates it; while it is missing the
  device sees it empty.
- **Selected folders**: folders added with the system folder picker, each read-only or read & write (writing comes in a
  later version, so a device cannot change them yet).
- **Full access**: your home folder and the whole disk ("Computer" on macOS and Linux, one "Drive X" per drive on
  Windows). Pairpane asks for confirmation. Network and other mounted disks under `/` are included. On macOS and Linux,
  the system's `/proc`, `/sys` and `/dev` are left out of every share (a shared folder or a home folder that is `/`
  does not have them either), and `/run` is left out of "Computer" (a folder you share from below `/run`, such as a
  mounted drive, is shown as you chose it). Another proc or sys mount, such as one inside a running chroot, is not
  recognised and is shown like any other folder.

A change applies to the next request of the device, also to transfers that are already running. Unpairing a device
removes its sharing. Links (symlinks, junctions) inside shared folders are never followed, and Pairpane's own link data
folder (the device key, the paired devices and the sharing settings) is never visible to a device, even with Full access.

The settings are kept in `link-sharing.json` in the app's link data folder, next to `link-devices.json` (written only by
Pairpane, with owner-only permissions, 0600; do not edit it by hand). A file written by a newer Pairpane is left as it is
and every device falls back to Inbox only, and no new device can be paired until that version is used again; a damaged
file is set aside and the defaults are used. If the Inbox folder is itself a link, it is not followed and the Inbox shows
empty.

Only devices on your local network or VPN that you paired reach these files; an unknown key is refused. Files travel over
the link protocol `pairpane/files/1`, which is read-only in this version.
