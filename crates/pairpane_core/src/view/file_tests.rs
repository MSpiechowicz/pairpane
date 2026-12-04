//! The open file: reads at offsets, after a rename, past the end, and in a sparse file of several gigabytes.

use std::fs;
use std::io::{ErrorKind, Read, Seek, SeekFrom};
use std::sync::atomic::AtomicBool;

use pretty_assertions::assert_eq;

use crate::archive::{FileReader, ReadAt};
use crate::model::{SearchNeedle, SearchQuery};

use super::testing::{file_of, idle, opened, temp, texts, window};
use super::{MAX_READ, ViewFile, open, search};

#[test]
fn a_view_file_can_be_shared_between_threads() {
    fn shared<T: Send + Sync>() {}

    shared::<super::ViewFile>();
}

/// What every source of a file must do with the bytes `0123456789`: read at an offset and stop at the end.
fn assert_reads_the_ten_digits(file: &ViewFile) {
    assert_eq!(file.read_at(2, 3).expect("read"), b"234");
    assert_eq!(file.read_at(8, 100).expect("read"), b"89");
    assert_eq!(file.read_at(10, 5).expect("read"), b"");
    assert_eq!(file.read_at(u64::MAX, 5).expect("read"), b"");
    assert_eq!(file.read_at(0, 0).expect("read"), b"");
    assert_eq!(file.size().expect("size"), 10);
}

#[test]
fn reads_at_an_offset_and_stops_at_the_end() {
    let (_folder, file) = file_of(b"0123456789");

    assert_reads_the_ten_digits(&file);
}

#[test]
fn refuses_a_read_over_the_cap_with_a_fixed_text() {
    let (_folder, file) = file_of(b"abc");

    let error = file.read_at(0, MAX_READ + 1).expect_err("too long");

    assert_eq!(error.kind(), std::io::ErrorKind::InvalidInput);
    assert_eq!(error.to_string(), "the read is too long");
    assert_eq!(file.read_at(0, MAX_READ).expect("at the cap").len(), 3);
}

#[test]
fn keeps_reading_after_the_file_is_renamed_or_deleted() {
    let (folder, opened) = opened("a.txt", b"still here");

    fs::rename(folder.path().join("a.txt"), folder.path().join("b.txt")).expect("rename");
    assert_eq!(opened.file.read_at(0, 100).expect("read"), b"still here");

    fs::remove_file(folder.path().join("b.txt")).expect("remove");
    assert_eq!(opened.file.read_at(6, 4).expect("read"), b"here");
}

#[test]
fn the_size_follows_the_file() {
    let folder = temp();
    let path = folder.path().join("grow.txt");
    fs::write(&path, b"abc").expect("write");
    let opened = open(folder.path(), "grow.txt").expect("open");

    fs::write(&path, b"abcdef").expect("grow");

    assert_eq!(opened.file.size().expect("size"), 6);
    assert_eq!(opened.file.read_at(0, 10).expect("read"), b"abcdef");
}

#[test]
fn the_reader_reads_and_seeks_on_its_own_position() {
    let (_folder, file) = file_of(b"0123456789");
    let mut reader = FileReader::new(&file);
    let mut four = [0; 4];

    reader.read_exact(&mut four).expect("read");
    assert_eq!(&four, b"0123");

    assert_eq!(reader.seek(SeekFrom::Current(2)).expect("seek"), 6);
    assert_eq!(reader.seek(SeekFrom::End(-1)).expect("seek"), 9);
    let mut rest = Vec::new();
    reader.read_to_end(&mut rest).expect("read");
    assert_eq!(rest, b"9");

    assert_eq!(reader.seek(SeekFrom::Start(3)).expect("seek"), 3);
    assert!(reader.seek(SeekFrom::Current(-4)).is_err());
    assert!(reader.seek(SeekFrom::End(-11)).is_err());
}

#[cfg(unix)]
#[test]
fn reads_the_end_of_a_sparse_file_of_three_gigabytes() {
    use std::os::unix::fs::FileExt;

    let folder = temp();
    let size: u64 = 3 * 1024 * 1024 * 1024;
    let handle = fs::File::create(folder.path().join("big.bin")).expect("create");
    handle.set_len(size).expect("length");
    handle.write_all_at(b"the end", size - 7).expect("write");
    drop(handle);

    let opened = open(folder.path(), "big.bin").expect("opens at once");

    assert_eq!(opened.size, size);
    assert_eq!(opened.file.size().expect("size"), size);
    assert_eq!(opened.file.read_at(size - 7, 100).expect("read"), b"the end");
    assert_eq!(opened.file.read_at(size - 20, 13).expect("read"), vec![0; 13]);
}

