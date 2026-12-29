//! The window: volumes, explorer tree, largest files, git repos, inspector and status bar.

use crate::menu::{self, Menu, MenuItem};
use crate::module;
use crate::scan::{self, GitInfo, Kind, Progress, SizeMode, Tree, Volume};
use crate::{cache, tray};
use eframe::egui;
use egui_extras::{Column, TableBuilder, TableRow};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const VERSION: &str = env!("CARGO_PKG_VERSION");
/// ⌘O on macOS, Ctrl+O elsewhere.
const OPEN_KEY: egui::KeyboardShortcut =
    egui::KeyboardShortcut::new(egui::Modifiers::COMMAND, egui::Key::O);
const RESCAN_KEY: egui::KeyboardShortcut =
    egui::KeyboardShortcut::new(egui::Modifiers::COMMAND, egui::Key::R);
const STOP_KEY: egui::KeyboardShortcut =
    egui::KeyboardShortcut::new(egui::Modifiers::COMMAND, egui::Key::Period);
const SELECT_ALL_KEY: egui::KeyboardShortcut =
    egui::KeyboardShortcut::new(egui::Modifiers::COMMAND, egui::Key::A);
/// Shown next to Move to Trash…; Delete does the same.
const TRASH_KEY: egui::KeyboardShortcut =
    egui::KeyboardShortcut::new(egui::Modifiers::NONE, egui::Key::Backspace);
const REDLINE_TIP: &str =
    "The processes running from, working in or holding a file open in this folder";
const HANGAR_TIP: &str = "The project this folder belongs to";
const REVEAL_LABEL: &str = if cfg!(target_os = "macos") {
    "Reveal in Finder"
} else if cfg!(windows) {
    "Show in Explorer"
} else {
    "Show in File Manager"
};
/// The names the answers of the file panels come back under (`module::answer`).
const OPEN_PANEL: &str = "open";
const MOVE_PANEL: &str = "move";
/// The items of the Edit menu the inspector shows as buttons: what acts on the item it shows.
const INSPECTOR_ITEMS: [&str; 8] = [
    "edit.copy_paths",
    "edit.reveal",
    "edit.terminal",
    "edit.scan_folder",
    "edit.redline",
    "edit.hangar",
    "edit.move",
    "edit.trash",
];
const LARGEST_LIMIT: usize = 500;
const STALE_SECS: i64 = 365 * 86400;
const ROW_HEIGHT: f32 = 22.0;
const VOLUME_REFRESH: Duration = Duration::from_secs(10);

const GREEN: egui::Color32 = egui::Color32::from_rgb(0x3C, 0xB4, 0x6E);
const ORANGE: egui::Color32 = egui::Color32::from_rgb(0xE8, 0x9A, 0x3C);
const RED: egui::Color32 = egui::Color32::from_rgb(0xE0, 0x4E, 0x4E);
const PURPLE: egui::Color32 = egui::Color32::from_rgb(0xA5, 0x6E, 0xE8);

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    Volumes,
    Tree,
    Largest,
    Repos,
    Bin,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Col {
    Name,
    Size,
    Percent,
    Items,
    Activity,
    Modified,
    Perms,
    Owner,
    Git,
    Path,
    Branch,
    Changes,
    GitDir,
    Remote,
}

impl Col {
    fn label(self) -> &'static str {
        match self {
            Col::Name => "Name",
            Col::Size => "Size",
            Col::Percent => "% of parent",
            Col::Items => "Items",
            Col::Activity => "Last activity",
            Col::Modified => "Modified",
            Col::Perms => "Permissions",
            Col::Owner => "Owner",
            Col::Git => "Git",
            Col::Path => "Folder",
            Col::Branch => "Branch",
            Col::Changes => "Changes",
            Col::GitDir => ".git size",
            Col::Remote => "Remote",
        }
    }

    fn tip(self) -> &'static str {
        match self {
            Col::Size => "On disk: allocated blocks, what deleting frees. Logical: byte length.",
            Col::Items => "Files and folders inside",
            Col::Activity => "Newest modification anywhere inside",
            Col::Modified => "The item's own modification date",
            Col::Perms => {
                if cfg!(windows) {
                    "d=folder r=read-only h=hidden s=system a=archive"
                } else {
                    "Unix mode; dimmed when you cannot write to it"
                }
            }
            Col::Git => "Branch · changed files · last commit",
            _ => "",
        }
    }
}

#[derive(Clone, Copy)]
struct Sort {
    col: Col,
    desc: bool,
}

/// Something RustDU asks a sibling app of the Patina suite to show.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Link {
    /// The processes running in or using this folder (Redline).
    Processes(PathBuf),
    /// The project this folder belongs to (Hangar).
    Project(PathBuf),
}

enum Action {
    Toggle(u32),
    Select {
        idx: u32,
        toggle: bool,
        range: bool,
    },
    /// The item the inspector shows and single-item actions act on, within the selection.
    Anchor(u32),
    /// An item of a right-click menu or an inspector button: the Edit menu's item with this id.
    Menu(String),
    Reveal(u32),
    CopyPaths,
    Terminal(u32),
    ScanFolder(u32),
    ScanPath(PathBuf),
    LinkProcesses(u32),
    LinkProject(u32),
    AskTrash,
}

/// What a menu item does. `COMMANDS` is the one list of menu ids: `menus` and `menu_action` both go
/// through it, so an item cannot be shown without being handled.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Command {
    Open,
    Rescan,
    Stop,
    Quit,
    SelectAll,
    CopyPaths,
    Reveal,
    Terminal,
    ScanFolder,
    Expand,
    Redline,
    Hangar,
    Move,
    Trash,
    Inspector,
    FoldersOnly,
    Sizes(SizeMode),
    Theme(&'static str),
    /// A line of the Help menu: text to read, nothing to do.
    Info(u8),
    /// The other apps of the Patina suite, for the app on its own.
    Suite,
}

const COMMANDS: &[(&str, Command)] = &[
    ("file.open", Command::Open),
    ("file.rescan", Command::Rescan),
    ("file.stop", Command::Stop),
    ("file.quit", Command::Quit),
    // Not "edit.select_all": that id is the text-editing item of a menu bar, and this one selects rows.
    ("edit.select_rows", Command::SelectAll),
    ("edit.copy_paths", Command::CopyPaths),
    ("edit.reveal", Command::Reveal),
    ("edit.terminal", Command::Terminal),
    ("edit.scan_folder", Command::ScanFolder),
    ("edit.expand", Command::Expand),
    ("edit.redline", Command::Redline),
    ("edit.hangar", Command::Hangar),
    ("edit.move", Command::Move),
    ("edit.trash", Command::Trash),
    ("view.inspector", Command::Inspector),
    ("view.folders_only", Command::FoldersOnly),
    ("view.sizes.on_disk", Command::Sizes(SizeMode::OnDisk)),
    ("view.sizes.logical", Command::Sizes(SizeMode::Logical)),
    ("view.theme.system", Command::Theme("system")),
    ("view.theme.dark", Command::Theme("dark")),
    ("view.theme.light", Command::Theme("light")),
    ("help.version", Command::Info(0)),
    ("help.drop", Command::Info(1)),
    ("help.select", Command::Info(2)),
    ("help.open", Command::Info(3)),
    ("help.context", Command::Info(4)),
    (crate::suite::MENU_ID, Command::Suite),
];

impl Command {
    fn from_id(id: &str) -> Option<Self> {
        COMMANDS.iter().find(|c| c.0 == id).map(|c| c.1)
    }

    fn id(self) -> &'static str {
        COMMANDS.iter().find(|c| c.1 == self).map_or("", |c| c.0)
    }

    fn shortcut(self) -> Option<egui::KeyboardShortcut> {
        match self {
            Command::Open => Some(OPEN_KEY),
            Command::Rescan => Some(RESCAN_KEY),
            Command::Stop => Some(STOP_KEY),
            Command::SelectAll => Some(SELECT_ALL_KEY),
            Command::Trash => Some(TRASH_KEY),
            _ => None,
        }
    }
}

#[derive(Clone)]
enum OpKind {
    Trash,
    Delete,
    Move(PathBuf),
}

struct OpResult {
    done: Vec<u32>,
    errors: Vec<String>,
}

struct OpJob {
    rx: Receiver<OpResult>,
    label: String,
    files: Arc<AtomicUsize>,
}

struct BinRow {
    item: scan::bin::Item,
    size: Option<u64>,
    items: Option<u64>,
}

struct BinOp {
    rx: Receiver<Result<(), String>>,
    label: String,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum BinConfirm {
    Purge,
    Empty,
}

struct ScanJob {
    progress: Arc<Progress>,
    rx: Receiver<Option<Tree>>,
    started: Instant,
}

pub struct App {
    tree: Option<Tree>,
    root_path: Option<PathBuf>,
    root_volume: Option<Volume>,
    scan: Option<ScanJob>,
    /// Generation of the tree, so late git results for an old scan are dropped.
    generation: u64,
    elapsed: f64,
    /// Unix seconds when the shown tree was scanned.
    scanned_at: i64,
    /// The tree came from the cache of an earlier run, not from a scan in this one.
    restored: bool,
    restore_rx: Option<Receiver<Option<cache::Saved>>>,
    tray: Option<tray::Tray>,
    progress_snapshot: (usize, u64, String),
    cancelled: bool,
    git_rx: Option<Receiver<(u64, u32, GitInfo)>>,
    git_done: usize,
    largest: Vec<u32>,
    repos: Vec<u32>,
    expanded: HashSet<u32>,
    rows: Vec<(u32, u16)>,
    rows_dirty: bool,
    /// Selected nodes; `anchor` is the last clicked one, shown in the inspector.
    selected: BTreeSet<u32>,
    anchor: Option<u32>,
    sort: Sort,
    sort_largest: Sort,
    sort_repos: Sort,
    tab: Tab,
    size_mode: SizeMode,
    folders_only: bool,
    show_inspector: bool,
    theme: &'static str,
    owners: HashMap<u32, String>,
    confirm_trash: bool,
    op: Option<OpJob>,
    volumes: Vec<Volume>,
    volumes_at: Option<Instant>,
    bin: Vec<BinRow>,
    bin_rx: Option<Receiver<(usize, u64, u64)>>,
    bin_loaded: bool,
    bin_error: String,
    bin_sel: BTreeSet<usize>,
    bin_op: Option<BinOp>,
    bin_confirm: Option<BinConfirm>,
    message: String,
    /// The items Move to… was asked for, with the generation of their tree, until the folder
    /// panel answers: as a module that is a later frame, and the selection may have changed.
    pending_move: Option<(u64, Vec<(u32, PathBuf)>)>,
    /// Shown inside another app's window, which owns the tray, the theme and the close button.
    embedded: bool,
    links: Vec<Link>,
    /// The menu bar at the top of the screen, for the standalone app.
    #[cfg(target_os = "macos")]
    native_menu: Option<menu::Native>,
    /// The suite window, and the app bundles found when it opened.
    suite_open: bool,
    suite_found: Option<Vec<Option<PathBuf>>>,
}

impl App {
    fn new(embedded: bool) -> Self {
        App {
            tree: None,
            root_path: None,
            root_volume: None,
            scan: None,
            generation: 0,
            elapsed: 0.0,
            scanned_at: 0,
            restored: false,
            restore_rx: None,
            tray: None,
            progress_snapshot: (0, 0, String::new()),
            cancelled: false,
            git_rx: None,
            git_done: 0,
            largest: Vec::new(),
            repos: Vec::new(),
            expanded: HashSet::new(),
            rows: Vec::new(),
            rows_dirty: false,
            selected: BTreeSet::new(),
            anchor: None,
            sort: Sort {
                col: Col::Size,
                desc: true,
            },
            sort_largest: Sort {
                col: Col::Size,
                desc: true,
            },
            sort_repos: Sort {
                col: Col::Size,
                desc: true,
            },
            tab: Tab::Volumes,
            size_mode: SizeMode::OnDisk,
            folders_only: false,
            show_inspector: true,
            theme: "system",
            owners: HashMap::new(),
            confirm_trash: false,
            op: None,
            volumes: Vec::new(),
            volumes_at: None,
            bin: Vec::new(),
            bin_rx: None,
            bin_loaded: false,
            bin_error: String::new(),
            bin_sel: BTreeSet::new(),
            bin_op: None,
            bin_confirm: None,
            message: String::new(),
            pending_move: None,
            embedded,
            links: Vec::new(),
            #[cfg(target_os = "macos")]
            native_menu: None,
            suite_open: false,
            suite_found: None,
        }
    }

    /// For use inside another window: no tray icon, no theme change on the shared context,
    /// no handling of the window's close button, and the link actions are shown.
    pub fn embedded(ctx: &egui::Context) -> Self {
        let mut app = Self::new(true);
        app.load_last_scan(Some(ctx.clone()));
        app
    }

    /// Scan this folder now (what a folder argument does at startup).
    pub fn open_folder(&mut self, folder: PathBuf) {
        self.start_scan(folder);
    }

    /// The requests for sibling apps raised since the last call.
    pub fn take_links(&mut self) -> Vec<Link> {
        std::mem::take(&mut self.links)
    }

    fn load_last_scan(&mut self, wake: Option<egui::Context>) {
        // A big cache takes a moment to read: the window opens meanwhile.
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(cache::load());
            // A host that is showing another section does not repaint on our behalf.
            if let Some(ctx) = wake {
                ctx.request_repaint();
            }
        });
        self.restore_rx = Some(rx);
    }
}

/// Standalone entry point: `start` is scanned at once, without it the last scan is shown again.
pub fn run(start: Option<PathBuf>) -> Result<(), Box<dyn std::error::Error>> {
    let mut app = App::new(false);
    if let Some(p) = start {
        app.start_scan(p);
    } else {
        app.load_last_scan(None);
    }
    let opts = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("RustDU")
            .with_inner_size([1500.0, 900.0])
            .with_min_inner_size([900.0, 500.0])
            // Linux matches the window to rustdu.desktop by this, for the icon and name in the dock.
            .with_app_id("rustdu")
            .with_icon(
                eframe::icon_data::from_png_bytes(include_bytes!("../assets/rustdu.png"))
                    .expect("bundled icon is a valid png"),
            ),
        ..Default::default()
    };
    eframe::run_native(
        "RustDU",
        opts,
        Box::new(move |cc| {
            apply_theme(&cc.egui_ctx, app.theme);
            app.tray = tray::install(cc);
            #[cfg(target_os = "macos")]
            {
                app.native_menu = Some(menu::Native::new());
            }
            Ok(Box::new(app))
        }),
    )?;
    Ok(())
}

/// RustDU as a module of the Patina window: this process draws, Patina shows what it drew.
/// Returns when Patina says Quit or goes away.
pub fn serve_module() -> std::io::Result<()> {
    module::serve("RustDU", VERSION, App::embedded)
}

impl module::Module for App {
    fn logic(&mut self, ctx: &egui::Context, active: bool) {
        App::logic(self, ctx, active);
    }

    fn ui(&mut self, ui: &mut egui::Ui) {
        App::ui(self, ui);
    }

    fn menus(&self) -> Vec<Menu> {
        App::menus(self)
    }

    fn menu_action(&mut self, ctx: &egui::Context, id: &str) {
        App::menu_action(self, ctx, id);
    }

