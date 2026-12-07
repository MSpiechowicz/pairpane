//! A desktop entry (`.desktop` file) as an application that opens a type of file, or nothing when it is not one Pairpane
//! offers.

use std::path::Path;

use super::exec;
use crate::settings::program_problem;

/// An application that a desktop entry describes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct App {
    pub name: String,
    pub program: String,
    pub args: Vec<String>,
    /// The types the entry says it opens (none when it does not say).
    pub mime_types: Vec<String>,
}

/// Types of Windows programs and of native ones: an entry that lists one handles programs, which are not opened here (and
/// under Wine, a program named like a document would run).
const PROGRAM_TYPES: &[&str] = &[
    "application/x-ms-dos-executable",
    "application/x-msdownload",
    "application/vnd.microsoft.portable-executable",
    "application/x-ms-shortcut",
    "application/x-executable",
    "application/x-sharedlib",
];

/// Programs an entry may not start: shells and `env` run what they are given.
const SHELLS: &[&str] = &["sh", "bash", "dash", "zsh", "fish", "ksh", "csh", "tcsh", "env"];

/// The application the desktop entry `text` describes, or `None` when it is not an application, is hidden, is for a
/// terminal or has a `TryExec` that is not installed, or its `Exec` cannot be used (see [`usable`]), or it also lists a
/// type of programs. `installed` says whether a `TryExec` is there.
pub(super) fn parse(text: &str, installed: impl Fn(&str) -> bool) -> Option<App> {
    let keys = entry_keys(text);
    let get = |key: &str| keys.iter().find(|(name, _)| *name == key).map(|(_, value)| *value);
    let is_true = |key: &str| get(key) == Some("true");

    if get("Type") != Some("Application") || is_true("Hidden") || is_true("NoDisplay") || is_true("Terminal") {
        return None;
    }

    if get("TryExec").is_some_and(|program| !installed(&exec::unescape(program))) {
        return None;
    }

    let mime_types: Vec<String> = get("MimeType").map(list).unwrap_or_default();
    if mime_types.iter().any(|kind| PROGRAM_TYPES.contains(&kind.as_str())) {
        return None;
    }

    let (program, args) = exec::parse(get("Exec")?)?;
    if !usable(&program, &args) {
        return None;
    }

    let name = get("Name").map(exec::unescape).filter(|name| !name.trim().is_empty())?;

    Some(App {
        name: name.trim().to_owned(),
        program,
        args,
        mime_types,
    })
}

/// Whether `program` may be offered: a name or an absolute path, not the system's opener, a shell, `env` or a Wine launcher
/// (`flatpak` only as `flatpak run`, and not for an application named Wine).
fn usable(program: &str, args: &[String]) -> bool {
    if program_problem(program).is_some() {
        return false;
    }

    let name = Path::new(program)
        .file_name()
        .map(|name| name.to_string_lossy().to_lowercase())
        .unwrap_or_default();

    if name.contains("wine") || name == "proton" || SHELLS.contains(&name.as_str()) {
        return false;
    }

    if name == "flatpak" {
        return args.first().is_some_and(|first| first == "run")
            && !args.iter().any(|arg| arg.to_lowercase().contains("wine"));
    }

    true
}

/// Options of `flatpak run` that change what the application may reach: a program that is started without asking is not
/// given one.
const SANDBOX_OPTIONS: &[&str] = &[
    "--filesystem",
    "--command",
    "--talk-name",
    "--system-talk-name",
    "--own-name",
    "--socket",
    "--device",
    "--env",
    "--runtime",
    "--share",
    "--allow",
    "--persist",
];

/// Whether none of `args` (of `flatpak run`) is an option that changes the sandbox of the application.
pub(super) fn keeps_sandbox(args: &[String]) -> bool {
    !args
        .iter()
        .any(|arg| SANDBOX_OPTIONS.iter().any(|option| arg.starts_with(option)))
}

/// The `key=value` lines of the `[Desktop Entry]` group (the first of a key counts). A key with a language (`Name[pl]`) is
/// not one.
fn entry_keys(text: &str) -> Vec<(&str, &str)> {
    let mut keys: Vec<(&str, &str)> = Vec::new();
    let mut inside = false;

    for line in text.lines() {
        let line = line.trim();

        if line.starts_with('[') {
            inside = line == "[Desktop Entry]";
        } else if inside
            && !line.starts_with('#')
            && let Some((key, value)) = line.split_once('=')
        {
            let key = key.trim();

            if !key.contains('[') && !keys.iter().any(|(known, _)| *known == key) {
                keys.push((key, value.trim()));
            }
        }
    }

    keys
}

