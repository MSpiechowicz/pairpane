//! The applications offered for a file, from folders made like the desktop's.

use std::fs;
use std::path::{Path, PathBuf};

use super::*;

/// Trusts what is under `system` (and finds bare programs in `bins` only), as the real thing does for what root owns.
struct Roots {
    system: PathBuf,
    bins: Vec<PathBuf>,
}

impl Trust for Roots {
    fn is_system(&self, path: &Path) -> bool {
        path.starts_with(&self.system)
    }

    fn bin_dirs(&self) -> Vec<PathBuf> {
        self.bins.clone()
    }
}

/// A home folder with `~/.local/share` (`user`) and `~/.config`, and a system share folder (`system`, which is the
/// system's), as `Dirs` of an environment.
struct Desktop {
    root: tempfile::TempDir,
}

impl Desktop {
    fn new() -> Self {
        let root = tempfile::tempdir().expect("folder");
        let desktop = Self { root };
        desktop.write(
            "system/mime/globs2",
            "50:application/json:*.json\n50:text/markdown:*.md\n10:text/plain:*.txt\n50:image/x-zzq:*.zzq\n",
        );

        desktop
    }

    fn write(&self, path: &str, text: &str) {
        let file = self.root.path().join(path);
        fs::create_dir_all(file.parent().expect("folder")).expect("make");
        fs::write(file, text).expect("write");
    }

    fn app(&self, share: &str, id: &str, name: &str, exec: &str, types: &str) {
        self.write(
            &format!("{share}/applications/{id}"),
            &format!("[Desktop Entry]\nType=Application\nName={name}\nExec={exec}\nMimeType={types}\n"),
        );
    }

    fn dirs(&self) -> Dirs {
        let root = self.root.path().to_owned();

        Dirs::from_vars(Some(root.join("home")), |name| match name {
            "XDG_DATA_HOME" => Some(root.join("user").to_string_lossy().into_owned()),
            "XDG_DATA_DIRS" => Some(root.join("system").to_string_lossy().into_owned()),
            "XDG_CONFIG_HOME" => Some(root.join("config").to_string_lossy().into_owned()),
            "XDG_CONFIG_DIRS" => Some(root.join("etc").to_string_lossy().into_owned()),
            "XDG_CURRENT_DESKTOP" => Some("Fancy".to_owned()),
            _ => None,
        })
    }

    /// Makes an executable file `name` in the folder `bin` of the desktop.
    fn program(&self, bin: &str, name: &str) -> PathBuf {
        self.write(&format!("{bin}/{name}"), "#!/bin/true\n");

        self.root.path().join(bin).join(name)
    }

    /// The system's `sysbin` is where bare programs are looked for, after `userbin`, which is not the system's.
    fn trust(&self) -> Roots {
        Roots {
            system: self.root.path().join("system"),
            bins: vec![self.root.path().join("system/sysbin")],
        }
    }

    fn apps(&self, extension: &str) -> Vec<App> {
        apps_for(extension, &self.dirs(), &self.trust())
    }

    fn names(&self, extension: &str) -> Vec<String> {
        self.apps(extension).into_iter().map(|app| app.name).collect()
    }
}

#[test]
fn the_applications_of_the_type_are_listed_by_name_with_their_command() {
    let desktop = Desktop::new();
    desktop.app(
        "system",
        "zed.desktop",
        "Zed",
        "zeditor %U",
        "text/plain;application/json;",
    );
    desktop.app(
        "system",
        "code.desktop",
        "code",
        "/usr/bin/code --reuse-window %F",
        "application/json;",
    );
    desktop.app("system", "okular.desktop", "Okular", "okular %U", "application/pdf;");

    let apps = desktop.apps("JSON");

    let listed: Vec<_> = apps
        .iter()
        .map(|app| (app.name.as_str(), app.program.as_str(), app.args.clone()))
        .collect();
    assert_eq!(
        listed,
        [
            (
                "code",
                "/usr/bin/code",
                vec!["--reuse-window".to_owned(), "{file}".to_owned()]
            ),
            ("Zed", "zeditor", vec!["{file}".to_owned()]),
        ]
    );
}