    fn take_links(&mut self) -> Vec<module::Link> {
        App::take_links(self)
            .into_iter()
            .map(|link| match link {
                Link::Processes(folder) => module::Link::Processes(folder),
                Link::Project(folder) => module::Link::Project(folder),
            })
            .collect()
    }

    fn open(&mut self, request: module::Request) {
        match request {
            module::Request::Folder(folder) => self.open_folder(folder),
            // RustDU has no search to put it in, and knows folders, not processes.
            module::Request::Search(_) | module::Request::Pid(_) => {}
        }
    }
}

// MARK: scanning and state

impl App {
    fn scanning(&self) -> bool {
        self.scan.is_some()
    }

    fn busy(&self) -> bool {
        self.scanning() || self.op.is_some() || self.bin_op.is_some()
    }

    /// The system's folder panel: on its own RustDU's window waits for it, as a module Patina
    /// shows it. Either way the folder comes back in `logic`.
    fn choose_folder(&mut self, ctx: &egui::Context) {
        let mut dialog = module::Dialog::folder(OPEN_PANEL, "Choose a folder to scan");
        if let Some(p) = &self.root_path {
            dialog = dialog.directory(p.clone());
        }
        module::ask(ctx, dialog);
    }

    fn start_scan(&mut self, path: PathBuf) {
        if self.op.is_some() {
            self.message = "Wait for the current file operation to finish.".into();
            return;
        }
        self.stop_scan();
        self.restore_rx = None;
        self.restored = false;
        self.tree = None;
        self.git_rx = None;
        self.git_done = 0;
        self.largest.clear();
        self.repos.clear();
        self.expanded.clear();
        self.rows.clear();
        self.owners.clear();
        self.selected.clear();
        self.anchor = None;
        self.confirm_trash = false;
        self.cancelled = false;
        self.message.clear();
        self.generation += 1;
        self.progress_snapshot = (0, 0, path.display().to_string());
        self.root_volume = scan::volume_of(&path);
        self.root_path = Some(path.clone());
        self.tab = Tab::Tree;
        let progress = Arc::new(Progress::default());
        let (tx, rx) = mpsc::channel();
        let worker = Arc::clone(&progress);
        std::thread::spawn(move || {
            let tree = scan::scan(&path, &worker);
            let _ = tx.send(tree);
        });
        self.scan = Some(ScanJob {
            progress,
            rx,
            started: Instant::now(),
        });
    }

    fn stop_scan(&mut self) {
        if let Some(job) = &self.scan {
            job.progress.cancel.store(true, Ordering::Relaxed);
        }
    }

    fn refresh_volumes(&mut self, force: bool) {
        if force || self.volumes_at.is_none_or(|t| t.elapsed() > VOLUME_REFRESH) {
            self.volumes = scan::volumes();
            self.volumes_at = Some(Instant::now());
            if let Some(p) = &self.root_path {
                self.root_volume = scan::volume_of(p);
            }
        }
    }

    fn poll(&mut self) {
        if let Some(job) = &self.scan {
            self.elapsed = job.started.elapsed().as_secs_f64();
            let p = &job.progress;
            self.progress_snapshot = (
                p.items.load(Ordering::Relaxed),
                p.bytes.load(Ordering::Relaxed),
                p.current.lock().map(|s| s.clone()).unwrap_or_default(),
            );
            if let Ok(result) = job.rx.try_recv() {
                self.cancelled = job.progress.cancelled();
                self.scan = None;
                match result {
                    Some(tree) => {
                        self.scanned_at = now();
                        self.finish(tree);
                        self.save_cache();
                    }
                    None => self.message = "That folder could not be read.".into(),
                }
            }
        }
        if let Some(rx) = &self.restore_rx
            && let Ok(saved) = rx.try_recv()
        {
            self.restore_rx = None;
            if let Some(saved) = saved {
                self.restore(saved);
            }
        }
        if let Some(rx) = &self.git_rx {
            let mut got = Vec::new();
            while let Ok(m) = rx.try_recv() {
                got.push(m);
            }
            for (generation, idx, info) in got {
                if generation != self.generation {
                    continue;
                }
                if let Some(t) = &mut self.tree
                    && let Some(n) = t.nodes.get_mut(idx as usize)
                {
                    n.git = Some(Box::new(info));
                    self.git_done += 1;
                    if matches!(self.sort.col, Col::Git) {
                        self.rows_dirty = true;
                    }
                }
            }
        }
        self.poll_op();
        self.poll_bin();
    }

    fn finish(&mut self, tree: Tree) {
        self.largest = tree.largest_files(LARGEST_LIMIT);
        self.repos = tree.git_repos();
        // Probe repositories in the background; results arrive through git_rx.
        let work: Vec<(u32, PathBuf)> = self.repos.iter().map(|&i| (i, tree.path(i))).collect();
        let (tx, rx) = mpsc::channel();
        let generation = self.generation;
        std::thread::spawn(move || {
            use rayon::prelude::*;
            work.into_par_iter().for_each(|(idx, path)| {
                let _ = tx.send((generation, idx, scan::git_info(&path)));
            });
        });
        self.git_rx = Some(rx);
        self.tree = Some(tree);
        self.sort_flat(Tab::Largest);
        self.sort_flat(Tab::Repos);
        self.rows_dirty = true;
        self.refresh_volumes(true);
    }

    /// Show the scan kept from an earlier run; `start_scan` drops the pending load, so nothing is replaced.
    fn restore(&mut self, saved: cache::Saved) {
        self.generation += 1;
        self.cancelled = saved.partial;
        self.scanned_at = saved.scanned_at;
        self.restored = true;
        self.root_volume = scan::volume_of(&saved.tree.root_path);
        self.root_path = Some(saved.tree.root_path.clone());
        self.tab = Tab::Tree;
        self.finish(saved.tree);
    }

    fn save_cache(&self) {
        if let Some(t) = &self.tree {
            cache::save(cache::encode(t, self.scanned_at, self.cancelled));
        }
    }

    /// The rows of the active tab, in display order: the range for shift-click.
    fn current_list(&self) -> Vec<u32> {
        match self.tab {
            Tab::Tree => self.rows.iter().map(|r| r.0).collect(),
            Tab::Largest => self.largest.clone(),
            Tab::Repos => self.repos.clone(),
            Tab::Volumes | Tab::Bin => Vec::new(),
        }
    }

    fn apply(&mut self, action: Action, ctx: &egui::Context) {
        let action = match action {
            Action::ScanPath(p) => return self.start_scan(p),
            Action::Menu(id) => return self.menu_action(ctx, &id),
            other => other,
        };
        let Some(tree) = &self.tree else { return };
        match action {
            Action::Toggle(i) => {
                if !self.expanded.remove(&i) {
                    self.expanded.insert(i);
                }
                self.rows_dirty = true;
            }
            Action::Select { idx, toggle, range } => {
                if range && let Some(a) = self.anchor {
                    let list = self.current_list();
                    let pos = |x: u32| list.iter().position(|&v| v == x);
                    if let (Some(i), Some(j)) = (pos(a), pos(idx)) {
                        if !toggle {
                            self.selected.clear();
                        }
                        let (lo, hi) = if i <= j { (i, j) } else { (j, i) };
                        self.selected.extend(list[lo..=hi].iter().copied());
                        return;
                    }
                }
                if toggle {
                    if !self.selected.remove(&idx) {
                        self.selected.insert(idx);
                    }
                } else {
                    self.selected.clear();
                    self.selected.insert(idx);
                }
                self.anchor = Some(idx);
            }
            Action::Anchor(idx) => self.anchor = Some(idx),
            Action::Reveal(i) => reveal(&tree.path(i)),
            Action::CopyPaths => {
                // Nothing selected: the inspector shows the scanned folder, and that is copied.
                let text: Vec<String> = if self.selected.is_empty() {
                    vec![tree.path(0).display().to_string()]
                } else {
                    self.selected
                        .iter()
                        .map(|&i| tree.path(i).display().to_string())
                        .collect()
                };
                ctx.copy_text(text.join("\n"));
            }
            Action::Terminal(i) => open_terminal(&tree.folder_of(i)),
            Action::LinkProcesses(i) => self.links.push(Link::Processes(tree.folder_of(i))),
            Action::LinkProject(i) => {
                if let Some(p) = tree.repo_folder(i) {
                    self.links.push(Link::Project(p));
                }
            }
            Action::ScanFolder(i) => {
                let p = tree.path(i);
                self.start_scan(p);
            }
            Action::AskTrash => {
                if self.op.is_none() && self.selected.iter().any(|&i| i != 0) {
                    self.confirm_trash = true;
                }
            }
            Action::ScanPath(_) | Action::Menu(_) => {}
        }
    }

    // MARK: file operations

    /// Selected items that are not the root and not inside another selected item.
    fn operation_targets(&self) -> Vec<(u32, PathBuf)> {
        let Some(tree) = &self.tree else {
            return Vec::new();
        };
        self.selected
            .iter()
            .copied()
            .filter(|&i| i != 0)
            .filter(|&i| !self.selected.iter().any(|&o| o != i && tree.is_under(i, o)))
            .map(|i| (i, tree.path(i)))
            .collect()
    }

    fn ask_move(&mut self, ctx: &egui::Context) {
        let targets = self.operation_targets();
        if targets.is_empty() || self.op.is_some() || self.pending_move.is_some() {
            return;
        }
        let title = if targets.len() == 1 {
            format!(
                "Move “{}” to…",
                targets[0]
                    .1
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
            )
        } else {
            format!("Move {} items to…", targets.len())
        };
        let mut dialog = module::Dialog::folder(MOVE_PANEL, &title);
        if let Some(p) = &self.root_path {
            dialog = dialog.directory(p.clone());
        }
        self.pending_move = Some((self.generation, targets));
        module::ask(ctx, dialog);
    }

    /// The answer of the Move to… panel: the items it was asked for go there, unless the tree
    /// they belong to was replaced or another operation started meanwhile.
    fn move_chosen(&mut self, dest: Option<PathBuf>) {
        let (Some((generation, targets)), Some(dest)) = (self.pending_move.take(), dest) else {
            return;
        };
        if generation != self.generation {
            self.message = "Nothing was moved: another scan replaced the items.".into();
        } else if self.op.is_some() {
            self.message = "Wait for the current file operation to finish.".into();
        } else if targets.iter().any(|(_, p)| dest.starts_with(p)) {
            self.message = "The destination is inside an item being moved.".into();
        } else {
            self.run_op(targets, OpKind::Move(dest));
        }
    }

    fn start_op(&mut self, kind: OpKind) {
        let targets = self.operation_targets();
        self.run_op(targets, kind);
    }

