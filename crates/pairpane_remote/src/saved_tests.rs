//! The file of saved connections: what is kept, what is refused, and that a file that cannot be used is never changed.

use std::fs;
use std::io::ErrorKind;
use std::path::PathBuf;

use pairpane_core::model::{RemoteProtocol, SavedSite, SavedSiteInput, sites_file_bytes};
use pretty_assertions::assert_eq;
use tempfile::TempDir;

use crate::{MAX_SAVED, MAX_SAVED_FILE_BYTES, SiteBook, new_site_id, same_server, site_from, valid_site_id};

pub(crate) const NOT_KNOWN: &str = "This saved connection is not known.";
pub(crate) const DAMAGED: &str = "The saved connections could not be read (sites.json in the settings folder is damaged), so they \
                       cannot be changed. Move the file away to start again.";
pub(crate) const NEWER: &str =
    "The saved connections were written by a newer version of Pairpane, so they cannot be changed here.";

pub(crate) struct Rig {
    pub(crate) dir: TempDir,
    pub(crate) book: SiteBook,
}

impl Rig {
    pub(crate) fn new() -> Self {
        let dir = tempfile::tempdir().expect("temp dir");
        let book = SiteBook::new(dir.path().join("settings").join("sites.json"));

        Self { dir, book }
    }

    pub(crate) fn file(&self) -> PathBuf {
        self.dir.path().join("settings").join("sites.json")
    }

    pub(crate) fn folder(&self) -> PathBuf {
        self.dir.path().join("settings")
    }

    pub(crate) fn bytes(&self) -> Vec<u8> {
        fs::read(self.file()).expect("the file")
    }

    pub(crate) fn write(&self, bytes: &[u8]) {
        fs::create_dir_all(self.folder()).expect("folder");
        fs::write(self.file(), bytes).expect("file");
    }

    /// Names in the folder, sorted.
    pub(crate) fn names(&self) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(self.folder())
            .expect("folder")
            .map(|entry| entry.expect("entry").file_name().to_string_lossy().into_owned())
            .collect();

        names.sort();
        names
    }

    /// The text of what a put, a remove and a list say about a file that cannot be used; the file stays as it was.
    pub(crate) fn assert_unusable(&self, text: &str) {
        let before = fs::read(self.file()).ok();
        let errors = [
            self.book.list().expect_err("listed"),
            self.book.put(site("Another")).expect_err("put"),
            self.book.remove(&new_site_id().expect("id")).expect_err("removed"),
        ];

        for error in errors {
            assert_eq!(error.kind(), ErrorKind::InvalidData);
            assert_eq!(error.to_string(), text);
            assert!(!error.to_string().contains(self.dir.path().to_str().expect("utf-8")));
        }

        assert_eq!(fs::read(self.file()).ok(), before);
    }
}

pub(crate) fn input(name: &str) -> SavedSiteInput {
    SavedSiteInput {
        id: None,
        name: name.to_owned(),
        host: "files.example".to_owned(),
        port: Some(2222),
        user: Some("me".to_owned()),
        key_file: Some("~/.ssh/id_work".to_owned()),
        path: Some("/srv/data".to_owned()),
        keep_password: false,
        protocol: RemoteProtocol::Sftp,
        accept_plain: false,
        keep_certificate: false,
    }
}

pub(crate) fn site(name: &str) -> SavedSite {
    site_from(input(name), new_site_id().expect("id"), false).expect("a valid record")
}

#[test]
fn records_round_trip_sorted_by_name_ignoring_case_then_id() {
    let rig = Rig::new();
    let (b, a, c) = (site("beta"), site("Alpha"), site("Charlie"));

    assert_eq!(rig.book.list().expect("nothing yet"), Vec::new());
    assert!(!rig.folder().exists(), "reading makes nothing");

    for each in [&b, &a, &c] {
        rig.book.put(each.clone()).expect("saved");
    }

    assert_eq!(rig.book.list().expect("listed"), vec![a.clone(), b.clone(), c]);
    assert_eq!(rig.book.get(&b.id).expect("got"), b);
    assert_eq!(rig.names(), ["sites.json"]);

    let text = String::from_utf8(rig.bytes()).expect("text");

    assert!(text.starts_with("{\"version\":1,\"sites\":["), "{text}");
    assert_eq!(text.lines().count(), 5);
    assert!(text.contains("\"hasPassword\":false") && text.contains("\"keyFile\":\"~/.ssh/id_work\""));
}