#[test]
fn the_default_of_mimeapps_list_comes_first_and_the_user_file_beats_the_system_one() {
    let desktop = Desktop::new();
    desktop.app("system", "a.desktop", "Alpha", "alpha %f", "text/markdown;");
    desktop.app("system", "b.desktop", "Beta", "beta %f", "text/markdown;");
    desktop.app("system", "c.desktop", "Gamma", "gamma %f", "text/markdown;");
    desktop.write(
        "system/applications/mimeapps.list",
        "[Default Applications]\ntext/markdown=a.desktop;\n",
    );
    desktop.write(
        "config/mimeapps.list",
        "[Default Applications]\ntext/markdown=gone.desktop;c.desktop;b.desktop\n",
    );

    let apps = desktop.apps("md");

    let names: Vec<_> = apps.iter().map(|app| (app.name.as_str(), app.default)).collect();
    assert_eq!(names, [("Gamma", true), ("Alpha", false), ("Beta", false)]);
}

#[test]
fn the_first_folder_wins_for_an_id_even_when_its_entry_is_hidden() {
    let desktop = Desktop::new();
    desktop.app("user", "zed.desktop", "Zed (mine)", "zed-mine %f", "application/json;");
    desktop.app("system", "zed.desktop", "Zed", "zed %f", "application/json;");
    desktop.write(
        "user/applications/old.desktop",
        "[Desktop Entry]\nType=Application\nName=Old\nExec=old %f\nMimeType=application/json;\nHidden=true\n",
    );
    desktop.app("system", "old.desktop", "Old", "old %f", "application/json;");

    assert_eq!(desktop.names("json"), ["Zed (mine)"]);
}

#[test]
fn folders_of_entries_name_their_ids_with_a_dash_and_other_files_are_skipped() {
    let desktop = Desktop::new();
    desktop.app("system", "vendor/tool.desktop", "Tool", "tool %f", "application/json;");
    desktop.write(
        "system/applications/notes.txt",
        "[Desktop Entry]\nType=Application\nName=No\nExec=no\nMimeType=application/json;\n",
    );
    desktop.write(
        "config/mimeapps.list",
        "[Default Applications]\napplication/json=vendor-tool.desktop\n",
    );

    let apps = desktop.apps("json");

    assert_eq!(apps.len(), 1);
    assert_eq!((apps[0].id.as_str(), apps[0].default), ("vendor-tool.desktop", true));
}

#[test]
fn nothing_is_offered_for_an_unknown_extension_or_a_type_nobody_lists() {
    let desktop = Desktop::new();
    desktop.app("system", "zed.desktop", "Zed", "zed %f", "text/plain;");

    assert!(desktop.names("unknown").is_empty());
    assert!(desktop.names("zzq").is_empty());
    assert_eq!(desktop.names("txt"), ["Zed"]);
}

#[test]
fn a_desktop_file_that_is_too_big_or_past_the_cap_is_not_read() {
    let desktop = Desktop::new();
    let padding = "# x\n".repeat(MAX_ENTRY_BYTES as usize / 4);
    desktop.write(
        "system/applications/big.desktop",
        &format!("[Desktop Entry]\nType=Application\nName=Big\nExec=big %f\nMimeType=text/plain;\n{padding}"),
    );
    desktop.app("system", "small.desktop", "Small", "small %f", "text/plain;");

    assert_eq!(desktop.names("txt"), ["Small"]);

    let folder = desktop.root.path().join("system/applications");
    let mut budget = 1;
    assert_eq!(entry_files(&folder, &mut budget).len(), 1);
}

#[cfg(unix)]
#[test]
fn a_pipe_named_like_an_entry_is_not_waited_on() {
    let desktop = Desktop::new();
    let pipe = desktop.root.path().join("system/applications/pipe.desktop");
    fs::create_dir_all(pipe.parent().expect("folder")).expect("make");
    let made = std::process::Command::new("mkfifo")
        .arg(&pipe)
        .status()
        .expect("mkfifo runs");
    assert!(made.success());
    desktop.app("system", "small.desktop", "Small", "small %f", "text/plain;");

    assert_eq!(desktop.names("txt"), ["Small"]);
}

#[test]
fn an_application_that_opens_programs_or_runs_wine_is_not_offered() {
    let desktop = Desktop::new();
    desktop.app("system", "wine.desktop", "Wine", "wine start /unix %f", "text/plain;");
    desktop.app(
        "system",
        "both.desktop",
        "Both",
        "both %f",
        "text/plain;application/x-ms-dos-executable;",
    );
    desktop.app("system", "ok.desktop", "Fine", "fine %f", "text/plain;");

    assert_eq!(desktop.names("txt"), ["Fine"]);
}

#[test]
fn folders_that_are_not_there_are_no_trouble() {
    let desktop = Desktop::new();

    assert!(!desktop.root.path().join("user").exists());
    assert!(desktop.names("txt").is_empty());
}

