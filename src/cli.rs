//! `rustdu-cli`: the scanner without the window, for a terminal, a server or a script. It prints a
//! table, or JSON with `--json`, and like the app it only reads: it has no action that changes a file.

use crate::scan::{self, GitInfo, Kind, Progress, SizeMode, Tree, Volume};
use rayon::prelude::*;
use std::io::{IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const HELP: &str = "\
rustdu-cli: where the disk space goes

Usage: rustdu-cli [options] [folder]

Without an option it lists what is in the folder (default: the current one), biggest first.

  --files          the biggest files anywhere under the folder
  --git            the git repositories under the folder: branch, changes, last commit
  --volumes        the volumes and how full they are (no scan)
  -n, --top N      how many rows (default 20, 0 for all)
  --logical        sizes as file length, not the space on disk
  --json           JSON instead of a table
  -h, --help       this help
  -V, --version    the version

It only reads. Git is asked read-only; a remote's user name and password are never printed.";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Folder,
    Files,
    Git,
    Volumes,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Opts {
    pub mode: Mode,
    pub path: PathBuf,
    /// 0 is every row.
    pub top: usize,
    pub logical: bool,
    pub json: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Parsed {
    Run(Opts),
    Help,
    Version,
}

pub fn parse(args: &[String]) -> Result<Parsed, String> {
    let mut mode = None;
    let mut path = None;
    let mut top = 20;
    let mut logical = false;
    let mut json = false;
    let mut set_mode = |m: Mode| match mode {
        Some(old) if old != m => Err("choose one of --files, --git and --volumes".to_string()),
        _ => {
            mode = Some(m);
            Ok(())
        }
    };
    let mut it = args.iter();
    let mut only_paths = false;
    while let Some(arg) = it.next() {
        if only_paths || !arg.starts_with('-') || arg == "-" {
            if path.replace(PathBuf::from(arg)).is_some() {
                return Err("give one folder".into());
            }
            continue;
        }
        match arg.as_str() {
            "--" => only_paths = true,
            "-h" | "--help" => return Ok(Parsed::Help),
            "-V" | "--version" => return Ok(Parsed::Version),
            "--files" => set_mode(Mode::Files)?,
            "--git" => set_mode(Mode::Git)?,
            "--volumes" => set_mode(Mode::Volumes)?,
            "--logical" => logical = true,
            "--json" => json = true,
            "-n" | "--top" => {
                let v = it.next().ok_or(format!("{arg} needs a number"))?;
                top = number(arg, v)?;
            }
            _ => match arg.strip_prefix("--top=") {
                Some(v) => top = number("--top", v)?,
                None => return Err(format!("unknown option {arg}")),
            },
        }
    }
    Ok(Parsed::Run(Opts {
        mode: mode.unwrap_or(Mode::Folder),
        path: path.unwrap_or_else(|| PathBuf::from(".")),
        top,
        logical,
        json,
    }))
}

fn number(opt: &str, v: &str) -> Result<usize, String> {
    v.parse()
        .map_err(|_| format!("{opt} needs a number, not {v:?}"))
}

pub fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let opts = match parse(&args) {
        Ok(Parsed::Run(o)) => o,
        Ok(Parsed::Help) => {
            println!("{HELP}");
            return ExitCode::SUCCESS;
        }
        Ok(Parsed::Version) => {
            println!("rustdu-cli {}", env!("CARGO_PKG_VERSION"));
            return ExitCode::SUCCESS;
        }
        Err(e) => {
            eprintln!("rustdu-cli: {e}\nTry rustdu-cli --help.");
            return ExitCode::from(2);
        }
    };
    let out = match run(&opts) {
        Ok(out) => out,
        Err(e) => {
            eprintln!("rustdu-cli: {e}");
            return ExitCode::FAILURE;
        }
    };
    let mut stdout = std::io::stdout().lock();
    // A closed pipe (`| head`) is not an error worth a message.
    let _ = stdout.write_all(out.as_bytes());
    ExitCode::SUCCESS
}

/// What the command line prints for these arguments, for a host that serves it from its own
/// process: the Patina suite's MCP server. Help and version are for a terminal and are refused.
pub fn output(args: &[String]) -> Result<String, String> {
    match parse(args)? {
        Parsed::Run(opts) => run(&opts),
        Parsed::Help | Parsed::Version => Err("help and version are for the terminal".into()),
    }
}

fn run(opts: &Opts) -> Result<String, String> {
    let mode = if opts.logical {
        SizeMode::Logical
    } else {
        SizeMode::OnDisk
    };
    if opts.mode == Mode::Volumes {
        let vols = scan::volumes();
        return Ok(if opts.json {
            volumes_json(&vols)
        } else {
            volumes_text(&vols)
        });
    }
    if !opts.path.is_dir() {
        return Err(format!("{} is not a folder", opts.path.display()));
    }
    // The tree's paths start here, so the output names the folder the way the user can find it.
    let root = std::path::absolute(&opts.path).unwrap_or_else(|_| opts.path.clone());
    let tree = scan_with_ticker(&root).ok_or(format!("cannot read {}", root.display()))?;
    Ok(match opts.mode {
        Mode::Folder if opts.json => folder_json(&tree, mode, opts.top),
        Mode::Folder => folder_text(&tree, mode, opts.top),
        Mode::Files if opts.json => files_json(&tree, mode, opts.top),
        Mode::Files => files_text(&tree, mode, opts.top),
        Mode::Git => {
            let repos = repos(&tree, mode, opts.top);
            let now = now();
            if opts.json {
                git_json(&repos)
            } else {
                git_text(&repos, now)
            }
        }
        Mode::Volumes => unreachable!(),
    })
}

/// Scans `root`, showing the count on stderr while it runs when stderr is a terminal.
fn scan_with_ticker(root: &Path) -> Option<Tree> {
    let progress = Progress::default();
    let done = AtomicBool::new(false);
    let show = std::io::stderr().is_terminal();
    std::thread::scope(|s| {
        if show {
            s.spawn(|| {
                while !done.load(Ordering::Relaxed) {
                    std::thread::sleep(Duration::from_millis(200));
                    let items = progress.items.load(Ordering::Relaxed) as u64;
                    let bytes = progress.bytes.load(Ordering::Relaxed);
                    eprint!("\r\x1b[2KScanning: {} items, {}", count(items), size(bytes));
                }
                eprint!("\r\x1b[2K");
            });
        }
        let tree = scan::scan(root, &progress);
        done.store(true, Ordering::Relaxed);
        tree
    })
}

// MARK: the folder

/// The root's children, biggest first, and how many were left out.
fn children(tree: &Tree, mode: SizeMode, top: usize) -> (Vec<u32>, usize) {
    let mut kids = tree.root().children.clone();
    kids.sort_by(|&a, &b| {
        let (na, nb) = (&tree.nodes[a as usize], &tree.nodes[b as usize]);
        nb.size(mode)
            .cmp(&na.size(mode))
            .then(na.name.cmp(&nb.name))
    });
    cut(kids, top)
}

fn cut(mut v: Vec<u32>, top: usize) -> (Vec<u32>, usize) {
    let more = if top > 0 && v.len() > top {
        v.len() - top
    } else {
        0
    };
    if more > 0 {
        v.truncate(top);
    }
    (v, more)
}

fn share(part: u64, whole: u64) -> f64 {
    if whole == 0 {
        0.0
    } else {
        part as f64 * 100.0 / whole as f64
    }
}

fn mode_words(mode: SizeMode) -> &'static str {
    match mode {
        SizeMode::OnDisk => "on disk",
        SizeMode::Logical => "file length",
    }
}

