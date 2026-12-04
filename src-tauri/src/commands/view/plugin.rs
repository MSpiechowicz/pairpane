//! `view_plugin`: what a viewer plugin makes of the whole file of a session. The plugin is chosen and run by
//! `plugins/viewer.rs`; what stands around that is here.
//!
//! - What the page sent is checked before a thread is taken: the session must be there and be a file (not another plugin's
//!   output: `this view cannot be shown by a plugin`), and the plugin must be turned on, be a viewer and declare an extension
//!   the file's name ends with (see `Plugins::viewer_for`, which never makes the plugin engine). Then the view runs on a
//!   blocking thread that holds the one place of the view cap, which is the plugins' own and not the viewer's; a request
//!   that finds it taken is refused as `busy`.
//! - The whole file is read through the session's open file, whatever the file came from (a folder, an archive entry, a
//!   server), at most 64 MiB; a bigger one is refused as `invalidInput` before a byte is read. The read and the plugin both
//!   stop within about 10 ms of the session's end (`view_close`, the session being the oldest of too many, the app
//!   exiting): the answer is then `io`, `the read was cancelled`.
//! - What the plugin made is kept in a *derived* session, a session of its own that holds the output as bytes in memory: a
//!   text as UTF-8 (read and shown like any text file), a picture as the 8-byte header and the RGBA pixels of a decoded HEIC
//!   picture (read whole by the page with `view_bytes`). A session has at most one such output (a new one replaces the old),
//!   and it ends with the session it was made from. If that session is gone when the view ends, the answer is `notFound`.
//! - A plugin that fails (too slow, too much memory, too big a view, a bad picture, a trap) is answered as `io` with the
//!   fixed text of the failure, and one that has nothing to show as `unsupported`. No text holds a path.

use pairpane_core::model::{PluginRef, PluginView, ViewKind, ViewOpened};
use pairpane_core::view::ViewFile;
use tauri::State;

use super::{Viewer, invalid, no_session, view_error};
use crate::commands::items::blocking;
use crate::commands::plugins::Plugins;
use crate::commands::plugins::viewer::{Viewed, view_file};
use crate::error::CommandResult;

/// The encoding of a text a plugin made: its bytes are UTF-8 by the rules of the engine.
const TEXT_ENCODING: &str = "UTF-8";

impl Viewer {
    /// What `plugin` makes of the file of `session`, kept in a derived session (see the module).
    pub(super) async fn plugin_view(
        &self,
        plugins: &Plugins,
        session: u32,
        plugin: PluginRef,
    ) -> CommandResult<PluginView> {
        let handle = self.handle(session)?;
        if handle.derived {
            return Err(invalid("this view cannot be shown by a plugin"));
        }
        let (found, permit) = plugins.viewer_for(&plugin, &handle.name)?;
        let name = handle.name.clone();

        let viewed = blocking(permit, move || {
            view_file(&found, &handle.name, &handle.file, &handle.cancel)
        })
        .await?
        .map_err(|error| view_error(&error))?;

        self.keep(session, name, viewed)
    }

    /// The derived session that holds `viewed`, made from `parent`, and what the page is told of it.
    pub(super) fn keep(&self, parent: u32, name: String, viewed: Viewed) -> CommandResult<PluginView> {
        match viewed {
            Viewed::Text(bytes) => {
                let opened = self.derive(parent, name, ViewKind::Text, TEXT_ENCODING, bytes)?;

                Ok(PluginView::Text { opened })
            }
            Viewed::Image { width, height, bytes } => {
                let opened = self.derive(parent, name, ViewKind::Binary, "", bytes)?;

                Ok(PluginView::Image { opened, width, height })
            }
        }
    }

    /// Starts the session of `bytes` as the output made from `parent`, replacing the one made before. `notFound` when
    /// `parent` ended while the plugin ran.
    fn derive(
        &self,
        parent: u32,
        name: String,
        kind: ViewKind,
        encoding: &str,
        bytes: Vec<u8>,
    ) -> CommandResult<ViewOpened> {
        let size = u64::try_from(bytes.len()).unwrap_or(u64::MAX);

        let (session, released) = self
            .lock()
            .derive(parent, ViewFile::from_bytes(bytes), kind.clone(), name.clone())
            .ok_or_else(no_session)?;
        drop(released);

        Ok(ViewOpened {
            session,
            name,
            size,
            modified: None,
            kind,
            encoding: encoding.to_owned(),
        })
    }
}

/// What the viewer plugin `plugin` (an id and the hash that was turned on) makes of the file of the session `session`: a
/// text or a picture, held by a new session (`opened`) that is read like any file and ends with `session`. `invalidInput`
/// when the plugin is not turned on, is not a viewer or does not show this kind of file, when the session is itself the
/// output of a plugin, and when the file is over 64 MiB; `unsupported` when the plugin has nothing to show for the file; `io`
/// with a fixed text when it fails or the view is cancelled; `busy` while another view runs; `notFound` when the session is
/// not there.
#[tauri::command]
pub async fn view_plugin(
    viewer: State<'_, Viewer>,
    plugins: State<'_, Plugins>,
    session: u32,
    plugin: PluginRef,
) -> CommandResult<PluginView> {
    viewer.plugin_view(&plugins, session, plugin).await
}
