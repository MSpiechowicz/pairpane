//! IPC commands. Each is a thin adapter over `pairpane_core`; names are the contract in
//! `ui/src/lib/ipc/commands.ts` and must also be listed in `build.rs` and `capabilities/main.json`.

pub mod app;
pub mod archives;
pub mod clip;
pub mod columns;
pub mod compare;
pub mod devices;
pub mod edit;
pub mod find;
pub mod items;
mod limit;
mod open;
pub mod ops;
pub mod panes;
pub mod plugins;
pub mod remote;
pub mod renames;
pub mod shell;
pub mod sizes;
pub mod state;
pub mod thumbs;
pub mod updates;
pub mod view;
pub mod volumes;
mod within;

#[cfg(test)]
mod testing;
