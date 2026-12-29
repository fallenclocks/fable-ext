# Bounty Hunter (`bounty-hunter`)

Uses another mod as a library. It posts a bounty to [`bounty-board`](../bounty-board/), reads the
reward back, and shows what happens when a call is refused.

## Quick check in the mock game

It needs Bounty Board, so load both. Run the commands from the folder that contains `examples/`. [How to get `fablex`](../README.md#get-the-tools).

```bash
fablex run examples/bounty-board examples/bounty-hunter
```

```text
New bounty: Hobbe for 50 gold
A Hobbe is worth 50
Refused: interface 'bounty-board/bounties' method 'post' failed: ...
```

The refused call is on purpose: the script leaves out the reward. The call returns `nil` and a
message, and the script carries on. Run `bounty-hunter` alone to see the errors for a missing library.

## Try it in the game

```bash
fablex dev examples/bounty-board --once --game "C:/Program Files (x86)/Steam/steamapps/common/Fable"
fablex dev examples/bounty-hunter --once --game "C:/Program Files (x86)/Steam/steamapps/common/Fable"
```

`--once` copies the mod and exits, so you can add both.

## Files

- [`manifest.json`](./manifest.json) names the library under `dependencies` and the interface under
  `requires_interfaces`. FableExt then loads Bounty Board first.
- [`scripts/init.lua`](./scripts/init.lua) gets the interface, listens for new bounties and posts one.