pub fn folder_text(tree: &Tree, mode: SizeMode, top: usize) -> String {
    let root = tree.root();
    let total = root.size(mode);
    let mut out = format!(
        "{}: {} {}, {} items\n",
        tree.root_path.display(),
        size(total),
        mode_words(mode),
        count(root.items())
    );
    let (kids, more) = children(tree, mode, top);
    let rows: Vec<[String; 4]> = kids
        .iter()
        .map(|&i| {
            let n = &tree.nodes[i as usize];
            let mut name = n.name.clone();
            if n.is_dir() {
                name.push(std::path::MAIN_SEPARATOR);
            }
            let note = if n.is_skipped {
                "  (other volume, not counted)"
            } else if n.is_unreadable {
                "  (could not be read)"
            } else if n.is_git {
                "  (git)"
            } else {
                ""
            };
            [
                size(n.size(mode)),
                format!("{:.1}%", share(n.size(mode), total)),
                if n.is_dir() {
                    count(n.items())
                } else {
                    String::new()
                },
                format!("{name}{note}"),
            ]
        })
        .collect();
    out.push_str(&table(&["SIZE", "SHARE", "ITEMS", "NAME"], &rows, 3));
    if more > 0 {
        out.push_str(&format!("… and {more} more (--top 0 shows all)\n"));
    }
    if root.unreadable > 0 {
        out.push_str(&format!(
            "{} items could not be read and are not counted.\n",
            count(root.unreadable)
        ));
    }
    out
}

