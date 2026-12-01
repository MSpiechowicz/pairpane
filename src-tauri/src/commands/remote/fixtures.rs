//! A server in this process and the app's remote state connected to it, for the tests of the commands. Every file the
//! pool reads or writes is below a temporary home; nothing touches the real `~/.ssh` or agent.

use std::fmt::Debug;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use pairpane_core::archive::Password;
use pairpane_core::model::{
    ConnectOutcome, ConnectTarget, IpcErrorCode, RemoteProtocol, SavedConnectOutcome, SavedSite, SavedSiteInput,
    SecretKind, SiteId,
};
use pairpane_core::ops::MAX_NAME_UNITS;
use pairpane_remote::test_server::{Settings, TestServer, USER};
use pairpane_remote::{
    AgentSource, HostKeyPrompt, MemoryPasswords, Pool, PoolConfig, SITES_FILE, Secret, SiteBook, Timeouts, UnknownHost,
};
use tauri::async_runtime::block_on;
use tempfile::TempDir;

use super::saved::Saved;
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

/// A first connect without a password is asked for one, and a wrong one is asked for again.
pub(in crate::commands) fn assert_asked_twice(first: &ConnectOutcome, wrong: &ConnectOutcome) {
    assert_eq!(
        *first,
        ConnectOutcome::SecretNeeded {
            secret: SecretKind::Password,
            wrong: false,
            other: None,
            reason: None,
        }
    );
    assert_eq!(
        *wrong,
        ConnectOutcome::SecretNeeded {
            secret: SecretKind::Password,
            wrong: true,
            other: None,
            reason: None,
        }
    );
}

/// A pool whose files are all below `home`, and that signs in as `default_user` when a target names no user.
pub(in crate::commands) fn pool_in(home: &Path, default_user: Option<String>) -> Pool {
    Pool::new(PoolConfig {
        home: home.to_owned(),
        system_known_hosts: None,
        ssh_program: None,
        search_ssh: false,
        ssh_config_file: None,
        agent: AgentSource::None,
        default_user,
        timeouts: Timeouts::default(),
    })
    .expect("a pool")
}

/// A running server and the remote state whose pool has its home in a temporary folder.
pub(in crate::commands) struct Fixture {
    pub(in crate::commands) home: TempDir,
    pub(in crate::commands) server: TestServer,
    pub(in crate::commands) remotes: Remotes,
}

impl Fixture {
    pub(in crate::commands) fn new() -> Self {
        Self::with(Settings::default())
    }

    /// A server made as `settings` say.
    pub(in crate::commands) fn with(settings: Settings) -> Self {
        let home = tempfile::tempdir().expect("temp home");
        let pool = pool_in(home.path(), Some(USER.to_owned()));

        Self {
            home,
            server: TestServer::start(settings),
            remotes: Remotes::with(pool),
        }
    }

    /// What the Connect dialog sends to save a connection to this server as `name`.
    pub(in crate::commands) fn input(&self, name: &str) -> SavedSiteInput {
        SavedSiteInput {
            id: None,
            name: name.to_owned(),
            host: "127.0.0.1".to_owned(),
            port: Some(self.server.addr.port()),
            user: Some(USER.to_owned()),
            key_file: None,
            path: None,
            keep_password: true,
            protocol: RemoteProtocol::Sftp,
            accept_plain: false,
            keep_certificate: false,
        }
    }