#[test]
fn a_record_is_replaced_by_its_id_and_removed() {
    let rig = Rig::new();
    let first = site("Work");
    let other = site("Home");

    rig.book.put(first.clone()).expect("saved");
    rig.book.put(other.clone()).expect("saved");

    let changed = SavedSite {
        name: "WORK".to_owned(),
        has_password: true,
        ..first.clone()
    };

    // Its own name, in other letters, is not another one's.
    rig.book.put(changed.clone()).expect("replaced");
    assert_eq!(rig.book.list().expect("listed"), vec![other.clone(), changed]);

    rig.book.remove(&first.id).expect("removed");
    assert_eq!(rig.book.list().expect("listed"), vec![other]);
    assert_eq!(rig.book.remove(&first.id).expect_err("gone").to_string(), NOT_KNOWN);
    assert_eq!(rig.book.get(&first.id).expect_err("gone").kind(), ErrorKind::NotFound);
}

#[test]
fn a_second_connection_cannot_take_a_name_in_other_letters() {
    let rig = Rig::new();

    rig.book.put(site("Work")).expect("saved");

    let error = rig.book.put(site("wORK")).expect_err("taken");

    assert_eq!(error.kind(), ErrorKind::InvalidInput);
    assert_eq!(error.to_string(), "A saved connection with this name exists already.");
    assert_eq!(rig.book.list().expect("listed").len(), 1);
}

#[test]
fn what_is_not_a_valid_record_is_refused_with_its_text() {
    type Change = fn(&mut SavedSiteInput);

    let cases: [(Change, &str); 20] = [
        (|i| i.name = "   ".to_owned(), "Enter a name for the connection."),
        (|i| i.name = "x".repeat(101), "The name is longer than 100 characters."),
        (
            |i| i.name = "a\u{7}b".to_owned(),
            "The name has characters that cannot be shown.",
        ),
        (
            |i| i.name = "a\u{200B}b".to_owned(),
            "The name has characters that cannot be shown.",
        ),
        (
            |i| i.name = "a\u{202E}b".to_owned(),
            "The name has characters that cannot be shown.",
        ),
        (
            |i| i.name = "a\u{2067}b".to_owned(),
            "The name has characters that cannot be shown.",
        ),
        (
            |i| i.name = "a\u{FEFF}b".to_owned(),
            "The name has characters that cannot be shown.",
        ),
        (|i| i.host = String::new(), "the host name is not valid"),
        (|i| i.host = "-oProxyCommand".to_owned(), "the host name is not valid"),
        (|i| i.host = "a b".to_owned(), "the host name is not valid"),
        (|i| i.port = Some(0), "the port is not valid"),
        (|i| i.user = Some("a@b".to_owned()), "the user name is not valid"),
        (|i| i.user = Some("-x".to_owned()), "the user name is not valid"),
        (
            |i| i.key_file = Some("a\nb".to_owned()),
            "The key file path is not valid.",
        ),
        (
            |i| i.key_file = Some("k".repeat(1025)),
            "The key file path is not valid.",
        ),
        (
            |i| i.path = Some("relative".to_owned()),
            "The start folder must be an absolute path on the server.",
        ),
        (
            |i| i.path = Some("/a/../b".to_owned()),
            "The start folder must be an absolute path on the server.",
        ),
        (
            |i| i.path = Some("/a/".to_owned()),
            "The start folder must be an absolute path on the server.",
        ),
        (
            |i| i.path = Some(format!("/{}", "p".repeat(1024))),
            "The start folder must be an absolute path on the server.",
        ),
        (|i| i.host = "x".repeat(256), "the host name is not valid"),
    ];

    for (change, text) in cases {
        let mut bad = input("Work");

        change(&mut bad);

        let error = site_from(bad.clone(), new_site_id().expect("id"), false).expect_err("refused");

        assert_eq!(error.kind(), ErrorKind::InvalidInput, "{bad:?}");
        assert_eq!(error.to_string(), text, "{bad:?}");
    }

    for id in [
        "",
        "XYZ",
        &"A".repeat(32),
        &"a".repeat(31),
        &"a".repeat(33),
        &"g".repeat(32),
    ] {
        let error = site_from(input("Work"), id.to_owned(), false).expect_err("a bad id");

        assert_eq!(error.to_string(), NOT_KNOWN);
    }
}

