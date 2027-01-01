//! Walks a folder into a tree of nodes with sizes, dates, permissions and git state.
//! Runs on a background thread; the GUI polls `Progress` and receives the finished `Tree`.

use rayon::prelude::*;
use std::collections::HashSet;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Dir,
    File,
    Symlink,
    Other,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SizeMode {
    /// Allocated blocks: what deleting the item frees.
    OnDisk,
    /// Byte length of the files.
    Logical,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct GitInfo {
    pub branch: String,
    pub detached: bool,
    /// Unix seconds of the last commit.
    pub last_commit: Option<i64>,
    pub subject: String,
    /// Changed plus untracked files; None when git could not tell.
    pub changed: Option<usize>,
    pub remote: String,
    /// Read from .git/HEAD because git is not installed.
    pub fallback: bool,
}

#[derive(Debug)]
pub struct Node {
    pub name: String,
    /// The name as it is on disk, when it is not valid Unicode and `name` only resembles it.
    pub raw_name: Option<OsString>,
    pub parent: Option<u32>,
    pub children: Vec<u32>,
    pub kind: Kind,
    /// Subtree totals (own size for files).
    pub logical: u64,
    pub allocated: u64,
    /// Unix seconds.
    pub modified: i64,
    /// Newest modification anywhere in the subtree.
    pub newest: i64,
    pub files: u64,
    pub dirs: u64,
    pub unreadable: u64,
    pub is_unreadable: bool,
    /// Another volume or a pseudo filesystem, left out of the totals.
    pub is_skipped: bool,
    pub is_git: bool,
    /// A hard link to a file counted elsewhere; its size counts as 0.
    pub hard_dup: bool,
    /// Unix: st_mode. Windows: 0.
    pub mode: u32,
    pub uid: u32,
    pub gid: u32,
    /// Windows file attributes. Unix: 0.
    pub attrs: u32,
    /// Boxed: only repos have it, and a scan keeps millions of nodes in memory.
    pub git: Option<Box<GitInfo>>,
}

impl Node {
    pub fn is_dir(&self) -> bool {
        self.kind == Kind::Dir
    }

    pub fn size(&self, mode: SizeMode) -> u64 {
        match mode {
            SizeMode::OnDisk => self.allocated,
            SizeMode::Logical => self.logical,
        }
    }

    pub fn items(&self) -> u64 {
        self.files + self.dirs
    }
}

pub struct Tree {
    pub root_path: PathBuf,
    /// Index 0 is the scanned folder itself.
    pub nodes: Vec<Node>,
}

impl Tree {
    pub fn root(&self) -> &Node {
        &self.nodes[0]
    }

    pub fn path(&self, idx: u32) -> PathBuf {
        let mut parts: Vec<&OsStr> = Vec::new();
        let mut cur = idx;
        while let Some(p) = self.nodes[cur as usize].parent {
            let n = &self.nodes[cur as usize];
            // The shown name of such a file would lead nowhere, or to another file.
            parts.push(n.raw_name.as_deref().unwrap_or(n.name.as_ref()));
            cur = p;
        }
        let mut path = self.root_path.clone();
        for part in parts.iter().rev() {
            path.push(part);
        }
        path
    }

    /// The folder an action on this node is about: the node itself, or the folder a file is in.
    pub fn folder_of(&self, idx: u32) -> PathBuf {
        let path = self.path(idx);
        if self.nodes[idx as usize].is_dir() {
            return path;
        }
        path.parent().map(Path::to_path_buf).unwrap_or(path)
    }

    /// The path of this node when it is the top folder of a git repository.
    pub fn repo_folder(&self, idx: u32) -> Option<PathBuf> {
        let n = &self.nodes[idx as usize];
        (n.is_dir() && n.is_git).then(|| self.path(idx))
    }

    pub fn percent_of_parent(&self, idx: u32, mode: SizeMode) -> f64 {
        let node = &self.nodes[idx as usize];
        match node.parent {
            Some(p) if self.nodes[p as usize].size(mode) > 0 => {
                node.size(mode) as f64 / self.nodes[p as usize].size(mode) as f64
            }
            _ => 1.0,
        }
    }

    pub fn git_dir(&self, idx: u32) -> Option<u32> {
        self.nodes[idx as usize]
            .children
            .iter()
            .copied()
            .find(|&c| self.nodes[c as usize].name == ".git")
    }

    pub fn is_under(&self, idx: u32, ancestor: u32) -> bool {
        let mut cur = Some(idx);
        while let Some(c) = cur {
            if c == ancestor {
                return true;
            }
            cur = self.nodes[c as usize].parent;
        }
        false
    }

    /// Detach `idx` from its parent and subtract its totals from every ancestor.
    pub fn remove(&mut self, idx: u32) {
        let (logical, allocated, files, dirs, unreadable) = {
            let n = &self.nodes[idx as usize];
            let (f, d) = if n.is_dir() {
                (n.files, n.dirs + 1)
            } else {
                (1, 0)
            };
            (n.logical, n.allocated, f, d, n.unreadable)
        };
        let mut cur = self.nodes[idx as usize].parent;
        while let Some(p) = cur {
            let n = &mut self.nodes[p as usize];
            n.logical = n.logical.saturating_sub(logical);
            n.allocated = n.allocated.saturating_sub(allocated);
            n.files = n.files.saturating_sub(files);
            n.dirs = n.dirs.saturating_sub(dirs);
            n.unreadable = n.unreadable.saturating_sub(unreadable);
            cur = n.parent;
        }
        if let Some(p) = self.nodes[idx as usize].parent {
            self.nodes[p as usize].children.retain(|&c| c != idx);
        }
        self.nodes[idx as usize].parent = None;
    }

    /// The `limit` biggest files by allocated size.
    pub fn largest_files(&self, limit: usize) -> Vec<u32> {
        let mut files: Vec<u32> = (0..self.nodes.len() as u32)
            .filter(|&i| {
                !self.nodes[i as usize].is_dir() && self.nodes[i as usize].parent.is_some()
            })
            .collect();
        files.sort_by_key(|&i| std::cmp::Reverse(self.nodes[i as usize].allocated));
        files.truncate(limit);
        files
    }

    /// Every folder with a `.git` entry, biggest first; the root counts too.
    pub fn git_repos(&self) -> Vec<u32> {
        let mut repos: Vec<u32> = (0..self.nodes.len() as u32)
            .filter(|&i| self.nodes[i as usize].is_git)
            .filter(|&i| i == 0 || self.nodes[i as usize].parent.is_some())
            .collect();
        repos.sort_by_key(|&i| std::cmp::Reverse(self.nodes[i as usize].allocated));
        repos
    }
}

// MARK: scanning

#[derive(Default)]
pub struct Progress {
    pub items: AtomicUsize,
    pub bytes: AtomicU64,
    pub current: Mutex<String>,
    pub cancel: AtomicBool,
}

impl Progress {
    pub fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }
}

/// Directory levels (from the root) whose subfolders are walked in parallel.
const PARALLEL_DEPTH: usize = 2;

struct Built {
    node: Node,
    children: Vec<Built>,
}

type Links = Mutex<HashSet<(u64, u64)>>;

/// Scan `root`; None when it cannot be read at all. Cancelling returns the partial tree.
pub fn scan(root: &Path, progress: &Progress) -> Option<Tree> {
    let meta = fs::symlink_metadata(root).ok()?;
    let name = root
        .file_name()
        .map_or_else(|| root.as_os_str().to_os_string(), OsStr::to_os_string);
    let links: Links = Mutex::new(HashSet::new());
    let built = walk(root, &name, &meta, 0, progress, &links);
    let mut nodes = Vec::with_capacity(progress.items.load(Ordering::Relaxed) + 1);
    flatten(built, None, &mut nodes);
    Some(Tree {
        root_path: root.to_path_buf(),
        nodes,
    })
}

fn flatten(built: Built, parent: Option<u32>, nodes: &mut Vec<Node>) -> u32 {
    let idx = nodes.len() as u32;
    let Built { mut node, children } = built;
    node.parent = parent;
    nodes.push(node);
    let ids: Vec<u32> = children
        .into_iter()
        .map(|c| flatten(c, Some(idx), nodes))
        .collect();
    nodes[idx as usize].children = ids;
    idx
}

fn unix_secs(t: std::io::Result<SystemTime>) -> i64 {
    t.ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_secs() as i64)
}

fn make_node(name: &OsStr, path: &Path, meta: &fs::Metadata, links: &Links) -> Node {
    let ft = meta.file_type();
    let kind = if ft.is_dir() {
        Kind::Dir
    } else if ft.is_symlink() {
        Kind::Symlink
    } else if ft.is_file() {
        Kind::File
    } else {
        Kind::Other
    };
    let raw = platform::raw(path, meta);
    let mut logical = if kind == Kind::Dir { 0 } else { meta.len() };
    let mut allocated = raw.allocated;
    let mut hard_dup = false;
    if kind != Kind::Dir
        && raw.nlink > 1
        && !links.lock().expect("links lock").insert((raw.dev, raw.ino))
    {
        hard_dup = true;
        logical = 0;
        allocated = 0;
    }
    let modified = unix_secs(meta.modified());
    Node {
        name: name.to_string_lossy().into_owned(),
        raw_name: name.to_str().is_none().then(|| name.to_os_string()),
        parent: None,
        children: Vec::new(),
        kind,
        logical,
        allocated,
        modified,
        newest: modified,
        files: 0,
        dirs: 0,
        unreadable: 0,
        is_unreadable: false,
        is_skipped: false,
        is_git: false,
        hard_dup,
        mode: raw.mode,
        uid: raw.uid,
        gid: raw.gid,
        attrs: raw.attrs,
        git: None,
    }
}

fn walk(
    path: &Path,
    name: &OsStr,
    meta: &fs::Metadata,
    depth: usize,
    progress: &Progress,
    links: &Links,
) -> Built {
    let mut node = make_node(name, path, meta, links);
    if !node.is_dir() {
        return Built {
            node,
            children: Vec::new(),
        };
    }
    if depth > 0 && skip_dir(path) {
        node.is_skipped = true;
        return Built {
            node,
            children: Vec::new(),
        };
    }
    let rd = match fs::read_dir(path) {
        Ok(rd) => rd,
        Err(_) => {
            node.is_unreadable = true;
            node.unreadable = 1;
            return Built {
                node,
                children: Vec::new(),
            };
        }
    };

    let mut files: Vec<Built> = Vec::new();
    let mut dirs: Vec<(OsString, PathBuf, fs::Metadata)> = Vec::new();
    let mut unreadable = 0;
    let mut file_bytes = 0;
    for entry in rd {
        if progress.cancelled() {
            break;
        }
        let Ok(entry) = entry else {
            unreadable += 1;
            continue;
        };
        // DirEntry::metadata does not follow symlinks, so a link counts as itself.
        let Ok(meta) = entry.metadata() else {
            unreadable += 1;
            continue;
        };
        let name = entry.file_name();
        if name == ".git" {
            node.is_git = true;
        }
        if meta.is_dir() {
            dirs.push((name, entry.path(), meta));
        } else {
            let child = make_node(&name, &entry.path(), &meta, links);
            file_bytes += child.allocated;
            files.push(Built {
                node: child,
                children: Vec::new(),
            });
        }
    }
    progress
        .items
        .fetch_add(files.len() + dirs.len(), Ordering::Relaxed);
    progress.bytes.fetch_add(file_bytes, Ordering::Relaxed);
    if let Ok(mut cur) = progress.current.try_lock() {
        *cur = path.display().to_string();
    }

    let sub = |(name, p, m): (OsString, PathBuf, fs::Metadata)| {
        walk(&p, &name, &m, depth + 1, progress, links)
    };
    let mut children: Vec<Built> = if depth < PARALLEL_DEPTH && dirs.len() > 1 {
        dirs.into_par_iter().map(sub).collect()
    } else {
        dirs.into_iter().map(sub).collect()
    };
    children.append(&mut files);

    for c in &children {
        node.logical += c.node.logical;
        node.allocated += c.node.allocated;
        unreadable += c.node.unreadable;
        if c.node.is_dir() {
            node.dirs += 1 + c.node.dirs;
            node.files += c.node.files;
        } else {
            node.files += 1;
        }
        node.newest = node.newest.max(c.node.newest);
    }
    node.unreadable = unreadable;
    Built { node, children }
}

