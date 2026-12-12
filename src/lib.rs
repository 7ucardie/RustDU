//! RustDU as a library: the standalone app (`run`), the same app as a section of another eframe
//! window (`App::embedded`), which is how the Patina suite shows it, and the command line (`cli`).

// Without the window, the file actions and the cache in `scan` have no caller.
#![cfg_attr(not(feature = "gui"), allow(dead_code))]

#[cfg(feature = "gui")]
mod cache;
pub mod cli;
#[cfg(feature = "gui")]
mod gui;
#[cfg(feature = "gui")]
pub mod menu;
/// The Patina suite's module protocol, the same file in Patina and in every module.
#[cfg(feature = "gui")]
pub mod module;
mod scan;
#[cfg(feature = "gui")]
mod tray;

#[cfg(feature = "gui")]
pub use gui::{App, Link, run, serve_module};
#[cfg(feature = "gui")]
pub use menu::{Menu, MenuItem};
