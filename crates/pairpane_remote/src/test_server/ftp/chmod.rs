//! `SITE CHMOD <octal> <path>` for the FTP test server: `libunftp` has none, and a client that keeps a file's mode needs
//! one. The path is resolved inside the served folder (the way every other command's is) and nowhere else: `..` is
//! refused, and so is a link that leads out of the folder. On a system without Unix modes the answer is `502`, as from
//! a server that does not have the command.

use std::path::{Component, Path, PathBuf};

use async_trait::async_trait;
use libunftp::options::{Reply, ReplyCode, SiteCommandContext, SiteCommandHandler};
use unftp_core::auth::UserDetail;
use unftp_core::storage::{Metadata, StorageBackend};

/// The handler of `SITE CHMOD` for the folder `root`.
#[derive(Debug)]
pub(super) struct Chmod {
    root: PathBuf,
}

impl Chmod {
    pub(super) fn new(root: PathBuf) -> Self {
        Self { root }
    }
}

#[async_trait]
impl<Storage, User> SiteCommandHandler<Storage, User> for Chmod
where
    Storage: StorageBackend<User> + 'static,
    Storage::Metadata: Metadata,
    User: UserDetail + 'static,
{
    async fn handle(&self, context: &SiteCommandContext<Storage, User>) -> Reply {
        if !cfg!(unix) {
            return Reply::new(ReplyCode::CommandNotImplemented, "SITE CHMOD is not available");
        }

        let Some((mode, path)) = parse(&context.arguments) else {
            return Reply::new(ReplyCode::ParameterSyntaxError, "Usage: SITE CHMOD <octal mode> <path>");
        };
        let Some(target) = resolve(&self.root, &context.cwd, path) else {
            return Reply::new(ReplyCode::FileError, "No such file");
        };

        match set_mode(&target, mode) {
            Ok(()) => Reply::new(ReplyCode::CommandOkay, "Mode changed"),
            Err(_) => Reply::new(ReplyCode::FileError, "Mode not changed"),
        }
    }
}

/// The mode (three or four octal digits) and the path of `CHMOD`'s arguments.
fn parse(arguments: &str) -> Option<(u32, &str)> {
    let (mode, path) = arguments.split_once(' ')?;

    if !(3..=4).contains(&mode.len()) || !mode.bytes().all(|digit| (b'0'..=b'7').contains(&digit)) || path.is_empty() {
        return None;
    }

    Some((u32::from_str_radix(mode, 8).ok()?, path))
}

/// The file `path` names (below `cwd` unless it is absolute) in the folder `root`, if it is there and is inside it: no
/// `..`, and no link that ends outside.
fn resolve(root: &Path, cwd: &Path, path: &str) -> Option<PathBuf> {
    let mut inside = PathBuf::new();

    for part in cwd.join(path).components() {
        match part {
            Component::Normal(name) => inside.push(name),
            Component::RootDir | Component::CurDir => {}
            Component::ParentDir | Component::Prefix(_) => return None,
        }
    }

    let root = root.canonicalize().ok()?;
    let target = root.join(inside).canonicalize().ok()?;

    target.starts_with(&root).then_some(target)
}

#[cfg(unix)]
fn set_mode(path: &Path, mode: u32) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;

    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))
}

#[cfg(not(unix))]
fn set_mode(_path: &Path, _mode: u32) -> std::io::Result<()> {
    Err(std::io::ErrorKind::Unsupported.into())
}

#[cfg(all(test, unix))]
mod tests {
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpStream;
    use std::os::unix::fs::PermissionsExt;

    use super::super::probe::connect;
    use super::super::{FtpSettings, FtpTestServer, Tls};

    fn server(chmod: bool) -> (FtpTestServer, BufReader<TcpStream>) {
        let server = FtpTestServer::start(FtpSettings {
            tls: Tls::Off,
            chmod,
            ..FtpSettings::default()
        });
        let mut control = connect(server.port());

        for command in [None, Some("USER me"), Some("PASS correct horse")] {
            say(&mut control, command);
        }

        (server, control)
    }

    /// The first line of the reply to `command` (or to nothing, for the greeting).
    fn say(control: &mut BufReader<TcpStream>, command: Option<&str>) -> String {
        if let Some(command) = command {
            control
                .get_mut()
                .write_all(format!("{command}\r\n").as_bytes())
                .expect("sent");
        }

        let mut line = String::new();

        control.read_line(&mut line).expect("a reply");

        line
    }

    fn mode(server: &FtpTestServer, name: &str) -> u32 {
        std::fs::metadata(server.root().join(name))
            .expect("metadata")
            .permissions()
            .mode()
            & 0o7777
    }

    #[test]
    fn changes_the_mode_of_a_file_and_a_folder() {
        let (server, mut control) = server(true);

        server.put("docs/a.txt", b"x");

        assert!(say(&mut control, Some("SITE CHMOD 640 /docs/a.txt")).starts_with("200 "));
        assert_eq!(mode(&server, "docs/a.txt"), 0o640);
        assert!(say(&mut control, Some("SITE CHMOD 0700 docs")).starts_with("200 "));
        assert_eq!(mode(&server, "docs"), 0o700);
        assert!(say(&mut control, Some("CWD /docs")).starts_with("250 "));
        assert!(say(&mut control, Some("SITE CHMOD 600 a.txt")).starts_with("200 "));
        assert_eq!(mode(&server, "docs/a.txt"), 0o600);
    }

    #[test]
    fn refuses_parent_folders_links_out_and_bad_arguments() {
        let (server, mut control) = server(true);
        let outside = tempfile::tempdir().expect("temp dir");
        let secret = outside.path().join("secret.txt");

        std::fs::write(&secret, b"x").expect("file");
        std::fs::set_permissions(&secret, std::fs::Permissions::from_mode(0o644)).expect("mode");
        std::os::unix::fs::symlink(&secret, server.root().join("link.txt")).expect("link");
        server.put("docs/a.txt", b"x");

        let name = outside
            .path()
            .file_name()
            .and_then(|name| name.to_str())
            .expect("a name");

        for command in [
            "SITE CHMOD 600 ../secret.txt".to_owned(),
            "SITE CHMOD 600 /docs/../docs/a.txt".to_owned(),
            format!("SITE CHMOD 600 /../{name}/secret.txt"),
            "SITE CHMOD 600 /link.txt".to_owned(),
            "SITE CHMOD 600 /missing.txt".to_owned(),
        ] {
            assert!(say(&mut control, Some(&command)).starts_with("550 "), "{command}");
        }

        for command in [
            "SITE CHMOD",
            "SITE CHMOD 600",
            "SITE CHMOD 999 /docs/a.txt",
            "SITE CHMOD 60 /docs/a.txt",
        ] {
            assert!(say(&mut control, Some(command)).starts_with("501 "), "{command}");
        }

        assert_eq!(
            std::fs::metadata(&secret).expect("metadata").permissions().mode() & 0o7777,
            0o644
        );
        assert_ne!(mode(&server, "docs/a.txt"), 0o600);
    }

    #[test]
    fn is_unknown_when_turned_off() {
        let (server, mut control) = server(false);

        server.put("a.txt", b"x");

        assert!(say(&mut control, Some("SITE CHMOD 600 /a.txt")).starts_with("502 "));
    }
}