fn memory_error() -> std::io::Error {
    super::refusal(ErrorKind::InvalidInput, "too big for the test")
}

#[test]
fn a_file_held_in_memory_reads_at_an_offset_and_stops_at_the_end() {
    let file = ViewFile::from_bytes(b"0123456789".to_vec());

    assert_reads_the_ten_digits(&file);
    assert_eq!(
        file.read_at(0, MAX_READ + 1).expect_err("too long").to_string(),
        "the read is too long"
    );
}

#[test]
fn a_file_held_in_memory_reads_chunks_and_through_a_reader() {
    let file = ViewFile::from_bytes(b"0123456789".to_vec());

    assert_eq!(file.read_chunk(7, 100).expect("chunk"), b"789");
    assert_eq!(file.read_chunk(10, 4).expect("chunk"), b"");

    let mut reader = FileReader::new(&file);
    reader.seek(SeekFrom::End(-4)).expect("seek");
    let mut rest = Vec::new();
    reader.read_to_end(&mut rest).expect("read");
    assert_eq!(rest, b"6789");
}

#[test]
fn an_empty_file_held_in_memory_has_no_bytes() {
    let file = ViewFile::from_bytes(Vec::new());

    assert_eq!(file.size().expect("size"), 0);
    assert_eq!(file.read_at(0, 10).expect("read"), b"");
}

#[test]
fn a_file_held_in_memory_shows_only_its_length_when_printed() {
    let file = ViewFile::from_bytes(b"secret text".to_vec());

    let printed = format!("{file:?}");

    assert!(printed.contains("11"), "{printed}");
    assert!(!printed.contains("secret"), "{printed}");
}

#[test]
fn a_file_held_in_memory_gives_windows_of_text() {
    let file = ViewFile::from_bytes(b"one\ntwo\nthree".to_vec());

    let forward = window(&file, 0, false, 10);
    assert_eq!(texts(&forward), ["one", "two", "three"]);
    assert!(forward.at_start && forward.at_end);

    let backward = window(&file, 8, true, 1);
    assert_eq!(texts(&backward), ["two"]);
}

#[test]
fn a_file_held_in_memory_is_searched_in_both_directions() {
    let file = ViewFile::from_bytes(b"abc abc abc".to_vec());
    let find = |from, backward| {
        let query = SearchQuery {
            needle: SearchNeedle::Text {
                text: "abc".to_owned(),
                case_sensitive: true,
            },
            encoding: "UTF-8".to_owned(),
            from,
            backward,
        };

        search(&file, &query, &idle(), |_| {})
            .expect("a search")
            .map(|hit| hit.offset)
    };

    assert_eq!(find(3, false), Some(4));
    assert_eq!(find(8, true), Some(4));
    assert_eq!(find(9, false), None);
}

#[test]
fn read_whole_gives_every_byte_of_a_file_on_disk_or_in_memory() {
    let (_folder, on_disk) = file_of(b"0123456789");
    let in_memory = ViewFile::from_bytes(b"0123456789".to_vec());

    for file in [on_disk, in_memory] {
        assert_eq!(
            file.read_whole(10, memory_error, &idle()).expect("whole"),
            b"0123456789"
        );
    }
}

#[test]
fn read_whole_in_pieces_gives_a_file_longer_than_one_read() {
    let bytes: Vec<u8> = (0..MAX_READ * 2 + 5).map(|at| (at % 251) as u8).collect();
    let file = ViewFile::from_bytes(bytes.clone());

    assert_eq!(file.read_whole(u64::MAX, memory_error, &idle()).expect("whole"), bytes);
}

#[test]
fn read_whole_refuses_a_file_over_the_cap_with_the_error_it_was_given() {
    let file = ViewFile::from_bytes(vec![0; 11]);

    let error = file.read_whole(10, memory_error, &idle()).expect_err("over the cap");

    assert_eq!(error.kind(), ErrorKind::InvalidInput);
    assert_eq!(error.to_string(), "too big for the test");
}

#[test]
fn read_whole_stops_when_the_cancel_flag_is_raised() {
    let file = ViewFile::from_bytes(vec![0; 10]);

    let error = file
        .read_whole(10, memory_error, &AtomicBool::new(true))
        .expect_err("cancelled");

    assert_eq!(error.kind(), ErrorKind::Interrupted);
    assert_eq!(error.to_string(), "the read was cancelled");
}
