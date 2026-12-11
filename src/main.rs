// No console window on Windows: this is a GUI-only app.
#![windows_subsystem = "windows"]

use std::ffi::OsString;
use std::path::{Path, PathBuf};

const USAGE: &str = "\
Usage: rustdu [FOLDER]

See where the disk space goes. With FOLDER, that folder is scanned at once;
without it the last scan is shown again.

Options:
  -h, --help       Print this help
  -V, --version    Print the version
  --patina-module  Run inside the Patina window, without one of its own
                   (Patina starts it so)";

#[derive(Debug, PartialEq)]
enum Start {
    Help,
    Version,
    /// Draw for Patina over stdin and stdout: no window, no tray icon.
    Module,
    /// Open the window, scanning this folder if there is one.
    Window(Option<PathBuf>),
}

/// What the first argument asks for. Anything that is neither an option nor an existing folder
/// opens the window as if nothing was given: a file dropped on the icon must not stop the app.
fn parse(arg: Option<OsString>, is_dir: impl Fn(&Path) -> bool) -> Start {
    match arg.as_ref().and_then(|a| a.to_str()) {
        Some("--help" | "-h") => Start::Help,
        Some("--version" | "-V") => Start::Version,
        Some(rustdu::module::ARG) => Start::Module,
        _ => Start::Window(arg.map(PathBuf::from).filter(|p| is_dir(p))),
    }
}

/// A GUI program on Windows has no console of its own: borrow the one it was started from, so
/// the text is not lost. Started from Explorer there is none, and nothing is printed.
fn print(text: &str) {
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Console::{ATTACH_PARENT_PROCESS, AttachConsole};
        // SAFETY: no pointers; failing only means there is no console to write to.
        unsafe { AttachConsole(ATTACH_PARENT_PROCESS) };
    }
    println!("{text}");
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    match parse(std::env::args_os().nth(1), Path::is_dir) {
        Start::Help => print(USAGE),
        Start::Version => print(concat!("rustdu ", env!("CARGO_PKG_VERSION"))),
        Start::Module => rustdu::serve_module()?,
        Start::Window(start) => rustdu::run(start)?,
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn options_are_answered_and_everything_else_opens_the_window() {
        let folder = |p: &Path| p == Path::new("/data");
        let arg = |s: &str| Some(OsString::from(s));
        assert_eq!(parse(arg("--version"), folder), Start::Version);
        assert_eq!(parse(arg("-V"), folder), Start::Version);
        assert_eq!(parse(arg("--help"), folder), Start::Help);
        assert_eq!(parse(arg("-h"), folder), Start::Help);
        assert_eq!(parse(arg("--patina-module"), folder), Start::Module);
        assert_eq!(
            parse(arg("/data"), folder),
            Start::Window(Some(PathBuf::from("/data")))
        );
        assert_eq!(parse(None, folder), Start::Window(None));
        // As before: what is not an existing folder is ignored, not an error.
        assert_eq!(parse(arg("/data/file.txt"), folder), Start::Window(None));
        assert_eq!(parse(arg("--verbose"), folder), Start::Window(None));
        assert_eq!(parse(arg("-v"), folder), Start::Window(None));
    }

    #[test]
    fn a_folder_named_like_an_option_is_still_an_option() {
        assert_eq!(parse(Some("--help".into()), |_| true), Start::Help);
        assert_eq!(
            parse(Some("--patina-module".into()), |_| true),
            Start::Module
        );
    }

    #[test]
    fn usage_names_every_option() {
        for option in [
            "--help",
            "-h",
            "--version",
            "-V",
            "--patina-module",
            "FOLDER",
        ] {
            assert!(USAGE.contains(option), "{option}");
        }
    }
}
