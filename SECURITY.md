# Security policy

## Supported versions

Only the [latest release](https://github.com/7ucardie/RustDU/releases/latest) gets fixes. Update to it
before reporting.

## Reporting a vulnerability

Report it privately, not in a public issue: open
[Report a vulnerability](https://github.com/7ucardie/RustDU/security/advisories/new) (the repository's
Security tab › Advisories). Only the maintainer sees the report.

Include the RustDU version, the operating system, what you did and what happened. A folder layout or file
that reproduces it helps most.

This is a spare-time project, so there is no guaranteed response time. You will get an answer in the
advisory, and credit in the release notes of the fix unless you prefer otherwise.

## What counts

RustDU reads the folders you point it at, with your own permissions, and runs `git` read-only inside them.
It changes files only through Move to…, Move to Trash… and the Trash view, each behind a dialog. A report
is in scope when a scanned tree can make it do more than that, for example:

- a crafted folder, file name, symlink or git repository that makes RustDU write, delete, or run something;
- a scan that reads or reports files outside the chosen folder by following a link;
- a file operation that touches something other than the selection shown in its dialog;
- a problem in the release process or the published binaries, which come with checksums and
  [build provenance](README.md#install).

Crashes and wrong sizes without a security effect are ordinary bugs: open an
[issue](https://github.com/7ucardie/RustDU/issues).
