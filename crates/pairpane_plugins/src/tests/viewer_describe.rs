//! What a viewer may say about itself: the rules it shares with a column and its own rules for file name endings.

use crate::{Kind, Limits, LoadError};

use super::{VIEW, ViewerDesc, load_viewer_with, with};

fn refused(desc: &ViewerDesc) -> Option<LoadError> {
    load_viewer_with(desc, VIEW, &Limits::default()).err()
}

fn extensions(list: &[&str]) -> ViewerDesc {
    with(|d: &mut ViewerDesc| d.extensions = list.iter().map(|&extension| extension.into()).collect())
}

#[test]
fn the_extensions_are_reported_as_they_were_given() {
    let plugin = load_viewer_with(&extensions(&["ppm", "tar.gz", "a-b_c"]), VIEW, &Limits::default()).unwrap();

    assert_eq!(
        plugin.info().kind,
        Kind::Viewer {
            extensions: vec!["ppm".into(), "tar.gz".into(), "a-b_c".into()]
        }
    );
}

#[test]
fn valid_extensions_are_accepted() {
    let sixteen: Vec<String> = (0..16).map(|index| format!("e{index}")).collect();
    let longest = "a".repeat(16);

    assert_eq!(refused(&extensions(&["a"])), None);
    assert_eq!(refused(&extensions(&["0", "9x", "a.b", "a-b", "a_b", "a..b"])), None);
    assert_eq!(refused(&extensions(&[&longest])), None);
    assert_eq!(
        refused(&with(|d: &mut ViewerDesc| d.extensions = sixteen.clone())),
        None
    );
}

#[test]
fn a_viewer_needs_between_one_and_sixteen_extensions() {
    let seventeen: Vec<String> = (0..17).map(|index| format!("e{index}")).collect();

    assert_eq!(refused(&extensions(&[])), Some(LoadError::BadDescription));
    assert_eq!(
        refused(&with(|d: &mut ViewerDesc| d.extensions = seventeen.clone())),
        Some(LoadError::BadDescription)
    );
}

#[test]
fn an_extension_that_breaks_the_rules_is_refused() {
    let too_long = "a".repeat(17);

    for bad in [
        "", &too_long, ".a", "a.", "-a", "a-", "_a", "a_", "A", "Txt", "tXt", "a b", "a/b", "a\\b", "é", "a\u{0}", "*",
        "a,b",
    ] {
        assert_eq!(
            refused(&extensions(&["ok", bad])),
            Some(LoadError::BadDescription),
            "{bad:?} is not an extension"
        );
    }
}

#[test]
fn an_extension_twice_is_refused() {
    assert_eq!(
        refused(&extensions(&["png", "jpg", "png"])),
        Some(LoadError::BadDescription)
    );
}

#[test]
fn the_rules_for_ids_names_and_labels_are_the_ones_of_a_column() {
    for (case, desc) in [
        with(|d: &mut ViewerDesc| d.id = "Bad Id".into()),
        with(|d: &mut ViewerDesc| d.name = "  ".into()),
        with(|d: &mut ViewerDesc| d.label = String::new()),
        with(|d: &mut ViewerDesc| d.label = "l".repeat(25)),
        with(|d: &mut ViewerDesc| d.version = "v".repeat(33)),
    ]
    .iter()
    .enumerate()
    {
        assert_eq!(refused(desc), Some(LoadError::BadDescription), "case {case}");
    }
}

#[test]
fn texts_are_cleaned_as_a_columns_are() {
    let desc = with(|d: &mut ViewerDesc| {
        d.name = "a\u{202e}b".into();
        d.label = "x\ny".into();
    });
    let plugin = load_viewer_with(&desc, VIEW, &Limits::default()).unwrap();

    assert_eq!(plugin.info().name, "a\u{fffd}b");
    assert_eq!(plugin.info().label, "x\u{fffd}y");
}