/// Mount points of other volumes and pseudo filesystems: scanning `/` must not count them, and on
/// macOS the Data volume is already reachable through firmlinks such as /Users.
pub fn skip_dir(path: &Path) -> bool {
    const SKIP: &[&str] = if cfg!(target_os = "macos") {
        &["/System/Volumes", "/Volumes", "/dev"]
    } else if cfg!(windows) {
        &[]
    } else {
        &["/proc", "/sys", "/dev", "/run"]
    };
    SKIP.iter().any(|s| Path::new(s) == path)
}

// MARK: platform details

pub struct Raw {
    pub mode: u32,
    pub uid: u32,
    pub gid: u32,
    pub attrs: u32,
    pub allocated: u64,
    pub nlink: u64,
    pub dev: u64,
    pub ino: u64,
}

#[cfg(unix)]
mod platform {
    use super::Raw;
    use std::collections::HashMap;
    use std::ffi::CStr;
    use std::fs::Metadata;
    use std::os::unix::fs::MetadataExt;
    use std::path::Path;
    use std::sync::Mutex;

    pub fn raw(_path: &Path, m: &Metadata) -> Raw {
        Raw {
            mode: m.mode(),
            uid: m.uid(),
            gid: m.gid(),
            attrs: 0,
            allocated: m.blocks() * 512,
            nlink: m.nlink(),
            dev: m.dev(),
            ino: m.ino(),
        }
    }

    static USERS: Mutex<Option<HashMap<u32, String>>> = Mutex::new(None);
    static GROUPS: Mutex<Option<HashMap<u32, String>>> = Mutex::new(None);

    fn user_name(uid: u32) -> String {
        let mut cache = USERS.lock().expect("users lock");
        let cache = cache.get_or_insert_with(HashMap::new);
        if let Some(n) = cache.get(&uid) {
            return n.clone();
        }
        // SAFETY: getpwuid returns a pointer to static storage or null; copied out under our lock.
        let name = unsafe {
            let pw = libc::getpwuid(uid);
            if pw.is_null() {
                uid.to_string()
            } else {
                CStr::from_ptr((*pw).pw_name).to_string_lossy().into_owned()
            }
        };
        cache.insert(uid, name.clone());
        name
    }

    fn group_name(gid: u32) -> String {
        let mut cache = GROUPS.lock().expect("groups lock");
        let cache = cache.get_or_insert_with(HashMap::new);
        if let Some(n) = cache.get(&gid) {
            return n.clone();
        }
        // SAFETY: as for getpwuid.
        let name = unsafe {
            let gr = libc::getgrgid(gid);
            if gr.is_null() {
                gid.to_string()
            } else {
                CStr::from_ptr((*gr).gr_name).to_string_lossy().into_owned()
            }
        };
        cache.insert(gid, name.clone());
        name
    }

    /// "user:group" for a node.
    pub fn owner(_path: &Path, uid: u32, gid: u32) -> String {
        format!("{}:{}", user_name(uid), group_name(gid))
    }

    pub fn can_write(path: &Path) -> bool {
        use std::os::unix::ffi::OsStrExt;
        let Ok(c) = std::ffi::CString::new(path.as_os_str().as_bytes()) else {
            return false;
        };
        // SAFETY: c is a valid NUL-terminated path.
        unsafe { libc::access(c.as_ptr(), libc::W_OK) == 0 }
    }
}

#[cfg(windows)]
mod platform {
    use super::Raw;
    use std::fs::Metadata;
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::fs::MetadataExt;
    use std::path::Path;
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::Foundation::{HLOCAL, LocalFree};
    use windows_sys::Win32::Security::Authorization::{GetNamedSecurityInfoW, SE_FILE_OBJECT};
    use windows_sys::Win32::Security::{
        LookupAccountSidW, OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID, SID_NAME_USE,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_ATTRIBUTE_DIRECTORY, GetCompressedFileSizeW, INVALID_FILE_SIZE,
    };

    fn wide(path: &Path) -> Vec<u16> {
        path.as_os_str().encode_wide().chain(Some(0)).collect()
    }

    pub fn raw(path: &Path, m: &Metadata) -> Raw {
        let attrs = m.file_attributes();
        let allocated = if attrs & FILE_ATTRIBUTE_DIRECTORY != 0 {
            0
        } else {
            // Compressed or sparse files take less than their length; round up to 4 KiB clusters.
            let w = wide(path);
            let mut high: u32 = 0;
            // SAFETY: w is NUL-terminated and high is a valid out pointer.
            let low = unsafe { GetCompressedFileSizeW(w.as_ptr(), &mut high) };
            let bytes = if low == INVALID_FILE_SIZE && high == 0 {
                m.len()
            } else {
                ((high as u64) << 32) | low as u64
            };
            bytes.div_ceil(4096) * 4096
        };
        Raw {
            mode: 0,
            uid: 0,
            gid: 0,
            attrs,
            allocated,
            nlink: 1,
            dev: 0,
            ino: 0,
        }
    }

    /// "DOMAIN\\user" for a path, or "" when the owner cannot be read.
    pub fn owner(path: &Path, _uid: u32, _gid: u32) -> String {
        let w = wide(path);
        let mut sid: PSID = null_mut();
        let mut sd: PSECURITY_DESCRIPTOR = null_mut();
        // SAFETY: all pointers are valid for the call; sd is freed with LocalFree as documented.
        unsafe {
            let rc = GetNamedSecurityInfoW(
                w.as_ptr(),
                SE_FILE_OBJECT,
                OWNER_SECURITY_INFORMATION,
                &mut sid,
                null_mut(),
                null_mut(),
                null_mut(),
                &mut sd,
            );
            if rc != 0 {
                return String::new();
            }
            let mut name_len: u32 = 0;
            let mut dom_len: u32 = 0;
            let mut use_: SID_NAME_USE = 0;
            LookupAccountSidW(
                null(),
                sid,
                null_mut(),
                &mut name_len,
                null_mut(),
                &mut dom_len,
                &mut use_,
            );
            let mut name = vec![0u16; name_len as usize];
            let mut dom = vec![0u16; dom_len as usize];
            let ok = LookupAccountSidW(
                null(),
                sid,
                name.as_mut_ptr(),
                &mut name_len,
                dom.as_mut_ptr(),
                &mut dom_len,
                &mut use_,
            );
            LocalFree(sd as HLOCAL);
            if ok == 0 {
                return String::new();
            }
            let text = |v: &[u16]| {
                let end = v.iter().position(|&c| c == 0).unwrap_or(v.len());
                String::from_utf16_lossy(&v[..end])
            };
            let (d, n) = (text(&dom), text(&name));
            if d.is_empty() { n } else { format!("{d}\\{n}") }
        }
    }

    pub fn can_write(path: &Path) -> bool {
        std::fs::metadata(path).is_ok_and(|m| !m.permissions().readonly())
    }
}

pub fn owner(path: &Path, uid: u32, gid: u32) -> String {
    platform::owner(path, uid, gid)
}

pub fn can_write(path: &Path) -> bool {
    platform::can_write(path)
}

/// `drwxr-xr-x` from a Unix mode; on Windows a `d r h s a` attribute string.
pub fn perm_string(kind: Kind, mode: u32, attrs: u32) -> String {
    if cfg!(windows) {
        return windows_attr_string(kind, attrs);
    }
    unix_mode_string(kind, mode)
}

pub fn unix_mode_string(kind: Kind, mode: u32) -> String {
    let mut s = String::with_capacity(10);
    s.push(match kind {
        Kind::Dir => 'd',
        Kind::Symlink => 'l',
        Kind::File => '-',
        Kind::Other => match mode & 0o170000 {
            0o140000 => 's',
            0o010000 => 'p',
            0o020000 => 'c',
            0o060000 => 'b',
            _ => '?',
        },
    });
    let triplet = |s: &mut String, shift: u32, special: u32, special_char: char| {
        let bits = (mode >> shift) & 0o7;
        s.push(if bits & 0o4 != 0 { 'r' } else { '-' });
        s.push(if bits & 0o2 != 0 { 'w' } else { '-' });
        let x = bits & 0o1 != 0;
        s.push(match (mode & special != 0, x) {
            (true, true) => special_char,
            (true, false) => special_char.to_ascii_uppercase(),
            (false, true) => 'x',
            (false, false) => '-',
        });
    };
    triplet(&mut s, 6, 0o4000, 's');
    triplet(&mut s, 3, 0o2000, 's');
    triplet(&mut s, 0, 0o1000, 't');
    s
}

pub fn octal_string(mode: u32) -> String {
    format!("{:04o}", mode & 0o7777)
}

/// Windows attributes: d(irectory) r(ead-only) h(idden) s(ystem) a(rchive), '-' when unset.
pub fn windows_attr_string(kind: Kind, attrs: u32) -> String {
    const READONLY: u32 = 0x1;
    const HIDDEN: u32 = 0x2;
    const SYSTEM: u32 = 0x4;
    const ARCHIVE: u32 = 0x20;
    const REPARSE: u32 = 0x400;
    let mut s = String::with_capacity(5);
    s.push(match kind {
        Kind::Dir => 'd',
        Kind::Symlink => 'l',
        _ if attrs & REPARSE != 0 => 'l',
        _ => '-',
    });
    for (flag, c) in [
        (READONLY, 'r'),
        (HIDDEN, 'h'),
        (SYSTEM, 's'),
        (ARCHIVE, 'a'),
    ] {
        s.push(if attrs & flag != 0 { c } else { '-' });
    }
    s
}

// MARK: git

