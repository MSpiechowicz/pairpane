//! The scan of the plugins folder, and the checks of ids and hashes.

use pretty_assertions::assert_eq;

use super::*;

fn folder_with(files: &[(&str, &[u8])]) -> tempfile::TempDir {
    let folder = tempfile::tempdir().expect("folder");
    for (name, bytes) in files {
        fs::write(folder.path().join(name), bytes).expect("file");
    }

    folder
}

/// What `scan` hands over, collected (the app itself never holds more than one file).
fn scanned(folder: &Path) -> io::Result<Vec<PluginFile>> {
    let mut files = Vec::new();
    scan(folder, |file| files.push(file))?;

    Ok(files)
}

fn names(files: &[PluginFile]) -> Vec<&str> {
    files.iter().map(|file| file.file.as_str()).collect()
}

const ABC_SHA256: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";

#[test]
fn only_wasm_files_are_listed_in_the_order_of_their_names_with_their_bytes_and_hash() {
    let folder = folder_with(&[
        ("b.wasm", b"abc"),
        ("a.WASM", b"other"),
        ("notes.txt", b"abc"),
        ("wasm", b"abc"),
        ("c.wasm.bak", b"abc"),
    ]);
    fs::create_dir(folder.path().join("dir.wasm")).expect("a folder");

    let files = scanned(folder.path()).expect("scan");

    assert_eq!(names(&files), ["a.WASM", "b.wasm"]);
    assert_eq!(files[1].hash, ABC_SHA256);
    assert_eq!(files[1].bytes.as_deref(), Some(&b"abc"[..]));
    assert_eq!(files[1].problem, None);
    assert_eq!(hash_of(b"abc"), ABC_SHA256);
}

#[test]
fn a_missing_folder_has_no_plugins_and_one_that_is_a_file_is_an_error() {
    let folder = folder_with(&[("a.wasm", b"x")]);

    assert_eq!(scanned(&folder.path().join("missing")).expect("none"), Vec::new());
    assert!(scanned(&folder.path().join("a.wasm")).is_err());
}

#[test]
fn a_file_over_the_cap_is_listed_with_a_problem_and_no_bytes_and_one_at_the_cap_is_read() {
    let folder = tempfile::tempdir().expect("folder");
    let over = fs::File::create(folder.path().join("over.wasm")).expect("file");
    over.set_len(MAX_PLUGIN_BYTES + 1).expect("sparse");
    let at = fs::File::create(folder.path().join("at.wasm")).expect("file");
    at.set_len(MAX_PLUGIN_BYTES).expect("sparse");

    let files = scanned(folder.path()).expect("scan");

    assert_eq!(names(&files), ["at.wasm", "over.wasm"]);
    assert_eq!(files[0].problem, None);
    assert_eq!(files[0].bytes.as_ref().map(Vec::len), Some(MAX_PLUGIN_BYTES as usize));
    assert_eq!(files[1].problem, Some(TOO_BIG));
    assert_eq!((files[1].bytes.as_ref(), files[1].hash.as_str()), (None, ""));
}

#[test]
fn a_file_is_read_when_its_turn_comes_not_before() {
    let folder = folder_with(&[("a.wasm", b"first"), ("b.wasm", b"second"), ("c.wasm", b"third")]);
    let mut seen = Vec::new();

    scan(folder.path(), |file| {
        // `b` goes while `a` is being handled: it was not read yet, so it is not handed over.
        fs::remove_file(folder.path().join("b.wasm")).ok();
        seen.push((file.file, file.bytes));
    })
    .expect("scan");

    assert_eq!(
        seen,
        [
            ("a.wasm".to_owned(), Some(b"first".to_vec())),
            ("c.wasm".to_owned(), Some(b"third".to_vec())),
        ]
    );
}

#[test]
fn one_file_can_be_read_by_name_with_the_hash_of_the_bytes_that_were_read() {
    let folder = folder_with(&[("a.wasm", b"abc"), ("big.wasm", b"")]);
    fs::File::options()
        .write(true)
        .open(folder.path().join("big.wasm"))
        .expect("file")
        .set_len(MAX_PLUGIN_BYTES + 1)
        .expect("sparse");

    let read = read_file(folder.path(), "a.wasm").expect("read");
    assert_eq!(
        (read.hash.as_str(), read.bytes.as_deref()),
        (ABC_SHA256, Some(&b"abc"[..]))
    );
    assert_eq!(
        read_file(folder.path(), "big.wasm").expect("read").problem,
        Some(TOO_BIG)
    );
    assert!(read_file(folder.path(), "missing.wasm").is_err());
    assert!(read_file(folder.path(), "../a.wasm").is_err());
}

