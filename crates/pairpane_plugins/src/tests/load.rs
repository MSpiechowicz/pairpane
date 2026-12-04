//! Loading a file: what is a plugin and what is refused, before it is asked anything.

use crate::{Host, Limits, LoadError, MAX_PLUGIN_BYTES};

use super::{Desc, ECHO, load, plugin_bytes};

fn host() -> Host {
    Host::new().expect("the engine starts")
}

#[test]
fn a_component_of_the_column_world_loads_and_reports_what_it_described() {
    let plugin = load(&Desc::default(), ECHO);
    let info = plugin.info();

    assert_eq!(info.id, "echo");
    assert_eq!(info.name, "Echo plugin");
    assert_eq!(info.version, "1.0");
    assert_eq!(info.label, "Echo");
    assert_eq!((info.width, info.head_bytes), (100, 16));
}

#[test]
fn a_plugin_can_be_used_from_any_thread() {
    fn assert_send_sync<T: Send + Sync>() {}

    assert_send_sync::<crate::Plugin>();
    assert_send_sync::<Host>();
}

#[test]
fn garbage_and_text_are_not_plugins() {
    let host = host();

    for bytes in [
        &b""[..],
        b"not a plugin",
        b"(component)",
        &[0, b'a', b's', b'm', 1, 0, 0, 0][..],
    ] {
        assert_eq!(host.load(bytes, &Limits::default()).err(), Some(LoadError::NotAPlugin));
    }
}

#[test]
fn a_core_module_is_not_a_plugin() {
    let core = wat::parse_str("(module (func (export \"value\")))").expect("valid text");

    assert_eq!(
        host().load(&core, &Limits::default()).err(),
        Some(LoadError::NotAPlugin)
    );
}

#[test]
fn a_component_without_the_two_calls_is_not_a_plugin() {
    let empty = wat::parse_str("(component)").expect("valid text");

    assert_eq!(
        host().load(&empty, &Limits::default()).err(),
        Some(LoadError::NotAPlugin)
    );
}

#[test]
fn a_component_that_imports_anything_is_refused() {
    let importing = wat::parse_str(r#"(component (import "now" (func)))"#).expect("valid text");

    assert_eq!(
        host().load(&importing, &Limits::default()).err(),
        Some(LoadError::HasImports)
    );
}

#[test]
fn a_file_over_the_limit_is_refused_before_it_is_compiled() {
    let big = vec![0_u8; MAX_PLUGIN_BYTES + 1];

    assert_eq!(host().load(&big, &Limits::default()).err(), Some(LoadError::TooBig));
}

#[test]
fn a_file_at_the_limit_is_looked_at() {
    let exactly = vec![0_u8; MAX_PLUGIN_BYTES];

    assert_eq!(
        host().load(&exactly, &Limits::default()).err(),
        Some(LoadError::NotAPlugin)
    );
}

#[test]
fn the_same_bytes_load_twice() {
    let bytes = plugin_bytes(&Desc::default(), ECHO);
    let host = host();

    assert!(host.load(&bytes, &Limits::default()).is_ok());
    assert!(host.load(&bytes, &Limits::default()).is_ok());
}
