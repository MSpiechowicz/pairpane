//! Loading a file: what is a plugin and what is refused, before it is asked anything.

use crate::{Host, Kind, Limits, LoadError, MAX_PLUGIN_BYTES, RunError, SortKind};

use super::{Desc, ECHO, VIEW, ViewerDesc, column_of, load, plugin_bytes, viewer, viewer_bytes};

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
    assert_eq!(column_of(&plugin), (100, 16, SortKind::Number));
}

#[test]
fn a_component_of_the_viewer_world_loads_as_a_viewer() {
    let plugin = viewer(&Limits::default());
    let info = plugin.info();

    assert_eq!((info.id.as_str(), info.name.as_str()), ("view", "View plugin"));
    assert_eq!((info.version.as_str(), info.label.as_str()), ("1.0", "View"));
    assert_eq!(
        info.kind,
        Kind::Viewer {
            extensions: vec!["dat".into()]
        }
    );
}

#[test]
fn the_world_of_a_component_is_found_whichever_is_tried_first() {
    // A column is tried first, so a viewer is what Wasmtime refuses as a column: an error, not a panic.
    let host = host();
    let column = host.load(&plugin_bytes(&Desc::default(), ECHO), &Limits::default());
    let viewer = host.load(&viewer_bytes(&ViewerDesc::default(), VIEW), &Limits::default());

    assert!(matches!(column.unwrap().info().kind, Kind::Column { .. }));
    assert!(matches!(viewer.unwrap().info().kind, Kind::Viewer { .. }));
}

#[test]
fn a_component_of_a_third_world_is_not_a_plugin() {
    let describe_only = wat::parse_str(
        r#"(component
  (core module $m (func (export "d")))
  (core instance $i (instantiate $m))
  (func (export "describe") (canon lift (core func $i "d"))))"#,
    )
    .expect("valid text");

    assert_eq!(
        host().load(&describe_only, &Limits::default()).err(),
        Some(LoadError::NotAPlugin)
    );
}

#[test]
fn a_column_has_no_view_and_a_viewer_has_no_value() {
    let column = load(&Desc::default(), ECHO);
    let viewer = viewer(&Limits::default());
    let cancel = super::not_cancelled();

    assert_eq!(column.view("a", b"tx", &cancel).unwrap_err(), RunError::Failed);
    assert_eq!(viewer.value("a", 1, b"", &cancel).unwrap_err(), RunError::Failed);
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