    fn run_op(&mut self, targets: Vec<(u32, PathBuf)>, kind: OpKind) {
        if targets.is_empty() {
            return;
        }
        let what = if targets.len() == 1 {
            targets[0]
                .1
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned()
        } else {
            format!("{} items", targets.len())
        };
        let label = match &kind {
            OpKind::Trash => format!("Moving {what} to the Trash…"),
            OpKind::Delete => format!("Deleting {what}…"),
            OpKind::Move(d) => format!("Moving {what} to {}…", d.display()),
        };
        let files = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&files);
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let mut result = OpResult {
                done: Vec::new(),
                errors: Vec::new(),
            };
            for (idx, path) in targets {
                let r = match &kind {
                    OpKind::Trash => scan::ops::trash(&path),
                    OpKind::Delete => scan::ops::delete_permanently(&path),
                    OpKind::Move(dest) => scan::ops::move_into(&path, dest, &counter).map(|_| ()),
                };
                match r {
                    Ok(()) => result.done.push(idx),
                    Err(e) => result.errors.push(format!("{}: {e}", path.display())),
                }
            }
            let _ = tx.send(result);
        });
        self.op = Some(OpJob { rx, label, files });
        self.confirm_trash = false;
        self.selected.clear();
        self.anchor = None;
    }

    fn poll_op(&mut self) {
        let Some(job) = &self.op else { return };
        let Ok(result) = job.rx.try_recv() else {
            return;
        };
        let label = job.label.trim_end_matches('…').to_string();
        self.op = None;
        if let Some(tree) = &mut self.tree {
            for &idx in &result.done {
                tree.remove(idx);
            }
            let t = &*tree;
            let gone = |i: u32| result.done.iter().any(|&d| t.is_under(i, d));
            self.largest.retain(|&i| !gone(i));
            self.repos.retain(|&i| !gone(i));
            self.owners.clear();
        }
        if !result.done.is_empty() {
            self.save_cache();
        }
        self.message = match result.errors.first() {
            None => format!("{label}: done"),
            Some(e) => format!(
                "{label}: {} done, {} failed. {e}",
                result.done.len(),
                result.errors.len()
            ),
        };
        self.rows_dirty = true;
        self.refresh_volumes(true);
    }

    // MARK: Trash

    fn load_bin(&mut self) {
        self.bin_sel.clear();
        self.bin_rx = None;
        self.bin_error.clear();
        self.bin_loaded = true;
        let items = match scan::bin::list() {
            Ok(i) => i,
            Err(e) => {
                self.bin_error = e;
                self.bin.clear();
                return;
            }
        };
        self.bin = items
            .into_iter()
            .map(|item| BinRow {
                item,
                size: None,
                items: None,
            })
            .collect();
        // Sizes come from walking each item in the background.
        let work: Vec<(usize, PathBuf)> = self
            .bin
            .iter()
            .enumerate()
            .filter_map(|(i, r)| r.item.path.clone().map(|p| (i, p)))
            .collect();
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let progress = Progress::default();
            for (i, path) in work {
                if let Some(t) = scan::scan(&path, &progress) {
                    let _ = tx.send((i, t.root().allocated, t.root().items().max(1)));
                }
            }
        });
        self.bin_rx = Some(rx);
    }

    fn poll_bin(&mut self) {
        if let Some(rx) = &self.bin_rx {
            let mut got = Vec::new();
            while let Ok(m) = rx.try_recv() {
                got.push(m);
            }
            let mut changed = false;
            for (i, bytes, items) in got {
                if let Some(r) = self.bin.get_mut(i) {
                    r.size = Some(bytes);
                    r.items = Some(items);
                    changed = true;
                }
            }
            if changed {
                self.bin
                    .sort_by_key(|r| std::cmp::Reverse(r.size.unwrap_or(0)));
                self.bin_sel.clear();
            }
        }
        if let Some(op) = &self.bin_op
            && let Ok(result) = op.rx.try_recv()
        {
            let label = op.label.trim_end_matches('…').to_string();
            self.message = match result {
                Ok(()) => format!("{label}: done"),
                Err(e) => format!("{label}: {e}"),
            };
            self.bin_op = None;
            self.load_bin();
            self.refresh_volumes(true);
        }
    }

    fn bin_targets(&self, all: bool) -> Vec<scan::bin::Item> {
        self.bin
            .iter()
            .enumerate()
            .filter(|(i, _)| all || self.bin_sel.contains(i))
            .map(|(_, r)| r.item.clone())
            .collect()
    }

    fn start_bin_op(&mut self, restore: bool, all: bool) {
        let items = self.bin_targets(all);
        if items.is_empty() || self.bin_op.is_some() {
            return;
        }
        let what = if items.len() == 1 {
            items[0].name.clone()
        } else {
            format!("{} items", items.len())
        };
        let label = if restore {
            format!("Restoring {what}…")
        } else if all {
            "Emptying the Trash…".to_string()
        } else {
            format!("Deleting {what} permanently…")
        };
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let r = if restore {
                scan::bin::restore(&items)
            } else {
                scan::bin::purge(&items)
            };
            let _ = tx.send(r);
        });
        self.bin_op = Some(BinOp { rx, label });
        self.bin_confirm = None;
    }

    fn bin_view(&mut self, ui: &mut egui::Ui) {
        if !self.bin_loaded {
            self.load_bin();
        }
        let now = now();
        let known: u64 = self.bin.iter().filter_map(|r| r.size).sum();
        let sizing = self
            .bin
            .iter()
            .any(|r| r.size.is_none() && r.item.path.is_some());
        let busy = self.bin_op.is_some();
        let has_sel = !self.bin_sel.is_empty();
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.heading(if cfg!(windows) {
                "Recycle Bin"
            } else {
                "Trash"
            });
            ui.monospace(format!(
                "{} items · {}",
                count(self.bin.len() as u64),
                size(known)
            ));
            if sizing {
                ui.spinner();
                ui.weak("measuring…");
            }
            if ui.small_button("Refresh").clicked() {
                self.load_bin();
            }
            ui.separator();
            if ui
                .add_enabled(
                    scan::bin::CAN_RESTORE && has_sel && !busy,
                    egui::Button::new("Restore"),
                )
                .on_disabled_hover_text(if scan::bin::CAN_RESTORE {
                    "Select items to restore"
                } else {
                    "On macOS, use Put Back in the Finder: Reveal opens the item in the Trash"
                })
                .clicked()
            {
                self.start_bin_op(true, false);
            }
            if ui
                .add_enabled(has_sel && !busy, egui::Button::new("Delete permanently…"))
                .clicked()
            {
                self.bin_confirm = Some(BinConfirm::Purge);
            }
            if ui
                .add_enabled(!self.bin.is_empty() && !busy, egui::Button::new("Empty…"))
                .clicked()
            {
                self.bin_confirm = Some(BinConfirm::Empty);
            }
            if let Some(op) = &self.bin_op {
                ui.spinner();
                ui.weak(&op.label);
            }
        });
        if !self.bin_error.is_empty() {
            ui.colored_label(ui.visuals().error_fg_color, &self.bin_error);
            return;
        }
        if self.bin.is_empty() {
            ui.add_space(20.0);
            ui.weak("The Trash is empty.");
            return;
        }
        ui.weak(
            "Click selects, ⌘/Ctrl-click adds. Right-click a row for Reveal, Restore and Delete.",
        );
        ui.add_space(4.0);
        let max = self
            .bin
            .iter()
            .filter_map(|r| r.size)
            .max()
            .unwrap_or(1)
            .max(1);
        let mut clicks: Vec<(usize, bool)> = Vec::new();
        let mut reveal_path: Option<PathBuf> = None;
        let mut menu_action: Option<(usize, BinConfirm, bool)> = None; // (row, kind, restore)
        let Self { bin, bin_sel, .. } = self;
        // Clicks on a name go to its row, as in the explorer.
        ui.style_mut().interaction.selectable_labels = false;
        TableBuilder::new(ui)
            .id_salt("bin")
            .striped(true)
            .resizable(true)
            .sense(egui::Sense::click())
            .cell_layout(egui::Layout::left_to_right(egui::Align::Center))
            .column(Column::initial(320.0).at_least(160.0).clip(true))
            .column(Column::initial(170.0).at_least(120.0))
            .column(Column::initial(80.0).at_least(60.0))
            .column(Column::initial(120.0).at_least(90.0))
            .column(Column::remainder().at_least(200.0).clip(true))
            .min_scrolled_height(0.0)
            .header(24.0, |mut h| {
                for label in ["Name", "Size", "Items", "Deleted", "Original location"] {
                    h.col(|ui| {
                        ui.label(egui::RichText::new(label).strong());
                    });
                }
            })
            .body(|body| {
                body.rows(ROW_HEIGHT, bin.len(), |mut row| {
                    let i = row.index();
                    let r = &bin[i];
                    let in_sel = bin_sel.contains(&i);
                    row.set_selected(in_sel);
                    row.col(|ui| {
                        let is_dir = r.item.path.as_ref().is_some_and(|p| p.is_dir());
                        ui.label(egui::RichText::new(if is_dir { "📁" } else { "📄" }).color(
                            if is_dir {
                                folder_color(ui)
                            } else {
                                ui.visuals().weak_text_color()
                            },
                        ));
                        ui.add(egui::Label::new(&r.item.name).truncate());
                    });
                    row.col(|ui| match r.size {
                        Some(b) => size_cell(ui, b, b as f64 / max as f64, true),
                        None => {
                            ui.weak("…");
                        }
                    });
                    row.col(|ui| {
                        if let Some(n) = r.items {
                            ui.weak(count(n));
                        }
                    });
                    row.col(|ui| date_cell(ui, r.item.deleted, now));
                    row.col(|ui| {
                        let text = r
                            .item
                            .original
                            .as_ref()
                            .map_or("—".to_string(), |p| p.display().to_string());
                        ui.add(egui::Label::new(egui::RichText::new(text).weak()).truncate());
                    });
                    let resp = row.response();
                    let m = resp.ctx.input(|i| i.modifiers);
                    if resp.clicked() {
                        clicks.push((i, m.command));
                    }
                    if resp.secondary_clicked() && !in_sel {
                        clicks.push((i, false));
                    }
                    resp.context_menu(|ui| {
                        if let Some(p) = &r.item.path
                            && ui.button("Reveal").clicked()
                        {
                            reveal_path = Some(p.clone());
                            ui.close();
                        }
                        if ui
                            .add_enabled(scan::bin::CAN_RESTORE, egui::Button::new("Restore"))
                            .clicked()
                        {
                            menu_action = Some((i, BinConfirm::Purge, true));
                            ui.close();
                        }
                        if ui.button("Delete permanently…").clicked() {
                            menu_action = Some((i, BinConfirm::Purge, false));
                            ui.close();
                        }
                    });
                });
            });
        for (i, toggle) in clicks {
            if toggle {
                if !self.bin_sel.remove(&i) {
                    self.bin_sel.insert(i);
                }
            } else {
                self.bin_sel.clear();
                self.bin_sel.insert(i);
            }
        }
        if let Some(p) = reveal_path {
            reveal(&p);
        }
        if let Some((i, kind, restore)) = menu_action {
            if !self.bin_sel.contains(&i) {
                self.bin_sel.clear();
                self.bin_sel.insert(i);
            }
            if restore {
                self.start_bin_op(true, false);
            } else {
                self.bin_confirm = Some(kind);
            }
        }
    }

    fn bin_dialog(&mut self, ctx: &egui::Context) {
        let Some(kind) = self.bin_confirm else { return };
        let all = kind == BinConfirm::Empty;
        let targets: Vec<&BinRow> = self
            .bin
            .iter()
            .enumerate()
            .filter(|(i, _)| all || self.bin_sel.contains(i))
            .map(|(_, r)| r)
            .collect();
        if targets.is_empty() {
            self.bin_confirm = None;
            return;
        }
        let total: u64 = targets.iter().filter_map(|r| r.size).sum();
        let title = if all {
            format!(
                "Empty the {}?",
                if cfg!(windows) {
                    "Recycle Bin"
                } else {
                    "Trash"
                }
            )
        } else if targets.len() == 1 {
            format!("Delete “{}” permanently?", targets[0].item.name)
        } else {
            format!("Delete {} items permanently?", targets.len())
        };
        let mut decision: Option<bool> = None;
        let modal = egui::Modal::new(egui::Id::unique("bin-confirm")).show(ctx, |ui| {
            ui.set_width(460.0);
            ui.heading(title);
            ui.label(format!(
                "{} items · {} · cannot be undone",
                count(targets.len() as u64),
                size(total)
            ));
            for r in targets.iter().take(8) {
                ui.add(egui::Label::new(egui::RichText::new(&r.item.name).weak()).truncate());
            }
            if targets.len() > 8 {
                ui.weak(format!("… and {} more", targets.len() - 8));
            }
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if ui.button("Cancel").clicked() {
                    decision = Some(false);
                }
                let b = egui::Button::new(
                    egui::RichText::new("Delete permanently").color(egui::Color32::WHITE),
                )
                .fill(egui::Color32::from_rgb(0xC9, 0x3C, 0x3C));
                if ui.add(b).clicked() {
                    decision = Some(true);
                }
            });
        });
        if modal.should_close() {
            decision = Some(false);
        }
        match decision {
            Some(true) => self.start_bin_op(false, all),
            Some(false) => self.bin_confirm = None,
            None => {}
        }
    }

    // MARK: ordering

    fn rebuild_rows(&mut self) {
        self.rows.clear();
        let Some(tree) = &self.tree else { return };
        let mut stack: Vec<(u32, u16)> =
            sorted_children(tree, 0, self.sort, self.size_mode, self.folders_only)
                .into_iter()
                .rev()
                .map(|i| (i, 0))
                .collect();
        while let Some((idx, depth)) = stack.pop() {
            self.rows.push((idx, depth));
            if self.expanded.contains(&idx) {
                for c in sorted_children(tree, idx, self.sort, self.size_mode, self.folders_only)
                    .into_iter()
                    .rev()
                {
                    stack.push((c, depth + 1));
                }
            }
        }
        self.rows_dirty = false;
    }

    fn sort_flat(&mut self, tab: Tab) {
        let Some(tree) = &self.tree else { return };
        let (list, sort) = match tab {
            Tab::Largest => (&mut self.largest, self.sort_largest),
            Tab::Repos => (&mut self.repos, self.sort_repos),
            Tab::Tree | Tab::Volumes | Tab::Bin => return,
        };
        let mode = self.size_mode;
        list.sort_by(|&a, &b| compare(tree, sort, mode, a, b));
    }

    fn click_sort(&mut self, tab: Tab, col: Col) {
        let sort = match tab {
            Tab::Tree => &mut self.sort,
            Tab::Largest => &mut self.sort_largest,
            Tab::Repos => &mut self.sort_repos,
            Tab::Volumes | Tab::Bin => return,
        };
        if sort.col == col {
            sort.desc = !sort.desc;
        } else {
            *sort = Sort {
                col,
                desc: !matches!(
                    col,
                    Col::Name | Col::Perms | Col::Owner | Col::Path | Col::Branch | Col::Remote
                ),
            };
        }
        match tab {
            Tab::Tree => self.rows_dirty = true,
            _ => self.sort_flat(tab),
        }
    }

    fn size_mode_changed(&mut self) {
        self.rows_dirty = true;
        self.sort_flat(Tab::Largest);
        self.sort_flat(Tab::Repos);
    }
}

fn sorted_children(
    tree: &Tree,
    idx: u32,
    sort: Sort,
    mode: SizeMode,
    folders_only: bool,
) -> Vec<u32> {
    let mut kids: Vec<u32> = tree.nodes[idx as usize]
        .children
        .iter()
        .copied()
        .filter(|&c| !folders_only || tree.nodes[c as usize].is_dir())
        .collect();
    kids.sort_by(|&a, &b| compare(tree, sort, mode, a, b));
    kids
}

fn compare(tree: &Tree, sort: Sort, mode: SizeMode, a: u32, b: u32) -> std::cmp::Ordering {
    let (na, nb) = (&tree.nodes[a as usize], &tree.nodes[b as usize]);
    let git_date = |n: &scan::Node| {
        n.git
            .as_ref()
            .and_then(|g| g.last_commit)
            .unwrap_or(i64::MIN)
    };
    let git_changes = |n: &scan::Node| {
        n.git
            .as_ref()
            .and_then(|g| g.changed)
            .map_or(-1, |c| c as i64)
    };
    let git_dir = |i: u32| {
        tree.git_dir(i)
            .map_or(0, |d| tree.nodes[d as usize].size(mode))
    };
    let ord = match sort.col {
        Col::Name => na.name.to_lowercase().cmp(&nb.name.to_lowercase()),
        Col::Size | Col::Percent => na.size(mode).cmp(&nb.size(mode)),
        Col::Items => na.items().cmp(&nb.items()),
        Col::Activity => na.newest.cmp(&nb.newest),
        Col::Modified => na.modified.cmp(&nb.modified),
        Col::Perms => scan::perm_string(na.kind, na.mode, na.attrs)
            .cmp(&scan::perm_string(nb.kind, nb.mode, nb.attrs)),
        Col::Owner => (na.uid, na.gid).cmp(&(nb.uid, nb.gid)),
        Col::Git => git_date(na).cmp(&git_date(nb)),
        Col::Path => tree.path(a).cmp(&tree.path(b)),
        Col::Branch => {
            let b_of = |n: &scan::Node| {
                n.git
                    .as_ref()
                    .map(|g| g.branch.to_lowercase())
                    .unwrap_or_default()
            };
            b_of(na).cmp(&b_of(nb))
        }
        Col::Changes => git_changes(na).cmp(&git_changes(nb)),
        Col::GitDir => git_dir(a).cmp(&git_dir(b)),
        Col::Remote => {
            let r_of =
                |n: &scan::Node| n.git.as_ref().map(|g| g.remote.clone()).unwrap_or_default();
            r_of(na).cmp(&r_of(nb))
        }
    };
    let ord = ord.then_with(|| na.name.cmp(&nb.name));
    if sort.desc { ord.reverse() } else { ord }
}

// MARK: frame

impl eframe::App for App {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        App::logic(self, ctx, true);
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        App::ui(self, ui);
    }
}

