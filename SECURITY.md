# Security

## Supported versions

Only the latest release receives fixes. **About > Update and restart** installs it.

## Reporting a vulnerability

Report it privately through GitHub:
[Security > Report a vulnerability](https://github.com/Guilherme-Weber/mediaopti/security/advisories/new).
Do not open a public issue for it. mediaopti is maintained by one person, so there is no
guaranteed response time.

Useful reports name the version, the file or setting that triggers the problem, and what
happens to the user's files or system.

## What mediaopti trusts and checks

mediaopti rewrites files in place, so the main risks are losing a user's data and running a
program that is not what it claims to be.

| Input | How it is checked |
|---|---|
| A new mediaopti release | Downloaded from the GitHub release; its SHA-256 must match the digest GitHub publishes for the asset before any file is replaced. The program files are swapped all-or-nothing. |
| pingo and beeim | Downloaded over HTTPS from css-ig.net, their author's site, because their licence forbids bundling them. The author publishes no checksums, so mediaopti only checks that the download is a zip holding a Windows program. Installing them yourself into `%APPDATA%\mediaopti\tools` skips the download. |
| Every other tool | Shipped inside the release zip, with its licence in `THIRD-PARTY.txt`. |
| Media files | Opened only by the external tools, each run as a separate process with a time limit. A result replaces the original only after it is verified; see [How it works](docs/how-it-works.md). |

The app contacts no other host and sends no usage data. Each release passes `cargo audit`
against the RustSec advisory database, and CI runs it on every push.