/// A list value: its parts separated by `;`.
pub(super) fn list(value: &str) -> Vec<String> {
    value
        .split(';')
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .map(ToOwned::to_owned)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(lines: &[&str]) -> String {
        let mut text = String::from("[Desktop Entry]\nType=Application\nName=Zed\n");
        for line in lines {
            text.push_str(line);
            text.push('\n');
        }

        text
    }

    fn parsed(lines: &[&str]) -> Option<App> {
        parse(&entry(lines), |_| true)
    }

    #[test]
    fn an_application_with_its_types_is_read() {
        let app = parsed(&[
            "Exec=zeditor %U",
            "MimeType=text/plain;application/json;",
            "Name[pl]=Edytor",
        ])
        .expect("app");

        assert_eq!(app.name, "Zed");
        assert_eq!(app.program, "zeditor");
        assert_eq!(app.args, ["{file}"]);
        assert_eq!(app.mime_types, ["text/plain", "application/json"]);
    }

    #[test]
    fn only_the_desktop_entry_group_counts_and_the_first_key_wins() {
        let text = "[Desktop Action new]\nExec=evil\nMimeType=x/y\n[Desktop Entry]\nType=Application\nName=A\nExec=first\n\
            Exec=second\nMimeType=a/b;\n# Exec=third\n";

        assert_eq!(parse(text, |_| true).expect("app").program, "first");
    }

    #[test]
    fn hidden_nodisplay_terminal_and_other_types_are_left_out() {
        for line in ["Hidden=true", "NoDisplay=true", "Terminal=true", "Type=Link"] {
            let text = entry(&["Exec=app %f", "MimeType=text/plain;", line]);
            let text = if line.starts_with("Type") {
                text.replace("Type=Application\n", "")
            } else {
                text
            };

            assert_eq!(parse(&text, |_| true), None, "{line}");
        }

        assert!(parsed(&["Exec=app %f", "MimeType=text/plain;", "Hidden=false", "Terminal=false"]).is_some());
    }

    #[test]
    fn an_entry_without_a_name_or_exec_is_left_out_and_one_without_types_has_none() {
        assert_eq!(parsed(&["MimeType=text/plain;"]), None);
        assert_eq!(parsed(&["Exec=app"]).expect("app").mime_types, Vec::<String>::new());
        assert_eq!(
            parse("[Desktop Entry]\nType=Application\nExec=app\nMimeType=a/b;\n", |_| true),
            None
        );
    }

    #[test]
    fn a_try_exec_that_is_not_installed_leaves_the_entry_out() {
        let text = entry(&["Exec=app %f", "MimeType=text/plain;", "TryExec=/opt/app/app"]);

        assert_eq!(
            parse(&text, |program| program == "/opt/app/app").map(|app| app.program),
            Some("app".to_owned())
        );
        assert_eq!(parse(&text, |_| false), None);
    }

    #[test]
    fn wine_proton_shells_and_openers_are_left_out() {
        for exec in [
            "wine start /unix %f",
            "/usr/bin/wine64 %f",
            "/opt/Wine-staging/bin/wine %f",
            "proton run %f",
            "sh -c 'x' %f",
            "bash -c x %f",
            "env FOO=1 app %f",
            "xdg-open %f",
            "gio open %f",
            "relative/app %f",
            "flatpak run org.winehq.Wine %f",
            "flatpak install %f",
            "flatpak",
        ] {
            assert_eq!(
                parsed(&[&format!("Exec={exec}"), "MimeType=text/plain;"]),
                None,
                "{exec}"
            );
        }
    }

    #[test]
    fn flatpak_run_is_allowed() {
        let app = parsed(&[
            "Exec=flatpak run --command=zed dev.zed.Zed @@u %U @@",
            "MimeType=text/plain;",
        ])
        .expect("app");

        assert_eq!(app.program, "flatpak");
        assert_eq!(app.args[0], "run");
        assert!(app.args.contains(&"{file}".to_owned()));
    }

    #[test]
    fn an_entry_that_also_opens_programs_is_left_out() {
        for kind in [
            "application/x-ms-dos-executable",
            "application/x-msdownload",
            "application/vnd.microsoft.portable-executable",
            "application/x-ms-shortcut",
            "application/x-executable",
            "application/x-sharedlib",
        ] {
            let types = format!("MimeType=text/plain;{kind};");

            assert_eq!(parsed(&["Exec=app %f", &types]), None, "{kind}");
        }
    }

    #[test]
    fn options_that_change_the_sandbox_are_told_from_the_others() {
        let args = |args: &[&str]| args.iter().map(ToString::to_string).collect::<Vec<_>>();

        assert!(keeps_sandbox(&args(&[
            "run",
            "--branch=stable",
            "dev.zed.Zed",
            "{file}"
        ])));
        for option in [
            "--filesystem=host",
            "--command=sh",
            "--talk-name=org.x",
            "--socket=x11",
            "--env=A=b",
            "--share=network",
        ] {
            assert!(!keeps_sandbox(&args(&["run", option, "dev.zed.Zed"])), "{option}");
        }
    }
}