    pub(in crate::commands) fn target(&self) -> ConnectTarget {
        ConnectTarget {
            host: "127.0.0.1".to_owned(),
            port: Some(self.server.addr.port()),
            user: Some(USER.to_owned()),
            key_file: None,
            protocol: RemoteProtocol::Sftp,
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

/// The saved connections of an app whose settings folder and keychain are in memory: the keychain's own calls are on
/// `passwords`, and the file is `sites.json` of `config`.
pub(in crate::commands) struct Kept {
    pub(in crate::commands) config: TempDir,
    pub(in crate::commands) passwords: Arc<MemoryPasswords>,
    pub(in crate::commands) saved: Saved,
}

impl Kept {
    pub(in crate::commands) fn new() -> Self {
        let config = tempfile::tempdir().expect("temp config");
        let passwords = Arc::new(MemoryPasswords::new());
        let saved = Saved::new(Some(config.path().join(SITES_FILE)), passwords.clone());

        Self {
            config,
            passwords,
            saved,
        }
    }

    pub(in crate::commands) fn file(&self) -> PathBuf {
        self.config.path().join(SITES_FILE)
    }

    pub(in crate::commands) fn book(&self) -> SiteBook {
        SiteBook::new(self.file())
    }

    /// The connection `input` saved, with no password.
    pub(in crate::commands) fn add(&self, input: SavedSiteInput) -> SavedSite {
        block_on(self.saved.save(input)).expect("saved")
    }

    /// A saved connection that has `password` in the keychain, as if it had been remembered earlier.
    pub(in crate::commands) fn add_remembered(&self, input: SavedSiteInput, password: &str) -> SavedSite {
        let site = SavedSite {
            has_password: true,
            ..self.add(input)
        };

        self.passwords.seed(&site, password);
        self.book().put(site.clone()).expect("flagged");

        site
    }

    /// `remote_connect_saved` with `answer` (the kind and text of the secret) and `remember`, `prompt` answering about a new
    /// host key.
    pub(in crate::commands) fn connect(
        &self,
        fixture: &Fixture,
        id: &str,
        answer: Option<(SecretKind, &str)>,
        remember: bool,
        prompt: Arc<dyn HostKeyPrompt>,
    ) -> CommandResult<SavedConnectOutcome> {
        // A secret answers a question: where the test did not get one first, the pool is told it was asked for this kind.
        if let (Some((kind, _)), Ok(pool)) = (answer, fixture.remotes.pool()) {
            pool.assume_asked(&fixture.target(), kind);
        }

        let answer = answer.map(|(kind, text)| Secret {
            kind,
            value: Password::new(text.to_owned()),
        });

        block_on(
            self.saved
                .connect(&fixture.remotes, id.to_owned(), answer, remember, prompt),
        )
    }

    /// The password `text` typed for the connection `id` and kept (`remember`), as a trusting user does; it signed in.
    pub(in crate::commands) fn signed_in(&self, fixture: &Fixture, id: &str, text: &str) -> SavedConnectOutcome {
        let typed = Some((SecretKind::Password, text));
        let done = self.outcome(fixture, id, typed, true, Answers::new(true));

        assert!(matches!(done.outcome, ConnectOutcome::Connected { .. }), "{done:?}");

        done
    }

    /// [`Kept::connect`] that is expected to answer, and what it answered looked at by [`answered`].
    pub(in crate::commands) fn outcome(
        &self,
        fixture: &Fixture,
        id: &str,
        answer: Option<(SecretKind, &str)>,
        remember: bool,
        prompt: Arc<dyn HostKeyPrompt>,
    ) -> SavedConnectOutcome {
        answered(self.connect(fixture, id, answer, remember, prompt), fixture, self)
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

/// What `remote_connect_saved` answered, which must hold no password and nothing of where the settings are (the record has
/// the host and port, and the label the user, as the page is given them); the note is plain, as an error is.
pub(in crate::commands) fn answered(
    result: CommandResult<SavedConnectOutcome>,
    fixture: &Fixture,
    kept: &Kept,
) -> SavedConnectOutcome {
    let outcome = result.expect("an outcome");
    let config = kept.config.path().to_string_lossy().into_owned();

    for text in [serde_json::to_string(&outcome).expect("json"), format!("{outcome:?}")] {
        assert!(!text.contains(PASSWORD) && !text.contains("an old password"), "{text}");
        assert!(!text.contains(&config), "{text}");
    }

    assert_plain(outcome.note.as_deref().unwrap_or_default(), fixture, kept);

    outcome
}

/// `text` (a note or a refusal) holds no password, no host, port or user and nothing of where the settings are, and the
/// file holds no password either.
pub(in crate::commands) fn assert_plain(text: &str, fixture: &Fixture, kept: &Kept) {
    let port = fixture.server.addr.port().to_string();
    let config = kept.config.path().to_string_lossy().into_owned();

    for secret in [PASSWORD, "an old password", "127.0.0.1", &port, "me@", &config] {
        assert!(!text.contains(secret), "{secret}: {text}");
    }

    let file = fs::read(kept.file()).unwrap_or_default();

    assert!(!String::from_utf8_lossy(&file).contains(PASSWORD));
}

/// The refusal's text and code, with the same care.
pub(in crate::commands) fn refused(
    result: CommandResult<SavedConnectOutcome>,
    fixture: &Fixture,
    kept: &Kept,
) -> (IpcErrorCode, String) {
    let error = result.expect_err("refused");
    let text = serde_json::to_value(&error).expect("json")["message"]
        .as_str()
        .expect("a text")
        .to_owned();

    assert_plain(&text, fixture, kept);

    (error.code(), text)
}

pub(in crate::commands) fn site_of(outcome: &SavedConnectOutcome) -> SavedSite {
    outcome.site.clone().expect("the record")
}

pub(in crate::commands) fn connected_site(outcome: &SavedConnectOutcome) -> SiteId {
    match outcome.outcome {
        ConnectOutcome::Connected { site, .. } => site,
        ref other => panic!("expected a connection, got {other:?}"),
    }
}

/// Where the user's locked key is kept (its folder is made).
pub(in crate::commands) fn key_path(fixture: &Fixture) -> std::path::PathBuf {
    let folder = fixture.home.path().join(".ssh");

    fs::create_dir_all(&folder).expect("folder");

    folder.join("id_ed25519")
}

/// A prompt that changes the saved connection while the user is asked about the key, as the page could.
pub(in crate::commands) struct Changes {
    pub(in crate::commands) book: SiteBook,
    pub(in crate::commands) id: String,
    pub(in crate::commands) forget: bool,
}

impl HostKeyPrompt for Changes {
    fn trust_new(&self, _question: &UnknownHost) -> bool {
        if self.forget {
            self.book.remove(&self.id).expect("forgotten");
        } else {
            let mut site = self.book.get(&self.id).expect("record");

            site.user = Some("other".to_owned());
            self.book.put(site).expect("changed");
        }

        true
    }
}

/// What the Connect dialog sends to save a connection to a server of no test's: nothing connects to it.
pub(in crate::commands) fn plain(name: &str) -> SavedSiteInput {
    SavedSiteInput {
        id: None,
        name: name.to_owned(),
        host: "files.example".to_owned(),
        port: Some(2222),
        user: Some("me".to_owned()),
        key_file: None,
        path: None,
        keep_password: true,
        protocol: RemoteProtocol::Sftp,
        accept_plain: false,
        keep_certificate: false,
    }
}

/// The code and text of a refusal, which must name neither the server, nor the user, nor where the file is.
pub(in crate::commands) fn refusal<T: Debug>(result: CommandResult<T>, kept: &Kept) -> (IpcErrorCode, String) {
    let error = result.expect_err("refused");
    let text = serde_json::to_value(&error).expect("serializable")["message"]
        .as_str()
        .expect("a text")
        .to_owned();

    for secret in ["files.example", "2222", &*kept.config.path().to_string_lossy()] {
        assert!(!text.contains(secret), "{text}");
    }

    (error.code(), text)
}