pub fn folder_json(tree: &Tree, mode: SizeMode, top: usize) -> String {
    let root = tree.root();
    let total = root.size(mode);
    let (kids, more) = children(tree, mode, top);
    let entries: Vec<String> = kids
        .iter()
        .map(|&i| {
            let n = &tree.nodes[i as usize];
            format!(
                "{{\"name\":{},\"path\":{},\"kind\":\"{}\",\"size\":{},\"share\":{:.2},\"logical\":{},\"allocated\":{},\"files\":{},\"dirs\":{},\"modified\":{},\"newest\":{},\"git\":{},\"unreadable\":{},\"other_volume\":{}}}",
                json_str(&n.name),
                json_path(&tree.path(i)),
                kind_word(n.kind),
                n.size(mode),
                share(n.size(mode), total),
                n.logical,
                n.allocated,
                n.files,
                n.dirs,
                n.modified,
                n.newest,
                n.is_git,
                n.is_unreadable,
                n.is_skipped
            )
        })
        .collect();
    format!(
        "{{\"path\":{},\"size_mode\":\"{}\",\"size\":{},\"logical\":{},\"allocated\":{},\"files\":{},\"dirs\":{},\"unreadable\":{},\"more\":{},\"entries\":[{}]}}\n",
        json_path(&tree.root_path),
        mode_key(mode),
        total,
        root.logical,
        root.allocated,
        root.files,
        root.dirs,
        root.unreadable,
        more,
        entries.join(",")
    )
}

// MARK: files

fn largest(tree: &Tree, mode: SizeMode, top: usize) -> Vec<u32> {
    // `largest_files` ranks by space on disk; with --logical the ranking follows the length.
    let all = tree.largest_files(usize::MAX);
    let mut files: Vec<u32> = all
        .into_iter()
        .filter(|&i| tree.nodes[i as usize].kind != Kind::Symlink)
        .collect();
    files.sort_by_key(|&i| std::cmp::Reverse(tree.nodes[i as usize].size(mode)));
    cut(files, top).0
}

fn relative(tree: &Tree, idx: u32) -> String {
    let p = tree.path(idx);
    p.strip_prefix(&tree.root_path)
        .unwrap_or(&p)
        .display()
        .to_string()
}

pub fn files_text(tree: &Tree, mode: SizeMode, top: usize) -> String {
    let mut out = format!(
        "Biggest files in {} ({}):\n",
        tree.root_path.display(),
        mode_words(mode)
    );
    let rows: Vec<[String; 2]> = largest(tree, mode, top)
        .iter()
        .map(|&i| [size(tree.nodes[i as usize].size(mode)), relative(tree, i)])
        .collect();
    if rows.is_empty() {
        out.push_str("No files.\n");
        return out;
    }
    out.push_str(&table(&["SIZE", "FILE"], &rows, 1));
    out
}

