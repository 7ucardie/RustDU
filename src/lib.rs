//! RustDU as a library: the standalone app (`run`) and the same app as a section of another eframe
//! window (`App::embedded`), which is how the Patina suite shows it.

mod cache;
mod gui;
pub mod menu;
/// The Patina suite's module protocol, the same file in Patina and in every module.
pub mod module;
mod scan;
mod tray;

pub use gui::{App, Link, run, serve_module};
pub use menu::{Menu, MenuItem};
