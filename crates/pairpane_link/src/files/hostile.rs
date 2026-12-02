//! A device that answers a listing with something it should not, for the tests of the side that asks.

use pairpane_core::vfs::{RemoteKind, RemoteMeta};

use super::frame::{MAX_CONTROL, MAX_PAGE};
use super::proto::{Message, Request, WireEntry};
use super::serve::{Out, Stop};
use crate::link::ctx::{Ctx, lock};

/// The pages a listing is answered with: `page` is sent `repeat` times, then the end.
#[derive(Debug, Clone)]
pub struct Flood {
    /// The names in each page.
    pub page: Vec<String>,
    pub repeat: usize,
}

/// The pages to answer `request` with, when it is a listing and a test has set them.
pub(super) fn flooding(ctx: &Ctx, request: &Request) -> Option<Flood> {
    match request {
        Request::ReadDir { .. } => lock(&ctx.hooks.flood).clone(),
        _ => None,
    }
}

/// Answers a listing with the pages of `flood`.
pub(super) async fn answer(flood: &Flood, out: &mut Out) -> Result<(), Stop> {
    let meta = RemoteMeta {
        kind: RemoteKind::File,
        size: 1,
        modified_ms: None,
        mode: None,
    };
    let page: Vec<WireEntry> = flood
        .page
        .iter()
        .map(|name| WireEntry {
            name: name.clone(),
            meta: meta.into(),
        })
        .collect();

    for _ in 0..flood.repeat {
        out.json(&Message::Entries(page.clone()), MAX_PAGE).await?;
    }

    out.json(&Message::End(None), MAX_CONTROL).await
}