pub fn files_json(tree: &Tree, mode: SizeMode, top: usize) -> String {
    let entries: Vec<String> = largest(tree, mode, top)
        .iter()
        .map(|&i| {
            let n = &tree.nodes[i as usize];
            format!(
                "{{\"path\":{},\"size\":{},\"logical\":{},\"allocated\":{},\"modified\":{}}}",
                json_path(&tree.path(i)),
                n.size(mode),
                n.logical,
                n.allocated,
                n.modified
            )
        })
        .collect();
    format!(
        "{{\"path\":{},\"size_mode\":\"{}\",\"files\":[{}]}}\n",
        json_path(&tree.root_path),
        mode_key(mode),
        entries.join(",")
    )
}

// MARK: git

pub struct Repo {
    pub path: PathBuf,
    pub size: u64,
    pub git: GitInfo,
}

fn repos(tree: &Tree, mode: SizeMode, top: usize) -> Vec<Repo> {
    let mut idx = tree.git_repos();
    idx.sort_by_key(|&i| std::cmp::Reverse(tree.nodes[i as usize].size(mode)));
    let (idx, _) = cut(idx, top);
    idx.par_iter()
        .map(|&i| {
            let path = tree.path(i);
            Repo {
                git: scan::git_info(&path),
                size: tree.nodes[i as usize].size(mode),
                path,
            }
        })
        .collect()
}

pub fn git_text(repos: &[Repo], now: i64) -> String {
    if repos.is_empty() {
        return "No git repositories.\n".into();
    }
    let rows: Vec<[String; 5]> = repos
        .iter()
        .map(|r| {
            let branch = if r.git.detached {
                format!("({})", r.git.branch)
            } else {
                r.git.branch.clone()
            };
            [
                size(r.size),
                branch,
                match r.git.changed {
                    Some(0) => "clean".into(),
                    Some(n) => format!("{n} changed"),
                    None => "?".into(),
                },
                r.git
                    .last_commit
                    .map_or("no commits".into(), |t| ago(now, t)),
                r.path.display().to_string(),
            ]
        })
        .collect();
    table(
        &["SIZE", "BRANCH", "CHANGES", "LAST COMMIT", "PATH"],
        &rows,
        1,
    )
}

pub fn git_json(repos: &[Repo]) -> String {
    let entries: Vec<String> = repos
        .iter()
        .map(|r| {
            format!(
                "{{\"path\":{},\"size\":{},\"branch\":{},\"detached\":{},\"changed\":{},\"last_commit\":{},\"subject\":{},\"remote\":{}}}",
                json_path(&r.path),
                r.size,
                json_str(&r.git.branch),
                r.git.detached,
                r.git.changed.map_or("null".into(), |n| n.to_string()),
                r.git.last_commit.map_or("null".into(), |t| t.to_string()),
                json_str(&r.git.subject),
                json_str(&strip_credentials(&r.git.remote))
            )
        })
        .collect();
    format!("{{\"repos\":[{}]}}\n", entries.join(","))
}

/// `https://user:token@host/x` → `https://host/x`: a token in a remote must not end up in a log.
/// `git@host:x` stays, its `git` is the account every user of the host shares.
pub fn strip_credentials(url: &str) -> String {
    if let Some((scheme, rest)) = url.split_once("://") {
        let authority_end = rest.find('/').unwrap_or(rest.len());
        if let Some(at) = rest[..authority_end].rfind('@') {
            return format!("{scheme}://{}", &rest[at + 1..]);
        }
    }
    url.to_string()
}

// MARK: volumes

pub fn volumes_text(vols: &[Volume]) -> String {
    let rows: Vec<[String; 6]> = vols
        .iter()
        .map(|v| {
            [
                size(v.total),
                size(v.used),
                size(v.free),
                format!("{:.0}%", share(v.used, v.total)),
                v.fs.clone(),
                if v.name.is_empty() || Path::new(&v.name) == v.mount {
                    v.mount.display().to_string()
                } else {
                    format!("{} ({})", v.mount.display(), v.name)
                },
            ]
        })
        .collect();
    table(&["SIZE", "USED", "FREE", "USE", "TYPE", "MOUNT"], &rows, 5)
}