impl App {
    /// Background work for every frame. Keyboard shortcuts and dropped files are only
    /// handled when `active` (the section is the one on screen).
    pub fn logic(&mut self, ctx: &egui::Context, active: bool) {
        self.poll();
        if let Some(Some(folder)) = module::answer(ctx, OPEN_PANEL) {
            self.start_scan(folder);
        }
        if let Some(dest) = module::answer(ctx, MOVE_PANEL) {
            self.move_chosen(dest);
        }
        #[cfg(target_os = "macos")]
        if let Some(mut bar) = self.native_menu.take() {
            for id in bar.clicked() {
                self.menu_action(ctx, &id);
            }
            bar.set("RustDU", &self.menus());
            self.native_menu = Some(bar);
        }
        if active {
            self.handle_input(ctx);
        }
        if active && self.tab == Tab::Volumes {
            self.refresh_volumes(false);
        }
        if self.tab != Tab::Bin {
            // Reload next time the Trash is opened.
            self.bin_loaded = false;
        }
        if self.rows_dirty {
            self.rebuild_rows();
        }
        if !self.embedded {
            let closing = ctx.input(|i| i.viewport().close_requested());
            if tray::quit_requested() {
                if !closing {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
            } else if closing && self.tray.is_some() {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                tray::hide_app();
            }
        }
        if self.busy()
            || self.git_done < self.repos.len()
            || self.bin_rx.is_some()
            || self.restore_rx.is_some()
        {
            ctx.request_repaint_after(Duration::from_millis(150));
        } else if active && self.tab == Tab::Volumes {
            ctx.request_repaint_after(VOLUME_REFRESH);
        }
    }

    fn handle_input(&mut self, ctx: &egui::Context) {
        for command in [
            Command::Open,
            Command::Rescan,
            Command::Stop,
            Command::SelectAll,
        ] {
            // On macOS the menu bar takes these keys and hands back the item: handling them here
            // as well would run the command twice.
            if let Some(key) = command.shortcut()
                && !menu::native_delivers(&key)
                && ctx.input_mut(|i| i.consume_shortcut(&key))
            {
                self.menu_action(ctx, command.id());
            }
        }
        let delete_pressed = ctx.input(|i| {
            !i.modifiers.any()
                && (i.key_pressed(egui::Key::Delete) || i.key_pressed(egui::Key::Backspace))
        });
        if delete_pressed && !self.confirm_trash {
            self.apply(Action::AskTrash, ctx);
        }
        let dropped: Vec<PathBuf> = ctx.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .map(|f| f.path().to_path_buf())
                .collect()
        });
        if let Some(dir) = dropped.into_iter().find(|p| p.is_dir()) {
            self.start_scan(dir);
        }
    }

    /// Draws the whole app into `ui`.
    pub fn ui(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        self.top_bar(ui);
        self.status_bar(ui);
        if self.show_inspector
            && self.tree.is_some()
            && !matches!(self.tab, Tab::Volumes | Tab::Bin)
        {
            self.inspector(ui);
        }
        let mut actions: Vec<Action> = Vec::new();
        egui::CentralPanel::default().show(ui, |ui| {
            if self.tab == Tab::Volumes {
                self.volumes_view(ui, &mut actions);
                return;
            }
            if self.tab == Tab::Bin {
                self.bin_view(ui);
                return;
            }
            if self.tree.is_none() {
                self.empty_state(ui);
                return;
            }
            self.header(ui);
            ui.separator();
            match self.tab {
                Tab::Tree => self.tree_table(ui, &mut actions),
                Tab::Largest => self.largest_table(ui, &mut actions),
                Tab::Repos => self.repos_table(ui, &mut actions),
                Tab::Volumes | Tab::Bin => {}
            }
        });
        for a in actions {
            self.apply(a, &ctx);
        }
        self.trash_dialog(&ctx);
        self.bin_dialog(&ctx);
        if !self.embedded {
            crate::suite::window(&ctx, &mut self.suite_open, "RustDU", &mut self.suite_found);
        }
    }

    /// The menus for the state the app is in now. Cheap: called every frame.
    pub fn menus(&self) -> Vec<Menu> {
        let item = |command: Command, label: &str, enabled: bool| MenuItem::Action {
            id: command.id().to_string(),
            label: label.to_string(),
            enabled,
            checked: None,
            shortcut: command.shortcut(),
        };
        let tick = |command: Command, label: &str, on: bool| MenuItem::Action {
            id: command.id().to_string(),
            label: label.to_string(),
            enabled: true,
            checked: Some(on),
            shortcut: None,
        };
        let scanning = self.scanning();

        let mut file = vec![
            item(Command::Open, "Open Folder…", true),
            item(
                Command::Rescan,
                "Rescan",
                !scanning && self.root_path.is_some(),
            ),
            item(Command::Stop, "Stop Scan", scanning),
        ];
        // The host owns the window when embedded, and macOS has Quit in the application menu.
        if !self.embedded && !cfg!(target_os = "macos") {
            file.push(MenuItem::Separator);
            file.push(item(Command::Quit, "Quit", true));
        }
        let edit = self.item_menu();
        let mut view = vec![
            tick(Command::Inspector, "Inspector", self.show_inspector),
            tick(Command::FoldersOnly, "Folders only", self.folders_only),
            MenuItem::Separator,
            MenuItem::Submenu(Menu {
                title: "Sizes".into(),
                items: vec![
                    tick(
                        Command::Sizes(SizeMode::OnDisk),
                        "On disk",
                        self.size_mode == SizeMode::OnDisk,
                    ),
                    tick(
                        Command::Sizes(SizeMode::Logical),
                        "Logical",
                        self.size_mode == SizeMode::Logical,
                    ),
                ],
            }),
        ];
        // The host owns the visuals of a shared window.
        if !self.embedded {
            view.push(MenuItem::Separator);
            view.push(MenuItem::Submenu(Menu {
                title: "Theme".into(),
                items: [("system", "System"), ("dark", "Dark"), ("light", "Light")]
                    .into_iter()
                    .map(|(key, label)| tick(Command::Theme(key), label, self.theme == key))
                    .collect(),
            }));
        }
        let mut help: Vec<MenuItem> = [
            format!("RustDU {VERSION}"),
            "Drop a folder on the window to scan it.".to_string(),
            "Click selects, ⌘/Ctrl-click adds, Shift-click selects a range.".to_string(),
            "Double-click a folder to expand it, a file to reveal it.".to_string(),
            "Right-click a row for the Edit menu of that item.".to_string(),
        ]
        .iter()
        .enumerate()
        .map(|(i, text)| item(Command::Info(i as u8), text, false))
        .collect();
        // Patina already is the suite.
        if !self.embedded {
            help.push(MenuItem::Separator);
            help.push(item(Command::Suite, crate::suite::MENU_LABEL, true));
        }
        [
            ("File", file),
            ("Edit", edit),
            ("View", view),
            ("Help", help),
        ]
        .into_iter()
        .map(|(title, items)| Menu {
            title: title.to_string(),
            items,
        })
        .collect()
    }

    /// The item the inspector shows and single-item actions act on: the last clicked of the
    /// selection, and with nothing selected the scanned folder.
    fn focus(&self) -> Option<u32> {
        self.tree.as_ref()?;
        Some(
            self.anchor
                .filter(|a| self.selected.contains(a))
                .or_else(|| self.selected.iter().next().copied())
                .unwrap_or(0),
        )
    }

    /// What can be done to the selection. The Edit menu, a row's right-click menu and the
    /// inspector's buttons are all this list, so they cannot drift apart.
    fn item_menu(&self) -> Vec<MenuItem> {
        let item = |command: Command, label: &str, enabled: bool| {
            let item = MenuItem::action(command.id(), label).enabled(enabled);
            match command.shortcut() {
                Some(keys) => item.shortcut(keys),
                None => item,
            }
        };
        let focus = self
            .focus()
            .zip(self.tree.as_ref())
            .map(|(i, tree)| (i, &tree.nodes[i as usize]));
        let single = focus.filter(|_| self.selected.len() <= 1);
        let folder = single.filter(|(i, n)| *i != 0 && n.is_dir());
        let can_change = self.selected.iter().any(|&i| i != 0) && self.op.is_none();
        let copy = if self.selected.len() > 1 {
            "Copy Paths"
        } else {
            "Copy Path"
        };
        let mut items = vec![
            item(Command::SelectAll, "Select All", true),
            item(Command::CopyPaths, copy, focus.is_some()),
            MenuItem::Separator,
            item(Command::Reveal, REVEAL_LABEL, focus.is_some()),
            item(Command::Terminal, "Open Terminal Here", single.is_some()),
            item(Command::ScanFolder, "Scan This Folder", folder.is_some()),
            item(
                Command::Expand,
                "Expand / Collapse",
                self.tab == Tab::Tree && folder.is_some_and(|(_, n)| !n.is_skipped),
            ),
        ];
        // The sibling apps are only there inside Patina.
        if self.embedded {
            items.extend([
                MenuItem::Separator,
                item(Command::Redline, "Inspect in Redline", single.is_some()),
                item(
                    Command::Hangar,
                    "Inspect in Hangar",
                    single.is_some_and(|(_, n)| n.is_dir() && n.is_git),
                ),
            ]);
        }
        items.extend([
            MenuItem::Separator,
            item(Command::Move, "Move to…", can_change),
            item(Command::Trash, "Move to Trash…", can_change),
        ]);
        items
    }

    /// Does what the item with this id does. Unknown ids, and items not enabled now, are ignored.
    pub fn menu_action(&mut self, ctx: &egui::Context, id: &str) {
        let Some(command) = Command::from_id(id) else {
            return;
        };
        let item = self.item_menu().into_iter().find_map(|item| match item {
            MenuItem::Action {
                id: have, enabled, ..
            } if have == id => Some(enabled),
            _ => None,
        });
        if item == Some(false) {
            return;
        }
        let focus = self.focus().unwrap_or(0);
        match command {
            Command::Open => self.choose_folder(ctx),
            Command::Rescan => {
                if !self.scanning()
                    && let Some(p) = self.root_path.clone()
                {
                    self.start_scan(p);
                }
            }
            Command::Stop => self.stop_scan(),
            Command::Quit => {
                if !self.embedded {
                    tray::request_quit();
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
            }
            Command::SelectAll => self.selected = self.current_list().into_iter().collect(),
            Command::CopyPaths => self.apply(Action::CopyPaths, ctx),
            Command::Reveal => self.apply(Action::Reveal(focus), ctx),
            Command::Terminal => self.apply(Action::Terminal(focus), ctx),
            Command::ScanFolder => self.apply(Action::ScanFolder(focus), ctx),
            Command::Expand => self.apply(Action::Toggle(focus), ctx),
            Command::Redline => self.apply(Action::LinkProcesses(focus), ctx),
            Command::Hangar => self.apply(Action::LinkProject(focus), ctx),
            Command::Move => self.ask_move(ctx),
            Command::Trash => self.apply(Action::AskTrash, ctx),
            Command::Inspector => self.show_inspector = !self.show_inspector,
            Command::FoldersOnly => {
                self.folders_only = !self.folders_only;
                self.rows_dirty = true;
            }
            Command::Sizes(mode) => {
                if self.size_mode != mode {
                    self.size_mode = mode;
                    self.size_mode_changed();
                }
            }
            Command::Theme(key) => {
                if !self.embedded {
                    self.theme = key;
                    apply_theme(ctx, key);
                }
            }
            Command::Info(_) => {}
            Command::Suite => self.suite_open = !self.embedded,
        }
    }

    fn top_bar(&mut self, ui: &mut egui::Ui) {
        let scanning = self.scanning();
        let ctx = ui.ctx().clone();
        egui::Panel::top("top").show(ui, |ui| {
            // macOS has the menus in the menu bar at the top of the screen, and inside another
            // app's window the host shows them.
            if !self.embedded && !cfg!(target_os = "macos") {
                let menus = self.menus();
                if let Some(id) = menu::show(ui, &menus) {
                    self.menu_action(&ctx, &id);
                }
            }
            ui.horizontal(|ui| {
                if ui
                    .button("Open Folder…")
                    .on_hover_text(ctx.format_shortcut(&OPEN_KEY))
                    .clicked()
                {
                    self.choose_folder(&ctx);
                }
                if scanning {
                    if ui.button("Stop").clicked() {
                        self.stop_scan();
                    }
                } else if ui
                    .add_enabled(self.root_path.is_some(), egui::Button::new("Rescan"))
                    .on_hover_text(ctx.format_shortcut(&RESCAN_KEY))
                    .clicked()
                    && let Some(p) = self.root_path.clone()
                {
                    self.start_scan(p);
                }
                ui.separator();
                ui.selectable_value(&mut self.tab, Tab::Volumes, "Volumes");
                ui.add_enabled_ui(self.tree.is_some(), |ui| {
                    ui.selectable_value(&mut self.tab, Tab::Tree, "Explorer");
                    ui.selectable_value(&mut self.tab, Tab::Largest, "Largest files");
                    ui.selectable_value(
                        &mut self.tab,
                        Tab::Repos,
                        format!("Git repos ({})", self.repos.len()),
                    );
                });
                ui.selectable_value(
                    &mut self.tab,
                    Tab::Bin,
                    if cfg!(windows) {
                        "Recycle Bin"
                    } else {
                        "Trash"
                    },
                );
                ui.separator();
                egui::ComboBox::from_id_salt("size-mode")
                    .selected_text(match self.size_mode {
                        SizeMode::OnDisk => "On disk",
                        SizeMode::Logical => "Logical",
                    })
                    .show_ui(ui, |ui| {
                        let mut changed = false;
                        changed |= ui
                            .selectable_value(&mut self.size_mode, SizeMode::OnDisk, "On disk")
                            .changed();
                        changed |= ui
                            .selectable_value(&mut self.size_mode, SizeMode::Logical, "Logical")
                            .changed();
                        if changed {
                            self.size_mode_changed();
                        }
                    })
                    .response
                    .on_hover_text(Col::Size.tip());
                if self.tab == Tab::Tree
                    && ui
                        .checkbox(&mut self.folders_only, "Folders only")
                        .changed()
                {
                    self.rows_dirty = true;
                }
                ui.checkbox(&mut self.show_inspector, "Inspector");
                if self.busy() {
                    ui.spinner();
                }
                ui.add(egui::Label::new(egui::RichText::new(&self.message).weak()).truncate());
            });
        });
    }

    fn status_bar(&mut self, ui: &mut egui::Ui) {
        egui::Panel::bottom("status").show(ui, |ui| {
            ui.horizontal(|ui| {
                if let Some(op) = &self.op {
                    ui.spinner();
                    ui.label(&op.label);
                    let n = op.files.load(Ordering::Relaxed);
                    if n > 0 {
                        ui.weak(format!("{} files copied", count(n as u64)));
                    }
                } else if self.scanning() {
                    let (items, bytes, current) = &self.progress_snapshot;
                    ui.spinner();
                    ui.monospace(format!(
                        "Scanning… {} items · {} · {:.1} s",
                        count(*items as u64),
                        size(*bytes),
                        self.elapsed
                    ));
                    ui.add(egui::Label::new(egui::RichText::new(current).weak()).truncate());
                } else if let Some(t) = &self.tree {
                    let r = t.root();
                    let when = if self.restored {
                        format!("scanned {}", ago(self.scanned_at, now()))
                    } else {
                        format!("scanned in {:.1} s", self.elapsed)
                    };
                    ui.monospace(format!(
                        "{} items · {} · {when}",
                        count(r.items()),
                        size(r.size(self.size_mode)),
                    ))
                    .on_hover_text(format!(
                        "Scanned {}. Rescan to bring it up to date.",
                        absolute(self.scanned_at)
                    ));
                    if self.cancelled {
                        ui.colored_label(
                            ui.visuals().warn_fg_color,
                            "· stopped early, totals are incomplete",
                        );
                    }
                    if !self.repos.is_empty() {
                        let probing = self.git_done < self.repos.len();
                        ui.weak(if probing {
                            format!("· reading git {}/{}", self.git_done, self.repos.len())
                        } else {
                            format!("· {} git repos", self.repos.len())
                        });
                    }
                    if !scan::git_available() {
                        ui.weak("· git not found: repo details are approximate");
                    }
                    let n = self.selected.len();
                    if n > 0 {
                        let total: u64 = self
                            .selected
                            .iter()
                            .map(|&i| t.nodes[i as usize].size(self.size_mode))
                            .sum();
                        ui.separator();
                        ui.label(format!("{n} selected · {}", size(total)));
                    }
                } else {
                    ui.weak("Ready");
                }
            });
        });
    }

    fn header(&self, ui: &mut egui::Ui) {
        let Some(t) = &self.tree else { return };
        let r = t.root();
        ui.horizontal(|ui| {
            ui.add(egui::Label::new(egui::RichText::new(t.root_path.display().to_string()).strong()).truncate());
            ui.separator();
            let stat = |ui: &mut egui::Ui, label: &str, value: String| {
                ui.weak(label);
                ui.monospace(value);
            };
            stat(ui, "Total", size(r.size(self.size_mode)));
            stat(ui, "Files", count(r.files));
            stat(ui, "Folders", count(r.dirs));
            stat(ui, "Last activity", ago(r.newest, now()));
            if r.unreadable > 0 {
                ui.colored_label(ui.visuals().error_fg_color, format!("🔒 {} unreadable", count(r.unreadable)))
                    .on_hover_text(if cfg!(target_os = "macos") {
                        "Some folders could not be read. Grant Full Disk Access in System Settings › Privacy & Security to include them."
                    } else {
                        "Some folders could not be read with your permissions."
                    });
            }
        });
        if let Some(v) = &self.root_volume {
            ui.horizontal(|ui| {
                ui.weak("Volume");
                ui.label(egui::RichText::new(&v.name).strong());
                capacity_bar(ui, v.used, v.total, Some(r.allocated), 260.0, 14.0);
                ui.monospace(format!("{} used · {} free of {}", size(v.used), size(v.free), size(v.total)));
                let elsewhere = v.used.saturating_sub(r.allocated);
                ui.weak(format!(
                    "· this scan {} ({} of used) · {} elsewhere on the volume",
                    size(r.allocated),
                    percent(r.allocated as f64 / v.used.max(1) as f64),
                    size(elsewhere)
                ))
                .on_hover_text(
                    "Space used outside the scanned folder: other users, system files, applications, caches, \
                     snapshots and purgeable space. Scan the volume from the Volumes tab to see it all.",
                );
            });
        }
    }

    fn empty_state(&mut self, ui: &mut egui::Ui) {
        ui.vertical_centered(|ui| {
            ui.add_space(ui.available_height() * 0.3);
            if self.scanning() {
                let (items, bytes, current) = self.progress_snapshot.clone();
                ui.spinner();
                ui.heading(format!(
                    "Scanning {}…",
                    self.root_path
                        .as_ref()
                        .map_or(String::new(), |p| p.file_name().map_or_else(
                            || p.display().to_string(),
                            |n| n.to_string_lossy().into_owned()
                        ))
                ));
                ui.monospace(format!("{} items · {}", count(items as u64), size(bytes)));
                ui.weak(current);
                if ui.button("Stop").clicked() {
                    self.stop_scan();
                }
            } else {
                ui.heading("Scan a folder to see where the space is going");
                ui.weak("Drop a folder on the window, choose one, or pick a volume.");
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    ui.add_space(ui.available_width() / 2.0 - 110.0);
                    if ui.button("Open Folder…").clicked() {
                        let ctx = ui.ctx().clone();
                        self.choose_folder(&ctx);
                    }
                    if ui.button("Volumes").clicked() {
                        self.tab = Tab::Volumes;
                    }
                });
                if !self.message.is_empty() {
                    ui.add_space(8.0);
                    ui.colored_label(ui.visuals().error_fg_color, &self.message);
                }
            }
        });
    }

    // MARK: volumes

    fn volumes_view(&mut self, ui: &mut egui::Ui, actions: &mut Vec<Action>) {
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.heading("Volumes");
            ui.weak("used and free space per disk; Scan walks a whole volume");
            if ui.small_button("Refresh").clicked() {
                self.refresh_volumes(true);
            }
        });
        if cfg!(target_os = "macos") {
            ui.weak(
                "APFS volumes in one container share their free space. Time Machine snapshots, caches and \
                 other purgeable items count as used until macOS reclaims them. Your home folder is on the Data volume.",
            );
        }
        ui.add_space(6.0);
        if self.volumes.is_empty() {
            ui.weak("No volumes found.");
            return;
        }
        let scanned = self
            .tree
            .as_ref()
            .map(|t| (t.root_path.clone(), t.root().allocated));
        let busy = self.busy();
        let volumes = self.volumes.clone();
        ui.style_mut().interaction.selectable_labels = false;
        TableBuilder::new(ui)
            .id_salt("volumes")
            .striped(true)
            .resizable(true)
            .cell_layout(egui::Layout::left_to_right(egui::Align::Center))
            .column(Column::initial(220.0).at_least(140.0).clip(true))
            .column(Column::initial(90.0).at_least(60.0))
            .column(Column::initial(380.0).at_least(240.0))
            .column(Column::initial(100.0).at_least(80.0))
            .column(Column::initial(100.0).at_least(80.0))
            .column(Column::initial(100.0).at_least(80.0))
            .column(Column::remainder().at_least(220.0).clip(true))
            .min_scrolled_height(0.0)
            .header(24.0, |mut h| {
                for label in ["Volume", "Type", "Used", "Total", "Free", "", "Mount point"] {
                    h.col(|ui| {
                        ui.label(egui::RichText::new(label).strong());
                    });
                }
            })
            .body(|mut body| {
                for v in &volumes {
                    let scan_here = scanned
                        .as_ref()
                        .filter(|(p, _)| {
                            self.root_volume
                                .as_ref()
                                .is_some_and(|rv| rv.mount == v.mount)
                                && p.starts_with(&v.mount)
                        })
                        .map(|(_, bytes)| *bytes);
                    body.row(34.0, |mut row| {
                        row.col(|ui| {
                            ui.label(egui::RichText::new("💽").color(folder_color(ui)));
                            ui.add(
                                egui::Label::new(egui::RichText::new(&v.name).strong()).truncate(),
                            );
                        });
                        row.col(|ui| {
                            ui.weak(&v.fs);
                        });
                        row.col(|ui| {
                            capacity_bar(ui, v.used, v.total, scan_here, 300.0, 16.0);
                        });
                        row.col(|ui| {
                            ui.monospace(size(v.total));
                        });
                        row.col(|ui| {
                            ui.monospace(size(v.free));
                        });
                        row.col(|ui| {
                            if ui
                                .add_enabled(!busy, egui::Button::new("Scan"))
                                .on_hover_text("Scan this whole volume")
                                .clicked()
                            {
                                actions.push(Action::ScanPath(v.mount.clone()));
                            }
                        });
                        row.col(|ui| {
                            ui.add(
                                egui::Label::new(
                                    egui::RichText::new(v.mount.display().to_string()).weak(),
                                )
                                .truncate(),
                            );
                            if let Some(bytes) = scan_here {
                                badge(ui, &format!("scanned {}", size(bytes)), PURPLE);
                            }
                        });
                    });
                }
            });
        ui.add_space(8.0);
        ui.weak("Used = everything on the volume. The purple part of a bar is what the current scan covers.");
    }

    // MARK: tables

    fn tree_table(&mut self, ui: &mut egui::Ui, actions: &mut Vec<Action>) {
        const COLS: [Col; 9] = [
            Col::Name,
            Col::Size,
            Col::Percent,
            Col::Items,
            Col::Activity,
            Col::Modified,
            Col::Perms,
            Col::Owner,
            Col::Git,
        ];
        let now = now();
        let mode = self.size_mode;
        let sort = self.sort;
        let items = self.item_menu();
        let mut header_clicks: Vec<Col> = Vec::new();
        // A selectable label takes a click as the start of a text selection, so a click or
        // right-click on a name would not reach its row.
        ui.style_mut().interaction.selectable_labels = false;
        let table = TableBuilder::new(ui)
            .id_salt("tree")
            .striped(true)
            .resizable(true)
            .sense(egui::Sense::click())
            .cell_layout(egui::Layout::left_to_right(egui::Align::Center))
            .column(Column::initial(360.0).at_least(180.0).clip(true))
            .column(Column::initial(150.0).at_least(120.0))
            .column(Column::initial(80.0).at_least(60.0))
            .column(Column::initial(80.0).at_least(60.0))
            .column(Column::initial(110.0).at_least(90.0))
            .column(Column::initial(110.0).at_least(90.0))
            .column(Column::initial(100.0).at_least(80.0))
            .column(Column::initial(120.0).at_least(80.0).clip(true))
            .column(Column::remainder().at_least(160.0).clip(true))
            .min_scrolled_height(0.0)
            .header(24.0, |mut h| {
                for col in COLS {
                    h.col(|ui| {
                        if header_button(ui, col, sort).clicked() {
                            header_clicks.push(col);
                        }
                    });
                }
            });
        let Self {
            tree,
            rows,
            expanded,
            owners,
            selected,
            ..
        } = self;
        let Some(tree) = tree.as_ref() else { return };
        table.body(|body| {
            body.rows(ROW_HEIGHT, rows.len(), |mut row| {
                let (idx, depth) = rows[row.index()];
                let n = &tree.nodes[idx as usize];
                let in_sel = selected.contains(&idx);
                row.set_selected(in_sel);
                row.col(|ui| {
                    ui.add_space(depth as f32 * 16.0);
                    if n.is_dir() && !n.is_skipped {
                        let arrow = if expanded.contains(&idx) {
                            "▾"
                        } else {
                            "▸"
                        };
                        if ui
                            .add(egui::Button::new(arrow).frame(false).small())
                            .clicked()
                        {
                            actions.push(Action::Toggle(idx));
                        }
                    } else {
                        ui.add_space(22.0);
                    }
                    name_cell(ui, tree, idx, now);
                });
                row.col(|ui| size_cell(ui, n.size(mode), tree.percent_of_parent(idx, mode), true));
                row.col(|ui| {
                    ui.weak(percent(tree.percent_of_parent(idx, mode)));
                });
                row.col(|ui| {
                    if n.is_dir() {
                        ui.weak(count(n.items()));
                    }
                });
                row.col(|ui| date_cell(ui, n.newest, now));
                row.col(|ui| date_cell(ui, n.modified, now));
                row.col(|ui| perm_cell(ui, tree, idx));
                row.col(|ui| {
                    let owner = owners
                        .entry(idx)
                        .or_insert_with(|| scan::owner(&tree.path(idx), n.uid, n.gid));
                    ui.add(egui::Label::new(egui::RichText::new(owner.as_str()).weak()).truncate());
                });
                row.col(|ui| git_cell(ui, n, now));
                row_interactions(&row, n, idx, in_sel, &items, actions);
            });
        });
        for col in header_clicks {
            self.click_sort(Tab::Tree, col);
        }
    }

    fn largest_table(&mut self, ui: &mut egui::Ui, actions: &mut Vec<Action>) {
        const COLS: [Col; 6] = [
            Col::Name,
            Col::Size,
            Col::Modified,
            Col::Perms,
            Col::Owner,
            Col::Path,
        ];
        let now = now();
        let mode = self.size_mode;
        let sort = self.sort_largest;
        let items = self.item_menu();
        let Self {
            tree,
            largest,
            owners,
            selected,
            ..
        } = self;
        let Some(tree) = tree.as_ref() else { return };
        let total: u64 = largest
            .iter()
            .map(|&i| tree.nodes[i as usize].size(mode))
            .sum();
        let root_size = tree.root().size(mode).max(1);
        ui.horizontal(|ui| {
            ui.weak(format!("The {} largest files", largest.len()));
            ui.separator();
            ui.weak(format!(
                "together {} · {} of the scan",
                size(total),
                percent(total as f64 / root_size as f64)
            ));
        });
        let mut header_clicks: Vec<Col> = Vec::new();
        let root_path = tree.root_path.clone();
        // Clicks on a name go to its row, as in the explorer.
        ui.style_mut().interaction.selectable_labels = false;
        TableBuilder::new(ui)
            .id_salt("largest")
            .striped(true)
            .resizable(true)
            .sense(egui::Sense::click())
            .cell_layout(egui::Layout::left_to_right(egui::Align::Center))
            .column(Column::initial(300.0).at_least(160.0).clip(true))
            .column(Column::initial(100.0).at_least(80.0))
            .column(Column::initial(110.0).at_least(90.0))
            .column(Column::initial(100.0).at_least(80.0))
            .column(Column::initial(120.0).at_least(80.0).clip(true))
            .column(Column::remainder().at_least(200.0).clip(true))
            .min_scrolled_height(0.0)
            .header(24.0, |mut h| {
                for col in COLS {
                    h.col(|ui| {
                        if header_button(ui, col, sort).clicked() {
                            header_clicks.push(col);
                        }
                    });
                }
            })
            .body(|body| {
                body.rows(ROW_HEIGHT, largest.len(), |mut row| {
                    let idx = largest[row.index()];
                    let n = &tree.nodes[idx as usize];
                    let in_sel = selected.contains(&idx);
                    row.set_selected(in_sel);
                    row.col(|ui| name_cell(ui, tree, idx, now));
                    row.col(|ui| size_cell(ui, n.size(mode), 0.0, false));
                    row.col(|ui| date_cell(ui, n.modified, now));
                    row.col(|ui| perm_cell(ui, tree, idx));
                    row.col(|ui| {
                        let owner = owners
                            .entry(idx)
                            .or_insert_with(|| scan::owner(&tree.path(idx), n.uid, n.gid));
                        ui.add(
                            egui::Label::new(egui::RichText::new(owner.as_str()).weak()).truncate(),
                        );
                    });
                    row.col(|ui| {
                        let p = tree.path(idx);
                        let folder = p.parent().unwrap_or(&p);
                        let rel = folder.strip_prefix(&root_path).unwrap_or(folder);
                        let text = if rel.as_os_str().is_empty() {
                            ".".to_string()
                        } else {
                            format!(".{}{}", std::path::MAIN_SEPARATOR, rel.display())
                        };
                        ui.add(egui::Label::new(egui::RichText::new(text).weak()).truncate())
                            .on_hover_text(p.display().to_string());
                    });
                    row_interactions(&row, n, idx, in_sel, &items, actions);
                });
            });
        for col in header_clicks {
            self.click_sort(Tab::Largest, col);
        }
    }

    fn repos_table(&mut self, ui: &mut egui::Ui, actions: &mut Vec<Action>) {
        const COLS: [Col; 9] = [
            Col::Name,
            Col::Branch,
            Col::Git,
            Col::Changes,
            Col::Size,
            Col::GitDir,
            Col::Activity,
            Col::Remote,
            Col::Path,
        ];
        let now = now();
        let mode = self.size_mode;
        let sort = self.sort_repos;
        let items = self.item_menu();
        let Self {
            tree,
            repos,
            selected,
            ..
        } = self;
        let Some(tree) = tree.as_ref() else { return };
        if repos.is_empty() {
            ui.vertical_centered(|ui| {
                ui.add_space(40.0);
                ui.heading("No git repositories found");
                ui.weak("Folders that contain a .git entry show up here.");
            });
            return;
        }
        let total: u64 = repos
            .iter()
            .map(|&i| tree.nodes[i as usize].size(mode))
            .sum();
        let history: u64 = repos
            .iter()
            .filter_map(|&i| tree.git_dir(i))
            .map(|d| tree.nodes[d as usize].size(mode))
            .sum();
        ui.horizontal(|ui| {
            ui.weak(format!("{} repositories", repos.len()));
            ui.separator();
            ui.weak(format!(
                "repos {} · of which .git history {}",
                size(total),
                size(history)
            ));
        });
        let mut header_clicks: Vec<Col> = Vec::new();
        // Clicks on a name go to its row, as in the explorer.
        ui.style_mut().interaction.selectable_labels = false;
        TableBuilder::new(ui)
            .id_salt("repos")
            .striped(true)
            .resizable(true)
            .sense(egui::Sense::click())
            .cell_layout(egui::Layout::left_to_right(egui::Align::Center))
            .column(Column::initial(220.0).at_least(140.0).clip(true))
            .column(Column::initial(140.0).at_least(90.0).clip(true))
            .column(Column::initial(120.0).at_least(90.0))
            .column(Column::initial(80.0).at_least(60.0))
            .column(Column::initial(90.0).at_least(70.0))
            .column(Column::initial(90.0).at_least(70.0))
            .column(Column::initial(110.0).at_least(90.0))
            .column(Column::initial(260.0).at_least(120.0).clip(true))
            .column(Column::remainder().at_least(160.0).clip(true))
            .min_scrolled_height(0.0)
            .header(24.0, |mut h| {
                for col in COLS {
                    h.col(|ui| {
                        let label = if col == Col::Git {
                            "Last commit"
                        } else {
                            col.label()
                        };
                        let text = if sort.col == col {
                            format!("{label} {}", if sort.desc { "▼" } else { "▲" })
                        } else {
                            label.to_string()
                        };
                        if ui
                            .add(egui::Button::new(egui::RichText::new(text).strong()).frame(false))
                            .clicked()
                        {
                            header_clicks.push(col);
                        }
                    });
                }
            })
            .body(|body| {
                body.rows(ROW_HEIGHT, repos.len(), |mut row| {
                    let idx = repos[row.index()];
                    let n = &tree.nodes[idx as usize];
                    let in_sel = selected.contains(&idx);
                    row.set_selected(in_sel);
                    row.col(|ui| {
                        ui.label(egui::RichText::new("📁").color(folder_color(ui)));
                        ui.add(egui::Label::new(&n.name).truncate());
                    });
                    row.col(|ui| match &n.git {
                        Some(g) => {
                            ui.add(egui::Label::new(&g.branch).truncate());
                            if g.detached {
                                badge(ui, "detached", ORANGE);
                            }
                        }
                        None => {
                            ui.spinner();
                        }
                    });
                    row.col(|ui| match n.git.as_ref().and_then(|g| g.last_commit) {
                        Some(d) => date_cell(ui, d, now),
                        None => {
                            ui.weak("—");
                        }
                    });
                    row.col(|ui| {
                        if let Some(g) = &n.git {
                            match g.changed {
                                Some(0) => {
                                    ui.colored_label(GREEN, "clean");
                                }
                                Some(c) => {
                                    ui.colored_label(ORANGE, format!("● {c}"))
                                        .on_hover_text("Changed or untracked files");
                                }
                                None => {
                                    ui.weak("?");
                                }
                            }
                        }
                    });
                    row.col(|ui| {
                        ui.monospace(size(n.size(mode)));
                    });
                    row.col(|ui| {
                        let s = tree.git_dir(idx).map_or("—".to_string(), |d| {
                            size(tree.nodes[d as usize].size(mode))
                        });
                        ui.weak(egui::RichText::new(s).monospace());
                    });
                    row.col(|ui| date_cell(ui, n.newest, now));
                    row.col(|ui| {
                        let remote = n.git.as_ref().map(|g| g.remote.as_str()).unwrap_or("");
                        ui.add(egui::Label::new(egui::RichText::new(remote).weak()).truncate());
                    });
                    row.col(|ui| {
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(tree.path(idx).display().to_string()).weak(),
                            )
                            .truncate(),
                        );
                    });
                    row_interactions(&row, n, idx, in_sel, &items, actions);
                });
            });
        for col in header_clicks {
            self.click_sort(Tab::Repos, col);
        }
    }

    // MARK: inspector

    fn inspector(&mut self, ui: &mut egui::Ui) {
        let mut clicked: Option<String> = None;
        let mode = self.size_mode;
        let now = now();
        let multi = self.selected.len() > 1;
        let idx = self.focus().unwrap_or(0);
        let owner = if multi {
            String::new()
        } else {
            self.owner_of(idx)
        };
        // The buttons are the Edit menu's items that act on what is shown here; Move and Trash
        // get a row of their own.
        let (mut buttons, mut changes) = (Vec::new(), Vec::new());
        for item in self.item_menu() {
            if let MenuItem::Action {
                id, label, enabled, ..
            } = item
                && INSPECTOR_ITEMS.contains(&id.as_str())
            {
                let row = if id == "edit.move" || id == "edit.trash" {
                    &mut changes
                } else {
                    &mut buttons
                };
                row.push((id, label, enabled));
            }
        }
        let Some(tree) = &self.tree else { return };
        let Some(n) = tree.nodes.get(idx as usize) else {
            return;
        };
        let path = tree.path(idx);
        let selected = &self.selected;
        egui::Panel::right("inspector")
            .resizable(true)
            .default_size(360.0)
            .show(ui, |ui| {
                egui::ScrollArea::vertical().show(ui, |ui| {
                    ui.add_space(4.0);
                    if multi {
                        let (mut disk, mut logical, mut files, mut dirs) = (0u64, 0u64, 0u64, 0u64);
                        for &i in selected {
                            let s = &tree.nodes[i as usize];
                            disk += s.allocated;
                            logical += s.logical;
                            if s.is_dir() {
                                files += s.files;
                                dirs += 1 + s.dirs;
                            } else {
                                files += 1;
                            }
                        }
                        ui.heading(format!("{} items selected", selected.len()));
                        egui::Grid::new("multi").num_columns(2).spacing([16.0, 4.0]).show(ui, |ui| {
                            kv(ui, "On disk", size(disk));
                            kv(ui, "Logical", size(logical));
                            kv(ui, "Files", count(files));
                            kv(ui, "Folders", count(dirs));
                        });
                        ui.add_space(6.0);
                        section(ui, "Selected");
                        for &i in selected.iter().take(30) {
                            ui.add(egui::Label::new(egui::RichText::new(&tree.nodes[i as usize].name).weak()).truncate());
                        }
                        if selected.len() > 30 {
                            ui.weak(format!("… and {} more", selected.len() - 30));
                        }
                    } else {
                        ui.horizontal(|ui| {
                            ui.label(egui::RichText::new(icon_for(n)).heading().color(if n.is_dir() {
                                folder_color(ui)
                            } else {
                                ui.visuals().weak_text_color()
                            }));
                            ui.add(egui::Label::new(egui::RichText::new(&n.name).heading()).truncate());
                        });
                        ui.add(egui::Label::new(egui::RichText::new(path.display().to_string()).weak()).wrap());
                        ui.label(kind_text(n));
                        if n.is_skipped {
                            ui.weak("Another volume or pseudo filesystem: not scanned, scan it from the Volumes tab.");
                        }
                        ui.add_space(6.0);

                        section(ui, "Size");
                        egui::Grid::new("size").num_columns(2).spacing([16.0, 4.0]).show(ui, |ui| {
                            kv(ui, "On disk", size(n.allocated));
                            kv(ui, "Logical", size(n.logical));
                            if n.logical > n.allocated && n.allocated > 0 {
                                kv(ui, "Saved on disk", size(n.logical - n.allocated));
                            }
                            if idx != 0 {
                                kv(ui, "Of parent", percent(tree.percent_of_parent(idx, mode)));
                                let root = tree.root().size(mode).max(1);
                                kv(ui, "Of scan", percent(n.size(mode) as f64 / root as f64));
                            }
                            if n.is_dir() {
                                kv(ui, "Files", count(n.files));
                                kv(ui, "Folders", count(n.dirs));
                                if n.unreadable > 0 {
                                    ui.label("Unreadable");
                                    ui.colored_label(ui.visuals().error_fg_color, count(n.unreadable));
                                    ui.end_row();
                                }
                            }
                        });
                        if n.hard_dup {
                            ui.weak("Hard link to a file counted elsewhere; counted as 0 here.");
                        }
                        ui.add_space(6.0);

                        section(ui, "Dates");
                        egui::Grid::new("dates").num_columns(2).spacing([16.0, 4.0]).show(ui, |ui| {
                            kv(ui, "Modified", format!("{}  ({})", absolute(n.modified), ago(n.modified, now)));
                            if n.is_dir() {
                                kv(
                                    ui,
                                    "Last activity inside",
                                    format!("{}  ({})", absolute(n.newest), ago(n.newest, now)),
                                );
                            }
                        });
                        if n.is_dir() && now - n.newest > STALE_SECS {
                            ui.weak("💤 Nothing in here changed in over a year.");
                        }
                        ui.add_space(6.0);

                        section(ui, "Permissions");
                        egui::Grid::new("perms").num_columns(2).spacing([16.0, 4.0]).show(ui, |ui| {
                            let perms = scan::perm_string(n.kind, n.mode, n.attrs);
                            if cfg!(windows) {
                                kv(ui, "Attributes", perms);
                                kv(ui, "Owner", owner.clone());
                            } else {
                                ui.label("Mode");
                                ui.monospace(format!("{perms}  {}", scan::octal_string(n.mode)));
                                ui.end_row();
                                let (u, g) = owner.split_once(':').unwrap_or((owner.as_str(), ""));
                                kv(ui, "Owner", format!("{u} ({})", n.uid));
                                kv(ui, "Group", format!("{g} ({})", n.gid));
                            }
                            kv(ui, "You can write", if scan::can_write(&path) { "Yes".into() } else { "No".into() });
                        });
                        ui.add_space(6.0);

                        if n.is_git {
                            section(ui, "Git repository");
                            egui::Grid::new("git").num_columns(2).spacing([16.0, 4.0]).show(ui, |ui| {
                                match &n.git {
                                    Some(g) => {
                                        kv(
                                            ui,
                                            "Branch",
                                            format!("{}{}", g.branch, if g.detached { " (detached)" } else { "" }),
                                        );
                                        if let Some(d) = g.last_commit {
                                            kv(ui, "Last commit", format!("{}  ({})", absolute(d), ago(d, now)));
                                        }
                                        if !g.subject.is_empty() {
                                            ui.label("Message");
                                            ui.add(egui::Label::new(&g.subject).wrap());
                                            ui.end_row();
                                        }
                                        let wt = match (g.fallback, g.changed) {
                                            (true, _) | (false, None) => "unknown (git not available)".to_string(),
                                            (false, Some(0)) => "Clean".into(),
                                            (false, Some(c)) => format!("{c} changed or untracked"),
                                        };
                                        kv(ui, "Working tree", wt);
                                        if !g.remote.is_empty() {
                                            ui.label("Remote");
                                            ui.add(egui::Label::new(&g.remote).wrap());
                                            ui.end_row();
                                        }
                                    }
                                    None => {
                                        ui.label("Reading…");
                                        ui.spinner();
                                        ui.end_row();
                                    }
                                }
                                if let Some(d) = tree.git_dir(idx) {
                                    kv(ui, ".git folder", size(tree.nodes[d as usize].size(mode)));
                                }
                            });
                            ui.add_space(6.0);
                        }
                    }

                    section(ui, "Actions");
                    for row in [&buttons, &changes] {
                        ui.horizontal_wrapped(|ui| {
                            for (id, label, enabled) in row {
                                let mut r = ui.add_enabled(*enabled, egui::Button::new(label));
                                match id.as_str() {
                                    "edit.redline" => r = r.on_hover_text(REDLINE_TIP),
                                    "edit.hangar" => r = r.on_hover_text(HANGAR_TIP),
                                    _ => {}
                                }
                                if r.clicked() {
                                    clicked = Some(id.clone());
                                }
                            }
                        });
                    }
                });
            });
        if let Some(id) = clicked {
            let ctx = ui.ctx().clone();
            self.menu_action(&ctx, &id);
        }
    }

    fn owner_of(&mut self, idx: u32) -> String {
        let Some(tree) = &self.tree else {
            return String::new();
        };
        self.owners
            .entry(idx)
            .or_insert_with(|| {
                let n = &tree.nodes[idx as usize];
                scan::owner(&tree.path(idx), n.uid, n.gid)
            })
            .clone()
    }

    fn trash_dialog(&mut self, ctx: &egui::Context) {
        if !self.confirm_trash {
            return;
        }
        let targets = self.operation_targets();
        let Some(tree) = &self.tree else {
            self.confirm_trash = false;
            return;
        };
        if targets.is_empty() {
            self.confirm_trash = false;
            return;
        }
        let total: u64 = targets
            .iter()
            .map(|(i, _)| tree.nodes[*i as usize].size(self.size_mode))
            .sum();
        let items: u64 = targets
            .iter()
            .map(|(i, _)| {
                let n = &tree.nodes[*i as usize];
                if n.is_dir() { n.items() } else { 1 }
            })
            .sum();
        let title = if targets.len() == 1 {
            format!(
                "Move “{}” to the Trash?",
                tree.nodes[targets[0].0 as usize].name
            )
        } else {
            format!("Move {} items to the Trash?", targets.len())
        };
        let mut decision: Option<OpKind> = None;
        let mut cancel = false;
        let modal = egui::Modal::new(egui::Id::unique("trash")).show(ctx, |ui| {
            ui.set_width(480.0);
            ui.heading(title);
            ui.label(format!("{} · {} items", size(total), count(items)));
            for (_, p) in targets.iter().take(8) {
                ui.add(
                    egui::Label::new(egui::RichText::new(p.display().to_string()).weak())
                        .truncate(),
                );
            }
            if targets.len() > 8 {
                ui.weak(format!("… and {} more", targets.len() - 8));
            }
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if ui.button("Cancel").clicked() {
                    cancel = true;
                }
                let trash = egui::Button::new(
                    egui::RichText::new("Move to Trash").color(egui::Color32::WHITE),
                )
                .fill(egui::Color32::from_rgb(0xC9, 0x3C, 0x3C));
                if ui.add(trash).clicked() {
                    decision = Some(OpKind::Trash);
                }
                if ui
                    .button("Delete permanently")
                    .on_hover_text("Skips the Trash: faster for huge folders, cannot be undone")
                    .clicked()
                {
                    decision = Some(OpKind::Delete);
                }
            });
        });
        if modal.should_close() {
            cancel = true;
        }
        if let Some(kind) = decision {
            self.start_op(kind);
        } else if cancel {
            self.confirm_trash = false;
        }
    }
}