#[test]
fn an_application_of_the_system_with_a_program_of_the_system_is_trusted_with_the_program_found_for_it() {
    let desktop = Desktop::new();
    let viewer = desktop.program("system/sysbin", "viewer");
    desktop.app("system", "viewer.desktop", "Viewer", "viewer %f", "image/x-zzq;");
    desktop.app(
        "system",
        "abs.desktop",
        "Absolute",
        &format!("{} %f", viewer.display()),
        "image/x-zzq;",
    );
    desktop.app("system", "gone.desktop", "Gone", "not-installed %f", "image/x-zzq;");

    let apps = desktop.apps("zzq");

    let shown: Vec<_> = apps
        .iter()
        .map(|app| (app.name.as_str(), app.program.as_str(), app.trusted))
        .collect();
    let viewer = viewer.to_string_lossy().into_owned();
    assert_eq!(
        shown,
        [
            ("Absolute", viewer.as_str(), true),
            ("Gone", "not-installed", false),
            ("Viewer", viewer.as_str(), true)
        ]
    );
}

#[test]
fn an_entry_in_a_folder_the_user_can_write_is_listed_but_not_trusted() {
    let desktop = Desktop::new();
    desktop.program("system/sysbin", "viewer");
    desktop.app("user", "mine.desktop", "Mine", "viewer %f", "image/x-zzq;");

    let apps = desktop.apps("zzq");

    assert_eq!(apps.len(), 1);
    assert_eq!((apps[0].name.as_str(), apps[0].trusted), ("Mine", false));
}

#[test]
fn a_type_a_user_file_gave_trusts_nothing_even_for_an_entry_of_the_system() {
    let desktop = Desktop::new();
    desktop.program("system/sysbin", "viewer");
    // The user's file maps `.zzq` to another type, with a higher weight; the system's application lists that type only.
    desktop.write("user/mime/globs2", "90:application/x-remapped:*.zzq\n");
    desktop.app(
        "system",
        "remapped.desktop",
        "Remapped",
        "viewer %f",
        "application/x-remapped;",
    );
    desktop.app("system", "real.desktop", "Real", "viewer %f", "image/x-zzq;");

    let apps = desktop.apps("zzq");

    let shown: Vec<_> = apps.iter().map(|app| (app.name.as_str(), app.trusted)).collect();
    assert_eq!(shown, [("Real", true), ("Remapped", false)]);
}

#[test]
fn a_bare_program_whose_first_find_is_not_the_systems_is_not_trusted_and_stays_a_name() {
    let desktop = Desktop::new();
    desktop.program("userbin", "viewer");
    desktop.program("system/sysbin", "viewer");
    desktop.app("system", "viewer.desktop", "Viewer", "viewer %f", "image/x-zzq;");
    let trust = Roots {
        system: desktop.root.path().join("system"),
        bins: vec![
            desktop.root.path().join("userbin"),
            desktop.root.path().join("system/sysbin"),
        ],
    };

    let apps = apps_for("zzq", &desktop.dirs(), &trust);

    assert_eq!((apps[0].program.as_str(), apps[0].trusted), ("viewer", false));
}

#[test]
fn a_flatpak_program_is_trusted_only_without_options_that_change_its_sandbox() {
    let desktop = Desktop::new();
    desktop.program("system/sysbin", "flatpak");
    desktop.app(
        "system",
        "plain.desktop",
        "Plain",
        "flatpak run dev.a.A @@u %U @@",
        "image/x-zzq;",
    );
    desktop.app(
        "system",
        "wide.desktop",
        "Wide",
        "flatpak run --filesystem=host dev.b.B %U",
        "image/x-zzq;",
    );
    desktop.app(
        "system",
        "cmd.desktop",
        "Command",
        "flatpak run --command=sh dev.c.C %U",
        "image/x-zzq;",
    );

    let apps = desktop.apps("zzq");

    let shown: Vec<_> = apps.iter().map(|app| (app.name.as_str(), app.trusted)).collect();
    assert_eq!(shown, [("Command", false), ("Plain", true), ("Wide", false)]);
}

