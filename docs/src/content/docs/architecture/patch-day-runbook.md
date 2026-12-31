---
title: Patch-day runbook
description: What maintainers do when Fable updates, from the Steam download to a released ID table, and what the script, the repair step and the AI agent do for them.
---

When Fable updates, function addresses move. Most FableExt IDs are still found because every ID has fallback signatures, and players whose build is not in the table get a "game updated" message. On patch day we bring the table up to date. A script on the maintainer's PC turns the new build into a pull request, and merging it releases the table to players.

```
Steam updates the game
  -> patch-day.ps1 on the maintainer's PC
       regenerate -> check -> repair -> AI agent triage -> pull request
  -> maintainer: in-game self-test, review, merge
  -> "Address library publish" workflow: release ids-v<N> (fablex-ids.json,
     supported-builds.json, SHA256SUMS.txt)
  -> players: install the new table from Nexus or the GitHub release
```

Players only get a table after a maintainer merges it. No game file enters the repository, a CI artifact or a log. The script reads the EXEs in place and keeps the previous build's EXE in a local folder outside the repository.

## What each step does

| Step | Who | What |
| :-- | :-- | :-- |
| Regenerate | `fablex addrlib patch` | Rescans every ID with its signatures on the new build and diffs against the last known build. |
| Check | `fablex addrlib patch` | For every ID that was found: do all its signatures agree, and is a function ID still at the start of a function? The dangerous case is a signature that still matches but in the wrong place, because nothing fails until a hook crashes. When only the distance to the function start changed a little, the scan corrects it from the exception directory. Anything else that misses a function start counts as broken, and IDs whose signatures disagree are marked **suspect**. |
| Repair | `fablex addrlib patch` | Every broken or suspect ID is looked for on the new build by comparing it with the previous build: pieces of the old function body (with relocations wildcarded), the strings it used, and the shift of the IDs around it. Candidates are scored on body similarity, size, shared strings and agreement with neighbors. Fresh signatures are built for the best ones and checked to resolve back. |
| Apply | `fablex addrlib patch` | Repairs with **high** confidence (score of 85 or more, at least 10 points clear of the runner-up, body at least 50% similar, and no near-copy of the function in the previous build) are applied to broken IDs automatically. Suspect IDs are never changed automatically. |
| Cross-check | `sledgehammer-discover` (optional) | When Sledgehammer's developer tool is found, matches every function of the two builds and carries every registry by key or by handler (`match-builds --carry-registries`). **Report only**: it never changes the table. Its counts go into the pull request and its reports into the run folder, where the agent can use them as a second opinion. |
| Triage | AI agent (optional) | Reads the report and decides the remaining IDs with `fablex addrlib find`, following [`scripts/patchday/AGENT.md`](https://github.com/fallenclocks/fable-ext/blob/main/scripts/patchday/AGENT.md). It can only write `accept.txt` and `agent-notes.md` in the run folder; the script restores the table afterwards and re-runs the patch with the accepts, so the result is reproducible. |
| Pull request | `patch-day.ps1` | Commits only `data/addrlib/fablex-ids.json` on `addrlib/steam-build-<id>` and opens a pull request with the report and the agent's notes. It is a **draft** while any ID still needs review. |
| Release | maintainer + workflow | In-game self-test on the new build, canary report, review, merge. The **Address library publish** workflow checks every review record (`fablex addrlib verify-release`) and then creates the `ids-v<table_version>` release. |

## One-time setup (maintainer PC)

1. A clone of the repository, [Rust](https://rustup.rs), and the GitHub CLI signed in (`gh auth login`) with push access.
2. Optional, for the agent step: the [Claude Code CLI](https://code.claude.com/docs/en/overview) installed and signed in. `patch-day.ps1 -Agent auto` (the default) uses it when `claude` is on `PATH`; `-AgentModel opus` picks a model. Without it, the pull request lists the IDs that need review.
3. On Feb 18, after the first table for the launch build is merged, run `scripts\patchday\Run-PatchDay.cmd` once. It finds the build already in the table, saves its EXE to `%LOCALAPPDATA%\FableExt\patchday\builds\<sha256>\` and stops. **The first patch needs that saved EXE for repairs.** Without it, only the shift of the neighboring IDs is available and nothing is applied automatically.
4. Optional, for the cross-check: unpack Sledgehammer's self-test bundle next to the clone (`..\sledgehammer-selftest`), or set `SLEDGEHAMMER_DISCOVER` to its `tools\sledgehammer-discover.exe`, or pass `-Discover <path>`. `-Discover none` skips it. Registry carry needs a Sledgehammer build whose `sledgehammer-discover --help` lists `--carry-registries`; an older tool still gives the function match counts.
5. Optional, and not recommended: the **Address library regeneration** workflow can run the same script unattended on a self-hosted runner. [GitHub advises against self-hosted runners for public repositories](https://docs.github.com/en/actions/how-tos/manage-runners/self-hosted-runners/add-runners), because a pull request from a fork could run code on that PC. We don't use one. If you set one up anyway:
   - Give the runner the labels `self-hosted`, `windows` and `fable-game`, and run it as a normal user without access to other data. It needs PowerShell 7 and Rust.
   - On the PC, set `FABLE_GAME_DIR` to the install folder and `FABLE_EXE_NAME` to the game's EXE. Set `FABLE_PATCHDAY_STORE` if the saved EXEs should not go to `%LOCALAPPDATA%`.
   - In the repository, set the variables `FABLE_STEAM_APP_ID` (`2769570`) and `PATCHDAY_AGENT` (`claude` or `none`), and the secret `ADDRLIB_PR_TOKEN`, a fine-grained token with contents and pull-request write. Without the token, CI does not start by itself on the pull requests it opens.

## On patch day

1. Let Steam finish the update. Do not start the game first if you can avoid it (nothing breaks if you do).
2. Double-click `scripts\patchday\Run-PatchDay.cmd`. It prints each step; the run folder is `local\patchday\<time>\`.
3. Open the pull request it made. The report says how many IDs were unchanged, moved, repaired, suspect, need review or are unresolved.
4. For anything left (draft pull request): read the candidates in `patch-report.json` (or the agent's notes), decide, and apply your picks from a clean table on the pull request's branch:

   ```powershell
   .\target\release\fablex.exe addrlib patch --table data\addrlib\fablex-ids.json --exe "<game>\Fable.exe" `
       --old-exe "$env:LOCALAPPDATA\FableExt\patchday\builds\<old sha>\Fable.exe" --write `
       --accept game.save_game=#2 --accept player.on_hit=0x1A2B30
   ```

   Run it on the table as it was before patch day (`git checkout main -- data/addrlib/fablex-ids.json` first), so the numbers match the report. `ID=#N` picks candidate N from the report (1 is the best). `ID=0xRVA` names a function on the new build directly (function IDs only). Commit and push to the same branch.
5. Run `Run-SelfTest-Fable.cmd` from the pull request's own bundle (linked in its *Self-test bundle* comment) and post the report on the pull request. The **In-game test** check requires it for `data/addrlib/**`. It shows that FableExt still works on the new build. It uses its own stand-in table, so the new table itself is checked in the next step.
6. Run the [gameplay tests](/architecture/gameplay-tests/) with the same table: `Run-GameplayTests-Fable.cmd -ThrowawaySave -IdTable <the new fablex-ids.json>`. `bench.compare` names everything that worked before the patch and no longer does. The `canary-report.json` in the run folder is the live canary for the next step.
7. Record [live canaries and reviewed evidence for every supported build](/reference/address-library/#review-every-supported-build). Recheck older builds against the new table digest too.
8. Merge. Within a few minutes the `ids-v<N>` release appears with the table, `supported-builds.json` and `SHA256SUMS.txt`.
9. Upload `fablex-ids-<build>.zip` to the Nexus page as a new version of the optional ID table file (until [`fablex update`](https://github.com/fallenclocks/fable-ext/issues/118) fetches it for players). It overrides the table bundled in the FableExt runtime zip, and the next FableExt release bundles it.

If a new table is not enough because FableExt itself is broken on the new build, use the [hotfix path](#hotfix-when-fableext-itself-is-broken) below.

If an optional ID can't be fixed today, you can merge without it. The build entry then has no offset for it and the runtime tries its signatures. Only mods that need that ID are blocked, with a message naming it.

## Hotfix: when FableExt itself is broken

Use this when the game doesn't start with FableExt, or crashes in it, on the new build. It is shorter than a full release because nothing else goes in.

1. **Tell players first.** Add a notice to `docs/src/data/notices.json` saying what is broken and that turning FableExt off (`_config/DISABLE_FABLEX`) lets them play. Pin the same text on the Nexus page.
2. **Fix only that.** Branch from the last stable tag if `main` has changes that are not ready, otherwise from `main`. No other change goes in, however small.
3. **Checks that stay:** green CI, the in-game self-test on the new build, and `verify_release.py` (the release workflow runs it).
4. **Checks that can wait:** the release candidate, the gameplay tests, the Cyberpunk 2077 run, and VirusTotal, which can run right after publishing.
5. **Tag the next patch version** (`v0.1.1`). The release workflow publishes it on GitHub. If the build came from a branch, merge the fix into `main` the same day.
6. **Upload the runtime zip to Nexus** with *Replace existing file*, so mod managers tell players.
7. **Take the notice down** once the new file can be downloaded from Nexus.

Don't promise players a date, in the notice or in replies. Never answer a report with a development build. If the fix is only on `main`, it isn't out yet.

## Reading the report

`patch-report.json` follows [`schemas/patch_report.schema.json`](/schemas/patch_report.schema.json). It is safe to paste anywhere: it holds ID names, RVAs, scores, counts, evidence in words and the proposed signatures (the same short patterns and strings the table holds). Resolver messages are scrubbed of the strings and patterns they quote.

| Status | Meaning | Action |
| :-- | :-- | :-- |
| `unchanged`, `moved`, `added` | Signatures found it and every check passed. | None. |
| `repaired` | Signatures broke; a repair was applied (`applied`: `auto` or `accepted`). | Glance at the new signatures in the diff. |
| `suspect` | Signatures still match, but a check failed (signatures disagree, not a function start, or other code has the field somewhere else). The recorded address or offset is probably wrong. | Accept a candidate, or leave it out. |
| `needs_review` | Broken; candidates exist but none was clear enough. | Accept one, or leave it out. |
| `unresolved` | Broken; no candidate. A field offset can only be repaired with `--old-exe`, from other code that uses the same object. | For a function, `fablex addrlib find --grep` with words from the ID's description. For a global, use `fablex addrlib find --globals <RVA>` on a function that uses it, then `--data <global>`. For a field, find an instruction that reads it on the new build and use `fablex addrlib find --rva <instruction> --field <offset>`. Add `--also <another instruction>` when mods can write it, or the table cannot be published. |

Exit codes: 0 nothing needs review, 2 something does, anything else an error.

## The agent

The agent step is Claude Code in print mode, started by the script with a short list of allowed tools:

- tools: `Bash`, `Read`, `Write`, `Glob`, `Grep`; Bash pre-approved only for `fablex addrlib find` and `fablex addrlib patch` (never with `--write`); Write pre-approved only for `accept.txt` and `agent-notes.md` in the run folder;
- the brief, [`scripts/patchday/AGENT.md`](https://github.com/fallenclocks/fable-ext/blob/main/scripts/patchday/AGENT.md), tells it how to decide each status and to leave an ID out rather than guess;
- `agent-notes.md` is checked for hex dumps and disassembly before it goes into the pull request; the full transcript stays in the run folder (`agent-transcript.local.txt`).

The agent only proposes changes, and the maintainer merges them. Any other agent that can run commands can follow the same brief.

## The drill

Before Fable ships, rehearse a real patch on two builds of Cyberpunk 2077:

1. Get an older `Cyberpunk2077.exe` (only the EXE is needed). Either keep a copy of today's EXE outside the game folder and wait for the next update, or download an older build of the game's main depot with Steam's `download_depot` console command (find the depot and manifest IDs on [SteamDB's depot page for app 1091500](https://steamdb.info/app/1091500/depots/); the [REDmodding wiki](https://wiki.redmodding.org/cyberpunk-2077-modding/for-mod-users/users-modding-cyberpunk-2077/users-downgrading-preventing-auto-updates) explains the steps). The whole depot is large; copy the EXE out and delete the rest.
2. Run `scripts\patchday\Run-PatchDrill.cmd -OldExe "D:\old\Cyberpunk2077.exe"`. It scores the repair matcher on 200 sampled functions with known answers, builds a local rehearsal table on the old build, and runs the whole patch day against your installed build, agent included, without a pull request.
3. Post `local\patchday-drill\<time>\drill-summary.md` on the drill issue. The verdict must be PASS: every high-confidence answer right. A wrong high-confidence answer is a bug to fix before Feb 18. The drill has two groups. The first is functions that use a text of their own, because that text shows where they went. The second is functions without one, such as near-identical template copies, and there the callers show it. If the summary says that the second group was not checked, a PASS says little about such functions, so look at those repairs yourself.

`Run-PatchDrill.cmd -Synthetic` runs the same steps on the synthetic patch pair, to check the scripts on a new PC without any game. CI runs the synthetic version on every change to the patch-day code.

## Commands

When Steam build IDs are missing or tied and more than one build could be
the predecessor, pass `--old-exe`. Its SHA-256 must match a table entry other
than the target. A known older Steam build cannot override a newer prior build.
For a preview, omit `--write`, use `--apply none` and choose report paths
separate from the table.

```text
fablex addrlib patch --table <t> --exe <new.exe> [--old-exe <old.exe>] [--steam-build-id N] [--exe-version V]
                     [--apply high|none] [--accept ID=#N|ID=0xRVA ...] [--write]
                     [--report-json <file>] [--report-md <file>]
fablex addrlib drill --old-exe <old.exe> --new-exe <new.exe> [--samples N] [--json] [--table-out <local file>]
fablex addrlib manifest --table <t> --out supported-builds.json
fablex addrlib sample --pair --out <dir>
```
