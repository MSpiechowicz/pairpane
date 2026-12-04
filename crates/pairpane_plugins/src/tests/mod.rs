//! Tests of the plugin host. The plugins are the ones of [`crate::testing`].

mod archive;
mod archive_limits;
mod describe;
mod load;
mod run;
mod view;
mod viewer_describe;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use crate::testing::{component, module};
use crate::{Host, Kind, Limits, LoadError, Plugin, SortKind};

pub(super) use crate::testing::{
    ARCHIVE, ArchiveDesc, Desc, ECHO, GROW, HEADLEN, KEYS, LONG, LOOP, TRAP, VIEW, ViewerDesc, archive_bytes,
    plugin_bytes, viewer_bytes,
};

/// Limits that keep the time tests short.
pub(super) fn quick() -> Limits {
    Limits {
        describe_time: Duration::from_millis(300),
        value_time: Duration::from_millis(300),
        ..Limits::default()
    }
}

pub(super) fn load_with(desc: &Desc, value: &str, limits: &Limits) -> Result<Plugin, LoadError> {
    Host::new()
        .expect("the engine starts")
        .load(&plugin_bytes(desc, value), limits)
}

pub(super) fn load(desc: &Desc, value: &str) -> Plugin {
    load_with(desc, value, &quick()).expect("the plugin loads")
}

pub(super) fn not_cancelled() -> Arc<AtomicBool> {
    Arc::new(AtomicBool::new(false))
}

/// A plugin whose `describe` is the given code and whose `value` is the echo one.
pub(super) fn load_describe(describe: &str, limits: &Limits) -> Result<Plugin, LoadError> {
    Host::new()
        .expect("the engine starts")
        .load(&component(&module(describe, ECHO)), limits)
}

/// A description made from the default one, changed by `change`.
pub(super) fn with<T: Default>(change: impl FnOnce(&mut T)) -> T {
    let mut desc = T::default();
    change(&mut desc);
    desc
}

/// A viewer made from `desc` and the given `view` code.
pub(super) fn load_viewer_with(desc: &ViewerDesc, view: &str, limits: &Limits) -> Result<Plugin, LoadError> {
    Host::new()
        .expect("the engine starts")
        .load(&viewer_bytes(desc, view), limits)
}

/// The default viewer with the `view` code of [`VIEW`], under limits that keep the time tests short.
pub(super) fn viewer(limits: &Limits) -> Plugin {
    load_viewer_with(&ViewerDesc::default(), VIEW, limits).expect("the plugin loads")
}

/// The width, head size and sort of a column plugin.
pub(super) fn column_of(plugin: &Plugin) -> (u16, u32, SortKind) {
    match plugin.info().kind {
        Kind::Column {
            width,
            head_bytes,
            sort,
        } => (width, head_bytes, sort),
        Kind::Viewer { .. } | Kind::Archive { .. } => panic!("not a column"),
    }
}

/// Runs `call` with a cancel flag that another thread sets after 50 ms.
pub(super) fn cancelled_soon<T>(call: impl FnOnce(&Arc<AtomicBool>) -> T) -> T {
    let cancel = not_cancelled();

    std::thread::scope(|scope| {
        scope.spawn(|| {
            std::thread::sleep(Duration::from_millis(50));
            cancel.store(true, Ordering::Relaxed);
        });
        call(&cancel)
    })
}

/// An archive reader made from `desc` and the given code of `entries` and `read`.
pub(super) fn load_archive_with(desc: &ArchiveDesc, code: &str, limits: &Limits) -> Result<Plugin, LoadError> {
    Host::new()
        .expect("the engine starts")
        .load(&archive_bytes(desc, code), limits)
}

/// The default archive reader with the code of [`ARCHIVE`], under the given limits.
pub(super) fn archive(limits: &Limits) -> Plugin {
    load_archive_with(&ArchiveDesc::default(), ARCHIVE, limits).expect("the plugin loads")
}
