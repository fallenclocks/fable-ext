---
title: Code signing policy
description: Which FableExt files are signed, who can approve a signed release, how releases are built, and what FableExt sends over the network.
---

:::note[Status]
FableExt 0.1 ships **unsigned**, with SHA-256 hashes for every file ([Verifying downloads](/getting-started/verifying-downloads/)). After launch we will apply to the [SignPath Foundation](https://signpath.org/), which signs open-source projects for free. This page is the policy those signatures will follow. We publish it early so that anyone can check it. Until SignPath approves the project, no FableExt file is signed, and a signed file that claims to be FableExt is not ours.
:::

Once approved: *Free code signing provided by [SignPath.io](https://about.signpath.io/), certificate by [SignPath Foundation](https://signpath.org/).*

## What gets signed

We only sign binaries that the public release workflow ([`release.yml`](https://github.com/fallenclocks/fable-ext/blob/main/.github/workflows/release.yml)) builds from a tagged commit in this repository:

| File | Release archive |
| :--- | :--- |
| `version.dll`, `winhttp.dll` (the proxy), `fablex_core.dll` | runtime |
| `fablex-crashwatch.exe`, `fablex.exe` (slim player CLI) | diagnostics & crash watcher (optional) |
| `fablex.exe`, `fablex-mock.exe` | SDK and CLI |

We don't sign third-party mods, files built on someone's own machine, or nightly and pull request builds. Third-party code inside our binaries comes only from the dependencies listed in each release's `THIRD-PARTY-NOTICES.html`, which CI checks for license and source (`cargo-deny`).

## Who can do what

FableExt's roles are held by GitHub accounts, listed on the repository:

- **Committers and reviewers:** the project's maintainers, who have write access to the repository. Anyone can propose a change by pull request, but only a maintainer can merge it.
- **Approvers:** maintainers with admin rights on the repository. Every signing request needs manual approval from an approver in SignPath. An approver checks that the request comes from `release.yml` on a `v*` tag of the main branch.

All maintainer accounts must use two-factor authentication. [Getting help](/getting-started/help/) explains how someone becomes a maintainer.

## How a release is made

1. Every change reaches `main` through a pull request with passing CI (build and tests on Windows and Linux, license checks, and the [clean-room](https://github.com/fallenclocks/fable-ext/blob/main/CLEAN_ROOM.md) content guard). `main` has linear history.
2. A maintainer tags the release commit. `release.yml` builds every binary on GitHub-hosted runners, packages the archives and writes `SHA256SUMS.txt`.
3. With signing in place, the workflow sends the unsigned binaries to SignPath, an approver approves the request, and the signed files go into the archives before the hashes are taken.
4. The GitHub release and the Nexus Mods files are uploaded from that workflow run's output. Release notes link to the run.

## Privacy

FableExt does not send anything over the network. The runtime, the CLI and the Mod Organizer 2 and Vortex extensions make no network connections of their own. Logs, crash reports and `fablex doctor` reports stay on your PC until you choose to attach them to a bug report. They contain folder paths (which can include your Windows user name) and file hashes, but no game files or saves. If you installed the optional crash watcher, a crash report also holds `crash.dmp`, which includes parts of the game's memory. See [What is in a crash report?](/getting-started/faq/#what-is-in-a-crash-report).

Two things outside the runtime do use the network. The [Status](/status/) and [Download](/releases/) pages on this site ask the GitHub API for the latest release from your browser. And if a mod sets `nexus_mod_id`, the Mod Organizer 2 plugin and Vortex extension pass it to your mod manager, whose own update check contacts Nexus Mods.

If a future feature needs the network (for example downloading a new ID table), it will only run when you ask for it, and this section will say what it contacts.
