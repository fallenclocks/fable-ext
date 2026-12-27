---
title: Release channels
description: Which FableExt build to install, what to expect after a game patch, and what development builds are for.
---

If you only play with mods, you want the **stable** release. Development builds are for mod authors who want to try a change early.

| Channel | Who it is for | Where | Version looks like |
| :--- | :--- | :--- | :--- |
| **Stable** | Everyone | FableExt's Nexus Mods page and [GitHub releases](https://github.com/fallenclocks/fable-ext/releases) | `v0.1.0` |
| **Release candidate** | Mod authors who test the next stable release | GitHub releases, marked **Pre-release** | `v0.1.0-rc.1` |
| **Development** | Mod authors who need a change that isn't released yet | Not published: [build it from `main`](https://github.com/fallenclocks/fable-ext#building--testing) | A commit, such as `abc1234` |

We don't publish nightly builds. Once players are told to use one, it becomes the real release, and people who download the stable version are left with the bugs.

## What stable means

- It passed the automated tests, and the in-game self-test when the change touches how FableExt runs in the game.
- The Nexus page and GitHub have the same files. The [SHA-256 hashes](/getting-started/verifying-downloads/) match.
- The Rust SDK comes only from GitHub: the release tag that `fablex new --lang rust` pins, or the SDK zip. FableExt is not on crates.io, so a crate there with a `fablex` name is not ours.
- What mods can rely on between two stable releases is in the [stability policy](/reference/stability/).

## After a game patch

A patch can break two things, and each has its own fix. We can't say in advance how long either takes. It depends on what the patch changed, and FableExt is made by volunteers.

| What broke | What you need |
| :--- | :--- |
| Mods can't find game functions (`FX-E304`) | A new ID table, a small separate download |
| FableExt itself doesn't start, or crashes the game | A new stable FableExt release |

Until the fix is out, the [Status](/status/) page says what is broken and whether we are working on it. [When Fable updates](/getting-started/game-updates/) explains how to keep playing in the meantime.

## The rule for support answers

We never tell a player to "try the development build". If a fix exists only on `main`, getting it into a stable release comes before everything else.

We may ask mod authors to test a release candidate. Please don't make your mod require one, because your players would have to install it too.

## Which build do I have?

The first lines of `FableExtMods/_runtime/logs/fablex.jsonl` name the FableExt version and the commit it was built from. Crash reports include the log.
