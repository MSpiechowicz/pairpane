//! The folders the installed applications and their types are read from (the XDG base directories).

use std::path::PathBuf;

/// The default of `XDG_DATA_DIRS`.
const DEFAULT_DATA_DIRS: &str = "/usr/local/share:/usr/share";

/// The default of `XDG_CONFIG_DIRS`.
const DEFAULT_CONFIG_DIRS: &str = "/etc/xdg";

/// Where the data files and the config files of the user and of the system are, in the order of precedence.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Dirs {
    /// `XDG_DATA_HOME` (`~/.local/share`), then `XDG_DATA_DIRS`.
    pub data: Vec<PathBuf>,
    /// `XDG_CONFIG_HOME` (`~/.config`), then `XDG_CONFIG_DIRS`.
    pub config: Vec<PathBuf>,
    /// The desktops of `XDG_CURRENT_DESKTOP`, in lower case, whose `mimeapps.list` files come first.
    pub desktops: Vec<String>,
}

impl Dirs {
    /// The folders of this process's environment.
    pub fn from_env() -> Self {
        Self::from_vars(std::env::home_dir(), |name| std::env::var(name).ok())
    }

    /// The folders for the environment `var` reads (an unset or empty variable has its default, and a path that is not
    /// absolute is left out, as the specification says).
    pub fn from_vars(home: Option<PathBuf>, var: impl Fn(&str) -> Option<String>) -> Self {
        let list = |name: &str, default: &str| {
            var(name)
                .filter(|value| !value.is_empty())
                .unwrap_or_else(|| default.to_owned())
        };
        let user = |name: &str, under_home: &str| {
            var(name)
                .filter(|value| !value.is_empty())
                .map(PathBuf::from)
                .or_else(|| home.as_ref().map(|home| home.join(under_home)))
        };

        let data = user("XDG_DATA_HOME", ".local/share")
            .into_iter()
            .chain(split(&list("XDG_DATA_DIRS", DEFAULT_DATA_DIRS)))
            .collect();
        let config = user("XDG_CONFIG_HOME", ".config")
            .into_iter()
            .chain(split(&list("XDG_CONFIG_DIRS", DEFAULT_CONFIG_DIRS)))
            .collect();

        let desktops = var("XDG_CURRENT_DESKTOP")
            .unwrap_or_default()
            .split(':')
            .map(str::to_lowercase)
            .filter(|name| !name.is_empty() && !name.contains(['/', '\\', '\0']) && name != "." && name != "..")
            .collect();

        Self {
            data: absolute_unique(data),
            config: absolute_unique(config),
            desktops,
        }
    }

    /// The files called `name` (`globs2`, `aliases`, `subclasses`) of the `mime` folders that tell a file name's type: those
    /// of the data folders and `/usr/share`.
    pub fn mime_files(&self, name: &str) -> Vec<PathBuf> {
        let mut folders = self.data.clone();
        let system = PathBuf::from("/usr/share");
        if !folders.contains(&system) {
            folders.push(system);
        }

        folders
            .into_iter()
            .map(|folder| folder.join("mime").join(name))
            .collect()
    }

    /// The `applications` folders of the data folders.
    pub fn application_folders(&self) -> Vec<PathBuf> {
        self.data.iter().map(|folder| folder.join("applications")).collect()
    }

    /// The `mimeapps.list` files that say which application opens a type, the first one having the last word: in each of
    /// the config folders and then the `applications` folders, the files of the current desktops (`gnome-mimeapps.list`)
    /// before the plain one.
    pub fn mimeapps_files(&self) -> Vec<PathBuf> {
        let places = self
            .config
            .iter()
            .cloned()
            .chain(self.data.iter().map(|folder| folder.join("applications")));

        places
            .flat_map(|place| {
                let named = self.desktops.iter().map(|desktop| format!("{desktop}-mimeapps.list"));

                named
                    .chain(std::iter::once("mimeapps.list".to_owned()))
                    .map(|name| place.join(name))
                    .collect::<Vec<_>>()
            })
            .collect()
    }
}

fn split(list: &str) -> impl Iterator<Item = PathBuf> + '_ {
    list.split(':').filter(|part| !part.is_empty()).map(PathBuf::from)
}

fn absolute_unique(folders: Vec<PathBuf>) -> Vec<PathBuf> {
    let mut kept: Vec<PathBuf> = Vec::new();

    for folder in folders {
        if folder.is_absolute() && !kept.contains(&folder) {
            kept.push(folder);
        }
    }

    kept
}

// The folders of the specifications are this kind of path: Linux's.
#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    fn dirs(vars: &[(&str, &str)]) -> Dirs {
        Dirs::from_vars(Some(PathBuf::from("/home/me")), |name| {
            vars.iter()
                .find(|(key, _)| *key == name)
                .map(|(_, value)| (*value).to_owned())
        })
    }

    fn paths(list: &[&str]) -> Vec<PathBuf> {
        list.iter().map(PathBuf::from).collect()
    }

    #[test]
    fn the_defaults_are_the_specifications() {
        let dirs = dirs(&[]);

        assert_eq!(
            dirs.data,
            paths(&["/home/me/.local/share", "/usr/local/share", "/usr/share"])
        );
        assert_eq!(dirs.config, paths(&["/home/me/.config", "/etc/xdg"]));
    }

    #[test]
    fn the_variables_are_split_and_a_relative_or_empty_part_is_left_out() {
        let dirs = dirs(&[
            ("XDG_DATA_HOME", "/data"),
            ("XDG_DATA_DIRS", "/a::relative/b:/a:/var/lib/flatpak/exports/share"),
            ("XDG_CONFIG_HOME", ""),
        ]);
        assert!(dirs.desktops.is_empty());

        assert_eq!(dirs.data, paths(&["/data", "/a", "/var/lib/flatpak/exports/share"]));
        assert_eq!(dirs.config[0], PathBuf::from("/home/me/.config"));
    }

    #[test]
    fn the_current_desktops_are_lower_case_and_their_files_come_first_in_each_place() {
        let dirs = dirs(&[
            ("XDG_CURRENT_DESKTOP", "GNOME:Unity:../x"),
            ("XDG_DATA_HOME", "/data"),
            ("XDG_DATA_DIRS", ""),
        ]);

        assert_eq!(dirs.desktops, ["gnome", "unity"]);
        assert_eq!(
            dirs.mimeapps_files()[..4],
            paths(&[
                "/home/me/.config/gnome-mimeapps.list",
                "/home/me/.config/unity-mimeapps.list",
                "/home/me/.config/mimeapps.list",
                "/etc/xdg/gnome-mimeapps.list",
            ])[..]
        );
    }

    #[test]
    fn the_files_follow_the_order_of_precedence_and_the_system_types_are_always_read() {
        let dirs = dirs(&[("XDG_DATA_HOME", "/data"), ("XDG_DATA_DIRS", "/opt/share")]);

        assert_eq!(
            dirs.mime_files("globs2"),
            paths(&["/data/mime/globs2", "/opt/share/mime/globs2", "/usr/share/mime/globs2"])
        );
        assert_eq!(
            dirs.mimeapps_files(),
            paths(&[
                "/home/me/.config/mimeapps.list",
                "/etc/xdg/mimeapps.list",
                "/data/applications/mimeapps.list",
                "/opt/share/applications/mimeapps.list",
            ])
        );
    }
}