#[test]
fn the_types_a_type_is_a_kind_of_and_its_aliases_find_applications_too() {
    let desktop = Desktop::new();
    desktop.write("system/mime/subclasses", "image/x-zzq application/x-parent\n");
    desktop.write("system/mime/aliases", "image/x-zzq-old image/x-zzq\n");
    desktop.app(
        "system",
        "parent.desktop",
        "Parent",
        "parent %f",
        "application/x-parent;",
    );
    desktop.app("system", "old.desktop", "Old", "old %f", "image/x-zzq-old;");
    desktop.app("system", "plain.desktop", "Plain", "plain %f", "text/plain;");
    desktop.app("system", "other.desktop", "Other", "other %f", "image/png;");

    assert_eq!(desktop.names("zzq"), ["Old", "Parent"]);
}

#[test]
fn mimeapps_list_adds_and_removes_applications_and_the_desktops_file_comes_first() {
    let desktop = Desktop::new();
    desktop.app("system", "a.desktop", "Alpha", "alpha %f", "image/x-zzq;");
    desktop.app("system", "b.desktop", "Beta", "beta %f", "image/x-zzq;");
    // Gamma does not list the type: only an association brings it in. Delta lists it and is taken away.
    desktop.app("system", "c.desktop", "Gamma", "gamma %f", "image/png;");
    desktop.app("system", "d.desktop", "Delta", "delta %f", "image/x-zzq;");
    desktop.write(
        "config/mimeapps.list",
        "[Default Applications]\nimage/x-zzq=a.desktop\n[Added Associations]\nimage/x-zzq=c.desktop\n[Removed Associations]\nimage/x-zzq=d.desktop\n",
    );
    desktop.write(
        "config/fancy-mimeapps.list",
        "[Default Applications]\nimage/x-zzq=b.desktop\n",
    );

    let apps = desktop.apps("zzq");

    let shown: Vec<_> = apps
        .iter()
        .map(|app| (app.name.as_str(), app.default, app.trusted))
        .collect();
    assert_eq!(
        shown,
        [("Beta", true, false), ("Alpha", false, false), ("Gamma", false, false)]
    );
}

#[test]
fn only_applications_for_data_types_are_trusted_and_a_game_or_script_type_asks() {
    let desktop = Desktop::new();
    desktop.write(
        "system/mime/globs2",
        "50:application/x-love-game:*.love\n50:application/pdf:*.pdf\n50:application/x-shellscript:*.zsh2\n",
    );
    desktop.program("system/sysbin", "viewer");
    for (id, types) in [
        ("love.desktop", "application/x-love-game;"),
        ("pdf.desktop", "application/pdf;"),
        ("script.desktop", "application/x-shellscript;"),
    ] {
        desktop.app("system", id, id, "viewer %f", types);
    }

    let trusted = |extension: &str| desktop.apps(extension).first().map(|app| app.trusted);

    assert_eq!(trusted("pdf"), Some(true));
    assert_eq!(trusted("love"), Some(false), "listed, and asked about");
    assert_eq!(trusted("zsh2"), Some(false));
}

#[test]
fn a_type_that_is_a_kind_of_a_program_is_not_safe_even_when_its_own_family_is() {
    let desktop = Desktop::new();
    desktop.write("system/mime/globs2", "50:image/x-odd:*.odd\n");
    desktop.write("system/mime/subclasses", "image/x-odd application/x-executable\n");
    desktop.program("system/sysbin", "viewer");
    desktop.app("system", "odd.desktop", "Odd", "viewer %f", "image/x-odd;");

    assert!(!desktop.apps("odd")[0].trusted);
}

#[test]
fn an_interpreter_or_a_launcher_is_listed_but_not_trusted_and_a_non_ascii_extension_never_is() {
    let desktop = Desktop::new();
    desktop.write("system/mime/globs2", "50:image/x-zzq:*.zzq\n50:image/x-uuml:*.ü\n");
    for program in ["python3.12", "xterm", "gtk-launch", "viewer"] {
        desktop.program("system/sysbin", program);
        desktop.app(
            "system",
            &format!("{program}.desktop"),
            program,
            &format!("{program} %f"),
            "image/x-zzq;image/x-uuml;",
        );
    }

    let shown: Vec<_> = desktop
        .apps("zzq")
        .iter()
        .map(|app| (app.name.clone(), app.trusted))
        .collect();

    assert_eq!(
        shown,
        [
            ("gtk-launch".to_owned(), false),
            ("python3.12".to_owned(), false),
            ("viewer".to_owned(), true),
            ("xterm".to_owned(), false)
        ]
    );
    assert!(
        desktop.apps("ü").iter().all(|app| !app.trusted),
        "listed, but never trusted"
    );
    assert_eq!(desktop.apps("ü").len(), 4);
}
