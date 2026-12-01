use pairpane_core::vfs::RemoteKind;
use pretty_assertions::assert_eq;

use super::ls;
use super::mlsx::{self, Parsed};
use super::time::{parse_modify, utc_ms};

fn machine(line: &str) -> Parsed {
    mlsx::parse(line).expect("a line of facts")
}

#[test]
fn a_file_has_its_facts_and_a_name_that_may_hold_spaces_and_semicolons() {
    let parsed = machine("type=file;size=1234;modify=20240229123456.789;UNIX.mode=0644; my file; v2.txt");

    assert_eq!(parsed.name, "my file; v2.txt");
    assert_eq!(parsed.kind, RemoteKind::File);
    assert_eq!(parsed.size, Some(1234));
    assert_eq!(parsed.modified_ms, Some(1_709_210_096_789));
    assert_eq!(parsed.mode, Some(0o644));
    assert_eq!(parsed.target, None);
    assert!(!parsed.dots);
}

#[test]
fn facts_are_read_in_any_case_and_a_missing_fact_stays_missing() {
    let parsed = machine("Type=DIR;Size=0; docs");

    assert_eq!(
        (parsed.kind, parsed.size, parsed.modified_ms, parsed.mode),
        (RemoteKind::Dir, Some(0), None, None)
    );

    // Only the type: an entry with no size, time or mode.
    let bare = machine("type=file; plain");

    assert_eq!(bare.name, "plain");
    assert_eq!(bare.kind, RemoteKind::File);
    assert_eq!((bare.size, bare.modified_ms, bare.mode), (None, None, None));
    assert_eq!(bare.meta().size, 0);
}

#[test]
fn the_folder_itself_and_its_parent_are_not_entries() {
    assert!(machine("type=cdir;modify=20240101000000; .").dots);
    assert!(machine("type=pdir;modify=20240101000000; ..").dots);
    assert!(!machine("type=dir; sub").dots);
}

#[test]
fn a_link_is_a_link_with_its_target_when_the_server_says() {
    let with = machine("type=OS.unix=slink:/etc/real;size=7; link");

    assert_eq!(with.kind, RemoteKind::Link);
    assert_eq!(with.target.as_deref(), Some("/etc/real"));

    for line in [
        "type=OS.unix=slink;size=7; link",
        "type=OS.unix=slink:;size=7; link",
        "type=OS.unix=symlink; link",
    ] {
        let bare = machine(line);

        assert_eq!(bare.kind, RemoteKind::Link, "{line}");
        assert_eq!(bare.target, None, "{line}");
    }

    assert_eq!(machine("type=OS.unix=socket; s").kind, RemoteKind::Other);
    assert_eq!(machine("type=something; s").kind, RemoteKind::Other);
}

#[test]
fn a_fact_that_is_not_valid_is_left_out_and_the_entry_is_kept() {
    for size in ["-5", "+5", "12x", "", "99999999999999999999999"] {
        assert_eq!(machine(&format!("type=file;size={size}; f")).size, None, "{size:?}");
    }

    for mode in ["0o644", "99", "64", "07777", "", "+644", "08"] {
        assert_eq!(
            machine(&format!("type=file;UNIX.mode={mode}; f")).mode,
            None,
            "{mode:?}"
        );
    }

    // The permission bits are kept, the rest (setuid and the like) is not.
    assert_eq!(machine("type=file;UNIX.mode=4755; f").mode, Some(0o755));
    assert_eq!(machine("type=file;UNIX.mode=755; f").mode, Some(0o755));

    for modify in [
        "19691231235959",
        "100000101000000",
        "20241301000000",
        "20240230000000",
        "20240101240000",
        "2024",
        "x",
    ] {
        let parsed = machine(&format!("type=file;modify={modify}; f"));

        assert_eq!(parsed.modified_ms, None, "{modify}");
        assert_eq!(parsed.kind, RemoteKind::File);
    }
}

#[test]
fn a_line_without_a_name_is_not_an_entry() {
    assert_eq!(mlsx::parse("type=file;size=1;"), None);
    assert_eq!(mlsx::parse("type=file;size=1; "), None);
    assert_eq!(mlsx::parse(""), None);
}

#[test]
fn a_line_without_a_type_fact_is_not_an_entry() {
    assert_eq!(mlsx::parse("nothing that is a line"), None);
    assert_eq!(mlsx::parse("size=1;modify=20240101000000; name"), None);
    assert_eq!(mlsx::parse(" name"), None);
    assert!(mlsx::parse("type=file; name").is_some());
}

#[test]
fn times_are_utc_and_exact_to_the_millisecond() {
    assert_eq!(parse_modify("19700101000000"), Some(0));
    assert_eq!(parse_modify("20000301000000"), Some(951_868_800_000));
    assert_eq!(parse_modify("20181105000000"), Some(1_541_376_000_000));
    assert_eq!(parse_modify("99991231235959.999"), Some(253_402_300_799_999));
    // Digits finer than a millisecond are cut; a short fraction is padded.
    assert_eq!(parse_modify("20240229123456.7891234"), Some(1_709_210_096_789));
    assert_eq!(parse_modify("20240229123456.7"), Some(1_709_210_096_700));
    assert_eq!(parse_modify("20240229123456"), Some(1_709_210_096_000));
}