#[test]
fn a_name_may_not_hold_a_character_the_page_writes_out_and_may_hold_the_ones_next_to_them() {
    let hidden = [
        '\u{00AD}',
        '\u{061C}',
        '\u{180E}',
        '\u{200B}',
        '\u{200F}',
        '\u{2028}',
        '\u{2029}',
        '\u{202A}',
        '\u{202E}',
        '\u{2060}',
        '\u{2062}',
        '\u{2064}',
        '\u{2066}',
        '\u{2069}',
        '\u{206A}',
        '\u{206F}',
        '\u{FEFF}',
        '\u{E0000}',
        '\u{E0020}',
        '\u{E007F}',
    ];

    for c in hidden {
        let error = site_from(
            SavedSiteInput {
                name: format!("a{c}b"),
                ..input("Work")
            },
            new_site_id().expect("id"),
            false,
        )
        .expect_err("refused");

        assert_eq!(
            error.to_string(),
            "The name has characters that cannot be shown.",
            "U+{:04X}",
            c as u32
        );
    }

    // Letters and marks of other scripts, spaces that show, and what is just past each range stay.
    for name in [
        "Zażółć gęślą",
        "日本語",
        "a\u{202F}b",
        "a\u{2065}b",
        "a\u{2070}b",
        "a\u{00AC}b",
        "a\u{E0080}b",
        "😀",
    ] {
        let site = site_from(
            SavedSiteInput {
                name: name.to_owned(),
                ..input("Work")
            },
            new_site_id().expect("id"),
            false,
        );

        assert!(site.is_ok(), "{name:?}");
    }
}

#[test]
fn a_refusal_reads_and_writes_nothing() {
    let rig = Rig::new();
    let unnormal = SavedSite {
        name: " Work ".to_owned(),
        ..site("Work")
    };
    let bad_id = SavedSite {
        id: "nope".to_owned(),
        ..site("Work")
    };

    for refused in [unnormal, bad_id] {
        assert_eq!(
            rig.book.put(refused).expect_err("refused").kind(),
            ErrorKind::InvalidInput
        );
    }

    for id in ["", "nope", &"A".repeat(32)] {
        assert_eq!(rig.book.get(id).expect_err("bad id").to_string(), NOT_KNOWN);
        assert_eq!(rig.book.remove(id).expect_err("bad id").kind(), ErrorKind::InvalidInput);
    }

    assert!(!rig.folder().exists());
}

#[test]
fn a_record_is_normalized_the_same_each_time() {
    let made = site_from(
        SavedSiteInput {
            id: Some("ignored".to_owned()),
            name: "  Work  ".to_owned(),
            host: " Files.Example ".to_owned(),
            port: None,
            user: Some("  ".to_owned()),
            key_file: Some(String::new()),
            path: Some("  ".to_owned()),
            keep_password: true,
            protocol: RemoteProtocol::Sftp,
            accept_plain: false,
            keep_certificate: false,
        },
        "0123456789abcdef0123456789abcdef".to_owned(),
        true,
    )
    .expect("valid");

    assert_eq!(
        made,
        SavedSite {
            id: "0123456789abcdef0123456789abcdef".to_owned(),
            name: "Work".to_owned(),
            host: "Files.Example".to_owned(),
            port: None,
            user: None,
            key_file: None,
            path: None,
            has_password: true,
            protocol: RemoteProtocol::Sftp,
            certificate: None,
            plain_accepted: false,
        }
    );

    let limits = SavedSiteInput {
        name: "é".repeat(100),
        path: Some("/".to_owned()),
        user: Some(" me ".to_owned()),
        ..input("x")
    };

    assert_eq!(
        site_from(limits, new_site_id().expect("id"), false)
            .expect("valid")
            .user
            .as_deref(),
        Some("me")
    );
}

