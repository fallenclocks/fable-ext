---
title: Getting help and who runs FableExt
description: Where to ask questions and report bugs, how decisions about FableExt are made, how to become a maintainer, and who owns the name, repository and pages.
---

## Where to ask

| You want to... | Go to |
| :--- | :--- |
| Report a crash or a bug in FableExt | [GitHub Issues](https://github.com/fallenclocks/fable-ext/issues). Attach `FableExtMods/_runtime/logs/fablex.jsonl` and, if the game crashed, the newest `crash_report_*.zip` from `FableExtMods/_runtime/crash_reports/` ([what is in it](/getting-started/faq/#what-is-in-a-crash-report)). If the zip has a `crash.dmp`, delete it from the zip first. With the optional diagnostics add-on, double-click `FableExtMods/Create-Support-Bundle.cmd` instead: it collects all of this in one file and leaves `crash.dmp` out. No GitHub account? Post on the Nexus **Posts** tab instead. |
| Ask how to install or use FableExt, or how to make a mod | The **Posts** tab on FableExt's Nexus Mods page. |
| Find out what an `FX-` code means | [Troubleshooting](/getting-started/troubleshooting/). |
| See what a log or crash report says | [Read a log](/getting-started/read-a-log/): drop the file on the page. |
| Report a problem with someone else's mod | That mod's own Nexus page. The crash report names the mod at fault. |
| Report a security problem | GitHub's private vulnerability reporting on the repository (**Security** tab, **Report a vulnerability**). Please do not open a public issue. |

There is no Discord server for now; GitHub Issues and the Nexus **Posts** tab are watched.

There is no Discord server for now. We watch GitHub Issues and the Nexus **Posts** tab.

Only a stable release from Nexus Mods or GitHub releases. Nobody helping you should ask you to install a development build. If the fix only exists in one, then we need to make a release. See [Release channels](/getting-started/release-channels/).

## How decisions are made

- Every change goes through a pull request on GitHub. Anyone can open one.
- A maintainer reviews it and merges it once the checks pass. If the change affects something the [stability policy](/reference/stability/) covers, the old behavior has to be deprecated first.
- Larger changes (a new public API, a change to the manifest or patch format, a policy change) start as a GitHub issue, so that the reasoning is written down before anyone writes code.
- When maintainers disagree, they talk it through on the issue and decide together. If something was discussed in private, the result still goes on the issue.

## Becoming a maintainer

FableExt has one maintainer today and would like more. If you have had several pull requests merged, review other people's changes and help out in issues or on Nexus, the existing maintainers may invite you. You can also just ask. Maintainers get write access to the repository and the Nexus page.

## Who owns what

FableExt is a community project. Its code is open source under the MPL-2.0 and MIT licenses (see [Licensing](/reference/licensing/)), so anyone can fork it.

The project's name, the GitHub repository, the docs domain and the Nexus Mods page are held on the project's behalf and will be handed to co-maintainers, so that the project doesn't depend on one person staying active. If the maintainers stop answering for a long time, active contributors should open an issue asking for a handover. If nobody answers that either, they are free to fork the project under a new name.