// MARK: cells

fn header_button(ui: &mut egui::Ui, col: Col, sort: Sort) -> egui::Response {
    let text = if sort.col == col {
        format!("{} {}", col.label(), if sort.desc { "▼" } else { "▲" })
    } else {
        col.label().to_string()
    };
    let r = ui.add(egui::Button::new(egui::RichText::new(text).strong()).frame(false));
    if col.tip().is_empty() {
        r
    } else {
        r.on_hover_text(col.tip())
    }
}

/// Clicks on a row of the explorer, the largest files or the git repos. Right-click makes the
/// row the selection, or the anchor of it, and opens the Edit menu for it.
fn row_interactions(
    row: &TableRow<'_, '_>,
    node: &scan::Node,
    idx: u32,
    in_sel: bool,
    items: &[MenuItem],
    actions: &mut Vec<Action>,
) {
    let r = row.response();
    let m = r.ctx.input(|i| i.modifiers);
    if r.clicked() {
        actions.push(Action::Select {
            idx,
            toggle: m.command,
            range: m.shift,
        });
    }
    if r.secondary_clicked() {
        actions.push(if in_sel {
            Action::Anchor(idx)
        } else {
            Action::Select {
                idx,
                toggle: false,
                range: false,
            }
        });
    }
    if r.double_clicked() {
        actions.push(if node.is_dir() {
            Action::Toggle(idx)
        } else {
            Action::Reveal(idx)
        });
    }
    r.context_menu(|ui| {
        if let Some(id) = menu::items(ui, items) {
            actions.push(Action::Menu(id));
        }
    });
}

