<p align="center"><img src="assets/rustdu.png" width="160" alt="RustDU logo"></p>

<h1 align="center">RustDU</h1>

<p align="center">
  <a href="https://github.com/7ucardie/RustDU/actions/workflows/ci.yml">
    <img alt="CI" src="https://img.shields.io/github/actions/workflow/status/7ucardie/RustDU/ci.yml?branch=main&label=CI&style=for-the-badge">
  </a>
  <a href="https://github.com/7ucardie/RustDU/releases">
    <img alt="Version" src="https://img.shields.io/github/v/release/7ucardie/RustDU?color=673AB7&label=version&style=for-the-badge">
  </a>
  <a href="LICENSE">
    <img alt="License: MIT" src="https://img.shields.io/badge/license-MIT-009688.svg?style=for-the-badge">
  </a>
  <a href="docs/README.md">
    <img alt="Documentation: Diátaxis" src="https://img.shields.io/badge/docs-Di%C3%A1taxis-009485?logo=readthedocs&logoColor=white&style=for-the-badge">
  </a>
</p>
<p align="center">
  <a href="https://github.com/7ucardie/RustDU/issues">
    <img alt="GitHub Issues" src="https://img.shields.io/github/issues/7ucardie/RustDU?color=F44336&style=for-the-badge">
  </a>
  <a href="https://github.com/7ucardie/RustDU/stargazers">
    <img alt="GitHub Stars" src="https://img.shields.io/github/stars/7ucardie/RustDU?color=FFEB3B&style=for-the-badge">
  </a>
  <a href="https://github.com/7ucardie/RustDU/network">
    <img alt="GitHub Forks" src="https://img.shields.io/github/forks/7ucardie/RustDU?color=2196F3&style=for-the-badge">
  </a>
</p>
<p align="center">
  <img alt="Rust edition 2024" src="https://img.shields.io/badge/Rust-edition%202024-DEA584.svg?logo=rust&logoColor=white&style=for-the-badge">
  <img alt="egui 0.38" src="https://img.shields.io/badge/egui-0.38-FF5722.svg?style=for-the-badge">
  <img alt="Windows x64" src="https://img.shields.io/badge/Windows-x64-0078D6.svg?style=for-the-badge">
  <img alt="macOS arm64 and x64" src="https://img.shields.io/badge/macOS-arm64%20%7C%20x64-000000.svg?logo=apple&logoColor=white&style=for-the-badge">
  <img alt="Linux x64 and arm64" src="https://img.shields.io/badge/Linux-x64%20%7C%20arm64-FCC624.svg?logo=linux&logoColor=black&style=for-the-badge">
</p>

See where the disk space goes. Scan a folder and get an explorer view of its subfolders with sizes,
permissions, owners, git state and last activity. Rust and egui, for macOS, Windows and Linux.

![RustDU](assets/screenshot.png)

## Install

On a Mac, the app needs macOS 26 or newer.

