# Stability

What RustDU 1.0 will promise not to break, and what it will not promise. Until 1.0 (the version is 0.x
now) any of it can still change; from 1.0 on, a change to a promised surface needs a new major version.

## Promised

### Command line

- `rustdu <folder>` scans that folder at start. An argument that is not an existing folder is ignored: the
  last scan is shown, as with no argument at all.
- `rustdu --version` (or `-V`) prints `rustdu <version>` and `rustdu --help` (or `-h`) prints the usage.
  Both exit with status 0 without opening a window.
- `rustdu --patina-module` runs RustDU as a module of the [Patina](https://github.com/7ucardie/Patina)
  window: it opens no window and installs no tray icon, speaks the suite's module protocol over stdin and
  stdout (its version is `module::PROTOCOL`), and exits with status 0 when Patina says Quit or closes the
  pipe. Which protocol versions it speaks follows Patina, not this document.

### Where RustDU keeps data

RustDU writes one file, the last scan, and nothing else: there is no settings file. View choices (theme,
size mode, inspector, folders only) last for the run.

| System | Folder | Taken from |
|---|---|---|
| macOS | `~/Library/Caches/RustDU` | `HOME` |
| Windows | `%LOCALAPPDATA%\RustDU` | `LOCALAPPDATA` |
| Linux | `$XDG_CACHE_HOME/rustdu`, else `~/.cache/rustdu` | `XDG_CACHE_HOME`, `HOME` |

The file is `last-scan.bin` (a `last-scan.tmp` sits beside it while it is written). On macOS and Linux it
is readable by its owner only. It is never written inside the scanned folder.

The cache is disposable. Deleting it costs nothing but the scan shown at the next start. It carries a
version: a file written by another version of the layout, or a damaged one, is ignored and replaced by the
next scan. Old caches are never migrated.

### Scanning and file operations

- The scanner never follows symbolic links and never writes.
- Nothing is changed on disk except through Move to…, Move to Trash…, Delete permanently, and Restore,
  Delete permanently and Empty in the Trash view, each of which asks first.
- A move never replaces an existing item, and a move to another volume removes the original only after
  the whole copy succeeded.

### The library

The crate is also a library, used by the [Patina](https://github.com/7ucardie/Patina) suite. The package is
`patina-rustdu` (on crates.io too); the library is `rustdu`, so code says `rustdu::`. These names and their
signatures are the promise:

```rust
pub fn run(start: Option<PathBuf>) -> Result<(), Box<dyn std::error::Error>>;

pub struct App;
impl App {
    pub fn embedded(ctx: &egui::Context) -> Self;
    pub fn open_folder(&mut self, folder: PathBuf);
    pub fn logic(&mut self, ctx: &egui::Context, active: bool);
    pub fn ui(&mut self, ui: &mut egui::Ui);
    pub fn take_links(&mut self) -> Vec<Link>;
    pub fn menus(&self) -> Vec<Menu>;
    pub fn menu_action(&mut self, ctx: &egui::Context, id: &str);
}

pub enum Link { Processes(PathBuf), Project(PathBuf) }

pub struct Menu { pub title: String, pub items: Vec<MenuItem> }
pub enum MenuItem {
    Action { id: String, label: String, enabled: bool, checked: Option<bool>,
             shortcut: Option<egui::KeyboardShortcut> },
    Submenu(Menu),
    Separator,
}
```

`egui` is the one `eframe` re-exports; the `eframe` version is part of the promise in the sense that a host
must build against the same one.

An app made with `App::embedded` leaves the window to its host: it installs no tray icon, does not change
the theme of the context, does not react to the window's close button, and draws no menu. `logic` is to be
called every frame and `ui` when the section is on screen; with `active` false, keyboard shortcuts and
dropped files are left alone. `take_links` hands over each request once: `Link::Processes` carries a
folder (for a file, the folder it is in), `Link::Project` the top folder of a git repository.

### Menu ids

`menus` describes the menus and `menu_action` runs an item by its id. An id that is not known is ignored.
Ids are not renamed or given another meaning; new ones can be added.

| Menu | Ids |
|---|---|
| File | `file.open`, `file.rescan`, `file.stop`, `file.quit` |
| Edit | `edit.select_rows`, `edit.copy_paths`, `edit.reveal`, `edit.terminal`, `edit.scan_folder`, `edit.expand`, `edit.redline`, `edit.hangar`, `edit.move`, `edit.trash` |
| View | `view.inspector`, `view.folders_only`, `view.sizes.on_disk`, `view.sizes.logical`, `view.theme.system`, `view.theme.dark`, `view.theme.light` |
| Help | `help.version`, `help.drop`, `help.select`, `help.open`, `help.context`, `suite.about` |

Which of them `menus` returns depends on the state and the system: `file.quit` is left out on macOS (Quit is
in the application menu) and when embedded, the `view.theme.*` items are left out when embedded, and
`edit.redline` and `edit.hangar` only appear when embedded, and `suite.about` (The Patina Suite…) only when
not embedded. `menu_action` does nothing for those ids where
they are left out, nor for an Edit item that is disabled. The Edit items act on the selection (with nothing
selected, on the scanned folder) and are also the right-click menu of a row. The `help.*` items are lines of
text, always disabled; `suite.about` opens the list of the suite's other apps.

## Not promised

- The layout of the window: panels, columns, their order and widths, colours, icons.
- The exact wording of labels, menu titles, messages and errors, and which keyboard shortcut an item has.
- The format of the cache file. Only RustDU reads it; nothing else should.
- What the items of a menu are beyond their ids: order, grouping, submenus, labels.
- Anything public in the crate that is not listed above, including the `menu` module's own helpers, the
  `module` module (the suite's protocol file, which changes with Patina) and `serve_module`.
- How long a scan takes, and the order in which rows with equal values are shown.