#[test]
fn a_time_that_is_not_real_is_none() {
    for text in [
        "20240229123456.",
        "20240229123456.x",
        "20240229123456 ",
        "20240229123460",
        "20240229126056",
        "20230229000000",
        "19001231000000",
        "-0010101000000",
    ] {
        assert_eq!(parse_modify(text), None, "{text}");
    }

    assert_eq!(utc_ms(2024, 2, 29, (0, 0, 0), 0).is_some(), true);
    assert_eq!(utc_ms(2100, 2, 29, (0, 0, 0), 0), None);
    assert_eq!(utc_ms(2000, 2, 29, (0, 0, 0), 0).is_some(), true);
}

#[test]
fn a_unix_line_gives_the_kind_size_mode_and_name() {
    let file = ls::parse("-rw-r--r-- 1 user group 1234 Nov 5 2018 my file.txt").expect("an entry");

    assert_eq!(file.name, "my file.txt");
    assert_eq!(file.kind, RemoteKind::File);
    assert_eq!(file.size, Some(1234));
    assert_eq!(file.mode, Some(0o644));
    assert_eq!(file.modified_ms, Some(1_541_376_000_000));

    let dir = ls::parse("drwxr-x--- 2 0 0 4096 Nov 5 2018 -dash *star [x]").expect("an entry");

    assert_eq!(
        (dir.name.as_str(), dir.kind, dir.mode),
        ("-dash *star [x]", RemoteKind::Dir, Some(0o750))
    );
}

#[test]
fn a_unix_link_keeps_its_target_and_a_special_file_is_other() {
    let link = ls::parse("lrwxrwxrwx 1 user group 11 Nov 5 2018 docs -> /srv/real docs").expect("an entry");

    assert_eq!((link.name.as_str(), link.kind), ("docs", RemoteKind::Link));
    assert_eq!(link.target.as_deref(), Some("/srv/real docs"));

    for line in [
        "crw-rw-rw- 1 root root 1, 3 Nov 5 2018 null",
        "prw-r--r-- 1 u g 0 Nov 5 2018 pipe",
        "srwxr-xr-x 1 u g 0 Nov 5 2018 sock",
    ] {
        let parsed = ls::parse(line);

        // `ls` writes a device's numbers where the size is: such a line is not read, and is skipped.
        assert!(
            parsed.is_none() || parsed.is_some_and(|parsed| parsed.kind == RemoteKind::Other),
            "{line}"
        );
    }

    let pipe = ls::parse("prw-r--r-- 1 u g 0 Nov 5 2018 pipe").expect("an entry");

    assert_eq!(pipe.kind, RemoteKind::Other);
}

#[test]
fn a_dos_line_has_no_mode_and_a_folder_has_no_size() {
    let file = ls::parse("04-08-14  03:09PM                  403 readme.txt").expect("an entry");

    assert_eq!(
        (file.name.as_str(), file.kind, file.size, file.mode),
        ("readme.txt", RemoteKind::File, Some(403), None)
    );

    let dir = ls::parse("10-19-20  03:19PM       <DIR>          pub dir").expect("an entry");

    assert_eq!(
        (dir.name.as_str(), dir.kind, dir.size),
        ("pub dir", RemoteKind::Dir, Some(0))
    );
}

#[test]
fn lines_that_are_not_entries_are_none() {
    for line in [
        "total 12",
        "",
        "226 Transfer complete",
        "-rw-r--r-- not a listing",
        "drwx 1 2 3",
    ] {
        assert_eq!(ls::parse(line), None, "{line:?}");
    }
}

#[test]
fn a_server_that_refuses_the_choice_of_facts_is_exact_only_by_what_it_lists() {
    for (chosen, feature, exact) in [
        (true, Some("MLST type*;"), true),
        (true, None, true),
        (false, Some("MLST type*;size*;modify*;UNIX.mode;"), true),
        (false, Some("MLST type*;size*;"), false),
        (false, Some("MLST type*;modify*;"), false),
        (false, Some("MLST"), true),
        (false, None, false),
    ] {
        assert_eq!(mlsx::facts_in_use(chosen, feature), exact, "{chosen} {feature:?}");
    }
}

#[test]
fn the_facts_a_server_lists_for_mlst_must_include_the_size_and_the_time() {
    for (line, expected) in [
        ("MLST type*;size*;modify*;UNIX.mode;", true),
        ("MLST Type;Size;Modify;", true),
        ("MLST size;modify*;type", true),
        ("MLST type*;size*;", false),
        ("MLST type*;modify*;perm;", false),
        ("MLST", true),
        ("MLST ", true),
        ("MLST type*;sizeof*;modify*;", false),
    ] {
        assert_eq!(mlsx::lists_size_and_time(line), expected, "{line}");
    }
}