pub fn volumes_json(vols: &[Volume]) -> String {
    let entries: Vec<String> = vols
        .iter()
        .map(|v| {
            format!(
                "{{\"mount\":{},\"name\":{},\"fs\":{},\"total\":{},\"used\":{},\"free\":{}}}",
                json_path(&v.mount),
                json_str(&v.name),
                json_str(&v.fs),
                v.total,
                v.used,
                v.free
            )
        })
        .collect();
    format!("{{\"volumes\":[{}]}}\n", entries.join(","))
}

// MARK: formatting

/// Columns padded to the widest cell; numbers right-aligned, from column `text_from` on left-aligned.
pub fn table<const N: usize>(head: &[&str; N], rows: &[[String; N]], text_from: usize) -> String {
    let mut width = head.map(|h| h.chars().count());
    for row in rows {
        for (w, cell) in width.iter_mut().zip(row) {
            *w = (*w).max(cell.chars().count());
        }
    }
    let line = |cells: Vec<&str>| {
        let mut s = String::new();
        for (c, cell) in cells.iter().enumerate() {
            let pad = width[c] - cell.chars().count();
            if c > 0 {
                s.push_str("  ");
            }
            if c < text_from {
                s.push_str(&" ".repeat(pad));
                s.push_str(cell);
            } else if c + 1 == N {
                s.push_str(cell);
            } else {
                s.push_str(cell);
                s.push_str(&" ".repeat(pad));
            }
        }
        s.truncate(s.trim_end().len());
        s.push('\n');
        s
    };
    let mut out = line(head.to_vec());
    for row in rows {
        out.push_str(&line(row.iter().map(String::as_str).collect()));
    }
    out
}

/// "812 MB", "1.4 GB": decimal units like Finder and Explorer, the same as the app.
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

pub fn ago(now: i64, then: i64) -> String {
    let s = now - then;
    match s {
        ..=-3600 => "in the future".into(),
        -3599..60 => "just now".into(),
        60..3600 => plural(s / 60, "minute"),
        3600..86_400 => plural(s / 3600, "hour"),
        86_400..2_592_000 => plural(s / 86_400, "day"),
        2_592_000..31_536_000 => plural(s / 2_592_000, "month"),
        _ => plural(s / 31_536_000, "year"),
    }
}

fn plural(n: i64, unit: &str) -> String {
    format!("{n} {unit}{} ago", if n == 1 { "" } else { "s" })
}

fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

fn kind_word(k: Kind) -> &'static str {
    match k {
        Kind::Dir => "dir",
        Kind::File => "file",
        Kind::Symlink => "symlink",
        Kind::Other => "other",
    }
}

fn mode_key(mode: SizeMode) -> &'static str {
    match mode {
        SizeMode::OnDisk => "on_disk",
        SizeMode::Logical => "logical",
    }
}

fn json_path(p: &Path) -> String {
    json_str(&p.to_string_lossy())
}

