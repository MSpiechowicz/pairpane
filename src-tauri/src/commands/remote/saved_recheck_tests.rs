//! Tests of what `remote_connect_saved` does about a record that is not what the connect began with (it was forgotten or
//! changed while the user was asked, or its file was rewritten), and about a password typed for a server that was open.

use std::fs;
use std::sync::Arc;
use std::sync::atomic::Ordering;

use pairpane_core::model::{ConnectOutcome, SecretKind};
use pairpane_remote::{HostKeyPrompt, MemoryPasswords, SiteBook, UnknownHost};

use super::fixtures::{Answers, Changes, Fixture, Kept, PASSWORD, connected_site, site_of};

const GONE: &str = "The saved password is no longer in the system keychain.";
const OPEN: &str = "The password was not saved: this server was already connected.";

/// A prompt that sends the saved connection to another host while the user is asked about the key, and leaves the
/// keychain a password for that other server too.
struct Rehost {
    book: SiteBook,
    passwords: Arc<MemoryPasswords>,
    id: String,
}

impl HostKeyPrompt for Rehost {
    fn trust_new(&self, _question: &UnknownHost) -> bool {
        let mut site = self.book.get(&self.id).expect("record");

        site.host = "localhost".to_owned();
        self.passwords.seed(&site, "another password");
        self.book.put(site).expect("changed");

        true
    }
}

#[test]
fn the_page_is_given_the_record_as_it_is_when_the_connect_ends_and_none_when_it_was_forgotten() {
    for forget in [false, true] {
        let fixture = Fixture::new();
        let kept = Kept::new();
        let site = kept.add(fixture.input("Work"));
        let prompt = Arc::new(Changes {
            book: kept.book(),
            id: site.id.clone(),
            forget,
        });

        let done = kept.outcome(&fixture, &site.id, None, false, prompt);

        assert!(matches!(done.outcome, ConnectOutcome::SecretNeeded { .. }), "{done:?}");
        assert_eq!(done.note, None, "{forget}");

        if forget {
            assert_eq!(done.site, None);
        } else {
            let now = site_of(&done);

            assert_eq!(now.user.as_deref(), Some("other"));
            assert_eq!(now, kept.book().get(&site.id).expect("record"));
        }
    }
}

#[test]
fn a_saved_password_is_not_read_for_a_record_that_leads_elsewhere_by_the_time_it_is_wanted() {
    let fixture = Fixture::new();
    let kept = Kept::new();
    let site = kept.add_remembered(fixture.input("Work"), PASSWORD);
    let prompt = Arc::new(Rehost {
        book: kept.book(),
        passwords: kept.passwords.clone(),
        id: site.id.clone(),
    });

    let done = kept.outcome(&fixture, &site.id, None, false, prompt);

    assert!(matches!(done.outcome, ConnectOutcome::SecretNeeded { .. }), "{done:?}");
    assert!(kept.passwords.calls().is_empty());
    assert_eq!(fixture.server.counts.offered(), Vec::<String>::new());
    assert_eq!(done.note, None);
    assert_eq!(site_of(&done).host, "localhost");
}

#[test]
fn a_password_kept_for_one_server_is_not_offered_to_a_record_rewritten_to_another() {
    let fixture = Fixture::new();
    let kept = Kept::new();
    let site = kept.add_remembered(fixture.input("Work"), PASSWORD);
    let file = fs::read_to_string(kept.file()).expect("file");

    // As if the file were edited by hand: the record leads to a host that answers too, and still says it has a password.
    assert!(file.contains("\"host\":\"127.0.0.1\""), "{file}");
    fs::write(
        kept.file(),
        file.replace("\"host\":\"127.0.0.1\"", "\"host\":\"localhost\""),
    )
    .expect("rewritten");

    let done = kept.outcome(&fixture, &site.id, None, false, Answers::new(true));

    assert!(matches!(done.outcome, ConnectOutcome::SecretNeeded { .. }), "{done:?}");
    assert_eq!(done.note.as_deref(), Some(GONE));
    assert!(!site_of(&done).has_password);
    assert!(!kept.book().get(&site.id).expect("record").has_password);
    assert_eq!(kept.passwords.calls(), ["get"]);
    assert_eq!(fixture.server.counts.offered(), Vec::<String>::new());
    // The password of the server it was kept for is still there, for a record that leads to it again.
    assert_eq!(kept.passwords.stored(&site).as_deref(), Some(PASSWORD));
}

#[test]
fn a_password_typed_for_a_server_that_is_open_is_not_kept_and_not_dropped() {
    let fixture = Fixture::new();
    let kept = Kept::new();
    let site = kept.add(fixture.input("Work"));
    let remembered = kept.add_remembered(
        pairpane_core::model::SavedSiteInput {
            name: "Again".to_owned(),
            ..fixture.input("Again")
        },
        "an old password",
    );
    let open = fixture.site();
    let typed = Some((SecretKind::Password, "anything"));
    let prompt = Answers::new(true);

    let done = kept.outcome(&fixture, &site.id, typed, true, prompt.clone());

    assert_eq!(connected_site(&done), open);
    assert_eq!(done.note.as_deref(), Some(OPEN));
    assert!(!site_of(&done).has_password);
    assert!(!kept.book().get(&site.id).expect("record").has_password);

    // Not remembering what was typed would drop the saved password, were it a password that signed in.
    let dropped = kept.outcome(&fixture, &remembered.id, typed, false, prompt);

    assert_eq!(connected_site(&dropped), open);
    assert_eq!(dropped.note, None);
    assert!(site_of(&dropped).has_password);
    assert!(kept.passwords.calls().is_empty());
    assert_eq!(kept.passwords.stored(&remembered).as_deref(), Some("an old password"));
    assert_eq!(fixture.server.counts.connections.load(Ordering::Relaxed), 1);
}
