//! The list of addresses (`text/uri-list`) a file manager puts on the clipboard beside the files it copied, counted: the
//! clipboard library keeps only the addresses of files on this computer, so a list that has more entries than the library
//! found holds something that is not a file here (an address of another host, or of another kind), and the user is told
//! that, not sent a part of what they copied.

/// How many entries the list has: one for each line (the lines end with a line feed, and a carriage return before it is
/// not part of an entry), not counting the empty ones and the comments (a line that starts with `#`).
pub fn count_entries(list: &[u8]) -> usize {
    list.split(|byte| *byte == b'\n')
        .map(|line| line.strip_suffix(b"\r").unwrap_or(line))
        .filter(|line| !line.is_empty() && !line.starts_with(b"#"))
        .count()
}

#[cfg(test)]
mod tests {
    use super::count_entries;

    #[test]
    fn each_line_is_an_entry() {
        assert_eq!(count_entries(b"file:///a\nfile:///b\nfile://host/c\n"), 3);
    }

    #[test]
    fn the_carriage_return_of_a_line_is_not_part_of_it() {
        assert_eq!(count_entries(b"file:///a\r\nfile:///b\r\n"), 2);
        assert_eq!(
            count_entries(b"\r\n\r\n"),
            0,
            "a line that is only a carriage return is empty"
        );
    }

    #[test]
    fn empty_lines_and_comments_are_not_entries() {
        assert_eq!(count_entries(b"# copied\n\nfile:///a\n\n#file:///b\n"), 1);
    }

    #[test]
    fn a_last_line_with_no_end_is_an_entry() {
        assert_eq!(count_entries(b"file:///a\nfile:///b"), 2);
    }

    #[test]
    fn nothing_has_no_entries() {
        assert_eq!(count_entries(b""), 0);
    }
}