/// A console program run without its own window: once the GUI has no console, Windows would open one per call.
pub fn quiet_cmd(program: &str) -> std::process::Command {
    #[allow(unused_mut)]
    let mut cmd = std::process::Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

/// Whether `git` runs from PATH; checked once.
pub fn git_available() -> bool {
    static OK: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *OK.get_or_init(|| {
        quiet_cmd("git")
            .arg("--version")
            .output()
            .is_ok_and(|o| o.status.success())
    })
}

/// The git dir holding the repo's shared config; `None` when the folder has no `.git`, or one that
/// cannot be read the way git reads it (so the repo is treated as unsafe rather than checked elsewhere).
fn gitdir(dir: &Path) -> Option<PathBuf> {
    let g = dot_git(dir)?;
    // Git takes the config from the dir `commondir` names, in a `.git` folder as much as in a worktree's.
    match fs::read(g.join("commondir")) {
        Ok(c) => Some(g.join(written_path(&c)?)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Some(g),
        Err(_) => None,
    }
}

/// The git dir this folder's own `.git` is, or names.
fn dot_git(dir: &Path) -> Option<PathBuf> {
    let dotgit = dir.join(".git");
    if dotgit.is_dir() {
        return Some(dotgit);
    }
    // Worktrees and submodules: `.git` is a file pointing at the real git dir, after exactly `gitdir: `.
    let s = fs::read(&dotgit).ok()?;
    Some(dir.join(written_path(s.strip_prefix(b"gitdir: ")?)?))
}

/// Whether `found`, the git dir git itself arrives at from `dir`, is the one whose config was checked.
/// Git passes over a `.git` it does not accept and takes the folder itself, or a parent, instead.
fn is_own_git_dir(dir: &Path, found: Option<String>) -> bool {
    let ours = dot_git(dir).and_then(|g| fs::canonicalize(g).ok());
    let theirs = found.and_then(|f| fs::canonicalize(f.trim_end_matches(['\n', '\r'])).ok());
    ours.is_some() && ours == theirs
}

/// A path as git reads it from a file: as bytes, trailing newlines gone, the rest as written.
fn written_path(bytes: &[u8]) -> Option<&str> {
    let end = bytes
        .iter()
        .rposition(|&b| b != b'\n' && b != b'\r')
        .map_or(0, |i| i + 1);
    std::str::from_utf8(&bytes[..end])
        .ok()
        .filter(|t| !t.is_empty())
}

/// Whether git may run on this repo: its shared config must be readable as UTF-8 (git accepts other
/// bytes in comments, so a lossy read could hide a filter) and must not run programs (see `config_runs_filters`).
fn repo_config_is_safe(dir: &Path) -> bool {
    gitdir(dir)
        .and_then(|g| fs::read(g.join("config")).ok())
        .and_then(|b| String::from_utf8(b).ok())
        .is_some_and(|c| !config_runs_filters(&c))
}

/// A repo config that defines a filter, includes another file that could, or turns on worktree
/// config (a `config.worktree` that git then reads). Such a config doesn't come with a clone, only
/// with a copied folder, and `git status` would run its filter's command.
/// Git accepts several section headers on one line, so every `[` is checked, not only line starts.
fn config_runs_filters(config: &str) -> bool {
    let lower = config.to_ascii_lowercase();
    lower.split('[').skip(1).any(|s| {
        let s = s.trim_start();
        s.starts_with("filter") || s.starts_with("include")
    }) || lower.contains("worktreeconfig")
}

/// Branch, last commit, dirty state and remote of the repository at `dir`.
pub fn git_info(dir: &Path) -> GitInfo {
    if !git_available() {
        return git_fallback(dir);
    }
    // --no-optional-locks: never take index.lock in repos something else may be working in.
    // core.fsmonitor and log.showSignature off, no protocol to fetch a missing object with: for each of these a
    // repo's own config (from an unzipped archive, say) can name a program to run.
    let git = |args: &[&str]| {
        let out = quiet_cmd("git")
            .args(["--no-optional-locks", "-c", "core.fsmonitor=false"])
            .args(["-c", "log.showSignature=false"])
            .arg("-C")
            .arg(dir)
            .args(args)
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_ALLOW_PROTOCOL", "none")
            .output()
            .ok()?;
        out.status
            .success()
            .then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
    };
    let mut info = GitInfo::default();
    match git(&["rev-parse", "--abbrev-ref", "HEAD"]) {
        Some(b) if b == "HEAD" => {
            info.detached = true;
            info.branch =
                git(&["rev-parse", "--short", "HEAD"]).unwrap_or_else(|| "detached".into());
        }
        Some(b) if !b.is_empty() => info.branch = b,
        // No commits yet, or not a repository git accepts.
        _ => info.branch = git_fallback(dir).branch,
    }
    if let Some(log) = git(&["log", "-1", "--format=%ct%x09%s"]) {
        let (ts, subject) = log.split_once('\t').unwrap_or((&log, ""));
        info.last_commit = ts.parse().ok();
        info.subject = subject.to_string();
    }
    // status runs the filters a repo's config defines, and a submodule has a config of its own.
    if repo_config_is_safe(dir) && is_own_git_dir(dir, git(&["rev-parse", "--absolute-git-dir"])) {
        info.changed =
            git(&["status", "--porcelain", "--ignore-submodules=dirty"]).map(|s| s.lines().count());
    }
    info.remote = git(&["remote", "get-url", "origin"]).unwrap_or_default();
    info
}

/// Branch from .git/HEAD and its modification time, for machines without git.
fn git_fallback(dir: &Path) -> GitInfo {
    let mut info = GitInfo {
        branch: "?".into(),
        fallback: true,
        ..GitInfo::default()
    };
    let mut git_dir = dir.join(".git");
    // `.git` may be a file pointing at the real git dir (worktrees, submodules).
    if let Ok(text) = fs::read_to_string(&git_dir)
        && let Some(target) = text.strip_prefix("gitdir:")
    {
        let target = target.trim();
        git_dir = if Path::new(target).is_absolute() {
            PathBuf::from(target)
        } else {
            dir.join(target)
        };
    }
    let head = git_dir.join("HEAD");
    if let Ok(text) = fs::read_to_string(&head) {
        let line = text.trim();
        match line.strip_prefix("ref: refs/heads/") {
            Some(b) => info.branch = b.to_string(),
            None => {
                info.detached = true;
                info.branch = line.chars().take(8).collect();
            }
        }
    }
    if let Ok(m) = fs::metadata(&head) {
        info.last_commit = Some(unix_secs(m.modified())).filter(|&t| t > 0);
    }
    info
}

// MARK: volumes

#[derive(Clone, Debug, PartialEq)]
pub struct Volume {
    pub mount: PathBuf,
    /// Label or device.
    pub name: String,
    pub fs: String,
    pub total: u64,
    pub used: u64,
    /// Free for the current user.
    pub free: u64,
}

pub fn volumes() -> Vec<Volume> {
    let mut v = volumes_impl::list();
    v.sort_by(|a, b| a.mount.cmp(&b.mount));
    v
}

/// The volume that holds `path`.
pub fn volume_of(path: &Path) -> Option<Volume> {
    volumes_impl::of(path)
}

#[cfg(target_os = "macos")]
mod volumes_impl {
    use super::Volume;
    use std::ffi::{CStr, CString};
    use std::os::unix::ffi::OsStrExt;
    use std::path::{Path, PathBuf};

    fn text(bytes: &[libc::c_char]) -> String {
        // SAFETY: the statfs name fields are NUL-terminated within their fixed size.
        unsafe { CStr::from_ptr(bytes.as_ptr()) }
            .to_string_lossy()
            .into_owned()
    }

    fn from_statfs(s: &libc::statfs) -> Volume {
        let bs = s.f_bsize as u64;
        let mount = PathBuf::from(text(&s.f_mntonname));
        let name = match mount.to_str() {
            Some("/") => "System".to_string(),
            Some("/System/Volumes/Data") => "Data (home folders)".to_string(),
            _ => mount
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| text(&s.f_mntfromname)),
        };
        Volume {
            mount,
            name,
            fs: text(&s.f_fstypename),
            total: s.f_blocks * bs,
            used: s.f_blocks.saturating_sub(s.f_bfree) * bs,
            free: s.f_bavail * bs,
        }
    }

    fn interesting(v: &Volume) -> bool {
        if v.total == 0 || matches!(v.fs.as_str(), "devfs" | "autofs" | "nullfs" | "fdesc") {
            return false;
        }
        let m = v.mount.to_string_lossy();
        m == "/" || m == "/System/Volumes/Data" || !m.starts_with("/System/Volumes/")
    }

    pub fn list() -> Vec<Volume> {
        let mut mounts: *mut libc::statfs = std::ptr::null_mut();
        // SAFETY: getmntinfo fills a buffer it owns; we only read `n` entries from it.
        let n = unsafe { libc::getmntinfo(&mut mounts, libc::MNT_NOWAIT) };
        if n <= 0 || mounts.is_null() {
            return Vec::new();
        }
        let all = unsafe { std::slice::from_raw_parts(mounts, n as usize) };
        all.iter().map(from_statfs).filter(interesting).collect()
    }

    pub fn of(path: &Path) -> Option<Volume> {
        let c = CString::new(path.as_os_str().as_bytes()).ok()?;
        // SAFETY: c is NUL-terminated and s is a valid out buffer.
        let mut s: libc::statfs = unsafe { std::mem::zeroed() };
        (unsafe { libc::statfs(c.as_ptr(), &mut s) } == 0).then(|| from_statfs(&s))
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
mod volumes_impl {
    use super::Volume;
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    use std::path::{Path, PathBuf};

    fn statvfs(mount: &Path) -> Option<(u64, u64, u64)> {
        let c = CString::new(mount.as_os_str().as_bytes()).ok()?;
        // SAFETY: c is NUL-terminated and s is a valid out buffer.
        let mut s: libc::statvfs = unsafe { std::mem::zeroed() };
        if unsafe { libc::statvfs(c.as_ptr(), &mut s) } != 0 {
            return None;
        }
        let bs = s.f_frsize as u64;
        Some((
            s.f_blocks as u64 * bs,
            (s.f_blocks as u64).saturating_sub(s.f_bfree as u64) * bs,
            s.f_bavail as u64 * bs,
        ))
    }

    pub fn list() -> Vec<Volume> {
        const REAL: &[&str] = &[
            "ext2", "ext3", "ext4", "xfs", "btrfs", "zfs", "f2fs", "vfat", "exfat", "ntfs",
            "ntfs3", "fuseblk", "nfs", "nfs4", "cifs", "smb3",
        ];
        let Ok(mounts) = std::fs::read_to_string("/proc/self/mounts") else {
            return Vec::new();
        };
        mounts
            .lines()
            .filter_map(|l| {
                let mut f = l.split_whitespace();
                let (dev, mount, fs) = (f.next()?, f.next()?, f.next()?);
                if !REAL.contains(&fs) {
                    return None;
                }
                let mount = PathBuf::from(mount.replace("\\040", " "));
                let (total, used, free) = statvfs(&mount)?;
                (total > 0).then(|| Volume {
                    name: mount
                        .file_name()
                        .map_or_else(|| dev.to_string(), |n| n.to_string_lossy().into_owned()),
                    mount,
                    fs: fs.to_string(),
                    total,
                    used,
                    free,
                })
            })
            .collect()
    }

    pub fn of(path: &Path) -> Option<Volume> {
        list()
            .into_iter()
            .filter(|v| path.starts_with(&v.mount))
            .max_by_key(|v| v.mount.as_os_str().len())
    }
}

#[cfg(windows)]
mod volumes_impl {
    use super::Volume;
    use std::os::windows::ffi::OsStrExt;
    use std::path::{Component, Path, PathBuf};
    use std::ptr::null_mut;
    use windows_sys::Win32::Storage::FileSystem::{
        GetDiskFreeSpaceExW, GetDriveTypeW, GetLogicalDrives, GetVolumeInformationW,
    };

    // GetDriveTypeW results worth listing (winbase.h).
    const DRIVE_REMOVABLE: u32 = 2;
    const DRIVE_FIXED: u32 = 3;
    const DRIVE_REMOTE: u32 = 4;

    fn wide(path: &Path) -> Vec<u16> {
        path.as_os_str().encode_wide().chain(Some(0)).collect()
    }

    fn utf16(v: &[u16]) -> String {
        let end = v.iter().position(|&c| c == 0).unwrap_or(v.len());
        String::from_utf16_lossy(&v[..end])
    }

    fn volume(root: PathBuf) -> Option<Volume> {
        let w = wide(&root);
        let (mut avail, mut total, mut free) = (0u64, 0u64, 0u64);
        // SAFETY: w is NUL-terminated; the out pointers are valid u64s.
        if unsafe { GetDiskFreeSpaceExW(w.as_ptr(), &mut avail, &mut total, &mut free) } == 0 {
            return None;
        }
        let mut label = [0u16; 261];
        let mut fs = [0u16; 261];
        // SAFETY: buffers are sized as passed; unneeded out params may be null.
        let ok = unsafe {
            GetVolumeInformationW(
                w.as_ptr(),
                label.as_mut_ptr(),
                label.len() as u32,
                null_mut(),
                null_mut(),
                null_mut(),
                fs.as_mut_ptr(),
                fs.len() as u32,
            )
        };
        let (label, fs) = if ok == 0 {
            (String::new(), String::new())
        } else {
            (utf16(&label), utf16(&fs))
        };
        let drive = root.to_string_lossy().trim_end_matches('\\').to_string();
        Some(Volume {
            name: if label.is_empty() {
                drive
            } else {
                format!("{label} ({drive})")
            },
            mount: root,
            fs,
            total,
            used: total.saturating_sub(free),
            free: avail,
        })
    }

    pub fn list() -> Vec<Volume> {
        // SAFETY: no arguments; returns a bitmask of drive letters.
        let mask = unsafe { GetLogicalDrives() };
        (0..26u32)
            .filter(|i| mask & (1 << i) != 0)
            .filter_map(|i| {
                let root = PathBuf::from(format!("{}:\\", (b'A' + i as u8) as char));
                let w = wide(&root);
                // SAFETY: w is NUL-terminated.
                let kind = unsafe { GetDriveTypeW(w.as_ptr()) };
                matches!(kind, DRIVE_FIXED | DRIVE_REMOVABLE | DRIVE_REMOTE)
                    .then(|| volume(root))
                    .flatten()
            })
            .collect()
    }

    pub fn of(path: &Path) -> Option<Volume> {
        let mut root = PathBuf::new();
        for c in path.components().take(2) {
            match c {
                Component::Prefix(_) | Component::RootDir => root.push(c),
                _ => break,
            }
        }
        if root.as_os_str().is_empty() {
            return None;
        }
        volume(root)
    }
}

// MARK: file operations (Move, Trash, Delete)

pub mod ops {
    use std::fs;
    use std::io;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicUsize, Ordering};

    pub fn trash(path: &Path) -> Result<(), String> {
        trash::delete(path).map_err(|e| e.to_string())
    }

    /// Removes the item itself: a link is removed, never what it points to.
    pub fn delete_permanently(path: &Path) -> Result<(), String> {
        let ft = fs::symlink_metadata(path)
            .map_err(|e| e.to_string())?
            .file_type();
        if ft.is_dir() {
            fs::remove_dir_all(path)
        } else if is_dir_link(&ft) {
            fs::remove_dir(path)
        } else {
            fs::remove_file(path)
        }
        .map_err(|e| e.to_string())
    }

    /// Windows removes a link to a folder the way it removes a folder.
    fn is_dir_link(ft: &fs::FileType) -> bool {
        #[cfg(windows)]
        {
            std::os::windows::fs::FileTypeExt::is_symlink_dir(ft)
        }
        #[cfg(not(windows))]
        {
            let _ = ft;
            false
        }
    }

    /// Move `src` into `dest_dir`, copying and deleting when the destination is on another volume.
    /// `files` counts copied files for progress. Returns the new path.
    pub fn move_into(src: &Path, dest_dir: &Path, files: &AtomicUsize) -> Result<PathBuf, String> {
        let dest = destination(src, dest_dir)?;
        match fs::rename(src, &dest) {
            Ok(()) => Ok(dest),
            Err(e) if cross_device(&e) => {
                copy_then_delete(src, &dest, files)?;
                Ok(dest)
            }
            Err(e) => Err(e.to_string()),
        }
    }

    /// Where `src` would land in `dest_dir`, or why it must not be moved there. Touches nothing.
    fn destination(src: &Path, dest_dir: &Path) -> Result<PathBuf, String> {
        let name = src.file_name().ok_or("cannot move a root folder")?;
        // Resolved, so a link or a `..` in either path cannot hide that one is inside the other.
        // The item itself is not resolved: a link is moved as a link.
        let real = |p: &Path| fs::canonicalize(p).map_err(|e| format!("{}: {e}", p.display()));
        let parent = match src.parent() {
            Some(p) if !p.as_os_str().is_empty() => real(p)?,
            _ => real(Path::new("."))?,
        };
        let into = real(dest_dir)?;
        if into == parent {
            return Err(format!(
                "{} is already in {}",
                name.to_string_lossy(),
                dest_dir.display()
            ));
        }
        if into.starts_with(parent.join(name)) {
            return Err("cannot move a folder into itself".into());
        }
        let dest = dest_dir.join(name);
        // Not `exists`: that follows links, and a link to nothing is still in the way. A rename
        // would replace it without asking.
        if fs::symlink_metadata(&dest).is_ok() {
            return Err(format!("{} already exists", dest.display()));
        }
        Ok(dest)
    }

    fn cross_device(e: &io::Error) -> bool {
        // EXDEV on Unix, ERROR_NOT_SAME_DEVICE on Windows.
        e.raw_os_error() == Some(if cfg!(windows) { 17 } else { 18 })
    }

    /// The move to another volume. The original is only removed after everything was copied.
    fn copy_then_delete(src: &Path, dest: &Path, files: &AtomicUsize) -> Result<(), String> {
        copy_tree(src, dest, files)?;
        delete_permanently(src).map_err(|e| {
            format!(
                "copied to {}, but the original could not be removed: {e}",
                dest.display()
            )
        })
    }

    /// Copy `src` to `dest`, which must not exist. A copy that fails takes away what it made.
    fn copy_tree(src: &Path, dest: &Path, files: &AtomicUsize) -> Result<(), String> {
        let mut created = false;
        let mut dirs = Vec::new();
        let result = copy_entry(src, dest, files, Some(&mut created), &mut dirs);
        match result {
            Ok(()) => {
                // Last and deepest first: a folder that is read-only could not be filled or tidied.
                for (dir, meta) in dirs {
                    let _ = fs::set_permissions(&dir, meta.permissions());
                    if let Ok(m) = meta.modified() {
                        let _ = fs::File::open(&dir).and_then(|f| f.set_modified(m));
                    }
                }
            }
            // Only when this copy made `dest`: something that was already there is not ours.
            Err(_) if created => {
                let _ = delete_permanently(dest);
            }
            Err(_) => {}
        }
        result
    }

    fn copy_entry(
        src: &Path,
        dest: &Path,
        files: &AtomicUsize,
        top: Option<&mut bool>,
        dirs: &mut Vec<(PathBuf, fs::Metadata)>,
    ) -> Result<(), String> {
        let at = |p: &Path, e: io::Error| format!("{}: {e}", p.display());
        let made = |top: Option<&mut bool>| {
            if let Some(created) = top {
                *created = true;
            }
        };
        let meta = fs::symlink_metadata(src).map_err(|e| at(src, e))?;
        let ft = meta.file_type();
        if ft.is_symlink() {
            let target = fs::read_link(src).map_err(|e| at(src, e))?;
            make_link(&target, dest, &ft)?;
            made(top);
            return Ok(());
        }
        if ft.is_dir() {
            fs::create_dir(dest).map_err(|e| at(dest, e))?;
            made(top);
            for entry in fs::read_dir(src).map_err(|e| at(src, e))? {
                let entry = entry.map_err(|e| at(src, e))?;
                let to = dest.join(entry.file_name());
                copy_entry(&entry.path(), &to, files, None, dirs)?;
            }
            dirs.push((dest.to_path_buf(), meta));
            return Ok(());
        }
        if !ft.is_file() {
            // Reading a pipe or a device would wait forever or copy something endless.
            return Err(format!(
                "{}: only files, folders and links can be moved to another volume",
                src.display()
            ));
        }
        // Reserved first: `fs::copy` would replace a file that appeared at the destination.
        fs::File::create_new(dest).map_err(|e| at(dest, e))?;
        made(top);
        fs::copy(src, dest).map_err(|e| at(src, e))?;
        let copied = fs::metadata(dest).map_err(|e| at(dest, e))?.len();
        if copied != meta.len() {
            return Err(format!("{}: changed while it was copied", src.display()));
        }
        if let Ok(m) = meta.modified() {
            let _ = fs::File::options()
                .write(true)
                .open(dest)
                .and_then(|f| f.set_modified(m));
        }
        files.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }

    #[cfg(unix)]
    fn make_link(target: &Path, dest: &Path, _link: &fs::FileType) -> Result<(), String> {
        std::os::unix::fs::symlink(target, dest).map_err(|e| format!("{}: {e}", dest.display()))
    }

    #[cfg(windows)]
    fn make_link(target: &Path, dest: &Path, link: &fs::FileType) -> Result<(), String> {
        use std::os::windows::fs::{FileTypeExt, symlink_dir, symlink_file};
        if link.is_symlink_dir() {
            symlink_dir(target, dest)
        } else {
            symlink_file(target, dest)
        }
        .map_err(|e| {
            format!(
                "{}: the link could not be made ({e}). Windows needs Developer Mode or \
                 administrator rights to create symbolic links; nothing was moved.",
                dest.display()
            )
        })
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        /// An empty folder of this test's own, under the system's temporary folder.
        fn temp(name: &str) -> PathBuf {
            let dir = std::env::temp_dir().join(format!("rustdu-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            dir
        }

        #[cfg(unix)]
        fn chmod(path: &Path, mode: u32) {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
        }

        /// Permission bits do not stop root, so tests that rely on them cannot run as root.
        #[cfg(unix)]
        fn is_root() -> bool {
            // SAFETY: geteuid has no preconditions.
            unsafe { libc::geteuid() == 0 }
        }

        #[test]
        fn moves_within_a_volume_and_refuses_existing_targets() {
            let dir = std::env::temp_dir().join(format!("rustdu-ops-{}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(dir.join("a/inner")).unwrap();
            fs::create_dir_all(dir.join("b")).unwrap();
            fs::write(dir.join("a/inner/f.txt"), b"hi").unwrap();
            let files = AtomicUsize::new(0);
            let moved = move_into(&dir.join("a"), &dir.join("b"), &files).unwrap();
            assert_eq!(moved, dir.join("b/a"));
            assert!(dir.join("b/a/inner/f.txt").exists());
            assert!(!dir.join("a").exists());
            fs::create_dir_all(dir.join("a")).unwrap();
            assert!(move_into(&dir.join("a"), &dir.join("b"), &files).is_err());
            assert!(move_into(&dir.join("b"), &dir.join("b/a"), &files).is_err());
            // A copied tree keeps its files and counts them.
            copy_tree(&dir.join("b"), &dir.join("c"), &files).unwrap();
            assert_eq!(files.load(Ordering::Relaxed), 1);
            assert!(dir.join("c/a/inner/f.txt").exists());
            delete_permanently(&dir).unwrap();
            assert!(!dir.exists());
        }

        #[test]
        fn the_copy_path_moves_a_whole_tree() {
            let dir = temp("copy-move");
            let src = dir.join("src");
            fs::create_dir_all(src.join("deep/er")).unwrap();
            fs::create_dir(src.join("empty")).unwrap();
            fs::write(src.join("top.txt"), b"top").unwrap();
            fs::write(src.join("deep/er/data.bin"), vec![7u8; 70_000]).unwrap();
            let old = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_500_000_000);
            fs::File::options()
                .write(true)
                .open(src.join("top.txt"))
                .unwrap()
                .set_modified(old)
                .unwrap();
            let dest = dir.join("other-volume").join("src");
            fs::create_dir(dir.join("other-volume")).unwrap();
            let files = AtomicUsize::new(0);
            copy_then_delete(&src, &dest, &files).unwrap();
            assert!(!src.exists(), "the original is gone after a complete copy");
            assert_eq!(files.load(Ordering::Relaxed), 2);
            assert_eq!(fs::read(dest.join("top.txt")).unwrap(), b"top");
            assert_eq!(
                fs::read(dest.join("deep/er/data.bin")).unwrap(),
                vec![7u8; 70_000]
            );
            assert!(dest.join("empty").is_dir());
            assert_eq!(
                fs::metadata(dest.join("top.txt"))
                    .unwrap()
                    .modified()
                    .unwrap(),
                old
            );
            fs::remove_dir_all(&dir).unwrap();
        }

        #[cfg(unix)]
        #[test]
        fn the_copy_path_keeps_folder_permissions() {
            use std::os::unix::fs::PermissionsExt;
            let dir = temp("copy-modes");
            let src = dir.join("src");
            fs::create_dir_all(src.join("private/inner")).unwrap();
            fs::write(src.join("private/inner/secret"), b"s").unwrap();
            chmod(&src.join("private"), 0o700);
            // Read-only folders too: they are filled before they are closed.
            chmod(&src.join("private/inner"), 0o500);
            let dest = dir.join("dest");
            copy_tree(&src, &dest, &AtomicUsize::new(0)).unwrap();
            let mode = |p: &str| fs::metadata(dest.join(p)).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode("private"), 0o700);
            assert_eq!(mode("private/inner"), 0o500);
            assert_eq!(fs::read(dest.join("private/inner/secret")).unwrap(), b"s");
            for root in [&src, &dest] {
                chmod(&root.join("private/inner"), 0o700);
            }
            fs::remove_dir_all(&dir).unwrap();
        }

        #[cfg(unix)]
        #[test]
        fn a_failed_copy_leaves_no_partial_destination_and_keeps_the_source() {
            if is_root() {
                return;
            }
            let dir = temp("copy-fails");
            let src = dir.join("src");
            // Whatever order the folder is read in, something is copied before or after the
            // file that cannot be read.
            for sub in ["a", "b", "c"] {
                fs::create_dir_all(src.join(sub)).unwrap();
                fs::write(src.join(sub).join("ok.txt"), sub).unwrap();
            }
            fs::write(src.join("b/locked.txt"), b"secret").unwrap();
            chmod(&src.join("b/locked.txt"), 0o000);
            let dest = dir.join("dest");
            let err = copy_then_delete(&src, &dest, &AtomicUsize::new(0)).unwrap_err();
            assert!(err.contains("locked.txt"), "{err}");
            assert!(
                fs::symlink_metadata(&dest).is_err(),
                "the partial copy is removed"
            );
            chmod(&src.join("b/locked.txt"), 0o600);
            for sub in ["a", "b", "c"] {
                assert_eq!(
                    fs::read_to_string(src.join(sub).join("ok.txt")).unwrap(),
                    sub
                );
            }
            assert_eq!(fs::read(src.join("b/locked.txt")).unwrap(), b"secret");
            fs::remove_dir_all(&dir).unwrap();
        }

        #[cfg(unix)]
        #[test]
        fn a_copy_into_a_read_only_place_fails_and_keeps_the_source() {
            if is_root() {
                return;
            }
            let dir = temp("copy-readonly");
            fs::create_dir(dir.join("locked")).unwrap();
            fs::write(dir.join("f.txt"), b"keep").unwrap();
            chmod(&dir.join("locked"), 0o500);
            let dest = dir.join("locked/f.txt");
            assert!(copy_then_delete(&dir.join("f.txt"), &dest, &AtomicUsize::new(0)).is_err());
            assert_eq!(fs::read(dir.join("f.txt")).unwrap(), b"keep");
            chmod(&dir.join("locked"), 0o700);
            assert!(fs::symlink_metadata(&dest).is_err());
            fs::remove_dir_all(&dir).unwrap();
        }

        #[cfg(unix)]
        #[test]
        fn links_are_copied_as_links_and_their_targets_left_alone() {
            use std::os::unix::fs::symlink;
            let dir = temp("copy-links");
            fs::create_dir_all(dir.join("outside")).unwrap();
            fs::write(dir.join("outside/kept.txt"), b"kept").unwrap();
            let src = dir.join("src");
            fs::create_dir(&src).unwrap();
            fs::write(src.join("real.txt"), b"real").unwrap();
            symlink("real.txt", src.join("to-file")).unwrap();
            symlink(dir.join("outside"), src.join("to-dir")).unwrap();
            symlink("nowhere", src.join("dangling")).unwrap();
            symlink(".", src.join("loop")).unwrap();
            let dest = dir.join("dest");
            let files = AtomicUsize::new(0);
            copy_then_delete(&src, &dest, &files).unwrap();
            assert_eq!(files.load(Ordering::Relaxed), 1, "targets are not copied");
            let link = |name: &str| fs::read_link(dest.join(name)).unwrap();
            assert_eq!(link("to-file"), Path::new("real.txt"));
            assert_eq!(link("to-dir"), dir.join("outside"));
            assert_eq!(link("dangling"), Path::new("nowhere"));
            assert_eq!(link("loop"), Path::new("."));
            assert!(!src.exists());
            assert_eq!(fs::read(dir.join("outside/kept.txt")).unwrap(), b"kept");

            // A link that is itself the thing being moved.
            symlink(dir.join("outside"), dir.join("alias")).unwrap();
            copy_then_delete(&dir.join("alias"), &dest.join("alias"), &files).unwrap();
            assert_eq!(
                fs::read_link(dest.join("alias")).unwrap(),
                dir.join("outside")
            );
            assert!(fs::symlink_metadata(dir.join("alias")).is_err());
            assert_eq!(fs::read(dir.join("outside/kept.txt")).unwrap(), b"kept");
            fs::remove_dir_all(&dir).unwrap();
        }

        #[cfg(unix)]
        #[test]
        fn deleting_a_link_keeps_what_it_points_to() {
            let dir = temp("delete-link");
            fs::create_dir(dir.join("target")).unwrap();
            fs::write(dir.join("target/f"), b"x").unwrap();
            std::os::unix::fs::symlink(dir.join("target"), dir.join("link")).unwrap();
            delete_permanently(&dir.join("link")).unwrap();
            assert!(fs::symlink_metadata(dir.join("link")).is_err());
            assert!(dir.join("target/f").exists());
            fs::remove_dir_all(&dir).unwrap();
        }

        #[cfg(unix)]
        #[test]
        fn a_pipe_stops_the_copy_instead_of_hanging_it() {
            use std::os::unix::ffi::OsStrExt;
            let dir = temp("copy-pipe");
            let src = dir.join("src");
            fs::create_dir(&src).unwrap();
            fs::write(src.join("f.txt"), b"f").unwrap();
            let pipe = std::ffi::CString::new(src.join("pipe").as_os_str().as_bytes()).unwrap();
            // SAFETY: a valid, nul-terminated path.
            assert_eq!(unsafe { libc::mkfifo(pipe.as_ptr(), 0o600) }, 0);
            let dest = dir.join("dest");
            let err = copy_then_delete(&src, &dest, &AtomicUsize::new(0)).unwrap_err();
            assert!(err.contains("pipe"), "{err}");
            assert!(fs::symlink_metadata(&dest).is_err());
            assert!(src.join("f.txt").exists() && fs::symlink_metadata(src.join("pipe")).is_ok());
            fs::remove_dir_all(&dir).unwrap();
        }

        #[test]
        fn a_name_that_is_taken_at_the_destination_is_refused() {
            let dir = temp("collide");
            fs::create_dir_all(dir.join("from")).unwrap();
            fs::create_dir_all(dir.join("to/folder")).unwrap();
            fs::write(dir.join("from/file.txt"), b"new").unwrap();
            fs::write(dir.join("to/file.txt"), b"old").unwrap();
            fs::create_dir(dir.join("from/folder")).unwrap();
            fs::write(dir.join("from/folder/new.txt"), b"new").unwrap();
            fs::write(dir.join("to/folder/old.txt"), b"old").unwrap();
            let files = AtomicUsize::new(0);
            for name in ["file.txt", "folder"] {
                let err = move_into(&dir.join("from").join(name), &dir.join("to"), &files);
                assert!(err.unwrap_err().contains("already exists"));
                // The copy path on its own, as when the name is taken after the check.
                let from = dir.join("from").join(name);
                assert!(copy_then_delete(&from, &dir.join("to").join(name), &files).is_err());
            }
            assert_eq!(fs::read(dir.join("to/file.txt")).unwrap(), b"old");
            assert_eq!(fs::read(dir.join("from/file.txt")).unwrap(), b"new");
            assert_eq!(fs::read(dir.join("to/folder/old.txt")).unwrap(), b"old");
            assert!(!dir.join("to/folder/new.txt").exists());
            assert_eq!(fs::read(dir.join("from/folder/new.txt")).unwrap(), b"new");
            fs::remove_dir_all(&dir).unwrap();
        }

        #[cfg(unix)]
        #[test]
        fn a_link_to_nothing_at_the_destination_is_not_replaced() {
            let dir = temp("collide-link");
            fs::create_dir(dir.join("to")).unwrap();
            fs::write(dir.join("f"), b"f").unwrap();
            std::os::unix::fs::symlink("nowhere", dir.join("to/f")).unwrap();
            let err = move_into(&dir.join("f"), &dir.join("to"), &AtomicUsize::new(0));
            assert!(err.unwrap_err().contains("already exists"));
            assert_eq!(
                fs::read_link(dir.join("to/f")).unwrap(),
                Path::new("nowhere")
            );
            assert_eq!(fs::read(dir.join("f")).unwrap(), b"f");
            fs::remove_dir_all(&dir).unwrap();
        }

        #[test]
        fn a_move_into_itself_or_to_where_it_is_touches_nothing() {
            let dir = temp("into-itself");
            fs::create_dir_all(dir.join("a/inner")).unwrap();
            fs::write(dir.join("a/inner/f.txt"), b"f").unwrap();
            let files = AtomicUsize::new(0);
            let a = dir.join("a");
            let inside = move_into(&a, &dir.join("a/inner"), &files).unwrap_err();
            assert!(inside.contains("into itself"), "{inside}");
            assert!(move_into(&a, &a, &files).is_err());
            // Spelled so that the paths do not look nested.
            let dotted = dir.join("a/inner/../inner");
            assert!(move_into(&a, &dotted, &files).is_err());
            let same = move_into(&a, &dir, &files).unwrap_err();
            assert!(same.contains("already in"), "{same}");
            let file = dir.join("a/inner/f.txt");
            assert!(move_into(&file, &dir.join("a/inner"), &files).is_err());
            assert!(move_into(&a, &dir.join("missing"), &files).is_err());
            #[cfg(unix)]
            {
                std::os::unix::fs::symlink(dir.join("a/inner"), dir.join("shortcut")).unwrap();
                let linked = move_into(&a, &dir.join("shortcut"), &files).unwrap_err();
                assert!(linked.contains("into itself"), "{linked}");
            }
            assert_eq!(fs::read(&file).unwrap(), b"f");
            assert_eq!(fs::read_dir(dir.join("a/inner")).unwrap().count(), 1);
            fs::remove_dir_all(&dir).unwrap();
        }
    }
}

// MARK: Trash / Recycle Bin

pub mod bin {
    use std::path::{Path, PathBuf};

    /// Restore works through the OS on Windows and Linux; macOS keeps "Put Back" inside Finder.
    pub const CAN_RESTORE: bool = !cfg!(target_os = "macos");

    #[derive(Clone, Debug)]
    pub struct Item {
        pub name: String,
        pub original: Option<PathBuf>,
        /// Unix seconds.
        pub deleted: i64,
        /// Where the item is stored now, for sizing and reveal.
        pub path: Option<PathBuf>,
        #[cfg(not(target_os = "macos"))]
        raw: trash::TrashItem,
    }

    #[cfg(not(target_os = "macos"))]
    pub fn list() -> Result<Vec<Item>, String> {
        let items = trash::os_limited::list().map_err(|e| e.to_string())?;
        Ok(items
            .into_iter()
            .map(|t| Item {
                name: t.name.to_string_lossy().into_owned(),
                original: Some(t.original_path()),
                deleted: t.time_deleted,
                path: storage_path(&t),
                raw: t,
            })
            .collect())
    }

    #[cfg(not(target_os = "macos"))]
    fn storage_path(t: &trash::TrashItem) -> Option<PathBuf> {
        let p = if cfg!(windows) {
            // The parsing name of a recycled file is its $R path.
            PathBuf::from(&t.id)
        } else {
            freedesktop_data_path(Path::new(&t.id))?
        };
        p.exists().then_some(p)
    }

    /// Where the freedesktop.org trash keeps the data of the item that `.../info/<x>.trashinfo`
    /// describes: `.../files/<x>`.
    #[cfg(any(not(target_os = "macos"), test))]
    fn freedesktop_data_path(info: &Path) -> Option<PathBuf> {
        if info.extension()? != "trashinfo" {
            return None;
        }
        Some(
            info.parent()?
                .parent()?
                .join("files")
                .join(info.file_stem()?),
        )
    }

    /// Why these items cannot all go back where they came from, checked before any of them is
    /// moved: the OS stops at the first one that is in the way and leaves the job half done.
    #[cfg(any(not(target_os = "macos"), test))]
    fn restore_blocker(originals: &[PathBuf], exists: impl Fn(&Path) -> bool) -> Option<String> {
        for (i, path) in originals.iter().enumerate() {
            if originals[..i].contains(path) {
                return Some(format!(
                    "More than one selected item came from {}: restore them one at a time.",
                    path.display()
                ));
            }
        }
        let taken = originals.iter().find(|p| exists(p))?;
        Some(format!(
            "{} already exists: move or rename it, then restore again. Nothing was restored.",
            taken.display()
        ))
    }

    /// For the case `restore_blocker` cannot see coming: the place was taken in the meantime.
    #[cfg(any(not(target_os = "macos"), test))]
    fn restore_error(e: &trash::Error) -> String {
        match e {
            trash::Error::RestoreCollision {
                path,
                remaining_items,
            } => format!(
                "{} already exists: move or rename it, then restore again. {} not restored.",
                path.display(),
                match remaining_items.len() {
                    1 => "1 item was".to_string(),
                    n => format!("{n} items were"),
                }
            ),
            trash::Error::RestoreTwins { path, .. } => format!(
                "More than one selected item came from {}: restore them one at a time.",
                path.display()
            ),
            other => other.to_string(),
        }
    }

    #[cfg(not(target_os = "macos"))]
    pub fn restore(items: &[Item]) -> Result<(), String> {
        let originals: Vec<PathBuf> = items.iter().filter_map(|i| i.original.clone()).collect();
        // Not `exists`: a link to nothing is in the way too.
        if let Some(why) = restore_blocker(&originals, |p| std::fs::symlink_metadata(p).is_ok()) {
            return Err(why);
        }
        trash::os_limited::restore_all(items.iter().map(|i| i.raw.clone()))
            .map_err(|e| restore_error(&e))
    }

    #[cfg(not(target_os = "macos"))]
    pub fn purge(items: &[Item]) -> Result<(), String> {
        trash::os_limited::purge_all(items.iter().map(|i| i.raw.clone())).map_err(|e| e.to_string())
    }

    #[cfg(target_os = "macos")]
    pub fn list() -> Result<Vec<Item>, String> {
        use std::fs;
        use std::os::unix::fs::MetadataExt;
        let dirs = trash_dirs()?;
        let main = dirs[0].clone();
        let mut out = Vec::new();
        let mut error = None;
        for dir in dirs {
            match fs::read_dir(&dir) {
                Ok(rd) => {
                    for e in rd.flatten() {
                        let name = e.file_name().to_string_lossy().into_owned();
                        if name == ".DS_Store" {
                            continue;
                        }
                        let Ok(meta) = e.metadata() else { continue };
                        out.push(Item {
                            name,
                            original: None,
                            // The inode change time is when the item was moved into the Trash.
                            deleted: meta.ctime(),
                            path: Some(e.path()),
                        });
                    }
                }
                Err(e) if dir == main => {
                    error = Some(format!(
                        "{}: {e}. Grant Full Disk Access in System Settings › Privacy & Security to see the Trash.",
                        dir.display()
                    ));
                }
                Err(_) => {}
            }
        }
        match error {
            Some(e) if out.is_empty() => Err(e),
            _ => Ok(out),
        }
    }

    #[cfg(target_os = "macos")]
    pub fn restore(_items: &[Item]) -> Result<(), String> {
        Err("On macOS, use Put Back in the Finder: Reveal opens the item in the Trash.".into())
    }

    /// The user's Trash first, then the one each mounted volume keeps for this user.
    #[cfg(target_os = "macos")]
    fn trash_dirs() -> Result<Vec<PathBuf>, String> {
        let home = std::env::home_dir().ok_or("no home folder")?;
        // SAFETY: getuid has no preconditions.
        let uid = unsafe { libc::getuid() };
        let volumes = std::fs::read_dir("/Volumes")
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path());
        let mut dirs = mac_trash_dirs(&home, volumes, uid);
        // The user's own Trash stays even when it cannot be read: `list` reports why.
        let own = dirs[0].clone();
        dirs.retain(|d| *d == own || d.is_dir());
        Ok(dirs)
    }

    /// External volumes keep a per-user trash in `<volume>/.Trashes/<uid>`.
    #[cfg(any(target_os = "macos", test))]
    fn mac_trash_dirs(
        home: &Path,
        volumes: impl Iterator<Item = PathBuf>,
        uid: u32,
    ) -> Vec<PathBuf> {
        let mut dirs = vec![home.join(".Trash")];
        dirs.extend(volumes.map(|v| v.join(".Trashes").join(uid.to_string())));
        dirs
    }

    /// Deleting for good is only ever done to something that lies directly in a Trash folder.
    #[cfg(any(target_os = "macos", test))]
    fn is_trashed(path: &Path, trash_dirs: &[PathBuf]) -> bool {
        path.file_name().is_some()
            && path
                .parent()
                .is_some_and(|dir| trash_dirs.iter().any(|t| t == dir))
    }

    #[cfg(target_os = "macos")]
    pub fn purge(items: &[Item]) -> Result<(), String> {
        let dirs = trash_dirs()?;
        for i in items {
            if let Some(p) = &i.path {
                if !is_trashed(p, &dirs) {
                    return Err(format!("{} is not in the Trash", p.display()));
                }
                super::ops::delete_permanently(p)?;
            }
        }
        Ok(())
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn freedesktop_data_sits_beside_the_info_folder() {
            let info = Path::new("/home/u/.local/share/Trash/info/report.tar.gz.trashinfo");
            assert_eq!(
                freedesktop_data_path(info),
                Some(PathBuf::from(
                    "/home/u/.local/share/Trash/files/report.tar.gz"
                ))
            );
            assert_eq!(
                freedesktop_data_path(Path::new("/t/info/.hidden.trashinfo")),
                Some(PathBuf::from("/t/files/.hidden"))
            );
            assert_eq!(freedesktop_data_path(Path::new("/t/info/readme.txt")), None);
            assert_eq!(freedesktop_data_path(Path::new("x.trashinfo")), None);
        }

        #[cfg(unix)]
        #[test]
        fn freedesktop_data_path_keeps_names_that_are_not_utf8() {
            use std::ffi::OsStr;
            use std::os::unix::ffi::OsStrExt;
            let info = Path::new("/t/info").join(OsStr::from_bytes(b"caf\xE9.trashinfo"));
            assert_eq!(
                freedesktop_data_path(&info),
                Some(Path::new("/t/files").join(OsStr::from_bytes(b"caf\xE9")))
            );
        }

        #[test]
        fn restore_is_refused_as_a_whole_when_a_place_is_taken() {
            let paths = [PathBuf::from("/d/a.txt"), PathBuf::from("/d/b.txt")];
            assert_eq!(restore_blocker(&paths, |_| false), None);
            assert_eq!(restore_blocker(&[], |_| true), None);
            let taken = restore_blocker(&paths, |p| p.ends_with("b.txt")).unwrap();
            assert!(taken.starts_with("/d/b.txt already exists"), "{taken}");
            assert!(taken.ends_with("Nothing was restored."), "{taken}");
            // Two deleted versions of one file cannot both go back.
            let twins = [paths[0].clone(), paths[1].clone(), paths[0].clone()];
            let twice = restore_blocker(&twins, |_| false).unwrap();
            assert!(twice.contains("/d/a.txt") && twice.contains("one at a time"));
        }

        #[test]
        fn restore_blocker_sees_real_files_and_links_to_nothing() {
            let dir = std::env::temp_dir().join(format!("rustdu-restore-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            let there = |p: &Path| std::fs::symlink_metadata(p).is_ok();
            let original = dir.join("report.txt");
            assert_eq!(
                restore_blocker(std::slice::from_ref(&original), there),
                None
            );
            std::fs::write(&original, b"newer").unwrap();
            assert!(restore_blocker(std::slice::from_ref(&original), there).is_some());
            #[cfg(unix)]
            {
                let link = dir.join("link");
                std::os::unix::fs::symlink("nowhere", &link).unwrap();
                assert!(restore_blocker(&[link], there).is_some());
            }
            assert_eq!(std::fs::read(&original).unwrap(), b"newer");
            std::fs::remove_dir_all(&dir).unwrap();
        }

        #[test]
        fn restore_errors_say_what_is_in_the_way() {
            let item = |name: &str| trash::TrashItem {
                id: name.into(),
                name: name.into(),
                original_parent: PathBuf::from("/d"),
                time_deleted: 0,
            };
            let collision = trash::Error::RestoreCollision {
                path: PathBuf::from("/d/a.txt"),
                remaining_items: vec![item("a.txt"), item("b.txt")],
            };
            assert_eq!(
                restore_error(&collision),
                "/d/a.txt already exists: move or rename it, then restore again. 2 items were not restored."
            );
            let twins = trash::Error::RestoreTwins {
                path: PathBuf::from("/d/a.txt"),
                items: vec![item("a.txt"), item("a.txt")],
            };
            assert!(restore_error(&twins).contains("one at a time"));
        }

        #[test]
        fn mac_trash_folders_and_what_counts_as_trashed() {
            let volumes = [
                PathBuf::from("/Volumes/Backup"),
                PathBuf::from("/Volumes/USB"),
            ];
            let dirs = mac_trash_dirs(Path::new("/Users/me"), volumes.into_iter(), 501);
            assert_eq!(
                dirs,
                [
                    PathBuf::from("/Users/me/.Trash"),
                    PathBuf::from("/Volumes/Backup/.Trashes/501"),
                    PathBuf::from("/Volumes/USB/.Trashes/501"),
                ]
            );
            assert!(is_trashed(Path::new("/Users/me/.Trash/old.txt"), &dirs));
            assert!(is_trashed(
                Path::new("/Volumes/USB/.Trashes/501/dir"),
                &dirs
            ));
            // Not the Trash itself, nothing deeper, nothing beside it, nobody else's.
            assert!(!is_trashed(Path::new("/Users/me/.Trash"), &dirs));
            assert!(!is_trashed(Path::new("/Users/me/.Trash/dir/inner"), &dirs));
            assert!(!is_trashed(Path::new("/Users/me/Documents/old.txt"), &dirs));
            assert!(!is_trashed(
                Path::new("/Volumes/USB/.Trashes/502/dir"),
                &dirs
            ));
            assert!(!is_trashed(Path::new("/Users/me/.Trash/.."), &dirs));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_pointer_width = "64")]
    #[test]
    fn a_node_stays_small() {
        // A scan keeps one per file, millions of them: what few nodes have goes in a Box.
        let size = std::mem::size_of::<Node>();
        assert!(size <= 200, "a node takes {size} bytes");
    }

    /// What a repository's own config can make git run must not run because someone looks at it.
    #[cfg(unix)]
    #[test]
    fn looking_at_a_repository_runs_nothing_it_names() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("rustdu-git-runs-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("repo")).unwrap();
        let git = |args: &[&str]| {
            let out = std::process::Command::new("git")
                .args([
                    "-c",
                    "user.name=t",
                    "-c",
                    "user.email=t@t",
                    "-c",
                    "commit.gpgsign=false",
                ])
                .args(["-c", "init.defaultBranch=main", "-C"])
                .arg(dir.join("repo"))
                .args(args)
                .output()
                .unwrap();
            assert!(out.status.success(), "{args:?}: {out:?}");
        };
        let (repo, ran, script) = (dir.join("repo"), dir.join("ran"), dir.join("run.sh"));
        fs::write(
            &script,
            format!("#!/bin/sh\necho x >> '{}'\nexit 1\n", ran.display()),
        )
        .unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
        let run = script.to_str().unwrap();
        git(&["init", "-q"]);
        fs::write(repo.join(".gitattributes"), "*.txt filter=x\n").unwrap();
        fs::write(repo.join("a.txt"), "one").unwrap();
        git(&["add", "."]);
        git(&["commit", "-q", "-m", "one"]);
        // The same size and another time: git has to read the file, through its filter.
        std::thread::sleep(std::time::Duration::from_millis(1100));
        fs::write(repo.join("a.txt"), "two").unwrap();
        git(&["config", "filter.x.clean", run]);
        assert_eq!(git_info(&repo).changed, None);
        assert!(!ran.exists(), "status ran the filter");

        // A commit that is missing, and a remote that promises to have it.
        let head = fs::read_to_string(repo.join(".git/refs/heads/main")).unwrap();
        let head = head.trim();
        fs::remove_file(repo.join(".git/objects").join(&head[..2]).join(&head[2..])).unwrap();
        for (key, value) in [
            ("core.repositoryformatversion", "1"),
            ("extensions.partialClone", "origin"),
            ("remote.origin.url", "ssh://example.invalid/x"),
            ("remote.origin.promisor", "true"),
            ("core.sshCommand", run),
        ] {
            git(&["config", key, value]);
        }
        git_info(&repo);
        assert!(!ran.exists(), "git fetched the missing commit");
        fs::remove_dir_all(&dir).unwrap();
    }

    /// Git passes over a `.git` it does not accept and takes the folder itself, or a parent, for the
    /// repository: a config nobody checked, so status must not run there.
    #[cfg(unix)]
    #[test]
    fn status_runs_only_in_the_git_dir_that_was_checked() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("rustdu-git-elsewhere-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let git = |repo: &std::path::Path, args: &[&str]| {
            let out = std::process::Command::new("git")
                .args(["-c", "user.name=t", "-c", "user.email=t@t"])
                .args(["-c", "commit.gpgsign=false", "-C"])
                .arg(repo)
                .args(args)
                .output()
                .unwrap();
            assert!(out.status.success(), "{args:?}: {out:?}");
        };
        let (ran, script) = (dir.join("ran"), dir.join("run.sh"));
        // A repository whose status runs `script`, and a clean `.git/config` that is not a git dir.
        let with_filter = |repo: &std::path::Path| {
            std::fs::create_dir_all(repo).unwrap();
            git(repo, &["init", "-q"]);
            std::fs::write(repo.join(".gitattributes"), "*.txt filter=x\n").unwrap();
            std::fs::write(repo.join("a.txt"), "one").unwrap();
            git(repo, &["add", "."]);
            git(repo, &["commit", "-q", "-m", "one"]);
            git(
                repo,
                &["config", "filter.x.clean", script.to_str().unwrap()],
            );
        };
        let decoy = |at: &std::path::Path| {
            std::fs::create_dir_all(at.join(".git")).unwrap();
            std::fs::write(at.join(".git/config"), "[core]\n\tbare = false\n").unwrap();
        };
        let (parent, own) = (dir.join("parent"), dir.join("own"));
        with_filter(&parent);
        with_filter(&own);
        std::fs::write(
            &script,
            format!("#!/bin/sh\necho x >> '{}'\nexit 1\n", ran.display()),
        )
        .unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        // The same size and another time: git has to read the file, through its filter.
        std::thread::sleep(std::time::Duration::from_millis(1100));
        std::fs::write(parent.join("a.txt"), "two").unwrap();
        std::fs::write(own.join("a.txt"), "two").unwrap();

        // The folder is itself a git dir.
        for entry in std::fs::read_dir(own.join(".git")).unwrap() {
            let entry = entry.unwrap();
            std::fs::rename(entry.path(), own.join(entry.file_name())).unwrap();
        }
        git(&own, &["--git-dir=.", "config", "core.worktree", "."]);
        decoy(&own);
        assert_eq!(git_info(&own).changed, None);
        assert!(!ran.exists(), "status ran the folder's own filter");

        // The folder is inside another repository.
        let sub = parent.join("sub");
        decoy(&sub);
        assert_eq!(git_info(&sub).changed, None);
        assert!(!ran.exists(), "status ran the parent's filter");

        // A worktree's `.git` is a file that names its git dir: it keeps its status.
        let plain = dir.join("plain");
        std::fs::create_dir_all(&plain).unwrap();
        git(&plain, &["init", "-q"]);
        git(&plain, &["commit", "-q", "--allow-empty", "-m", "one"]);
        git(&plain, &["worktree", "add", "-q", "../tree"]);
        assert_eq!(git_info(&dir.join("tree")).changed, Some(0));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Git reads the config of the dir `commondir` names, from a `.git` folder too: a clean `.git/config`
    /// next to it says nothing.
    #[test]
    fn the_config_checked_is_the_one_git_reads() {
        let dir =
            std::env::temp_dir().join(format!("rustdu-commondir-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join(".git")).unwrap();
        fs::create_dir_all(dir.join("common")).unwrap();
        fs::write(dir.join(".git/config"), "[core]\n\tbare = false\n").unwrap();
        fs::write(
            dir.join("common/config"),
            "[filter \"x\"]\n\tclean = run-me\n",
        )
        .unwrap();
        assert!(repo_config_is_safe(&dir));
        let commondir = dir.join(".git/commondir");
        fs::write(&commondir, "../common\r\n").unwrap();
        assert_eq!(gitdir(&dir), Some(dir.join(".git/../common")));
        assert!(!repo_config_is_safe(&dir));
        // Git keeps the rest as written, a leading space too.
        fs::write(&commondir, " ../common\n").unwrap();
        assert_eq!(gitdir(&dir), Some(dir.join(".git").join(" ../common")));
        assert!(!repo_config_is_safe(&dir));
        fs::write(&commondir, b"\xff\n").unwrap();
        assert_eq!(gitdir(&dir), None);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn unix_mode_strings() {
        assert_eq!(unix_mode_string(Kind::Dir, 0o40755), "drwxr-xr-x");
        assert_eq!(unix_mode_string(Kind::File, 0o100644), "-rw-r--r--");
        assert_eq!(unix_mode_string(Kind::File, 0o104755), "-rwsr-xr-x");
        assert_eq!(unix_mode_string(Kind::File, 0o104644), "-rwSr--r--");
        assert_eq!(unix_mode_string(Kind::Dir, 0o41777), "drwxrwxrwt");
        assert_eq!(unix_mode_string(Kind::Symlink, 0o120777), "lrwxrwxrwx");
        assert_eq!(octal_string(0o100644), "0644");
    }

    #[test]
    fn windows_attr_strings() {
        assert_eq!(windows_attr_string(Kind::Dir, 0x10), "d----");
        assert_eq!(windows_attr_string(Kind::File, 0x1 | 0x2 | 0x20), "-rh-a");
        assert_eq!(windows_attr_string(Kind::File, 0x400), "l----");
    }

    fn file(name: &str, parent: u32, size: u64) -> Node {
        Node {
            name: name.into(),
            raw_name: None,
            parent: Some(parent),
            children: vec![],
            kind: Kind::File,
            logical: size,
            allocated: size,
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
        }
    }

    #[test]
    fn remove_subtracts_from_ancestors_and_detaches() {
        let mut root = file("root", 0, 30);
        root.parent = None;
        root.kind = Kind::Dir;
        root.children = vec![1, 2];
        root.files = 2;
        let mut t = Tree {
            root_path: PathBuf::from("/r"),
            nodes: vec![root, file("a", 0, 10), file("b", 0, 20)],
        };
        assert_eq!(t.path(2), PathBuf::from("/r/b"));
        t.remove(2);
        assert_eq!(t.root().allocated, 10);
        assert_eq!(t.root().files, 1);
        assert_eq!(t.root().children, vec![1]);
        assert_eq!(t.nodes[2].parent, None);
        assert!(t.is_under(1, 0));
        assert!(!t.is_under(2, 0));
    }

    #[test]
    fn folder_of_is_the_folder_itself_or_the_parent_of_a_file() {
        let mut root = file("root", 0, 0);
        root.parent = None;
        root.kind = Kind::Dir;
        let mut repo = file("repo", 0, 0);
        repo.kind = Kind::Dir;
        repo.is_git = true;
        let mut link = file("link", 0, 0);
        link.kind = Kind::Symlink;
        // A file can carry the flag in a hand-made tree; only folders are repositories.
        let mut odd = file("odd", 1, 0);
        odd.is_git = true;
        let t = Tree {
            root_path: PathBuf::from("/r"),
            nodes: vec![root, repo, file("f.txt", 1, 5), link, odd],
        };
        assert_eq!(t.folder_of(0), PathBuf::from("/r"));
        assert_eq!(t.folder_of(1), PathBuf::from("/r/repo"));
        assert_eq!(t.folder_of(2), PathBuf::from("/r/repo"));
        assert_eq!(t.folder_of(3), PathBuf::from("/r"));
        assert_eq!(t.repo_folder(0), None);
        assert_eq!(t.repo_folder(1), Some(PathBuf::from("/r/repo")));
        assert_eq!(t.repo_folder(2), None);
        assert_eq!(t.repo_folder(4), None);
    }

    /// An empty folder of this test's own, under the system's temporary folder.
    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("rustdu-scan-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn scanned(dir: &Path) -> Tree {
        scan(dir, &Progress::default()).expect("the folder can be read")
    }

    fn named<'a>(tree: &'a Tree, name: &str) -> (u32, &'a Node) {
        let idx = (0..tree.nodes.len())
            .find(|&i| tree.nodes[i].name == name)
            .unwrap_or_else(|| panic!("{name} is in the tree"));
        (idx as u32, &tree.nodes[idx])
    }

    #[test]
    fn an_empty_folder_is_listed_with_nothing_in_it() {
        let dir = temp("empty");
        fs::create_dir(dir.join("hollow")).unwrap();
        let tree = scanned(&dir);
        let (_, hollow) = named(&tree, "hollow");
        assert_eq!(hollow.kind, Kind::Dir);
        assert!(hollow.children.is_empty());
        assert_eq!((hollow.files, hollow.dirs, hollow.items()), (0, 0, 0));
        assert_eq!(hollow.logical, 0);
        assert!(!hollow.is_unreadable && !hollow.is_skipped);
        assert_eq!((tree.root().files, tree.root().dirs), (0, 1));
        assert_eq!(tree.root().unreadable, 0);
        fs::remove_dir_all(&dir).unwrap();
    }

    // Unix only: on Windows the scanner does not ask for link counts, which would take opening
    // every file.
    #[cfg(unix)]
    #[test]
    fn hard_links_are_counted_once() {
        let dir = temp("hardlinks");
        fs::create_dir(dir.join("sub")).unwrap();
        fs::write(dir.join("first.bin"), vec![b'h'; 9000]).unwrap();
        fs::hard_link(dir.join("first.bin"), dir.join("second.bin")).unwrap();
        fs::hard_link(dir.join("first.bin"), dir.join("sub/third.bin")).unwrap();
        fs::write(dir.join("alone.bin"), vec![b'a'; 1000]).unwrap();
        let tree = scanned(&dir);
        let root = tree.root();
        assert_eq!(root.files, 4, "every name is listed");
        assert_eq!(root.logical, 10_000, "the shared content counts once");
        let links: Vec<&Node> = ["first.bin", "second.bin", "third.bin"]
            .iter()
            .map(|n| named(&tree, n).1)
            .collect();
        assert_eq!(links.iter().filter(|n| n.hard_dup).count(), 2);
        assert_eq!(links.iter().map(|n| n.logical).sum::<u64>(), 9000);
        let counted = links.iter().find(|n| !n.hard_dup).unwrap();
        assert!(counted.allocated >= 9000, "one name carries the space");
        for n in links.iter().filter(|n| n.hard_dup) {
            assert_eq!((n.logical, n.allocated), (0, 0));
        }
        assert!(!named(&tree, "alone.bin").1.hard_dup);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn symlinks_are_listed_but_never_followed() {
        use std::os::unix::fs::symlink;
        let dir = temp("symlinks");
        let outside = temp("symlinks-outside");
        fs::write(outside.join("huge.bin"), vec![b'x'; 50_000]).unwrap();
        fs::create_dir(dir.join("real")).unwrap();
        fs::write(dir.join("real/data.bin"), vec![b'd'; 4000]).unwrap();
        symlink(dir.join("real/data.bin"), dir.join("to-file")).unwrap();
        symlink(&outside, dir.join("to-dir")).unwrap();
        symlink("nowhere", dir.join("dangling")).unwrap();
        // Loops: to its own folder, to the scanned folder from deeper down, and to itself.
        symlink(".", dir.join("real/here")).unwrap();
        symlink(&dir, dir.join("real/up")).unwrap();
        symlink("self", dir.join("self")).unwrap();
        let tree = scanned(&dir);
        for name in ["to-file", "to-dir", "dangling", "here", "up", "self"] {
            let (_, link) = named(&tree, name);
            assert_eq!(link.kind, Kind::Symlink, "{name}");
            assert!(link.children.is_empty(), "{name} is not walked");
            assert!(link.logical < 1024, "{name} has the size of a link");
        }
        let root = tree.root();
        assert_eq!(root.dirs, 1, "a link to a folder is not a folder");
        assert_eq!(root.files, 7, "data.bin and six links");
        assert!(root.logical < 4000 + 6 * 1024, "no target is counted");
        assert!(root.logical >= 4000);
        assert!(!tree.nodes.iter().any(|n| n.name == "huge.bin"));
        fs::remove_dir_all(&dir).unwrap();
        fs::remove_dir_all(&outside).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_folder_that_cannot_be_read_is_flagged_and_counted() {
        use std::os::unix::fs::PermissionsExt;
        let dir = temp("unreadable");
        fs::create_dir_all(dir.join("open/locked")).unwrap();
        fs::write(dir.join("open/locked/hidden.bin"), vec![b'x'; 3000]).unwrap();
        fs::write(dir.join("open/seen.bin"), vec![b'y'; 2000]).unwrap();
        let locked = dir.join("open/locked");
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
        let tree = scanned(&dir);
        // Put back first: a failed assertion must not leave a folder that cannot be removed.
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o700)).unwrap();
        // SAFETY: geteuid has no preconditions.
        let root_user = unsafe { libc::geteuid() } == 0;
        // Permission bits do not stop root, so there is nothing unreadable to see.
        if !root_user {
            let (_, node) = named(&tree, "locked");
            assert!(node.is_unreadable);
            assert_eq!(node.kind, Kind::Dir);
            assert!(node.children.is_empty());
            assert_eq!(node.unreadable, 1);
            assert_eq!(named(&tree, "open").1.unreadable, 1, "counted upwards");
            assert_eq!(tree.root().unreadable, 1);
            assert_eq!(tree.root().dirs, 2, "still listed as a folder");
            assert_eq!(tree.root().logical, 2000, "what could be read is counted");
            assert!(!named(&tree, "open").1.is_unreadable);
        }
        fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn names_that_are_not_unicode_keep_their_real_path() {
        use std::os::unix::ffi::OsStrExt;
        let dir = temp("names");
        let odd_dir = dir.join(OsStr::from_bytes(b"dir-\xFF"));
        let odd_file = odd_dir.join(OsStr::from_bytes(b"caf\xE9.txt"));
        // Some filesystems (APFS) refuse such names: there is nothing to scan then.
        if fs::create_dir(&odd_dir).is_ok() && fs::write(&odd_file, vec![b'n'; 700]).is_ok() {
            fs::write(dir.join("plain.txt"), b"p").unwrap();
            let tree = scanned(&dir);
            assert_eq!(tree.root().logical, 701);
            let (idx, file) = named(&tree, "caf\u{FFFD}.txt");
            assert_eq!(file.logical, 700);
            assert_eq!(tree.path(idx), odd_file, "the path leads to the file");
            assert!(fs::symlink_metadata(tree.path(idx)).is_ok());
            let (dir_idx, _) = named(&tree, "dir-\u{FFFD}");
            assert_eq!(tree.path(dir_idx), odd_dir);
            assert_eq!(named(&tree, "plain.txt").1.raw_name, None);
        }
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_name_that_is_not_unicode_is_used_as_it_is_in_paths() {
        let mut root = file("root", 0, 0);
        root.parent = None;
        root.kind = Kind::Dir;
        let mut odd = file("caf\u{FFFD}", 0, 0);
        odd.kind = Kind::Dir;
        odd.raw_name = Some(OsString::from("the-real-name"));
        let t = Tree {
            root_path: PathBuf::from("/r"),
            nodes: vec![root, odd, file("f.txt", 1, 1)],
        };
        assert_eq!(t.path(1), PathBuf::from("/r/the-real-name"));
        assert_eq!(t.path(2), PathBuf::from("/r/the-real-name/f.txt"));
        assert_eq!(t.folder_of(2), PathBuf::from("/r/the-real-name"));
    }

    #[test]
    fn only_the_listed_mount_points_are_skipped() {
        let skipped: &[&str] = if cfg!(target_os = "macos") {
            &["/System/Volumes", "/Volumes", "/dev"]
        } else if cfg!(windows) {
            &[]
        } else {
            &["/proc", "/sys", "/dev", "/run"]
        };
        for path in skipped {
            assert!(skip_dir(Path::new(path)), "{path}");
        }
        for path in ["/", "/Users", "/home", "/tmp", "/Volumes/Backup", "/dev/fd"] {
            assert!(!skip_dir(Path::new(path)), "{path}");
        }
    }

    #[test]
    fn scans_a_temp_tree() {
        let dir = std::env::temp_dir().join(format!("rustdu-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("sub/.git")).unwrap();
        fs::write(dir.join("sub/file.txt"), vec![b'x'; 5000]).unwrap();
        fs::write(dir.join("top.bin"), vec![b'y'; 100]).unwrap();
        let progress = Progress::default();
        let tree = scan(&dir, &progress).unwrap();
        let root = tree.root();
        assert_eq!(root.files, 2);
        assert_eq!(root.dirs, 2);
        assert_eq!(root.logical, 5100);
        assert!(root.allocated >= 5100);
        let sub = tree.git_repos();
        assert_eq!(sub.len(), 1);
        assert_eq!(tree.nodes[sub[0] as usize].name, "sub");
        assert_eq!(tree.largest_files(1).len(), 1);
        assert_eq!(
            tree.nodes[tree.largest_files(1)[0] as usize].name,
            "file.txt"
        );
        let _ = fs::remove_dir_all(&dir);
    }
}
