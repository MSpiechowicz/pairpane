//! Tests of what the watch remembers between its looks: a secret that is marked after the content was read (with a change
//! number that does not move), what was sent before a secret, a file or nothing is sent again when it is copied again, a
//! clipboard that is secret when the watch starts, a large text that is not read at every look, and formatted text alone.

use std::time::Duration;

use pairpane_link::ClipContent;

use super::Stand;
use crate::clipboard::backend::{Concealment, TEXT_CAP};
use crate::clipboard::fake::Fake;
use crate::clipboard::watch::BIG_TEXT;

fn stands() -> [Stand; 2] {
    [Stand::numbered("old"), Stand::unnumbered("old")]
}

/// The user copies nothing that can be sent: the clipboard is emptied.
fn emptied(fake: &Fake) {
    let mut state = fake.state();
    (state.text, state.html, state.image, state.files) = (None, None, None, false);
    state.token = state.token.map(|token| token + 1);
}

#[test]
fn a_mark_added_after_the_read_while_the_number_did_not_move_is_not_sent() {
    let mut stand = Stand::numbered("old").started();
    let at = stand.fake.state().reads + 1;
    stand.fake.state().mark_during = Some(at);

    stand.fake.copy_text("hunter2");
    stand.tick();
    stand.tick();
    stand.tick();

    assert_eq!(stand.offered(), [], "marked as a secret by the time it was read");
}

#[test]
fn what_was_sent_before_a_secret_is_sent_again_when_it_is_copied_again() {
    for mut stand in stands().map(Stand::started) {
        stand.fake.copy_text("a");
        stand.tick();

        stand.fake.state().concealment = Concealment::Concealed;
        stand.fake.copy_text("hunter2");
        stand.tick();
        stand.fake.state().concealment = Concealment::Plain;
        stand.fake.copy_text("a");
        stand.tick();

        assert_eq!(stand.texts(), ["a", "a"]);
    }
}

#[test]
fn what_was_sent_before_files_is_sent_again_when_it_is_copied_again() {
    for mut stand in stands().map(Stand::started) {
        stand.fake.copy_text("a");
        stand.tick();

        stand.fake.copy_text("/home/me/a.txt");
        stand.fake.state().files = true;
        stand.tick();
        stand.fake.copy_text("a");
        stand.tick();

        assert_eq!(stand.texts(), ["a", "a"]);
    }
}

#[test]
fn what_was_sent_before_an_empty_clipboard_is_sent_again_when_it_is_copied_again() {
    for mut stand in stands().map(Stand::started) {
        stand.fake.copy_text("a");
        stand.tick();

        emptied(&stand.fake);
        stand.tick();
        stand.fake.copy_text("a");
        stand.tick();

        assert_eq!(stand.texts(), ["a", "a"]);
    }
}

#[test]
fn a_clipboard_that_is_a_secret_when_the_watch_starts_does_not_make_the_next_copy_only_remembered() {
    for mut stand in stands() {
        stand.fake.state().concealment = Concealment::Concealed;
        stand.tick();
        assert_eq!(stand.offered(), []);

        stand.fake.state().concealment = Concealment::Plain;
        stand.fake.copy_text("the first plain copy");
        stand.tick();

        assert_eq!(stand.texts(), ["the first plain copy"]);
    }
}

fn large() -> String {
    "x".repeat(usize::try_from(BIG_TEXT).expect("a size") + 1)
}

#[test]
fn a_large_text_is_not_read_at_every_look_and_a_change_is_seen_within_the_time_it_is_read_again() {
    let every = Duration::from_millis(300);
    let mut stand = Stand::reading_big_texts_every(Fake::holding_text("old"), every).started();

    stand.fake.copy_text(&large());
    stand.tick();
    let reads = stand.fake.state().reads;
    for _ in 0..10 {
        stand.tick();
    }
    assert_eq!(stand.fake.state().reads, reads, "not read again while it waits");

    // What the user copies meanwhile waits for the next read, and is sent when it comes.
    stand.fake.copy_text("small");
    stand.tick();
    assert_eq!(
        stand.offered().len(),
        1,
        "only the large text is there, and it was asked about or sent"
    );
    std::thread::sleep(every);
    stand.tick();

    assert_eq!(stand.texts().last().map(String::as_str), Some("small"));
}

