//! The `Exec` key of a desktop entry as a program and arguments (the Desktop Entry Specification's quoting and field
//! codes), with `{file}` standing for the file as the open rules do.

/// What a program of an entry is called when it stands for the file (as in the settings).
const FILE_ARG: &str = "{file}";

/// The program and the arguments of the `Exec` line `exec`, as it is written in the file (its string escapes not yet
/// read). The first file code (`%f %F %u %U`) is `{file}`, the later ones are dropped, a file code is added at the end when
/// there is none, `%%` is `%` and the other codes are dropped. `None` for a line that cannot be read: an unclosed quote, an
/// unknown code, a file code inside a longer argument (an argument is the file or it is not), or no program.
pub(super) fn parse(exec: &str) -> Option<(String, Vec<String>)> {
    let line = unescape(exec);
    let mut words: Vec<String> = Vec::new();
    let mut has_file = false;

    for word in split(&line)? {
        match expand(&word)? {
            Word::Text(text) => {
                // A word that is already the file (the settings' own spelling) is not given a second one.
                has_file |= text == FILE_ARG;
                words.push(text);
            }
            Word::File if has_file => {}
            Word::File => {
                has_file = true;
                words.push(FILE_ARG.to_owned());
            }
            Word::Dropped => {}
        }
    }

    if words.is_empty() || words[0] == FILE_ARG {
        return None;
    }

    let program = words.remove(0);
    if !has_file {
        words.push(FILE_ARG.to_owned());
    }

    Some((program, words))
}

/// The value of a string key: `\s`, `\n`, `\t`, `\r` and `\\` are read, and another backslash is kept.
pub(super) fn unescape(value: &str) -> String {
    let mut text = String::with_capacity(value.len());
    let mut chars = value.chars();

    while let Some(c) = chars.next() {
        if c != '\\' {
            text.push(c);
            continue;
        }

        match chars.next() {
            Some('s') => text.push(' '),
            Some('n') => text.push('\n'),
            Some('t') => text.push('\t'),
            Some('r') => text.push('\r'),
            Some('\\') => text.push('\\'),
            Some(other) => {
                text.push('\\');
                text.push(other);
            }
            None => text.push('\\'),
        }
    }

    text
}

/// The words of the line: separated by spaces, a double-quoted part is one word (or part of one) in which a backslash
/// makes the next of `"`, `` ` ``, `$` and `\` plain. `None` when a quote is not closed.
fn split(line: &str) -> Option<Vec<String>> {
    let mut words = Vec::new();
    let mut word = String::new();
    let mut started = false;
    let mut quoted = false;
    let mut chars = line.chars();

    while let Some(c) = chars.next() {
        match c {
            '"' => {
                quoted = !quoted;
                started = true;
            }
            '\\' if quoted => match chars.next() {
                Some(next @ ('"' | '`' | '$' | '\\')) => word.push(next),
                Some(next) => {
                    word.push('\\');
                    word.push(next);
                }
                None => word.push('\\'),
            },
            ' ' | '\t' if !quoted => {
                if started {
                    words.push(std::mem::take(&mut word));
                    started = false;
                }
            }
            _ => {
                word.push(c);
                started = true;
            }
        }
    }

    if quoted {
        return None;
    }

    if started {
        words.push(word);
    }

    Some(words)
}

/// What one word comes to once its field codes are read.
enum Word {
    Text(String),
    /// The word is a file code.
    File,
    /// The word was made of codes that stand for nothing here.
    Dropped,
}

fn expand(word: &str) -> Option<Word> {
    let mut text = String::new();
    let mut codes = 0;
    let mut file = false;
    let mut chars = word.chars();

    while let Some(c) = chars.next() {
        if c != '%' {
            text.push(c);
            continue;
        }

        match chars.next()? {
            '%' => text.push('%'),
            'f' | 'F' | 'u' | 'U' => file = true,
            // The icon, the name and the location of the entry, and the deprecated codes.
            'i' | 'c' | 'k' | 'd' | 'D' | 'n' | 'N' | 'v' | 'm' => codes += 1,
            _ => return None,
        }
    }

    match (file, text.is_empty()) {
        (true, true) => Some(Word::File),
        (true, false) => None,
        (false, true) if codes > 0 => Some(Word::Dropped),
        (false, _) => Some(Word::Text(text)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parsed(exec: &str) -> Option<(String, Vec<String>)> {
        parse(exec)
    }

    fn args(args: &[&str]) -> Vec<String> {
        args.iter().map(ToString::to_string).collect()
    }

    #[test]
    fn a_file_code_becomes_the_file_and_the_first_one_only() {
        for code in ["%f", "%F", "%u", "%U"] {
            assert_eq!(
                parsed(&format!("zeditor --new {code}")),
                Some(("zeditor".to_owned(), args(&["--new", "{file}"])))
            );
        }

        assert_eq!(parsed("app %U %F"), Some(("app".to_owned(), args(&["{file}"]))));
    }

    #[test]
    fn a_word_that_is_already_the_file_placeholder_is_not_given_another() {
        assert_eq!(
            parsed("app --in {file}"),
            Some(("app".to_owned(), args(&["--in", "{file}"])))
        );
    }

    #[test]
    fn the_file_is_added_when_there_is_no_code() {
        assert_eq!(
            parsed("/usr/bin/app --flag"),
            Some(("/usr/bin/app".to_owned(), args(&["--flag", "{file}"])))
        );
        assert_eq!(parsed("app"), Some(("app".to_owned(), args(&["{file}"]))));
    }

    #[test]
    fn the_icon_name_and_location_codes_are_dropped_and_a_double_percent_is_one() {
        assert_eq!(
            parsed("app %i %c %k --size=100%% %f"),
            Some(("app".to_owned(), args(&["--size=100%", "{file}"])))
        );
        assert_eq!(
            parsed("app %d %D %n %N %v %m %f"),
            Some(("app".to_owned(), args(&["{file}"])))
        );
        assert_eq!(
            parsed("app --icon=x%i %f"),
            Some(("app".to_owned(), args(&["--icon=x", "{file}"])))
        );
    }

    #[test]
    fn quotes_group_a_word_and_a_backslash_in_them_makes_the_next_character_plain() {
        assert_eq!(
            parsed(r#""/opt/My App/run" "a b" "say \"hi\" \$HOME \\ \x" %f"#),
            Some((
                "/opt/My App/run".to_owned(),
                args(&["a b", r#"say "hi" $HOME \ \x"#, "{file}"])
            ))
        );
        assert_eq!(parsed(r#"app "%f""#), Some(("app".to_owned(), args(&["{file}"]))));
        assert_eq!(parsed(r#"app "" %f"#), Some(("app".to_owned(), args(&["", "{file}"]))));
    }

    #[test]
    fn the_string_escapes_of_the_value_are_read_before_the_quotes() {
        // In the file a backslash in a quote is written twice: `\\\\` is one backslash after both readings.
        assert_eq!(
            parsed(r#"app "a\\\\b" a\sb %f"#),
            Some(("app".to_owned(), args(&["a\\b", "a", "b", "{file}"])))
        );
    }

    #[test]
    fn a_line_that_cannot_be_read_is_none() {
        for exec in [
            "",
            "   ",
            r#"app "unclosed %f"#,
            "app %z",
            "app 50%",
            "app --file=%f",
            "%f app",
            "%i",
        ] {
            assert_eq!(parsed(exec), None, "{exec}");
        }
    }
}