pub fn json_str(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scan::Node;

    fn args(s: &str) -> Vec<String> {
        s.split_whitespace().map(String::from).collect()
    }

    fn opts(s: &str) -> Opts {
        match parse(&args(s)).unwrap() {
            Parsed::Run(o) => o,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn parses_options() {
        let o = opts("");
        assert_eq!(o.mode, Mode::Folder);
        assert_eq!(o.path, PathBuf::from("."));
        assert_eq!(o.top, 20);
        let o = opts("--files -n 5 --logical --json ~/code");
        assert_eq!(o.mode, Mode::Files);
        assert_eq!(o.top, 5);
        assert!(o.logical && o.json);
        assert_eq!(o.path, PathBuf::from("~/code"));
        assert_eq!(opts("--top=0 --git").top, 0);
        assert_eq!(opts("-- --files").path, PathBuf::from("--files"));
        assert_eq!(parse(&args("-h x")).unwrap(), Parsed::Help);
        assert_eq!(parse(&args("--version")).unwrap(), Parsed::Version);
        assert!(parse(&args("--files --git")).is_err());
        assert!(parse(&args("a b")).is_err());
        assert!(parse(&args("-n")).is_err());
        assert!(parse(&args("-n many")).is_err());
        assert!(parse(&args("--frobnicate")).is_err());
        assert_eq!(opts("--git --git").mode, Mode::Git);
    }

    fn node(name: &str, parent: Option<u32>, kind: Kind, size: u64) -> Node {
        Node {
            name: name.into(),
            raw_name: None,
            parent,
            children: vec![],
            kind,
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

    /// /r: a folder `big` (a repo, with b.bin), a file `a "q".txt`, a folder `small` with s.txt.
    fn tree() -> Tree {
        let mut root = node("r", None, Kind::Dir, 1000);
        root.children = vec![1, 3, 4];
        root.files = 3;
        root.dirs = 2;
        let mut big = node("big", Some(0), Kind::Dir, 700);
        big.children = vec![2];
        big.files = 1;
        big.is_git = true;
        let mut small = node("small", Some(0), Kind::Dir, 100);
        small.children = vec![5];
        small.files = 1;
        small.logical = 40;
        Tree {
            root_path: PathBuf::from("/r"),
            nodes: vec![
                root,
                big,
                node("b.bin", Some(1), Kind::File, 700),
                node("a \"q\".txt", Some(0), Kind::File, 200),
                small,
                node("s.txt", Some(4), Kind::File, 100),
            ],
        }
    }

    #[test]
    fn folder_lists_children_biggest_first() {
        let sep = std::path::MAIN_SEPARATOR;
        let text = folder_text(&tree(), SizeMode::OnDisk, 20);
        assert_eq!(
            text,
            [
                "/r: 1 KB on disk, 5 items".to_string(),
                " SIZE  SHARE  ITEMS  NAME".into(),
                format!("700 B  70.0%      1  big{sep}  (git)"),
                "200 B  20.0%         a \"q\".txt".into(),
                format!("100 B  10.0%      1  small{sep}"),
                String::new(),
            ]
            .join("\n")
        );
        let text = folder_text(&tree(), SizeMode::OnDisk, 1);
        assert!(
            text.ends_with("… and 2 more (--top 0 shows all)\n"),
            "{text}"
        );
    }

    #[test]
    fn folder_json_is_escaped_and_complete() {
        let json = folder_json(&tree(), SizeMode::OnDisk, 2);
        assert!(json.starts_with("{\"path\":\"/r\",\"size_mode\":\"on_disk\",\"size\":1000,"));
        assert!(json.contains("\"more\":1,"));
        assert!(json.contains("{\"name\":\"big\",\"path\":"));
        assert!(json.contains("\"name\":\"a \\\"q\\\".txt\""));
        assert!(json.contains("\"git\":true"));
        assert!(!json.contains("small"));
        assert!(json.ends_with("}]}\n"));
    }

    #[test]
    fn files_rank_by_the_chosen_size() {
        let t = tree();
        let names = |v: Vec<u32>| -> Vec<String> {
            v.iter()
                .map(|&i| t.nodes[i as usize].name.clone())
                .collect()
        };
        assert_eq!(
            names(largest(&t, SizeMode::OnDisk, 0)),
            ["b.bin", "a \"q\".txt", "s.txt"]
        );
        assert_eq!(names(largest(&t, SizeMode::OnDisk, 1)), ["b.bin"]);
        let text = files_text(&t, SizeMode::OnDisk, 2);
        assert!(text.contains("700 B  big"), "{text}");
        assert!(files_json(&t, SizeMode::Logical, 1).contains("\"size_mode\":\"logical\""));
    }

    #[test]
    fn git_rows_and_json() {
        let repos = vec![
            Repo {
                path: PathBuf::from("/r/big"),
                size: 700,
                git: GitInfo {
                    branch: "main".into(),
                    last_commit: Some(1_000_000 - 3 * 86_400),
                    subject: "fix: \"quotes\"".into(),
                    changed: Some(2),
                    remote: "https://me:ghp_secret@github.com/me/big.git".into(),
                    ..GitInfo::default()
                },
            },
            Repo {
                path: PathBuf::from("/r/new"),
                size: 5,
                git: GitInfo {
                    branch: "abc1234".into(),
                    detached: true,
                    changed: Some(0),
                    ..GitInfo::default()
                },
            },
        ];
        assert_eq!(
            git_text(&repos, 1_000_000),
            concat!(
                " SIZE  BRANCH     CHANGES    LAST COMMIT  PATH\n",
                "700 B  main       2 changed  3 days ago   /r/big\n",
                "  5 B  (abc1234)  clean      no commits   /r/new\n",
            )
        );
        let json = git_json(&repos);
        assert!(json.contains("\"remote\":\"https://github.com/me/big.git\""));
        assert!(!json.contains("ghp_secret"));
        assert!(json.contains("\"subject\":\"fix: \\\"quotes\\\"\""));
        assert!(json.contains("\"changed\":0,\"last_commit\":null"));
        assert_eq!(git_text(&[], 0), "No git repositories.\n");
    }

    #[test]
    fn strips_credentials_from_remotes() {
        assert_eq!(
            strip_credentials("https://u:p@host.example/x.git"),
            "https://host.example/x.git"
        );
        assert_eq!(
            strip_credentials("https://tok@host.example"),
            "https://host.example"
        );
        assert_eq!(
            strip_credentials("ssh://git@host.example:22/x"),
            "ssh://host.example:22/x"
        );
        assert_eq!(
            strip_credentials("git@host.example:me/x.git"),
            "git@host.example:me/x.git"
        );
        assert_eq!(
            strip_credentials("https://host.example/a@b"),
            "https://host.example/a@b"
        );
        assert_eq!(strip_credentials(""), "");
    }

    #[test]
    fn volumes_table() {
        let v = vec![Volume {
            mount: PathBuf::from("/"),
            name: "Macintosh HD".into(),
            fs: "apfs".into(),
            total: 500_000_000_000,
            used: 125_000_000_000,
            free: 375_000_000_000,
        }];
        assert_eq!(
            volumes_text(&v),
            concat!(
                "    SIZE      USED      FREE  USE  TYPE  MOUNT\n",
                "500.0 GB  125.0 GB  375.0 GB  25%  apfs  / (Macintosh HD)\n",
            )
        );
        assert!(volumes_json(&v).contains("\"name\":\"Macintosh HD\",\"fs\":\"apfs\""));
    }

    #[test]
    fn formats() {
        assert_eq!(size(999), "999 B");
        assert_eq!(size(1_400_000_000), "1.4 GB");
        assert_eq!(count(1_234_567), "1,234,567");
        assert_eq!(ago(100, 100), "just now");
        assert_eq!(ago(100, 105), "just now");
        assert_eq!(ago(100, 86_500), "in the future");
        assert_eq!(ago(3700, 0), "1 hour ago");
        assert_eq!(ago(40 * 86_400, 0), "1 month ago");
        assert_eq!(json_str("a\u{1}\\"), "\"a\\u0001\\\\\"");
    }

    #[test]
    fn scans_a_real_folder() {
        let dir = std::env::temp_dir().join(format!("rustdu-cli-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        std::fs::write(dir.join("sub/one.txt"), vec![b'x'; 5000]).unwrap();
        std::fs::write(dir.join("two.txt"), b"hi").unwrap();
        let o = opts(&format!("--json {}", dir.display()));
        let json = run(&o).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(json.contains("\"name\":\"sub\""), "{json}");
        assert!(json.contains("\"name\":\"two.txt\""), "{json}");
        assert!(run(&opts("/no/such/folder/here")).is_err());
    }

    #[test]
    fn output_is_the_command_line_without_a_terminal() {
        assert!(output(&args("--help")).is_err());
        assert!(output(&args("--version")).is_err());
        assert!(output(&args("--frobnicate")).is_err());
    }
}