Download the file for your system from the [latest release](https://github.com/7ucardie/RustDU/releases/latest).
`<version>` below is the release number, such as `0.3.2`.

| System | File | Install |
| --- | --- | --- |
| Windows x64 | `rustdu-<version>-windows-amd64-setup.exe` | Run it: a per-user installer, no administrator rights needed |
| | `rustdu-<version>-windows-amd64.exe` or `.zip` | Portable: run `rustdu.exe` from anywhere |
| macOS, Apple Silicon | `rustdu-<version>-darwin-arm64.tar.gz` | Unpack and move `RustDU.app` to Applications |
| macOS, Intel | `rustdu-<version>-darwin-amd64.tar.gz` | The same |
| Debian, Ubuntu | `rustdu-<version>-linux-amd64.deb` or `-arm64.deb` | `sudo apt install ./rustdu-<version>-linux-amd64.deb` |
| Other Linux | `rustdu-<version>-linux-amd64.tar.gz` or `-arm64.tar.gz` | `tar -xzf rustdu-<version>-linux-amd64.tar.gz -C ~/.local --strip-components=1` |

**macOS**: releases from 0.5.1 on are signed with a Developer ID and notarized, so Gatekeeper opens them
without asking. An older release whose notes say its builds are not signed is stopped on first start: allow
it once under System Settings › Privacy & Security › Open Anyway.

**Windows**: the binaries are not code-signed, so SmartScreen may ask before the first run.

**Linux**: Wayland or X11, and glibc 2.35 or newer (Ubuntu 22.04, Debian 12, Fedora 36). The tarball puts
`bin/rustdu`, the desktop entry and the icon under `~/.local`.

To check a download, compare it with `SHA256SUMS` from the same release, or verify its build provenance:

```sh
sha256sum --check --ignore-missing SHA256SUMS      # macOS: shasum -a 256 --check --ignore-missing SHA256SUMS
gh attestation verify rustdu-<version>-linux-amd64.deb --repo 7ucardie/RustDU
```

**From crates.io**, as `patina-rustdu` (the name `rustdu` there belongs to another project); the programs
are still called `rustdu` and `rustdu-cli`:

```sh
cargo install patina-rustdu                                              # the window and rustdu-cli
cargo install patina-rustdu --no-default-features --bin rustdu-cli       # only the command line, no GUI libraries
```

A version reaches crates.io after its release has been tried: Patina's [Publish apps](https://github.com/7ucardie/Patina/actions/workflows/publish-apps.yml)
publishes the commit of the latest release.

Or build it yourself: see [Build and run](#build-and-run).

## What it shows

**Volumes**: every disk with a capacity gauge (green, orange from 80%, red from 92%), total, used and free,
and a Scan button that walks the whole volume. When a scan is open, its share of the volume is drawn in
purple and the Explorer header says how much of the used space lies outside the scanned folder. On macOS the
APFS volumes of one container share their free space, and snapshots and purgeable items count as used.

**Explorer**: a sortable tree of the scanned folder.

| Column | Meaning |
| --- | --- |
| Name | Icon, name, branch badge for git repos, 🔒 when unreadable, 💤 when nothing inside changed for a year |
| Size | On disk (allocated, what deleting frees) or logical, with a bar relative to the parent folder |
| % of parent | Share of the parent folder |
| Items | Files and folders inside |
| Last activity | Newest modification date anywhere inside |
| Modified | The item's own modification date |
| Permissions | `drwxr-xr-x` on macOS and Linux; `d r h s a` attributes on Windows |
| Owner | `user:group` on macOS and Linux; `DOMAIN\user` on Windows |
| Git | Branch, changed file count (orange dot) or clean (green check), last commit age |

**Largest files**: the 500 biggest files in the scan and the folder they are in.

**Git repos**: every folder containing `.git`, with branch, last commit, dirty state, repo size, `.git` history
size and remote.

![The Git repos tab](assets/screenshot-git.png)

**Trash / Recycle Bin**: what is in the bin with size, item count, deletion date and original location.
Restore (Windows and Linux; macOS keeps Put Back in Finder, Reveal opens the item there), Delete permanently
and Empty, each behind a confirmation. Restore is all or nothing: when something already sits where an item
came from, nothing is restored and the message names what is in the way.

**Inspector** (right): all of the above for the selection, plus octal mode, uid/gid, whether you can write,
what it saves on disk (compression, sparse files), and the Edit menu's actions for it as buttons: Copy Path, Reveal in Finder (Show in
Explorer, Show in File Manager), Open Terminal Here, Scan This Folder, Move to…, Move to Trash…. With several
items selected it shows their combined size and counts. Its text can be selected and copied; the text in
the tables cannot, so that a click on a name selects its row.

**Selection and file operations**: click selects, ⌘/Ctrl-click adds, Shift-click selects a range, ⌘A / Ctrl+A
selects all visible rows. Right-clicking a row selects it (inside the selection, it makes it the item the
inspector shows) and opens the Edit menu for it: the same items in the same order and groups as in the menu
bar, an action that does not apply shown disabled. Those are Select All, Copy Path(s), Reveal in Finder,
Open Terminal Here, Scan This Folder, Expand / Collapse, Move to… (a folder picker; across volumes it copies
and then deletes) and Move to Trash…, whose dialog also offers Delete permanently. What acts on one item
(Open Terminal Here, Scan This Folder, Expand / Collapse) is disabled while several are selected; with
nothing selected, Copy Path and Reveal act on the scanned folder. Operations run in the background and the
tree updates when they finish. Delete or Backspace opens the Trash dialog for the selection. In the Trash
view, a right-click offers Reveal, Restore and Delete permanently for that row.

A move never replaces anything: a name that is taken at the destination is refused, and so is a move of a
folder into itself. Across volumes the original is removed only after everything was copied; if the copy
fails, what it made is taken away again and the original stays. Symbolic links are moved as links, never
their targets (on Windows making a link needs Developer Mode or administrator rights; without them the move
is refused). Pipes, sockets and devices are not copied to another volume: a folder holding one stays put.

Double-click a folder to expand it and a file to reveal it. Drop a folder on the window to scan it.
⌘O / Ctrl+O opens a folder, ⌘R / Ctrl+R rescans, ⌘. stops.

**Last scan**: a finished scan is kept in your cache folder (`~/Library/Caches/RustDU` on macOS,
`%LOCALAPPDATA%\RustDU` on Windows, `~/.cache/rustdu` on Linux) and shown again at the next start, with its
age in the status bar. Git details are read fresh; sizes are as they were, so Rescan to bring them up to
date. Starting with a folder argument scans that folder instead.

**Menu bar and tray**: RustDU puts an icon in the macOS menu bar and the Windows notification area.
Closing the window hides the app and keeps the scan in memory; the icon's menu shows the window again or
quits, and on Windows a left click on the icon shows it too. File › Quit (RustDU › Quit or ⌘Q on macOS) quits as usual.
On Linux there is no tray icon: closing the window quits.

**Linux**: Reveal asks the file manager to select the item (over D-Bus, as Nautilus, Dolphin, Nemo and
Thunar support) and otherwise opens its folder. Open terminal starts `$TERMINAL` if set, else the desktop's
default terminal. Choosing a folder uses the desktop portal (`xdg-desktop-portal`).

When scanning a whole volume, mount points of other volumes and pseudo filesystems (`/System/Volumes`,
`/Volumes`, `/dev` on macOS; `/proc`, `/sys`, `/dev`, `/run` on Linux) are listed but not walked, so the
macOS Data volume is not counted twice through its firmlinks.

Hard links are counted once. Folders that cannot be read are counted and flagged; on macOS grant Full Disk
Access in System Settings › Privacy & Security to include protected locations.

Git details come from the `git` on your PATH (read-only, `--no-optional-locks`). Without git the branch is
read from `.git/HEAD` and the dirty state is unknown.

## Command line

`rustdu-cli` is the same scanner without the window: for a terminal, a server over SSH or a script. It prints
a table, or JSON with `--json`, and like the app it only reads.

```sh
rustdu-cli ~/code                 # what is in the folder, biggest first
rustdu-cli --files -n 10 ~        # the ten biggest files anywhere under it
rustdu-cli --git ~/code           # the git repositories: branch, changes, last commit
rustdu-cli --volumes              # the volumes and how full they are
rustdu-cli --json ~/code | jq '.entries[0]'
```

| Option | Does |
| --- | --- |
| `--files` | The biggest files under the folder instead of its contents |
| `--git` | The git repositories under the folder, biggest first |
| `--volumes` | The volumes, without a scan |
| `-n`, `--top N` | How many rows (default 20, `0` for all) |
| `--logical` | Sizes as file length instead of the space on disk |
| `--json` | JSON instead of a table; sizes in bytes, dates in Unix seconds |

A remote's user name and password are never printed. While it scans, the count shows on stderr when that is a
terminal. Exit status: 0 done, 1 the folder could not be read, 2 a wrong option.

It needs no GUI libraries, so it builds on a machine without a desktop:

```sh
cargo build --release --no-default-features --bin rustdu-cli
```

**Flows:** [docs/FLOWS.md](docs/FLOWS.md) walks through the common questions step by step, alone and together with the other apps in Patina.

## Build and run

```sh
cargo run --release -- ~/some/folder     # scan a folder at once
cargo run --release                      # open with the last scan, or choose a folder
cargo run --release -- --patina-module   # as a Patina module: Patina starts it so
```

The installed program takes the same argument: `rustdu ~/some/folder`. `rustdu --version` and
`rustdu --help` print and exit without opening a window (on Windows only when started from a terminal,
which shows its prompt again before the text).

The [documentation](docs/README.md) follows [Diátaxis](https://diataxis.fr/). What 1.0 will keep
stable is listed in [Stability](docs/reference/stability.md).

Checks, as CI runs them on Windows, macOS and Linux:

```sh
cargo fmt --check
cargo clippy --all-targets --locked -- -D warnings
cargo test --locked
cargo clippy --no-default-features --all-targets --locked -- -D warnings   # the command line without the window
cargo test --no-default-features --locked
```

Successful CI runs also store downloadable Windows x64 binaries and installer, an ad-hoc signed
macOS Apple Silicon app, and the Linux x64 tarball and `.deb`, under the workflow run's Artifacts. These
builds are not notarized.

## Package and sign

**macOS**: `packaging/macos-app.sh` wraps the binary in `RustDU.app` with the icon and signs it ad hoc,
or with `SIGN_IDENTITY` set, with your Developer ID and the hardened runtime:

```sh
cargo build --release
sh packaging/macos-app.sh target/release/rustdu 0.1.0 out
SIGN_IDENTITY="Developer ID Application: Your Name (TEAMID)" sh packaging/macos-app.sh target/release/rustdu 0.1.0 out
```

**Windows**: `cargo build --release` gives `target\release\rustdu.exe` with the icon embedded.
`packaging\windows-installer.ps1` builds a per-user Inno Setup installer. Sign either with `signtool`.

**Linux**: `packaging/linux-package.sh` makes a `.deb` and a tarball laid out like an install prefix
(`bin/rustdu`, the desktop entry and the icon under `share/`). It needs `dpkg-deb` and ImageMagick.

```sh
cargo build --release
sh packaging/linux-package.sh target/release/rustdu 0.1.0 amd64 out
sudo apt install ./out/rustdu-0.1.0-linux-amd64.deb                                   # Debian, Ubuntu
tar -xzf out/rustdu-0.1.0-linux-amd64.tar.gz -C ~/.local --strip-components=1         # anywhere else
```

Building needs `libxkbcommon-dev` and `libwayland-dev`. RustDU runs on Wayland and X11, with glibc 2.35 or
newer for the released binaries (Ubuntu 22.04, Debian 12, Fedora 36).

**Release**: merge the release pull request. `.github/workflows/version.yml` keeps one open (branch
`release/next`) whenever `main` has something to release: it picks the next version from the
[Conventional Commits](https://www.conventionalcommits.org/) since the last tag
(`packaging/next-version.sh`: `feat` is a minor bump, `fix` and `perf` a patch, a breaking change a major
one, or a minor one before 1.0) and writes it to `Cargo.toml` and `Cargo.lock`
(`packaging/set-version.sh`). CI runs on it; merging it tags `v<version>` and starts the release. Other
commit types propose nothing; run the Version workflow by hand with a bump to get the pull request anyway.
`.github/workflows/release.yml` builds Windows, macOS and Linux (the last two for arm64 and
amd64), signs and notarizes the macOS bundles with the `MACOS_CERT_P12`, `MACOS_CERT_PASSWORD`,
`APPLE_TEAM_ID`, `NOTARY_KEY_P8`, `NOTARY_KEY_ID` and `NOTARY_ISSUER_ID` secrets, and publishes a GitHub
release with checksums and provenance attestations. A tag with a hyphen makes a pre-release.

## Part of the Patina suite

RustDU works on its own, and is one of the apps of the [Patina suite](https://7ucardie.github.io/Patina/):
Redline (processes), RustDU (disk), Hangar (AI coding projects), Ignition (startup items), Spare
(backups), Relay (network), Scout (what stands out), Lookout (other computers and clusters) and
Contain (acting, after asking). [Patina](https://github.com/7ucardie/Patina) runs them in one window,
with one menu bar and links from one app to another. In RustDU on its own, Help › The Patina Suite… lists the
others, opens the ones you have installed and links to the download of the rest; inside Patina it is
not shown. The list is src/suite.rs, the same file in every app.

## Bills of materials

Every CI run stores what the build is made of under its Artifacts (`bom`): an SBOM and a CBOM (the
cryptography the crates and the system programs bring), CycloneDX 1.7, and the SBOM again in 1.6 for
tools that read no newer. They come from Patina's action, `.github/actions/bom`, pinned to a commit;
see [Patina's README](https://github.com/7ucardie/Patina#bills-of-materials). Releases attach them as `rustdu-<version>.sbom.cdx.json` and so on, listed in `SHA256SUMS`.

## Layout

```
src/main.rs        entry point, optional folder argument
src/lib.rs         the library: `run` for the standalone app, `App::embedded` for a host window
src/bin/rustdu-cli.rs, src/cli.rs   the command line: options, tables and JSON, without the window
src/module.rs      the Patina suite's module protocol, the same file in Patina and every module
src/scan.rs        tree walk (parallel), sizes, permissions per OS, git probe
src/menu.rs        the menus as data, the row that shows them in the window, the macOS menu bar
src/gui.rs         window: tree, largest files, git repos, inspector, status bar
src/cache.rs       the last scan, kept in the user's cache folder for the next launch
src/tray.rs        menu bar icon on macOS and notification area icon on Windows
tests/module.rs    runs `rustdu --patina-module` as Patina does: hello, a first frame, a panel, Quit
assets/            icon (png for macOS and the window, ico for Windows)
packaging/         macOS .app script and entitlements, Windows Inno Setup installer, Linux .deb and tarball
```

RustDU is also a library: the [Patina](https://github.com/7ucardie/Patina) suite shows it as one section of
its window, next to Redline and Hangar. There the host owns the window, the tray icon and the theme, and
two extra actions appear in the Edit menu, on a right-click of a row and in the inspector: "Inspect in
Redline" (the processes running from, working in or holding a file open in that folder; for a file, the
folder it is in) and "Inspect in Hangar" (the project the folder belongs to; disabled on anything but a git
repository).

**As a Patina module**: `rustdu --patina-module` runs RustDU without a window or tray icon of its own, for
Patina to show inside its window. Patina sends it the mouse, the keyboard and its theme over stdin; RustDU
answers with what it drew, its menus (File, Edit, View, Help) and its links over stdout (the protocol is
src/module.rs, the same file in Patina and every module). Scans run in RustDU's own process. The folder
panels of Open Folder… and Move to… are shown by Patina on its window; Patina 0.2.0 cannot show them, and
there RustDU says "Update Patina to choose files here" instead. A jump from another app to a folder scans
that folder. RustDU quits when Patina tells it to or goes away. Patina runs a build of your own when its
settings name it: `module = /path/to/RustDU.app`.

The menus (File, Edit, View, Help) are in the menu bar at the top of the screen on macOS and in a row inside
the window on Windows and Linux. Inside Patina, RustDU draws no menu: the suite shows them. Edit holds what
can be done to the selection, and is also the right-click menu of a row.
