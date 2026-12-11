# Changelog

What changed for people who use RustDU, newest first. Versions follow
[Semantic Versioning](https://semver.org/); the layout follows [Keep a Changelog](https://keepachangelog.com/).
Every release has its downloads and the full list of merged pull requests on the
[releases page](https://github.com/7ucardie/RustDU/releases).

## [0.3.3] - 2026-12-11

### Changed

- Updated dependencies: `chrono` 0.4.46 and the transitive crates in `Cargo.lock`.
- The README has an Install section and screenshots of the Explorer and the Git repos view.

### Removed

- The first, macOS-only SwiftUI version under `legacy/swift`. It remains in the git history.

## [0.3.2] - 2026-12-10

### Fixed

- The macOS menu bar icon is drawn sharp at 18 points.

### Changed

- Updated to `eframe` 0.38, `tray-icon` 0.28 and `windows-sys` 0.101.

## [0.3.1] - 2026-11-25

### Changed

- Updated dependencies: `trash` 5.4.0, `uuid` 1.29.3 and `bytes` 1.12.2.

## [0.3.0] - 2026-11-24

### Added

- Linux support is complete, and releases include Linux packages: a `.deb` and a tarball, for x64 and arm64.

### Changed

- Updated `rfd` to 0.18.0 and the transitive dependencies.

## [0.2.1] - 2026-11-14

### Fixed

- macOS builds are released even when no signing secrets are configured; they are then signed ad hoc.

## [0.2.0] - 2026-11-14

### Added

- The last scan is remembered and shown again at the next start.
- An icon in the macOS menu bar and the Windows notification area: closing the window hides RustDU and
  keeps the scan in memory.

### Changed

- Updated `trash` to 5.3.0.

## [0.1.0] - 2026-11-07

The first release of the Rust application: Volumes, Explorer, Largest files, Git repos, Trash and the
Inspector.

[0.3.3]: https://github.com/7ucardie/RustDU/compare/v0.3.2...v0.3.3
[0.3.2]: https://github.com/7ucardie/RustDU/compare/v0.3.1...v0.3.2
[0.3.1]: https://github.com/7ucardie/RustDU/compare/v0.3.0...v0.3.1
[0.3.0]: https://github.com/7ucardie/RustDU/compare/v0.2.1...v0.3.0
[0.2.1]: https://github.com/7ucardie/RustDU/compare/v0.2.0...v0.2.1
[0.2.0]: https://github.com/7ucardie/RustDU/compare/v0.1.0...v0.2.0
[0.1.0]: https://github.com/7ucardie/RustDU/releases/tag/v0.1.0