fn folder_color(ui: &egui::Ui) -> egui::Color32 {
    if ui.visuals().dark_mode {
        egui::Color32::from_rgb(0x5B, 0xA8, 0xF5)
    } else {
        egui::Color32::from_rgb(0x1E, 0x6F, 0xD9)
    }
}

fn icon_for(n: &scan::Node) -> &'static str {
    match n.kind {
        Kind::Dir => "📁",
        Kind::File => "📄",
        Kind::Symlink => "🔗",
        Kind::Other => "▫",
    }
}

fn kind_text(n: &scan::Node) -> &'static str {
    match n.kind {
        Kind::Dir if n.is_git => "Folder (git repository)",
        Kind::Dir => "Folder",
        Kind::File => "File",
        Kind::Symlink => "Symbolic link",
        Kind::Other => "Special file",
    }
}

fn name_cell(ui: &mut egui::Ui, tree: &Tree, idx: u32, now: i64) {
    let n = &tree.nodes[idx as usize];
    let stale = n.is_dir() && !n.is_skipped && now - n.newest > STALE_SECS;
    let icon_color = match n.kind {
        Kind::Dir if stale || n.is_skipped => ui.visuals().weak_text_color(),
        Kind::Dir => folder_color(ui),
        _ => ui.visuals().weak_text_color(),
    };
    ui.label(egui::RichText::new(icon_for(n)).color(icon_color));
    let mut text = egui::RichText::new(&n.name);
    if stale || n.is_skipped {
        text = text.weak();
    }
    ui.add(egui::Label::new(text).truncate());
    if n.is_git {
        let label = n.git.as_ref().map_or("git", |g| g.branch.as_str());
        badge(ui, label, PURPLE);
    }
    if n.is_unreadable {
        ui.label("🔒")
            .on_hover_text("Not readable with your permissions");
    }
    if n.is_skipped {
        badge(ui, "other volumes", ui.visuals().weak_text_color());
    }
    if n.hard_dup {
        badge(ui, "hard link", ui.visuals().weak_text_color());
    }
    if stale {
        ui.weak("💤")
            .on_hover_text("Nothing in here changed in the last year");
    }
}

