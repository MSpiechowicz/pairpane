//! Telling the user that a clipboard came in, and asking about one that is too large to be sent by itself. Its content is
//! never part of either, so a clipboard that holds a secret is not shown on a screen that anybody can see: only who sent it
//! (or who it would go to) and what kind of thing it is.
//!
//! With the window in front (visible and focused) the page is told over the channel it registered with `clip_subscribe`,
//! and shows a toast. Otherwise, or when no page is listening, the system shows a notification: through
//! `tauri-plugin-notification`, driven from here only (the webview is granted no permission of that plugin). A
//! notification that cannot be shown is logged and ignored: the clipboard was received either way. A clipboard that came
//! in by itself (kept in step with a device) is told of to nobody: the sink does not call `received` for it.
//!
//! A question about a large clipboard is a card that stays in the page until it is answered or ends (the page is told over
//! the same channel, always, and the window may be hidden with its page alive), and when the window is not in front the
//! system also shows a notification, that says where to answer.

use std::sync::{Arc, Mutex, PoisonError};

use pairpane_core::model::{ClipEvent, ClipKind};
use tauri::ipc::Channel;
use tauri::{AppHandle, Manager};
use tauri_plugin_notification::NotificationExt;

use crate::window::MAIN_WINDOW;

/// What the sink tells when it has put a clipboard from a device on this one.
pub trait Announce: Send + Sync {
    /// `device` (its name) sent a clipboard of `content`, and it is now the clipboard of this computer.
    fn received(&self, device: &str, content: ClipKind);

    /// The clipboard of this computer, `content` of `bytes`, is too large to be sent to `devices` (their names) without
    /// asking, and the user is asked; `id` names the question.
    fn asked(&self, id: u64, content: ClipKind, bytes: u64, devices: &[String]);

    /// The question `id` is moot (the clipboard changed, or it was answered).
    fn ask_gone(&self, id: u64);
}

/// The page's channel for clipboards that came in (the latest one it registered, as `menu_subscribe` keeps its own).
#[derive(Default)]
pub struct ClipEvents {
    channel: Mutex<Option<Channel<ClipEvent>>>,
}

impl ClipEvents {
    /// Makes `channel` the one events go to, replacing the earlier one (after a reload of the page).
    pub fn subscribe(&self, channel: Channel<ClipEvent>) {
        *self.channel.lock().unwrap_or_else(PoisonError::into_inner) = Some(channel);
    }

    /// Sends `event`; `false` when no page registered a channel or the page's channel is closed.
    pub fn try_send(&self, event: ClipEvent) -> bool {
        let channel = self.channel.lock().unwrap_or_else(PoisonError::into_inner);

        channel.as_ref().is_some_and(|channel| channel.send(event).is_ok())
    }
}

/// The screen and the system's notifications, behind a trait so the choice between them is tried without either.
pub trait Surface: Send + Sync {
    /// Whether the main window is visible and has the focus: the user is looking at the app.
    fn in_front(&self) -> bool;

    /// Shows a notification of the system; a failure is the surface's to log, and it is ignored.
    fn notify(&self, title: &str, body: &str);
}

/// Chooses how a received clipboard is announced.
pub struct Announcer {
    events: Arc<ClipEvents>,
    surface: Arc<dyn Surface>,
}

impl Announcer {
    pub fn new(events: Arc<ClipEvents>, surface: Arc<dyn Surface>) -> Self {
        Self { events, surface }
    }
}

impl Announce for Announcer {
    fn received(&self, device: &str, content: ClipKind) {
        if self.surface.in_front() {
            let event = ClipEvent::Received {
                device: device.to_owned(),
                content,
            };
            if self.events.try_send(event) {
                return;
            }
        }

        self.surface
            .notify(&format!("Clipboard received from {device}"), kind_word(content));
    }

    fn asked(&self, id: u64, content: ClipKind, bytes: u64, devices: &[String]) {
        let event = ClipEvent::Asking {
            id,
            content,
            bytes,
            devices: devices.to_vec(),
        };
        let shown = self.events.try_send(event);

        // Where the user is looking at the app, the card is how they are asked; elsewhere (or with no page to show it) the
        // notification is.
        if shown && self.surface.in_front() {
            return;
        }

        self.surface.notify(
            "Large clipboard not sent",
            &format!("Open Pairpane to send it to {}.", devices.join(", ")),
        );
    }

    fn ask_gone(&self, id: u64) {
        self.events.try_send(ClipEvent::AskGone { id });
    }
}

/// The word for what was received, as a notification says it.
fn kind_word(content: ClipKind) -> &'static str {
    match content {
        ClipKind::Text => "Text",
        ClipKind::RichText => "Rich text",
        ClipKind::Image => "Picture",
    }
}

/// The main window and the notifications of the app.
pub struct Native(pub AppHandle);

impl Surface for Native {
    fn in_front(&self) -> bool {
        let Some(window) = self.0.get_webview_window(MAIN_WINDOW) else {
            return false;
        };

        window.is_visible().unwrap_or(false) && window.is_focused().unwrap_or(false)
    }

    fn notify(&self, title: &str, body: &str) {
        let shown = self.0.notification().builder().title(title).body(body).show();

        if shown.is_err() {
            tracing::warn!("a notification of a received clipboard could not be shown");
        }
    }
}
