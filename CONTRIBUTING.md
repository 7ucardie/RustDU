# Contributing to RustDU

Bug reports, ideas and pull requests are welcome. For anything larger than a small fix, open an
[issue](https://github.com/7ucardie/RustDU/issues) first so the approach can be agreed before you write it.
Report security problems privately: see [SECURITY.md](SECURITY.md).

## Build and check

You need a [Rust toolchain](https://rustup.rs/) (1.95 or newer). On Linux, also `libgtk-3-dev`,
`libxkbcommon-dev` and `libwayland-dev`.

```sh
cargo run --release -- ~/some/folder
```

Run the same checks as CI before opening a pull request:

```sh
cargo fmt --check
cargo clippy --all-targets --locked -- -D warnings
cargo test --locked
```

CI runs them on Windows, macOS and Linux, and builds the installer or package for each. Code behind
`#[cfg(windows)]` or `#[cfg(unix)]` only compiles on that system, so keep the logic in plain functions that
are tested everywhere (see `unix_mode_string` and `windows_attr_string` in `src/scan.rs`).

## Rules the code keeps

- The scanner never follows symlinks and never writes. Everything that changes files is a separate action
  behind a dialog: Move to…, Move to Trash…, and Restore, Delete permanently and Empty in the Trash view.
- The last scan is cached in the user's cache folder (`src/cache.rs`), never inside the scanned tree. Bump
  `MAGIC` when the layout of that file changes.
- Git is only read: `--no-optional-locks`, `core.fsmonitor=false`, no prompts.
- Comments explain why, not what.
- Update `README.md` when a column, action or script changes.

## Commits and pull requests

Write commit subjects as [Conventional Commits](https://www.conventionalcommits.org/). The next version
number is worked out from them:

| Subject | Release |
| --- | --- |
| `feat: …` | minor |
| `fix: …`, `perf: …` | patch |
| `feat!: …` or a `BREAKING CHANGE:` footer | major, or minor while the version is 0.x |
| `docs`, `ci`, `chore`, `build`, `test`, `refactor` | none |

Keep a pull request to one change and say what you tested and on which system. Do not change the version in
`Cargo.toml`: the release pull request does that. How a release is made is described in
[Build and release](docs/how-to/build-and-release.md).

A first pull request waits until its checks are started by hand. They run on GitHub's own machines.

By contributing you agree that your work is released under the [MIT license](LICENSE).
