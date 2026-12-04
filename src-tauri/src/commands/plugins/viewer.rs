//! What a viewer plugin is asked in the viewer: the choice of the plugin for a file ([`Plugins::viewer_for`]) and the one call
//! that reads the file whole, hands it over and turns the answer into bytes ([`view_file`]). `view/plugin.rs` is the command
//! that stands around these and keeps the answer in a session.
//!
//! - Opening a file never gets here, and a viewer is asked for only by the page, which offers the plugin only when it is
//!   turned on. The choice looks at the compiled plugins of the turned-on ones and nothing else, so it takes the lock of
//!   [`Shared::choice`](super::Shared) and never makes the engine ([`Shared::host`](super::Shared)): with no plugin turned
//!   on, a request is refused as `invalidInput` and no engine, no clock thread and no compiled code exist.
//! - The plugin must be turned on with the hash that was turned on, be a viewer (`the plugin does not show files`), and
//!   declare an extension the file's name ends with (`the plugin does not show this kind of file`, the same rule the page
//!   uses to offer it: `pairpane_core::plugins::views_name`). The size is not looked at here but where the file is read, which
//!   refuses one over 64 MiB before it reads a byte.
//! - One view runs at a time ([`VIEW_THREADS`]): each holds the whole file and what the plugin makes of it, up to 64 MiB
//!   each. A request that finds the place taken is refused as `busy`, and the page asks again a little later.
//! - What the plugin made is as the engine checked it: a text (kept as it is) or a picture. The picture is turned into the
//!   wire format of a decoded HEIC picture: the width and the height as `u32` little endian, then the RGBA pixels.
//! - [`Plugins::shut_down`] refuses a view that has not started; one that runs is stopped by the flag of its session, which
//!   `Viewer::close_all` raises as the app exits.

use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use pairpane_core::model::{IpcErrorCode, PluginKind, PluginRef};
use pairpane_core::plugins::views_name;
use pairpane_core::view::{ViewFile, refusal, refusal_text};
use pairpane_plugins::{Kind, MAX_VIEW_INPUT, Plugin, RunError, View};

use super::Plugins;
use crate::commands::items::begin;
use crate::commands::limit::Permit;
use crate::commands::view::view_error;
use crate::error::{CommandError, CommandResult};

/// Views that run at once.
pub(in crate::commands) const VIEW_THREADS: usize = 1;

/// The text of the refusal of a file the plugin does not declare the extension of.
const NOT_FOR_THIS: &str = "the plugin does not show this kind of file";

/// The text of the refusal of a file that is over what a plugin is handed.
const TOO_BIG: &str = "the file is too big for the plugin";

/// The text of the answer of a plugin that has nothing to show for a file.
const NOTHING: &str = "the plugin has nothing to show for this file";

/// What a viewer plugin made of a file, ready to be kept.
pub(in crate::commands) enum Viewed {
    /// A text, as the UTF-8 bytes the plugin returned.
    Text(Vec<u8>),
    /// A picture: `bytes` are the width and the height (`u32`, little endian) and then `width * height * 4` bytes of RGBA.
    Image { width: u32, height: u32, bytes: Vec<u8> },
}

impl Plugins {
    /// The plugin turned on as `plugin` that shows the file `name`, and the place for one view to run in, or why not (fixed
    /// texts). The engine is not made, whatever the answer (see the module).
    pub(in crate::commands) fn viewer_for(
        &self,
        plugin: &PluginRef,
        name: &str,
    ) -> CommandResult<(Arc<Plugin>, Permit)> {
        if self.shared.cancel.load(Ordering::Relaxed) {
            return Err(view_error(&io::Error::from(io::ErrorKind::Interrupted)));
        }

        let found = self.shared.running(plugin, PluginKind::Viewer)?;

        if !matches!(&found.info().kind, Kind::Viewer { extensions } if views_name(name, extensions)) {
            return Err(CommandError::new(IpcErrorCode::InvalidInput, NOT_FOR_THIS));
        }
        let permit = begin(&self.shared.views, VIEW_THREADS)?;

        Ok((found, permit))
    }

    /// Whether a view holds the place now: what the tests of a view that runs wait for.
    #[cfg(test)]
    pub(in crate::commands) fn view_running(&self) -> bool {
        !self.shared.views.has_room(VIEW_THREADS)
    }
}

/// What `plugin` makes of the whole file `file` that is called `name`: the file is read in pieces (`cancel` is looked at
/// between them, and stops the plugin within about 10 ms), handed over, and dropped as soon as the plugin has given its answer,
/// so that it and the answer are not held together. A file over 64 MiB is refused (`invalidInput`) before it is read. A
/// plugin with nothing to show is `unsupported`; a plugin that fails is `io` with the fixed text of the failure; a stop is
/// `Interrupted`.
pub(in crate::commands) fn view_file(
    plugin: &Plugin,
    name: &str,
    file: &ViewFile,
    cancel: &Arc<AtomicBool>,
) -> io::Result<Viewed> {
    let cap = u64::try_from(MAX_VIEW_INPUT).unwrap_or(u64::MAX);
    let data = file.read_whole(cap, too_big, cancel)?;
    let seen = plugin.view(name, &data, cancel);
    drop(data);

    match seen {
        Ok(Some(View::Text(text))) => Ok(Viewed::Text(text.into_bytes())),
        Ok(Some(View::Image { width, height, rgba })) => Ok(Viewed::Image {
            width,
            height,
            bytes: wire(width, height, rgba),
        }),
        Ok(None) => Err(refusal(io::ErrorKind::Unsupported, NOTHING)),
        Err(RunError::Cancelled) => Err(io::Error::from(io::ErrorKind::Interrupted)),
        Err(error) => Err(refusal_text(io::ErrorKind::InvalidData, error.to_string())),
    }
}

fn too_big() -> io::Error {
    refusal(io::ErrorKind::InvalidInput, TOO_BIG)
}

/// The picture as the wire format: the 8-byte header in front of the pixels, in the buffer of the pixels. Making room for
/// the header grows that buffer, which an allocator may do in place or by moving it, so a 64 MiB picture can briefly be
/// held twice; by then the file and the plugin's memory are gone, so this stays below the peak of the call.
fn wire(width: u32, height: u32, mut rgba: Vec<u8>) -> Vec<u8> {
    let mut header = [0; 8];
    header[..4].copy_from_slice(&width.to_le_bytes());
    header[4..].copy_from_slice(&height.to_le_bytes());

    rgba.reserve_exact(header.len());
    rgba.splice(0..0, header);

    rgba
}