#[test]
fn a_small_text_is_read_at_every_look() {
    let mut stand = Stand::reading_big_texts_every(Fake::holding_text("old"), Duration::from_secs(60)).started();
    let reads = stand.fake.state().reads;

    for _ in 0..3 {
        stand.tick();
    }

    assert_eq!(stand.fake.state().reads, reads + 3);
}

#[test]
fn a_secret_is_seen_at_every_look_while_a_large_text_waits() {
    let mut stand = Stand::reading_big_texts_every(Fake::holding_text("old"), Duration::from_secs(60)).started();
    stand.fake.copy_text(&large());
    stand.tick();
    let takes = stand.fake.state().takes;

    stand.fake.state().concealment = Concealment::Concealed;
    stand.fake.copy_text("hunter2");
    stand.tick();
    assert_eq!(stand.fake.state().takes, takes, "the secret is not read");

    stand.fake.state().concealment = Concealment::Plain;
    stand.fake.copy_text("after it");
    stand.tick();
    assert_eq!(stand.texts().last().map(String::as_str), Some("after it"));
}

#[test]
fn a_text_over_the_cap_is_not_asked_about_and_is_read_slowly() {
    let mut stand = Stand::reading_big_texts_every(Fake::holding_text("old"), Duration::from_secs(60)).started();

    stand
        .fake
        .copy_text(&"x".repeat(usize::try_from(TEXT_CAP).expect("a size") + 1));
    stand.tick();
    let reads = stand.fake.state().reads;
    stand.tick();

    assert_eq!(stand.fake.state().reads, reads);
    assert_eq!(stand.told.asked(), []);
}

fn html_only(stand: &Stand, html: &str) {
    let mut state = stand.fake.state();
    (state.text, state.html, state.image, state.files) = (None, Some(html.to_owned()), None, false);
}

#[test]
fn formatted_text_alone_is_synced() {
    let mut stand = Stand::unnumbered("old").started();

    html_only(&stand, "<b>bold</b>");
    stand.tick();
    stand.tick();

    assert_eq!(
        stand.offered(),
        [ClipContent::Html {
            html: "<b>bold</b>".to_owned(),
            alt: None
        }]
    );
    assert_eq!(stand.fake.state().takes, 1);
}

#[test]
fn a_clipboard_that_holds_nothing_that_is_found_by_hashing_is_not_read_by_the_library_again_and_again() {
    let mut stand = Stand::unnumbered("old").started();
    stand.fake.copy_text("a");
    stand.tick();
    let takes = stand.fake.state().takes;

    emptied(&stand.fake);
    for _ in 0..4 {
        stand.tick();
    }
    assert_eq!(stand.fake.state().takes, takes, "remembered as nothing");

    stand.fake.copy_text("a");
    stand.tick();
    assert_eq!(stand.texts(), ["a", "a"]);
}

#[test]
fn formatted_text_alone_that_is_over_the_cap_is_not_read_whole() {
    let mut stand = Stand::unnumbered("old").started();

    html_only(&stand, &"h".repeat(usize::try_from(TEXT_CAP).expect("a size") + 1));
    stand.tick();
    stand.tick();

    assert_eq!(stand.offered(), []);
    assert_eq!(stand.told.asked(), []);
    assert_eq!(stand.fake.state().takes, 0, "not taken by the library");
}

#[test]
fn formatted_text_alone_that_is_a_secret_is_not_read() {
    let mut stand = Stand::unnumbered("old").started();
    stand.fake.state().concealment = Concealment::Concealed;

    html_only(&stand, "<b>hunter2</b>");
    stand.tick();

    assert_eq!(stand.offered(), []);
    assert_eq!(stand.fake.state().html_keys, 0);
}
