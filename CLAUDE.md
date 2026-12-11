# RustDU

Where the disk space goes: Rust (edition 2024), egui/eframe, same stack and packaging as
[hangar](https://github.com/evandervecht/hangar). Windows, macOS and Linux.

## Checks

Run all three before saying a change works, and quote their result:

```sh
cargo fmt --check
cargo clippy --all-targets --locked -- -D warnings
cargo test --locked
```

CI runs the same on Windows, macOS and Linux. Code behind `#[cfg(windows)]` or `#[cfg(unix)]` only compiles
there: keep logic in plain functions so it is tested everywhere (see `unix_mode_string` and
`windows_attr_string` in src/scan.rs). From macOS, `cargo check --target x86_64-pc-windows-msvc` catches
most Windows-only mistakes.

## Rules

- The scanner never follows symlinks and never writes. Everything that changes files is a separate action
  behind a dialog: Move to…, Move to Trash…, and Restore, Delete permanently and Empty in the Trash view.
- The last scan is cached in the user's cache folder (src/cache.rs), never inside the scanned tree. Bump
  `MAGIC` when the layout changes.
- Git is read-only: `--no-optional-locks`, `core.fsmonitor=false`, no prompts.
- The crate is a library (src/lib.rs) with a thin binary. Patina embeds it with `App::embedded`: anything
  that touches the window, the tray or the theme of the context must be skipped when `embedded` is set, and
  the public names in src/lib.rs are a contract with Patina.
- A menu item exists once, in `COMMANDS` and `App::menus` (src/gui.rs): the macOS menu bar, the row in the
  window on Windows and Linux, and Patina all show that data. On macOS a shortcut with ⌘ is delivered by the
  menu bar, so `handle_input` must not handle it too (`menu::native_delivers`).
- docs/reference/stability.md lists what 1.0 promises: the command line, where the cache lives and that it
  is versioned and disposable, the library names in src/lib.rs, the menu ids. A change to any of those
  updates that document in the same commit.
- Comment only the why. Update README.md when a column, action or script changes.