#[test]
fn no_more_than_the_cap_are_listed() {
    let folder = tempfile::tempdir().expect("folder");
    for n in 0..MAX_PLUGINS + 5 {
        fs::write(folder.path().join(format!("p{n:02}.wasm")), b"x").expect("file");
    }

    let files = scanned(folder.path()).expect("scan");

    assert_eq!(files.len(), MAX_PLUGINS);
    assert_eq!(files[0].file, "p00.wasm");
}

#[cfg(unix)]
#[test]
fn a_link_inside_the_folder_is_not_listed_and_a_folder_that_is_a_link_is_read() {
    let folder = folder_with(&[("a.wasm", b"x")]);
    std::os::unix::fs::symlink("a.wasm", folder.path().join("link.wasm")).expect("link");
    std::os::unix::fs::symlink("missing.wasm", folder.path().join("dangling.wasm")).expect("link");
    let outer = tempfile::tempdir().expect("folder");
    let through = outer.path().join("plugins");
    std::os::unix::fs::symlink(folder.path(), &through).expect("link");

    assert_eq!(names(&scanned(folder.path()).expect("scan")), ["a.wasm"]);
    assert_eq!(names(&scanned(&through).expect("through a link")), ["a.wasm"]);
}

#[cfg(unix)]
#[test]
fn a_file_that_cannot_be_read_is_listed_with_a_problem_that_holds_no_path() {
    use std::os::unix::fs::PermissionsExt;

    let folder = folder_with(&[("locked.wasm", b"x"), ("open.wasm", b"y")]);
    let locked = folder.path().join("locked.wasm");
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).expect("mode");

    // A process that may read anything (root) reads it anyway; there is nothing to see then.
    if fs::File::open(&locked).is_ok() {
        return;
    }

    let files = scanned(folder.path()).expect("scan");

    assert_eq!(names(&files), ["locked.wasm", "open.wasm"]);
    assert_eq!(files[0].problem, Some(UNREADABLE));
    assert_eq!(files[0].bytes, None);
    assert_eq!(files[1].problem, None);
    assert!(!UNREADABLE.contains('/'));
}

#[test]
fn an_id_is_lowercase_letters_digits_and_dashes_that_does_not_start_with_a_dash() {
    for good in ["a", "0", "width", "a-b-9", &"a".repeat(MAX_ID_CHARS)] {
        assert!(is_id(good), "{good}");
    }

    for bad in [
        "",
        "-a",
        "A",
        "a_b",
        "a b",
        "a.b",
        "é",
        "a/b",
        &"a".repeat(MAX_ID_CHARS + 1),
    ] {
        assert!(!is_id(bad), "{bad:?}");
    }
}

#[test]
fn a_hash_is_sixty_four_lowercase_hex_digits() {
    assert!(is_hash(ABC_SHA256));
    assert!(is_hash(&"0".repeat(64)));

    for bad in [
        "",
        "abc",
        &"A".repeat(64),
        &"g".repeat(64),
        &"a".repeat(63),
        &"a".repeat(65),
    ] {
        assert!(!is_hash(bad), "{bad:?}");
    }
}

fn views(name: &str, extensions: &[&str]) -> bool {
    let extensions: Vec<String> = extensions.iter().map(|extension| (*extension).to_owned()).collect();

    views_name(name, &extensions)
}

#[test]
fn a_viewer_is_for_a_name_that_ends_with_a_dot_and_one_of_its_extensions() {
    assert!(views("photo.png", &["png"]));
    assert!(views("photo.png", &["jpg", "png"]));
    assert!(views("a.b.png", &["png"]));
    assert!(!views("photo.png", &["jpg"]));
    assert!(!views("photo.png", &[]));
}

#[test]
fn the_case_of_the_name_does_not_matter() {
    assert!(views("PHOTO.PNG", &["png"]));
    assert!(views("Photo.Png", &["png"]));
}

