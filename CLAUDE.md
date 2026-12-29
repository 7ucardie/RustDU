# RustDU

Where the disk space goes: Rust (edition 2024), egui/eframe, same stack and packaging as
[hangar](https://github.com/7ucardie/hangar). Windows, macOS and Linux.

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

- Code by [ponytail](https://github.com/DietrichGebert/ponytail): the smallest change that fully solves the task.
  In this order: leave it out, reuse what is here, std or macOS itself, a crate already in Cargo.toml, and only
  then new code. No new dependency for a few lines, no option or abstraction nobody asked for; deleting beats
  adding. Never cut checks on input from outside, errors that would lose data, security, accessibility or tests.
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
- What can be done to the selection is one list, `App::item_menu`: it is the Edit menu, the right-click
  menu of every row, and (the items in `INSPECTOR_ITEMS`) the inspector's buttons, and all of them act
  through `menu_action`, which ignores an item that is disabled. A new action for an item is a line there,
  never a button or a context-menu entry of its own. Table cells are not selectable text, so a click on a
  name reaches its row; the inspector's text is.
- src/module.rs is the Patina suite's module protocol, copied verbatim from Patina: never edit it here
  alone; change it in Patina and copy it into every module. `rustdu --patina-module` serves `App::embedded`
  through it (`serve_module` in src/gui.rs), before any window or tray icon is made; served, RustDU takes
  its look from Patina. File panels go through `module::ask` and come back through `module::answer` in
  `logic`, never rfd directly: rfd in RustDU's own window, Patina's panel as a module, so the same code
  runs in both. tests/module.rs runs the binary as a module: hello, a first frame, a panel, Quit.
- docs/reference/stability.md lists what 1.0 promises: the command line, where the cache lives and that it
  is versioned and disposable, the library names in src/lib.rs, the menu ids. A change to any of those
  updates that document in the same commit.
- src/suite.rs is the Patina suite as an app on its own shows it, the same file in every app: change
  it in all of them at once. Its window and entry are only in the standalone window, never embedded.
- Comment only the why. Update README.md when a column, action or script changes.
