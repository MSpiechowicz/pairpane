//! A server in this process and the app's remote state connected to it, for the tests of the commands. Every file the
//! pool reads or writes is below a temporary home; nothing touches the real `~/.ssh` or agent.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use pairpane_core::model::{ConnectOutcome, ConnectTarget, IpcErrorCode, SecretKind, SiteId};
use pairpane_core::ops::MAX_NAME_UNITS;
use pairpane_remote::test_server::{Settings, TestServer, USER};
use pairpane_remote::{AgentSource, HostKeyPrompt, Pool, PoolConfig, Timeouts, UnknownHost};
use tauri::async_runtime::block_on;
use tempfile::TempDir;

use super::{Reads, Remotes, ThreadCap};
use crate::error::{CommandError, CommandResult};

/// The password the server accepts by default.
pub(in crate::commands) const PASSWORD: &str = "correct horse";

/// A prompt that answers as told and counts its questions.
pub(in crate::commands) struct Answers {
    pub(in crate::commands) trust: bool,
    pub(in crate::commands) asked: AtomicUsize,
}

impl Answers {
    pub(in crate::commands) fn new(trust: bool) -> Arc<Self> {
        Arc::new(Self {
            trust,
            asked: AtomicUsize::new(0),
        })
    }
}

impl HostKeyPrompt for Answers {
    fn trust_new(&self, _question: &UnknownHost) -> bool {
        self.asked.fetch_add(1, Ordering::Relaxed);

        self.trust
    }
}

/// A running server and the remote state whose pool has its home in a temporary folder.
pub(in crate::commands) struct Fixture {
    pub(in crate::commands) home: TempDir,
    pub(in crate::commands) server: TestServer,
    pub(in crate::commands) remotes: Remotes,
}

impl Fixture {
    pub(in crate::commands) fn new() -> Self {
        let home = tempfile::tempdir().expect("temp home");
        let pool = Pool::new(PoolConfig {
            home: home.path().to_owned(),
            system_known_hosts: None,
            ssh_program: None,
            search_ssh: false,
            ssh_config_file: None,
            agent: AgentSource::None,
            default_user: Some(USER.to_owned()),
            timeouts: Timeouts::default(),
        })
        .expect("a pool");

        Self {
            home,
            server: TestServer::start(Settings::default()),
            remotes: Remotes::with(pool),
        }
    }

    pub(in crate::commands) fn target(&self) -> ConnectTarget {
        ConnectTarget {
            host: "127.0.0.1".to_owned(),
            port: Some(self.server.addr.port()),
            user: Some(USER.to_owned()),
            key_file: None,
        }
    }

    /// `remote_connect` with `password` (when there is one) as the answer, and `prompt` answering about a new host key.
    pub(in crate::commands) fn connect(
        &self,
        password: Option<&str>,
        prompt: &Arc<Answers>,
    ) -> CommandResult<ConnectOutcome> {
        let answer = password.map(|text| (SecretKind::Password, text));

        self.answer(answer, prompt)
    }

    /// `remote_connect` with the secret `(kind, text)` as the answer to a question of that kind.
    pub(in crate::commands) fn answer(
        &self,
        answer: Option<(SecretKind, &str)>,
        prompt: &Arc<Answers>,
    ) -> CommandResult<ConnectOutcome> {
        // A secret answers a question: where the test did not get one first, the pool is told it was asked for this kind.
        if let (Some((kind, _)), Ok(pool)) = (answer, self.remotes.pool()) {
            pool.assume_asked(&self.target(), kind);
        }

        block_on(self.remotes.connect(
            self.target(),
            answer.map(|(_, text)| text.to_owned()),
            answer.map(|(kind, _)| kind),
            Arc::clone(prompt) as Arc<dyn HostKeyPrompt>,
        ))
    }

    /// A connected site, as the password and a trusting prompt make one.
    pub(in crate::commands) fn site(&self) -> SiteId {
        match self.connect(Some(PASSWORD), &Answers::new(true)).expect("connected") {
            ConnectOutcome::Connected { site, .. } => site,
            other => panic!("expected a connection, got {other:?}"),
        }
    }
}

/// The remote state of an app whose pool could not be made.
pub(in crate::commands) fn without_pool() -> Remotes {
    Remotes {
        pool: None,
        connects: ThreadCap::default(),
        changes: ThreadCap::default(),
        reads: Reads::default(),
    }
}

/// The time, in milliseconds since the Unix epoch, that [`served`] gives its file.
pub(in crate::commands) const SEEN: i64 = 1_000_000_000_000;

/// A server with `data/<name>` holding `bytes`, last modified at [`SEEN`], and a site connected to it.
pub(in crate::commands) fn served(name: &str, bytes: &[u8]) -> (Fixture, SiteId) {
    let fixture = Fixture::new();
    fixture.server.put(&format!("data/{name}"), bytes);
    let file = std::fs::File::options()
        .write(true)
        .open(fixture.server.root.path().join("data").join(name))
        .expect("the file");
    file.set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_millis(SEEN as u64))
        .expect("a time");
    let site = fixture.site();

    (fixture, site)
}

/// What a refusal says, which must name neither the server nor where it keeps its files.
pub(in crate::commands) fn said(error: &CommandError, fixture: &Fixture) -> String {
    let text = format!("{error:?}");

    assert!(!text.contains("127.0.0.1"), "{text}");
    assert!(!text.contains(&*fixture.server.root.path().to_string_lossy()), "{text}");

    text
}

/// The names a server item may not have, as a path of one part.
pub(in crate::commands) fn bad_names() -> Vec<String> {
    let mut bad: Vec<String> = [
        "",
        ".",
        "..",
        "a/b",
        "/etc",
        "nul\0",
        "a\\b",
        "a\\..\\..\\x",
        "...",
        "x.",
        "x ",
        "x. .",
        "D:",
        "a::$DATA",
        "LONGNA~1.TXT",
    ]
    .map(ToOwned::to_owned)
    .into();

    bad.push("x".repeat(MAX_NAME_UNITS + 1));
    bad.push("é".repeat(MAX_NAME_UNITS / 2 + 1));

    bad
}

pub(in crate::commands) const BAD_FOLDERS: [&str; 6] = ["", "relative", "/a/../b", "/a//b", "/a/", "/nul\0"];

/// What opening something that is not a regular file of the server says (folder `folder`, nothing at `missing.txt`), and,
/// on Unix where a test can make one, what a link at `link` says: the name, the code and words in the text.
pub(in crate::commands) fn not_files(link: &'static str) -> Vec<(&'static str, IpcErrorCode, &'static str)> {
    let link = (
        link,
        IpcErrorCode::InvalidInput,
        "this is a link on the server: only regular files are opened",
    );

    [
        (
            "folder",
            IpcErrorCode::InvalidInput,
            "this is a folder on the server: only regular files are opened",
        ),
        (
            "missing.txt",
            IpcErrorCode::NotFound,
            "This file or its folder no longer exists on the server.",
        ),
    ]
    .into_iter()
    .chain(cfg!(unix).then_some(link))
    .collect()
}