fn badge(ui: &mut egui::Ui, text: &str, color: egui::Color32) {
    egui::Frame::new()
        .fill(color.gamma_multiply(0.2))
        .corner_radius(egui::CornerRadius::same(6))
        .inner_margin(egui::Margin::symmetric(5, 1))
        .show(ui, |ui| {
            ui.label(egui::RichText::new(text).small().color(color));
        });
}

/// Level colour: green while there is room, orange from 80%, red from 92%.
fn level_color(fraction: f64) -> egui::Color32 {
    if fraction >= 0.92 {
        RED
    } else if fraction >= 0.80 {
        ORANGE
    } else {
        GREEN
    }
}

/// A capacity indicator: rounded track, filled by `used / total` in a level colour, with the
/// optional `highlight` bytes (the current scan) drawn as a purple segment at the start and
/// the percentage printed on the bar.
fn capacity_bar(
    ui: &mut egui::Ui,
    used: u64,
    total: u64,
    highlight: Option<u64>,
    width: f32,
    height: f32,
) {
    let frac = if total == 0 {
        0.0
    } else {
        used as f64 / total as f64
    };
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(width, height), egui::Sense::hover());
    let painter = ui.painter();
    let radius = egui::CornerRadius::same((height / 2.0) as u8);
    let track = if ui.visuals().dark_mode {
        egui::Color32::from_gray(0x3A)
    } else {
        egui::Color32::from_gray(0xD8)
    };
    painter.rect_filled(rect, radius, track);
    let fill_w = (rect.width() * frac.clamp(0.0, 1.0) as f32).max(if used > 0 { 3.0 } else { 0.0 });
    let fill = egui::Rect::from_min_size(rect.min, egui::vec2(fill_w, rect.height()));
    painter.rect_filled(fill, radius, level_color(frac));
    if let Some(h) = highlight.filter(|&h| h > 0 && total > 0) {
        let hw = (rect.width() * (h as f64 / total as f64).clamp(0.0, 1.0) as f32).max(3.0);
        let hr = egui::Rect::from_min_size(rect.min, egui::vec2(hw.min(fill_w), rect.height()));
        painter.rect_filled(hr, radius, PURPLE);
    }
    // Tick marks every 10% give it the segmented look of a gauge.
    for i in 1..10 {
        let x = rect.min.x + rect.width() * i as f32 / 10.0;
        painter.line_segment(
            [
                egui::pos2(x, rect.min.y + 2.0),
                egui::pos2(x, rect.max.y - 2.0),
            ],
            egui::Stroke::new(1.0, track.gamma_multiply(1.6)),
        );
    }
    let label = format!("{:.0}%", frac * 100.0);
    let font = egui::FontId::proportional((height - 4.0).max(9.0));
    let text_color = egui::Color32::WHITE;
    painter.text(
        egui::pos2(rect.max.x - 6.0, rect.center().y),
        egui::Align2::RIGHT_CENTER,
        &label,
        font.clone(),
        if frac > 0.85 {
            text_color
        } else {
            ui.visuals().text_color()
        },
    );
    if frac >= 0.12 {
        painter.text(
            egui::pos2(rect.min.x + 6.0, rect.center().y),
            egui::Align2::LEFT_CENTER,
            size(used),
            font,
            text_color,
        );
    }
    resp.on_hover_text(match highlight {
        Some(h) if h > 0 => format!(
            "{} used of {} ({})\nof which this scan: {}",
            size(used),
            size(total),
            label,
            size(h)
        ),
        _ => format!("{} used of {} ({label})", size(used), size(total)),
    });
}

fn size_cell(ui: &mut egui::Ui, bytes: u64, fraction: f64, bar: bool) {
    if bar {
        let (rect, _) = ui.allocate_exact_size(egui::vec2(70.0, 7.0), egui::Sense::hover());
        let painter = ui.painter();
        painter.rect_filled(
            rect,
            egui::CornerRadius::same(3),
            ui.visuals().faint_bg_color.gamma_multiply(1.5),
        );
        let color = if fraction >= 0.5 {
            RED
        } else if fraction >= 0.2 {
            ORANGE
        } else {
            folder_color(ui)
        };
        let w = (rect.width() * fraction.clamp(0.0, 1.0) as f32).max(2.0);
        painter.rect_filled(
            egui::Rect::from_min_size(rect.min, egui::vec2(w, rect.height())),
            egui::CornerRadius::same(3),
            color,
        );
    }
    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
        ui.monospace(size(bytes))
            .on_hover_text(format!("{} bytes", count(bytes)));
    });
}

fn date_cell(ui: &mut egui::Ui, secs: i64, now: i64) {
    let text = ago(secs, now);
    let r = if now - secs > STALE_SECS {
        ui.weak(text)
    } else {
        ui.label(text)
    };
    r.on_hover_text(absolute(secs));
}

fn perm_cell(ui: &mut egui::Ui, tree: &Tree, idx: u32) {
    let n = &tree.nodes[idx as usize];
    let text = egui::RichText::new(scan::perm_string(n.kind, n.mode, n.attrs)).monospace();
    ui.label(text).on_hover_text(if cfg!(windows) {
        Col::Perms.tip().to_string()
    } else {
        format!("Octal {}", scan::octal_string(n.mode))
    });
}

fn git_cell(ui: &mut egui::Ui, n: &scan::Node, now: i64) {
    if !n.is_git {
        return;
    }
    match &n.git {
        Some(g) => {
            ui.add(egui::Label::new(&g.branch).truncate());
            match g.changed {
                Some(0) if !g.fallback => {
                    ui.colored_label(GREEN, "✓")
                        .on_hover_text("Working tree clean");
                }
                Some(c) if c > 0 => {
                    ui.colored_label(ORANGE, format!("● {c}"))
                        .on_hover_text("Changed or untracked files");
                }
                _ => {}
            }
            if let Some(d) = g.last_commit {
                ui.weak(ago(d, now)).on_hover_text(format!(
                    "Last commit {}\n{}",
                    absolute(d),
                    g.subject
                ));
            }
        }
        None => {
            ui.spinner();
            ui.weak("reading…");
        }
    }
}

fn section(ui: &mut egui::Ui, title: &str) {
    ui.label(egui::RichText::new(title).strong());
}

fn kv(ui: &mut egui::Ui, key: &str, value: String) {
    ui.label(key);
    ui.monospace(value);
    ui.end_row();
}

// MARK: helpers

fn apply_theme(ctx: &egui::Context, theme: &str) {
    use egui::{Theme, ThemePreference, Visuals};
    ctx.set_visuals_of(Theme::Dark, Visuals::dark());
    ctx.set_visuals_of(Theme::Light, Visuals::light());
    match theme {
        "dark" => ctx.set_theme(ThemePreference::Dark),
        "light" => ctx.set_theme(ThemePreference::Light),
        _ => ctx.set_theme(ThemePreference::System),
    }
}

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

/// "812 MB", "1.4 GB": decimal units like Finder and Explorer.
pub fn size(bytes: u64) -> String {
    let b = bytes as f64;
    if b >= 1e12 {
        format!("{:.2} TB", b / 1e12)
    } else if b >= 1e9 {
        format!("{:.1} GB", b / 1e9)
    } else if b >= 1e6 {
        format!("{:.0} MB", b / 1e6)
    } else if b >= 1e3 {
        format!("{:.0} KB", b / 1e3)
    } else {
        format!("{bytes} B")
    }
}

/// 1234567 → "1,234,567".
pub fn count(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

pub fn percent(f: f64) -> String {
    let p = f * 100.0;
    if p < 10.0 {
        format!("{p:.1}%")
    } else {
        format!("{p:.0}%")
    }
}

/// "3 days ago", "2 years ago"; "—" for an unknown time.
pub fn ago(secs: i64, now: i64) -> String {
    if secs <= 0 {
        return "—".into();
    }
    let d = now - secs;
    let plural = |n: i64, unit: &str| {
        if n == 1 {
            format!("1 {unit} ago")
        } else {
            format!("{n} {unit}s ago")
        }
    };
    match d {
        // An hour of slack: another machine's clock, or a file written since `now`.
        i64::MIN..=-3600 => "in the future".into(),
        -3599..=59 => "just now".into(),
        60..=3599 => plural(d / 60, "minute"),
        3600..=86_399 => plural(d / 3600, "hour"),
        86_400..=172_799 => "yesterday".into(),
        172_800..=2_591_999 => plural(d / 86_400, "day"),
        2_592_000..=31_535_999 => plural(d / 2_592_000, "month"),
        _ => plural(d / 31_536_000, "year"),
    }
}

/// Local date and time, "2026-11-01 16:45".
pub fn absolute(secs: i64) -> String {
    match local_time(secs) {
        Some([y, mo, d, h, mi]) if secs > 0 => format!("{y:04}-{mo:02}-{d:02} {h:02}:{mi:02}"),
        _ => "—".into(),
    }
}

/// Year, month, day, hour and minute in this computer's time zone.
#[cfg(unix)]
fn local_time(secs: i64) -> Option<[i32; 5]> {
    let secs = libc::time_t::try_from(secs).ok()?;
    // SAFETY: tm is plain data for which zero is valid, and localtime_r only writes into it.
    let mut t: libc::tm = unsafe { std::mem::zeroed() };
    if unsafe { libc::localtime_r(&secs, &mut t) }.is_null() {
        return None;
    }
    Some([
        t.tm_year + 1900,
        t.tm_mon + 1,
        t.tm_mday,
        t.tm_hour,
        t.tm_min,
    ])
}

#[cfg(windows)]
fn local_time(secs: i64) -> Option<[i32; 5]> {
    use windows_sys::Win32::Foundation::{FILETIME, SYSTEMTIME};
    use windows_sys::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime};
    // Windows counts 100 ns from 1601.
    let ticks = secs.checked_add(11_644_473_600)?.checked_mul(10_000_000)?;
    let file = FILETIME {
        dwLowDateTime: ticks as u32,
        dwHighDateTime: (ticks >> 32) as u32,
    };
    // SAFETY: SYSTEMTIME is plain data for which zero is valid; a null time zone means the current one.
    let (mut utc, mut t): (SYSTEMTIME, SYSTEMTIME) = unsafe { std::mem::zeroed() };
    let ok = unsafe {
        FileTimeToSystemTime(&file, &mut utc) != 0
            && SystemTimeToTzSpecificLocalTime(std::ptr::null(), &utc, &mut t) != 0
    };
    ok.then(|| [t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute].map(i32::from))
}

/// Select the item in Finder, Explorer or the Linux file manager.
fn reveal(path: &Path) {
    let spawned = if cfg!(target_os = "macos") {
        scan::quiet_cmd("open").arg("-R").arg(path).spawn()
    } else if cfg!(windows) {
        scan::quiet_cmd("explorer")
            .arg(format!("/select,{}", path.display()))
            .spawn()
    } else {
        let (uri, parent) = (file_uri(path), path.parent().unwrap_or(path).to_path_buf());
        // Waits for the file manager's answer, so not on the UI thread.
        std::thread::spawn(move || {
            // Nautilus, Dolphin, Nemo, Thunar and others select the item when asked over D-Bus.
            let shown = scan::quiet_cmd("dbus-send")
                .args(["--session", "--print-reply", "--reply-timeout=5000"])
                .args([
                    "--dest=org.freedesktop.FileManager1",
                    "/org/freedesktop/FileManager1",
                ])
                .arg("org.freedesktop.FileManager1.ShowItems")
                .args([format!("array:string:{uri}"), "string:".into()])
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status()
                .is_ok_and(|s| s.success());
            if !shown {
                let _ = scan::quiet_cmd("xdg-open").arg(parent).spawn();
            }
        });
        return;
    };
    let _ = spawned;
}

/// `file://` URI of a path. Everything outside the unreserved set is escaped, the comma too:
/// dbus-send splits its array argument on commas.
fn file_uri(path: &Path) -> String {
    let mut uri = String::from("file://");
    for &b in path.as_os_str().as_encoded_bytes() {
        if b.is_ascii_alphanumeric() || b"/-._~".contains(&b) {
            uri.push(b as char);
        } else {
            uri.push_str(&format!("%{b:02X}"));
        }
    }
    uri
}

/// Terminals to try on Linux, in order: the user's choice, the desktop's default, then common ones.
/// All of them start in the working directory they are spawned with.
fn linux_terminals(preferred: Option<String>) -> Vec<String> {
    const KNOWN: &[&str] = &[
        "xdg-terminal-exec",
        "x-terminal-emulator",
        "gnome-terminal",
        "ptyxis",
        "kgx",
        "konsole",
        "xfce4-terminal",
        "mate-terminal",
        "lxterminal",
        "tilix",
        "alacritty",
        "kitty",
        "foot",
        "wezterm",
        "xterm",
    ];
    preferred
        .filter(|t| !t.trim().is_empty())
        .into_iter()
        .chain(KNOWN.iter().map(|t| t.to_string()))
        .collect()
}

