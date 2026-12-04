//! Test plugins: components of the `column` world made from WebAssembly text (`tests/fixtures/*.wat`, and `describe`
//! generated from a [`Desc`]), turned into components with the same WIT file the app ships, so no plugin has to be
//! compiled from another language. The tests of this crate use them, and so do the tests of the app (the
//! `test-support` feature), which tries its commands against real plugins.

use std::fmt::Write as _;

use wit_component::{ComponentEncoder, StringEncoding, embed_component_metadata};
use wit_parser::Resolve;

/// The `value` that shows what it was handed (`tests/fixtures`).
pub const ECHO: &str = include_str!("../tests/fixtures/echo.wat");
/// The `value` that sorts by how many bytes of head it was handed (`tests/fixtures`).
pub const HEADLEN: &str = include_str!("../tests/fixtures/headlen.wat");
/// The `value` whose sort key is chosen by the size of the file (`tests/fixtures`).
pub const KEYS: &str = include_str!("../tests/fixtures/keys.wat");
/// The `value` that never ends (`tests/fixtures`).
pub const LOOP: &str = include_str!("../tests/fixtures/loop.wat");
/// The `value` that grows its memory until it is refused and then traps (`tests/fixtures`).
pub const GROW: &str = include_str!("../tests/fixtures/grow.wat");
/// The `value` whose text is as long as the size of the file (`tests/fixtures`).
pub const LONG: &str = include_str!("../tests/fixtures/long.wat");
/// The `value` that traps (size 13) or recurses without end (size 14) (`tests/fixtures`).
pub const TRAP: &str = include_str!("../tests/fixtures/trap.wat");

/// What a test plugin says about itself.
pub struct Desc {
    /// What `describe` answers with, field by field.
    pub id: String,
    pub name: String,
    pub version: String,
    pub label: String,
    pub width: u16,
    pub head_bytes: u32,
    /// 0 none, 1 number, 2 text.
    pub sort: u8,
}

impl Default for Desc {
    fn default() -> Self {
        Self {
            id: "echo".into(),
            name: "Echo plugin".into(),
            version: "1.0".into(),
            label: "Echo".into(),
            width: 100,
            head_bytes: 16,
            sort: 1,
        }
    }
}

/// A WebAssembly text string literal with every byte escaped.
fn literal(text: &str) -> String {
    text.bytes().fold(String::new(), |mut out, byte| {
        let _ = write!(out, "\\{byte:02x}");
        out
    })
}

/// The `describe` export for `desc`: the strings in data segments from 600 on, the record built at 512.
fn describe_fn(desc: &Desc) -> String {
    let mut data = String::new();
    let mut stores = String::new();
    let mut at = 600;

    for (slot, text) in [&desc.id, &desc.name, &desc.version, &desc.label]
        .into_iter()
        .enumerate()
    {
        let field = 512 + slot * 8;
        let _ = writeln!(data, "(data (i32.const {at}) \"{}\")", literal(text));
        let _ = writeln!(stores, "(i32.store (i32.const {field}) (i32.const {at}))");
        let _ = writeln!(
            stores,
            "(i32.store (i32.const {}) (i32.const {}))",
            field + 4,
            text.len()
        );
        at += text.len();
    }

    format!(
        "{data}(func (export \"describe\") (result i32)\n{stores}\
         (i32.store16 (i32.const 544) (i32.const {}))\n\
         (i32.store (i32.const 548) (i32.const {}))\n\
         (i32.store8 (i32.const 552) (i32.const {}))\n\
         (i32.const 512))",
        desc.width, desc.head_bytes, desc.sort
    )
}

/// A core module with the canonical ABI's allocator (which grows the memory as asked), the given `describe` and `value`
/// code.
pub fn module(describe: &str, value: &str) -> String {
    format!(
        r#"(module
  (memory (export "memory") 2)
  (global $bump (mut i32) (i32.const 4096))
  (func (export "cabi_realloc") (param $old i32) (param $oldsize i32) (param $align i32) (param $size i32) (result i32)
    (local $p i32) (local $end i32) (local $have i32)
    (local.set $p (i32.and (i32.add (global.get $bump) (i32.sub (local.get $align) (i32.const 1)))
                           (i32.sub (i32.const 0) (local.get $align))))
    (local.set $end (i32.add (local.get $p) (local.get $size)))
    (local.set $have (i32.shl (memory.size) (i32.const 16)))
    (if (i32.gt_u (local.get $end) (local.get $have))
      (then
        (if (i32.eq (memory.grow (i32.shr_u (i32.add (i32.sub (local.get $end) (local.get $have)) (i32.const 65535))
                                            (i32.const 16)))
                    (i32.const -1))
          (then unreachable))))
    (global.set $bump (local.get $end))
    (local.get $p))
  {describe}
  {value}
)"#
    )
}

/// Turns a core module in text into a component of the `column` world.
pub fn component(core: &str) -> Vec<u8> {
    let mut bytes = wat::parse_str(core).expect("the test module is valid text");

    let mut resolve = Resolve::default();
    let package = resolve
        .push_str("column.wit", include_str!("../wit/column.wit"))
        .expect("the shipped WIT parses");
    let world = resolve
        .select_world(&[package], Some("column"))
        .expect("the world exists");
    embed_component_metadata(&mut bytes, &resolve, world, StringEncoding::UTF8).expect("metadata embeds");

    ComponentEncoder::default()
        .module(&bytes)
        .expect("the module decodes")
        .validate(true)
        .encode()
        .expect("the component encodes")
}

/// The bytes of a plugin with `desc` and the given `value` code.
pub fn plugin_bytes(desc: &Desc, value: &str) -> Vec<u8> {
    component(&module(&describe_fn(desc), value))
}
