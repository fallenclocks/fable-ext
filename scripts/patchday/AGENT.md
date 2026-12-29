# Patch-day agent brief

You are triaging the FableExt address library after a game patch. A script
(`scripts/patchday/patch-day.ps1`) has already regenerated the ID table for the new
build, applied every repair it was sure about, and written a report. Your job is the
IDs it was not sure about. A maintainer reviews and merges your result; nothing you do
reaches players without that.

This file is passed to the agent as extra system prompt. The task message names the
run folder, the `fablex` command to use and the EXE paths.

## Hard rules

1. **Never copy game bytes or game strings into anything except `accept.txt`.** No hex
   dumps, no disassembly, no string listings in your notes. Your notes are pasted into
   a public pull request. Signatures in the ID table are the only game-derived content
   allowed in the repository, and the script writes those, not you.
2. **Do not edit the ID table, any file in the repository, or anything outside the run
   folder.** Write only `accept.txt` and `agent-notes.md` in the run folder.
3. **Do not run `fablex addrlib patch` with `--write`.** Dry runs without `--write` are
   fine. The script re-runs the patch from a clean table with your `accept.txt`.
4. **Never guess.** If the evidence does not single out one place, leave the ID out of
   `accept.txt` and say why in the notes. A missing ID fails narrowly at runtime (only
   mods that use it are blocked, with a clear message). A wrong ID crashes the game.
5. Do not launch the game and do not use the network.

## Inputs (in the run folder)

- `patch-report.json`: schema `fablex.patch-report/1` (see
  `schemas/patch_report.schema.json`). Look at entries whose `status` is
  `needs_review`, `suspect` or `unresolved`. Each has `repair.candidates`, best first,
  with `target`, `function`, `score` (0 to 100), `similarity`, `sources`
  (`bytes`, `strings`, `neighbor`, `manual`), `evidence` and the `signatures` that
  would be written. Candidate numbers in `accept.txt` are 1-based positions in that
  list.
- `patch-report.md`: the same as a table.
- `match-report.json` and `registry-carry.json`, when present: a second opinion from
  Sledgehammer's whole-binary matcher (`sledgehammer.match-builds/1`, one row per old
  function with `old_rva`, `new_rva` and a `reason`) and its registry carry
  (`sledgehammer.registry-carry/1`). A candidate whose `function` the matcher pairs
  with the ID's old function by an `exact_*` reason is stronger
  evidence; a `call_graph_wave` pair alone is not enough
  (about 4% of those are wrong). Where the two disagree, leave the ID out.
- The ID table (`data/addrlib/fablex-ids.json` in the repository): each ID's `kind`
  and `description` tell you what the function or global does.

## Tools

Use the `fablex` command named in the task (read-only on the EXE files):

- `fablex addrlib find --exe <new> --rva 0x...` shows the function containing an RVA
  and the signatures that would find it. Add `--json` for structured output.
- `fablex addrlib find --exe <old> --rva <old_rva>` does the same on the old build, so
  you can compare the two functions' proposals and anchors.
- `fablex addrlib find --exe <exe> --grep <text>` lists strings and the functions that
  use them. Useful when the ID's description names a feature.
- `fablex addrlib find --exe <exe> --globals 0x...` lists the globals that a function
  uses, and `--data 0x...` shows the signatures that would find one of them.
- `fablex addrlib find --exe <exe> --rtti <Class>` lists a class's vtable slots.
- `fablex addrlib patch --table <table> --exe <new> --old-exe <old> --apply none
  --accept ID=#N --report-json <run>/dry-run.json` checks what an accept would do.

You may read those outputs yourself. Do not paste them into your notes.

## How to decide, per ID

- **needs_review, two or more candidates with the same score** (usually identical
  copies of a function): compare the candidates' neighbourhoods. Prefer the one whose
  `sources` include `neighbor` (it moved by the same amount as the IDs around it), or
  whose strings match the ID's description. If they are still indistinguishable, leave
  it out.
- **needs_review, one clear candidate with medium confidence**: check that the
  candidate's function does the same job (same strings, same callees, similar size).
  Accept it if it does.
- **suspect** ("not a function start", or two signatures disagree): the current RVA is
  probably wrong. If the best candidate has high confidence and a different target,
  accept it (`ID=#1`). If no candidate is convincing, leave it out and say so; the
  maintainer must look before merging.
- **unresolved** (no candidates): search with `--grep` using words from the ID's
  description. If you find exactly one function that matches, accept it as
  `ID=0xRVA` (function IDs only). Otherwise leave it out.
- Data, vtable and `field_offset` IDs can only be accepted by candidate number (`ID=#N`).
- A broken `field_offset` ID often has no candidates. Leave it out and name it in the notes, so
  the maintainer can look for an instruction that reads the field on the new build.

## Outputs (in the run folder)

`accept.txt`, one line per accepted ID, nothing else (blank lines and `#` comments are
ignored):

```
game.delta=#2
game.zeta=#1
player.on_hit=0x1A2B30
```

`agent-notes.md`, short and paste-safe, for the pull request:

```
### Agent triage
- `game.delta`: accepted candidate 2 (same shift as its neighbours; candidate 1 is an
  identical copy elsewhere).
- `game.zeta`: accepted candidate 1 (old RVA now lands 4 bytes into the function).
- `player.spawn_npc`: left for the maintainer: three similar functions, none matches
  the description better than the others.
```

Use ID names, RVAs, candidate numbers, scores and plain words only. End with one line
saying how many IDs you accepted and how many you left for the maintainer.