fn open_terminal(dir: &Path) {
    let spawned = if cfg!(target_os = "macos") {
        scan::quiet_cmd("open")
            .args(["-a", "Terminal"])
            .arg(dir)
            .spawn()
    } else if cfg!(windows) {
        scan::quiet_cmd("cmd")
            .args(["/C", "start", "", "cmd", "/K", "cd", "/d"])
            .arg(dir)
            .spawn()
    } else {
        // $TERMINAL may carry arguments ("kitty --single-instance").
        for terminal in linux_terminals(std::env::var("TERMINAL").ok()) {
            let mut words = terminal.split_whitespace();
            let Some(program) = words.next() else {
                continue;
            };
            if scan::quiet_cmd(program)
                .args(words)
                .current_dir(dir)
                .spawn()
                .is_ok()
            {
                break;
            }
        }
        return;
    };
    let _ = spawned;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_date_in_local_time() {
        // 2026-07-01 12:30 UTC: every time zone is within 14 hours of it, on a quarter of an hour.
        let text = absolute(1_782_909_000);
        assert!(
            ["2026-06-30 ", "2026-07-01 ", "2026-07-02 "]
                .iter()
                .any(|day| text.starts_with(day)),
            "{text}"
        );
        assert!(
            [":00", ":15", ":30", ":45"]
                .iter()
                .any(|m| text.ends_with(m)),
            "{text}"
        );
        assert_eq!(absolute(0), "—");
        assert_eq!(absolute(i64::MAX), "—");
    }

    fn menu_ids(menus: &[Menu]) -> Vec<String> {
        fn walk(items: &[MenuItem], out: &mut Vec<String>) {
            for item in items {
                match item {
                    MenuItem::Action { id, .. } => out.push(id.clone()),
                    MenuItem::Submenu(sub) => walk(&sub.items, out),
                    MenuItem::Separator => {}
                }
            }
        }
        let mut out = Vec::new();
        for menu in menus {
            walk(&menu.items, &mut out);
        }
        out
    }

    #[test]
    fn menu_ids_are_unique_and_all_handled() {
        let listed: HashSet<&str> = COMMANDS.iter().map(|c| c.0).collect();
        assert_eq!(listed.len(), COMMANDS.len(), "an id is listed twice");
        for (id, command) in COMMANDS {
            assert_eq!(command.id(), *id, "two ids for one command");
            assert_eq!(Command::from_id(id), Some(*command));
        }
        for embedded in [false, true] {
            let ids = menu_ids(&App::new(embedded).menus());
            let unique: HashSet<&String> = ids.iter().collect();
            assert_eq!(unique.len(), ids.len());
            for id in &ids {
                assert!(
                    Command::from_id(id).is_some(),
                    "{id} is shown but not handled"
                );
            }
        }
        assert_eq!(Command::from_id("file.nope"), None);
    }

    #[test]
    fn embedded_menus_leave_out_quit_and_theme() {
        let standalone = menu_ids(&App::new(false).menus());
        let embedded = menu_ids(&App::new(true).menus());
        assert!(standalone.iter().any(|id| id == "view.theme.dark"));
        // macOS has Quit in the application menu, which is not part of `menus`.
        assert_eq!(
            standalone.iter().any(|id| id == "file.quit"),
            !cfg!(target_os = "macos")
        );
        assert!(
            !embedded
                .iter()
                .any(|id| id == "file.quit" || id.starts_with("view.theme"))
        );
        assert!(embedded.iter().any(|id| id == "view.sizes.logical"));
    }

    #[test]
    fn menu_items_follow_the_state_and_act_on_it() {
        let mut app = App::new(true);
        let ctx = egui::Context::default();
        let find = |app: &App, wanted: &str| {
            fn walk(items: &[MenuItem], wanted: &str) -> Option<MenuItem> {
                items.iter().find_map(|item| match item {
                    MenuItem::Action { id, .. } if id == wanted => Some(item.clone()),
                    MenuItem::Submenu(sub) => walk(&sub.items, wanted),
                    _ => None,
                })
            }
            app.menus()
                .iter()
                .find_map(|m| walk(&m.items, wanted))
                .expect("item is in the menus")
        };
        let state = |item: MenuItem| match item {
            MenuItem::Action {
                enabled, checked, ..
            } => (enabled, checked),
            _ => unreachable!(),
        };
        // Nothing scanned yet: nothing to rescan, stop or move.
        assert_eq!(state(find(&app, "file.rescan")), (false, None));
        assert_eq!(state(find(&app, "file.stop")), (false, None));
        assert_eq!(state(find(&app, "edit.trash")), (false, None));
        assert_eq!(state(find(&app, "view.inspector")), (true, Some(true)));
        app.menu_action(&ctx, "view.inspector");
        assert_eq!(state(find(&app, "view.inspector")), (true, Some(false)));
        app.menu_action(&ctx, "view.sizes.logical");
        assert_eq!(state(find(&app, "view.sizes.logical")), (true, Some(true)));
        assert_eq!(state(find(&app, "view.sizes.on_disk")), (true, Some(false)));
        app.menu_action(&ctx, "no.such.item");
    }

    #[test]
    fn links_are_queued_until_taken() {
        let node = |name: &str, parent: Option<u32>, kind: Kind| scan::Node {
            name: name.into(),
            raw_name: None,
            parent,
            children: vec![],
            kind,
            logical: 0,
            allocated: 0,
            modified: 0,
            newest: 0,
            files: 0,
            dirs: 0,
            unreadable: 0,
            is_unreadable: false,
            is_skipped: false,
            is_git: false,
            hard_dup: false,
            mode: 0,
            uid: 0,
            gid: 0,
            attrs: 0,
            git: None,
        };
        let mut repo = node("repo", Some(0), Kind::Dir);
        repo.is_git = true;
        let mut app = App::new(true);
        app.tree = Some(Tree {
            root_path: PathBuf::from("/r"),
            nodes: vec![
                node("r", None, Kind::Dir),
                repo,
                node("main.rs", Some(1), Kind::File),
            ],
        });
        let ctx = egui::Context::default();
        app.apply(Action::LinkProcesses(2), &ctx);
        app.apply(Action::LinkProject(1), &ctx);
        // Not a repository: nothing for Hangar to open.
        app.apply(Action::LinkProject(0), &ctx);
        assert_eq!(
            app.take_links(),
            vec![
                Link::Processes(PathBuf::from("/r/repo")),
                Link::Project(PathBuf::from("/r/repo")),
            ]
        );
        assert!(app.take_links().is_empty());
    }

    /// /r with a repository /r/repo holding /r/repo/main.rs.
    fn sample(embedded: bool) -> App {
        let node = |name: &str, parent: Option<u32>, kind: Kind| scan::Node {
            name: name.into(),
            raw_name: None,
            parent,
            children: vec![],
            kind,
            logical: 0,
            allocated: 0,
            modified: 0,
            newest: 0,
            files: 0,
            dirs: 0,
            unreadable: 0,
            is_unreadable: false,
            is_skipped: false,
            is_git: false,
            hard_dup: false,
            mode: 0,
            uid: 0,
            gid: 0,
            attrs: 0,
            git: None,
        };
        let mut repo = node("repo", Some(0), Kind::Dir);
        repo.is_git = true;
        repo.children = vec![2];
        let mut root = node("r", None, Kind::Dir);
        root.children = vec![1];
        let mut app = App::new(embedded);
        app.tree = Some(Tree {
            root_path: PathBuf::from("/r"),
            nodes: vec![root, repo, node("main.rs", Some(1), Kind::File)],
        });
        app.tab = Tab::Tree;
        app
    }

    /// Ids and enabled states, separators as "-": what decides that two menus are the same.
    fn shape(items: &[MenuItem]) -> Vec<(String, bool)> {
        items
            .iter()
            .map(|item| match item {
                MenuItem::Action {
                    id, label, enabled, ..
                } => (format!("{id} {label}"), *enabled),
                MenuItem::Submenu(sub) => (sub.title.clone(), true),
                MenuItem::Separator => ("-".to_string(), false),
            })
            .collect()
    }

    fn enabled(items: &[MenuItem]) -> Vec<&str> {
        items
            .iter()
            .filter_map(|item| match item {
                MenuItem::Action {
                    id, enabled: true, ..
                } => Some(id.as_str()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn a_rows_right_click_menu_is_the_edit_menu() {
        for embedded in [false, true] {
            let mut app = sample(embedded);
            for selection in [vec![], vec![1], vec![2], vec![1, 2]] {
                app.selected = selection.iter().copied().collect();
                app.anchor = selection.first().copied();
                let menus = app.menus();
                let bar = &menus.iter().find(|m| m.title == "Edit").unwrap().items;
                // What the tables hand to the right-click menu of every row.
                let row = app.item_menu();
                assert_eq!(shape(bar), shape(&row), "{selection:?}");
                for id in INSPECTOR_ITEMS {
                    let listed = menu_ids(&menus).iter().any(|have| have == id);
                    assert_eq!(
                        listed,
                        embedded || !id.ends_with("redline") && !id.ends_with("hangar")
                    );
                }
            }
        }
    }

    #[test]
    fn the_item_menu_follows_what_is_selected() {
        let mut app = sample(true);
        // Nothing selected: the inspector shows the scanned folder, which cannot be moved.
        let none = app.item_menu();
        assert_eq!(
            enabled(&none),
            [
                "edit.select_rows",
                "edit.copy_paths",
                "edit.reveal",
                "edit.terminal",
                "edit.redline"
            ]
        );
        app.selected = [1].into();
        app.anchor = Some(1);
        assert_eq!(
            enabled(&app.item_menu()),
            [
                "edit.select_rows",
                "edit.copy_paths",
                "edit.reveal",
                "edit.terminal",
                "edit.scan_folder",
                "edit.expand",
                "edit.redline",
                "edit.hangar",
                "edit.move",
                "edit.trash"
            ]
        );
        // A file is no project of its own and has nothing to scan or expand.
        app.selected = [2].into();
        app.anchor = Some(2);
        let file = app.item_menu();
        for id in ["edit.scan_folder", "edit.expand", "edit.hangar"] {
            assert!(!enabled(&file).contains(&id), "{id}");
        }
        assert!(enabled(&file).contains(&"edit.redline"));
        // Several: what acts on one item is off, what acts on all of them stays on.
        app.selected = [1, 2].into();
        assert_eq!(
            enabled(&app.item_menu()),
            [
                "edit.select_rows",
                "edit.copy_paths",
                "edit.reveal",
                "edit.move",
                "edit.trash"
            ]
        );
        // Expanding is for the tree; the other tabs are flat lists.
        app.selected = [1].into();
        app.tab = Tab::Largest;
        assert!(!enabled(&app.item_menu()).contains(&"edit.expand"));
    }

    #[test]
    fn a_disabled_item_does_nothing_and_an_enabled_one_acts() {
        let mut app = sample(true);
        let ctx = egui::Context::default();
        app.selected = [2].into();
        app.anchor = Some(2);
        app.menu_action(&ctx, "edit.hangar");
        assert!(app.take_links().is_empty());
        app.menu_action(&ctx, "edit.redline");
        assert_eq!(
            app.take_links(),
            vec![Link::Processes(PathBuf::from("/r/repo"))]
        );
        app.selected = [1].into();
        app.anchor = Some(1);
        app.menu_action(&ctx, "edit.expand");
        assert!(app.expanded.contains(&1));
        app.menu_action(&ctx, "edit.hangar");
        assert_eq!(
            app.take_links(),
            vec![Link::Project(PathBuf::from("/r/repo"))]
        );
        app.menu_action(&ctx, "edit.trash");
        assert!(app.confirm_trash, "Move to Trash… asks first");
    }

    #[test]
    fn a_move_answered_late_never_moves_what_it_was_not_asked_for() {
        let mut app = sample(true);
        let targets = vec![(1, PathBuf::from("/r/repo"))];
        // Cancelled.
        app.pending_move = Some((app.generation, targets.clone()));
        app.move_chosen(None);
        assert!(app.pending_move.is_none() && app.op.is_none());
        // Into itself.
        app.pending_move = Some((app.generation, targets.clone()));
        app.move_chosen(Some(PathBuf::from("/r/repo/inner")));
        assert!(app.op.is_none());
        assert!(app.message.contains("inside"));
        // A scan replaced the tree while the panel was open.
        app.pending_move = Some((app.generation, targets));
        app.generation += 1;
        app.move_chosen(Some(PathBuf::from("/elsewhere")));
        assert!(app.op.is_none());
        assert!(app.message.contains("Nothing was moved"));
    }

    #[test]
    fn module_requests_and_links_map_to_the_app() {
        use module::Module;
        let mut app = App::new(true);
        app.links = vec![
            Link::Processes(PathBuf::from("/a")),
            Link::Project(PathBuf::from("/b")),
        ];
        assert_eq!(
            Module::take_links(&mut app),
            vec![
                module::Link::Processes(PathBuf::from("/a")),
                module::Link::Project(PathBuf::from("/b")),
            ]
        );
        assert!(Module::take_links(&mut app).is_empty());

        Module::open(&mut app, module::Request::Search("x".into()));
        Module::open(&mut app, module::Request::Pid(1));
        assert!(app.root_path.is_none() && !app.scanning());
        // A folder that is not there: the scan starts, and finds nothing to read.
        let folder = std::env::temp_dir().join("rustdu-module-test-missing");
        Module::open(&mut app, module::Request::Folder(folder.clone()));
        assert_eq!(app.root_path, Some(folder));
        assert!(app.scanning());
        app.stop_scan();
    }

    #[test]
    fn file_uri_escapes_what_a_uri_or_dbus_send_would_misread() {
        assert_eq!(
            file_uri(Path::new("/home/me/a-b_c.txt")),
            "file:///home/me/a-b_c.txt"
        );
        assert_eq!(
            file_uri(Path::new("/tmp/my file, 100%#é")),
            "file:///tmp/my%20file%2C%20100%25%23%C3%A9"
        );
    }

    #[test]
    fn linux_terminals_start_with_the_users_choice() {
        let t = linux_terminals(Some("kitty --single-instance".into()));
        assert_eq!(t[0], "kitty --single-instance");
        assert_eq!(t[1], "xdg-terminal-exec");
        assert_eq!(linux_terminals(Some("  ".into()))[0], "xdg-terminal-exec");
        assert_eq!(
            linux_terminals(None).last().map(String::as_str),
            Some("xterm")
        );
    }

    #[test]
    fn sizes_use_decimal_units() {
        assert_eq!(size(0), "0 B");
        assert_eq!(size(999), "999 B");
        assert_eq!(size(1_500), "2 KB");
        assert_eq!(size(812_000_000), "812 MB");
        assert_eq!(size(1_400_000_000), "1.4 GB");
        assert_eq!(size(2_500_000_000_000), "2.50 TB");
    }

    #[test]
    fn counts_get_separators() {
        assert_eq!(count(0), "0");
        assert_eq!(count(999), "999");
        assert_eq!(count(1000), "1,000");
        assert_eq!(count(1_234_567), "1,234,567");
    }

    #[test]
    fn relative_dates() {
        let now = 1_700_000_000;
        assert_eq!(ago(0, now), "—");
        assert_eq!(ago(now - 5, now), "just now");
        assert_eq!(ago(now + 5, now), "just now");
        assert_eq!(ago(now + 86_400, now), "in the future");
        assert_eq!(ago(now - 120, now), "2 minutes ago");
        assert_eq!(ago(now - 3600, now), "1 hour ago");
        assert_eq!(ago(now - 90_000, now), "yesterday");
        assert_eq!(ago(now - 3 * 86_400, now), "3 days ago");
        assert_eq!(ago(now - 40 * 86_400, now), "1 month ago");
        assert_eq!(ago(now - 800 * 86_400, now), "2 years ago");
    }

    #[test]
    fn percent_keeps_a_decimal_under_ten() {
        assert_eq!(percent(0.0123), "1.2%");
        assert_eq!(percent(0.43), "43%");
    }

    #[test]
    fn level_colours_turn_orange_then_red() {
        assert_eq!(level_color(0.5), GREEN);
        assert_eq!(level_color(0.85), ORANGE);
        assert_eq!(level_color(0.95), RED);
    }
}
