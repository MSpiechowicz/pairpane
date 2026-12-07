//! Opening a file or a folder with the program the system has for it (the settings file, a new file, the plugins folder).

use tauri::AppHandle;

/// Opens `path` with the system's default program for it. On Linux that is `xdg-open`, started as the command line starts
/// a program: without the variables of an AppImage. The opener plugin would hand them on, and a program that then loads
/// the AppImage's libraries in place of its own (Kate, for one) dies at once, while `xdg-open` still reports success.
#[cfg(target_os = "linux")]
pub(super) fn open_path(_app: &AppHandle, path: String) -> Result<(), String> {
    let mut command = xdg_open(&path);
    let mut child = pairpane_core::process::spawn(&mut command).map_err(|error| error.to_string())?;

    // `xdg-open` hands the file over and ends; it is waited for so that it does not stay behind as a zombie.
    let waiter = std::thread::Builder::new()
        .name("pairpane-open-wait".to_owned())
        .spawn(move || match child.wait() {
            // No program for the file, say: nothing opens, so it is at least in the log.
            Ok(status) if !status.success() => tracing::warn!(%status, "xdg-open could not open the file"),
            Ok(_) => {}
            Err(error) => tracing::warn!(%error, "cannot wait for xdg-open"),
        });
    if let Err(error) = waiter {
        tracing::warn!(%error, "cannot wait for xdg-open");
    }

    Ok(())
}

/// Elsewhere there is no AppImage: the opener plugin opens it.
#[cfg(not(target_os = "linux"))]
pub(super) fn open_path(app: &AppHandle, path: String) -> Result<(), String> {
    use tauri_plugin_opener::OpenerExt;

    app.opener()
        .open_path(path, None::<&str>)
        .map_err(|error| error.to_string())
}

/// The `xdg-open` command for `path`: no input or output, started in `/`, with the AppImage's variables taken out.
#[cfg(target_os = "linux")]
fn xdg_open(path: &str) -> std::process::Command {
    use std::process::{Command, Stdio};

    let mut command = Command::new("xdg-open");
    command
        .arg(path)
        .current_dir("/")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    pairpane_core::shell::apply_appimage_env(&mut command);

    command
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::xdg_open;

    #[test]
    fn xdg_open_is_given_the_path_as_its_only_argument() {
        let command = xdg_open("/home/u/-a file.json");

        assert_eq!(command.get_program(), "xdg-open");
        assert_eq!(command.get_args().collect::<Vec<_>>(), ["/home/u/-a file.json"]);
        assert_eq!(command.get_current_dir(), Some(std::path::Path::new("/")));
    }
}