#[test]
fn servers_are_the_same_by_host_ignoring_ascii_case_port_and_user() {
    let base = site("Work");
    let with = |change: fn(&mut SavedSite)| {
        let mut other = site("Other");

        change(&mut other);
        other
    };

    assert!(same_server(&base, &with(|_| {})));
    assert!(same_server(&base, &with(|s| s.host = "FILES.example".to_owned())));
    assert!(same_server(&base, &with(|s| s.key_file = None)));
    assert!(!same_server(&base, &with(|s| s.host = "other.example".to_owned())));
    assert!(!same_server(&base, &with(|s| s.port = None)));
    assert!(!same_server(&base, &with(|s| s.port = Some(22))));
    assert!(!same_server(&base, &with(|s| s.user = Some("Me".to_owned()))));
    assert!(!same_server(&base, &with(|s| s.user = None)));
}

#[test]
fn ids_are_32_lowercase_hex_digits_and_all_different() {
    let ids: Vec<String> = (0..50).map(|_| new_site_id().expect("id")).collect();

    assert!(ids.iter().all(|id| valid_site_id(id)));
    assert_eq!(ids.iter().collect::<std::collections::HashSet<_>>().len(), 50);
    assert!(!valid_site_id(&ids[0].to_uppercase()));
}

pub(crate) fn many(count: usize) -> Vec<SavedSite> {
    (0..count).map(|index| site(&format!("Site {index:03}"))).collect()
}

#[test]
fn at_most_200_are_kept() {
    let rig = Rig::new();

    rig.write(&sites_file_bytes(&many(MAX_SAVED)).expect("bytes"));

    let before = rig.bytes();
    let error = rig.book.put(site("One more")).expect_err("full");

    assert_eq!(error.kind(), ErrorKind::InvalidInput);
    assert_eq!(error.to_string(), "There are 200 saved connections; forget one first.");
    assert_eq!(rig.bytes(), before);

    // A record that is there already can still be changed.
    let first = rig.book.list().expect("listed").remove(0);

    rig.book
        .put(SavedSite {
            has_password: true,
            ..first
        })
        .expect("replaced");
    assert_eq!(rig.book.list().expect("listed").len(), MAX_SAVED);
}

#[test]
fn a_file_that_would_be_too_large_is_not_written() {
    let rig = Rig::new();
    let heavy = |index: usize| {
        let mut heavy = input(&format!("Heavy {index:02}"));

        heavy.key_file = Some("k".repeat(1000));
        heavy.path = Some(format!("/{}", "p".repeat(1000)));

        site_from(heavy, new_site_id().expect("id"), false).expect("valid")
    };
    let mut kept = 0;

    loop {
        let before = rig.file().exists().then(|| rig.bytes());

        match rig.book.put(heavy(kept)) {
            Ok(()) => kept += 1,
            Err(error) => {
                assert_eq!(error.kind(), ErrorKind::InvalidInput);
                assert_eq!(
                    error.to_string(),
                    "The saved connections would not fit in their file; forget some first."
                );
                assert_eq!(rig.bytes(), before.expect("some were kept"));

                break;
            }
        }
    }

    assert!((20..40).contains(&kept), "{kept} kept");
    assert!(rig.bytes().len() as u64 <= MAX_SAVED_FILE_BYTES);
    assert_eq!(rig.book.list().expect("listed").len(), kept);
}
