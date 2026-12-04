//! Tests of the plugin host. The plugins are the ones of [`crate::testing`].

mod describe;
mod load;
mod run;

use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use crate::testing::{component, module};
use crate::{Host, Limits, LoadError, Plugin};

pub(super) use crate::testing::{Desc, ECHO, GROW, HEADLEN, KEYS, LONG, LOOP, TRAP, plugin_bytes};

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