#[test]
fn only_the_end_of_the_name_counts_and_a_whole_extension() {
    assert!(!views("png", &["png"]));
    assert!(!views("photo.png.bak", &["png"]));
    assert!(!views("photo.xpng", &["png"]));
    assert!(!views("photopng", &["png"]));
    assert!(!views("photo.png.", &["png"]));
}

#[test]
fn a_name_with_nothing_before_the_dot_is_not_matched() {
    assert!(!views(".png", &["png"]));
    assert!(views("..png", &["png"]));
}

#[test]
fn an_extension_with_inner_dots_matches_as_a_whole() {
    assert!(views("backup.tar.gz", &["tar.gz"]));
    assert!(views("backup.tar.gz", &["gz"]));
    assert!(!views("backup.tgz", &["tar.gz"]));
    assert!(!views("tar.gz", &["tar.gz"]));
    assert!(!views("backup.tar.xz", &["tar.gz"]));
}

#[test]
fn an_empty_extension_matches_nothing() {
    assert!(!views("photo.", &[""]));
    assert!(!views("photo", &[""]));
}

fn extensions(list: &[&str]) -> Vec<String> {
    list.iter().map(|extension| (*extension).to_owned()).collect()
}

/// The cases of `matchLength` in `ui/src/lib/plugins/extensions.test.ts`: the page and the backend agree.
#[test]
fn the_length_of_a_match_is_that_of_the_longest_extension_the_name_ends_with() {
    for (name, list, length) in [
        ("photo.png", &["png"][..], 3),
        ("PHOTO.PNG", &["png"], 3),
        ("Ünï.PnG", &["png"], 3),
        ("a.tar.gz", &["gz"], 2),
        ("a.tar.gz", &["tar.gz"], 6),
        ("a.tar.gz", &["gz", "tar.gz"], 6),
        ("a.tar.gz", &["tar.gz", "gz"], 6),
        ("..png", &["png"], 3),
        ("a..png", &["png"], 3),
        (".png", &["png"], 0),
        ("png", &["png"], 0),
        ("apng", &["png"], 0),
        ("a.png.txt", &["png"], 0),
        ("a.png", &[""], 0),
        ("a.png", &[], 0),
        ("a.", &[""], 0),
        ("tar.gz", &["tar.gz"], 0),
        ("x.png", &[".png"], 0),
    ] {
        assert_eq!(match_length(name, &extensions(list)), length, "{name} with {list:?}");
    }
}

struct Candidate {
    id: &'static str,
    extensions: Vec<String>,
}

fn candidate(id: &'static str, list: &[&str]) -> Candidate {
    Candidate {
        id,
        extensions: extensions(list),
    }
}

fn picked(candidates: &[Candidate], name: &str) -> Option<&'static str> {
    pick_by_extension(candidates, name, |found| (found.id, found.extensions.as_slice())).map(|found| found.id)
}

#[test]
fn a_name_that_nothing_matches_picks_nobody() {
    assert_eq!(picked(&[candidate("a", &["png"])], "a.txt"), None);
    assert_eq!(picked(&[], "a.png"), None);
}

#[test]
fn the_longest_matching_extension_wins_whatever_the_order() {
    let short = candidate("a", &["gz"]);
    let long = candidate("z", &["tar.gz"]);

    assert_eq!(picked(&[short, long], "x.tar.gz"), Some("z"));

    let short = candidate("a", &["gz"]);
    let long = candidate("z", &["tar.gz"]);

    assert_eq!(picked(&[long, short], "x.tar.gz"), Some("z"));
    assert_eq!(
        picked(&[candidate("a", &["gz"]), candidate("z", &["tar.gz"])], "x.gz"),
        Some("a")
    );
}

#[test]
fn of_equal_matches_the_lowest_id_wins_whatever_the_order() {
    let first = || candidate("alpha", &["png"]);
    let second = || candidate("beta", &["png", "jpg"]);

    assert_eq!(picked(&[second(), first()], "a.png"), Some("alpha"));
    assert_eq!(picked(&[first(), second()], "a.png"), Some("alpha"));
    // Byte order: capitals come first.
    assert_eq!(
        picked(&[candidate("B", &["png"]), candidate("a", &["png"])], "x.png"),
        Some("B")
    );
}
