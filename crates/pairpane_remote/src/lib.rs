//! Remote sites for Pairpane: browsing a server over SFTP, FTPS or FTP, behind the file-system layer's [`RemoteFs`] trait. No
//! Tauri dependency; the app (`src-tauri`) wires a [`Pool`] to its commands and to the question it asks about a new host key.
//!
//! - [`Pool`]: connect (a user may have to give a password or a key's passphrase), the [`RemoteFs`] of a connected site,
//!   disconnect, the hosts of `~/.ssh/config`, shut down.
//! - Host keys are checked against `~/.ssh/known_hosts` and the system's `ssh_known_hosts` (see [`HostKeyPrompt`]); a
//!   key that changed is never trusted.
//! - Sign-in tries the ssh-agent, the key files, then the password. A secret is used for what it was asked for: a
//!   passphrase only opens a key file here and is never sent to the server, a password is only sent.
//! - A connection that drops is opened again by the next call, without a question; every call ends within its time
//!   limit ([`Timeouts`]) even when the server is silent.
//! - Errors are `io::Error`s with fixed messages: no host, user, path or secret is in one, so they can be shown and
//!   logged as they are. Secrets are held as [`Password`](pairpane_core::archive::Password) (zeroized, hidden from `Debug`)
//!   and are never logged.
//!
//! - Where a host leads is asked of OpenSSH itself (`ssh -G`, a fixed program with an explicit argument list, never a
//!   shell; see [`PoolConfig::ssh_program`]): the `HostName`, `User`, `Port`, `IdentityFile`s, the `known_hosts` files, the
//!   `HostKeyAlias`, `StrictHostKeyChecking`, `HashKnownHosts`, `IdentityAgent`, `BatchMode`, `NumberOfPasswordPrompts` and
//!   the options that switch a way of signing in on or off are its answer (`ssh -G` runs with the app's environment). A host it would reach through a proxy (`ProxyJump`, `ProxyCommand`), or whose keys are judged by a
//!   `RevokedHostKeys` file or a `KnownHostsCommand`, is refused with `Unsupported`, never connected to directly. Without
//!   OpenSSH the host, user and port are used as typed, but only for a user who has no `~/.ssh/config`: with one, every
//!   connect is refused until OpenSSH is installed.
//!
//! - Saved connections (see [`SiteBook`]): SFTP, FTPS and FTP connections, kept in a file of the settings folder; a password
//!   only in the system keychain ([`PasswordStore`]; never in a file, a log, an error or a `Debug` text, and never for plain
//!   FTP). [`Pool::connect_saved`] offers the saved password only when the server asks for a password. A saved FTPS
//!   connection may also keep the certificate the user chose to trust although the system does not ([`CertPin`], the
//!   SHA-256 of it): [`refused_certificate`] tells the app that the user may be asked ([`HostKeyPrompt::trust_certificate`]
//!   is what asks), and the pin is given to [`Pool::connect_pinned`] or [`Pool::connect_saved`] from then on. A certificate
//!   the system reports as revoked is never accepted, nor is a different one that the system does not trust either.
//!
//! - FTP and FTPS (see the `ftp` module): FTPS is explicit (`AUTH TLS`, with the data connections encrypted too) and is what a
//!   user gets by default; plain FTP is only used when it was chosen. A certificate the system does not trust is refused
//!   (`PermissionDenied`), a server that cannot do TLS is never used in the clear in place of FTPS, and the password is only
//!   sent after the TLS is up. Listings are read with limits of their own (a hostile server cannot hang the app or fill its
//!   memory), through `MLSD` when the server has it and `LIST` when not. The password a user gave is kept (zeroized) by the
//!   site to open its connections again, never written anywhere. A site browses, downloads, uploads, renames, makes folders
//!   and removes (what FTP cannot do exactly is documented on `RemoteFs`); a file is given its mode and time where the server
//!   has `SITE CHMOD` and `MFMT`. Items are moved to or from a server only when it has `MLST`; without it they are copied.
//!
//! - Attached sites (see [`Attached`] and [`Pool::attach`]): a site that another crate runs, such as a paired device, is held
//!   in the pool beside the servers. It shares their ids, their limit ([`MAX_SITES`]), their disconnect, their idle close and
//!   their shut down; this crate knows nothing of what it connects to.
//!
//! Not supported yet: a proxy, a two-step sign-in, the Windows ssh-agents, and key certificates.

mod agent;
mod allowed;
mod attached;
mod auth;
mod config;
mod error;
mod ftp;
mod held;
mod keychain;
mod known_hosts;
mod link;
mod names;
mod pattern;
mod pin;
mod plan;
mod pool;
mod questions;
mod regular;
mod resolve;
mod runtime;
mod saved;
mod saved_check;
mod saved_connect;
mod sftp;
mod sftp_change;
mod sftp_files;
mod sftp_task;
mod sftp_write;
mod site;
mod suggestions;
mod terms;
mod verify;

#[cfg(any(test, feature = "test-server"))]
pub mod test_server;

#[cfg(test)]
mod keychain_tests;
#[cfg(test)]
mod known_hosts_tests;
#[cfg(test)]
mod pin_tests;
#[cfg(test)]
mod saved_file_tests;
#[cfg(test)]
mod saved_ftp_tests;
#[cfg(test)]
mod saved_tests;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod verify_tests;

pub use agent::AgentSource;
pub use attached::Attached;
pub use auth::Secret;
pub use config::{PoolConfig, Timeouts};
pub use keychain::{KEYCHAIN_SERVICE, KeychainError, KeychainPasswords, PasswordStore};
#[cfg(any(test, feature = "test-server"))]
pub use keychain::{MemoryMode, MemoryPasswords};
pub use pin::{CertPin, CertProblem, UntrustedCertificate, refused_certificate};
pub use pool::{MAX_SITES, Pool};
pub use saved::{MAX_SAVED, MAX_SAVED_FILE_BYTES, MAX_SAVED_NAME_CHARS, SITES_FILE, SiteBook};
pub use saved_check::{new_site_id, same_server, site_from, valid_site_id};
pub use verify::{HostKeyPrompt, UnknownHost};
