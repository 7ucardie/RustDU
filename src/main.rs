// No console window on Windows: this is a GUI-only app.
#![windows_subsystem = "windows"]

use std::path::PathBuf;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    // `rustdu <folder>` scans that folder at once; without it the last scan is shown again.
    let start = std::env::args_os()
        .nth(1)
        .map(PathBuf::from)
        .filter(|p| p.is_dir());
    rustdu::run(start)
}
