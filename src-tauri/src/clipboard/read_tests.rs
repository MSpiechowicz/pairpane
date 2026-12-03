//! Tests of which of the clipboard's formats is sent.

use pairpane_core::view::thumb::Picture;

use super::backend::Failure;
use super::fake::Fake;
use super::read::{Taken, Untaken, take};

fn picture() -> Picture {
    Picture {
        width: 1,
        height: 1,
        rgba: vec![1, 2, 3, 4],
    }
}

fn holding(text: Option<&str>, html: Option<&str>, image: bool, files: bool) -> Fake {
    let fake = Fake::default();
    {
        let mut state = fake.state();
        state.text = text.map(str::to_owned);
        state.html = html.map(str::to_owned);
        state.image = image.then(picture);
        state.files = files;
    }

    fake
}

fn taken(fake: &Fake) -> Result<Taken, Untaken> {
    take(&mut fake.clone())
}

#[test]
fn text_alone_is_sent_as_text() {
    assert_eq!(
        taken(&holding(Some("plain"), None, false, false)),
        Ok(Taken::Text("plain".to_owned()))
    );
}

#[test]
fn text_with_formatted_text_is_sent_as_the_formatted_text_with_the_text_beside_it() {
    assert_eq!(
        taken(&holding(Some("plain"), Some("<b>plain</b>"), false, false)),
        Ok(Taken::Html {
            html: "<b>plain</b>".to_owned(),
            alt: Some("plain".to_owned())
        })
    );
}

#[test]
fn text_wins_over_a_picture() {
    assert_eq!(
        taken(&holding(Some("caption"), None, true, false)),
        Ok(Taken::Text("caption".to_owned()))
    );
}

#[test]
fn a_picture_is_sent_when_there_is_no_text() {
    assert_eq!(taken(&holding(None, None, true, false)), Ok(Taken::Image(picture())));
}

#[test]
fn a_picture_wins_over_formatted_text_without_text() {
    assert_eq!(
        taken(&holding(None, Some("<img>"), true, false)),
        Ok(Taken::Image(picture()))
    );
}

#[test]
fn formatted_text_alone_is_sent_without_a_plain_text() {
    assert_eq!(
        taken(&holding(None, Some("<i>x</i>"), false, false)),
        Ok(Taken::Html {
            html: "<i>x</i>".to_owned(),
            alt: None
        })
    );
}

#[test]
fn an_empty_text_is_as_good_as_none() {
    assert_eq!(
        taken(&holding(Some(""), Some("<i>x</i>"), false, false)),
        Ok(Taken::Html {
            html: "<i>x</i>".to_owned(),
            alt: None
        })
    );
}

#[test]
fn files_are_not_sent() {
    assert_eq!(taken(&holding(None, None, false, true)), Err(Untaken::Files));
}

#[test]
fn files_copied_in_a_file_manager_are_not_sent_as_the_text_of_their_paths() {
    // A file manager puts the paths on the clipboard as text and as formatted text too.
    for fake in [
        holding(Some("/home/me/a.txt"), None, false, true),
        holding(
            Some("/home/me/a.txt"),
            Some("<a href=\"file:///home/me/a.txt\">a.txt</a>"),
            false,
            true,
        ),
        holding(None, Some("<a href=\"file:///home/me/a.txt\">a.txt</a>"), false, true),
        holding(None, None, true, true),
    ] {
        assert_eq!(taken(&fake), Err(Untaken::Files));
    }
}

#[test]
fn nothing_on_the_clipboard_is_an_empty_clipboard() {
    assert_eq!(taken(&holding(None, None, false, false)), Err(Untaken::Empty));
}

#[test]
fn a_clipboard_that_cannot_be_read_is_not_an_empty_one() {
    let fake = holding(Some("x"), None, false, false);
    fake.state().broken = Some(Failure::Failed);

    assert_eq!(taken(&fake), Err(Untaken::Clipboard(Failure::Failed)));
}
