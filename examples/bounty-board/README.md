# Bounty Board (`bounty-board`)

A mod for other mods to use. It keeps a list of bounties with the player's save, and other mods add
to it and read from it. It does nothing on its own, so look at
[`bounty-hunter`](../bounty-hunter/) next, which uses it.

## Quick check in the mock game

Run the commands from the folder that contains `examples/`. [How to get `fablex`](../README.md#get-the-tools).

```bash
fablex run examples/bounty-board examples/bounty-hunter
```

```text
bounty-board   Bounty Board is ready
bounty-hunter  New bounty: Hobbe for 50 gold
bounty-hunter  A Hobbe is worth 50
```

You'll also see a warning and a line that starts with `Refused`. Bounty Hunter makes one bad call on
purpose to show how to handle it.

## Use it from your mod

Add the library to your `manifest.json`:

```json
"dependencies": { "bounty-board": "^1.0" },
"requires_interfaces": { "bounty-board/bounties": "^1.0" }
```

Then call it:

```lua
local bounties = fablex.interop.get("bounty-board/bounties", "^1.0")
bounties.post({ target = "Hobbe", reward = 50 })
local gold = bounties.reward({ target = "Hobbe" })
```

| Name | What it does |
| :--- | :--- |
| `post({ target, reward })` | Adds a bounty, or replaces the one for that target. |
| `reward({ target })` | Returns the reward, or `nil` if there's no bounty. |
| Event `bounty-board.posted` | Sent after each `post`, with `target` and `reward`. |

## Try it in the game

```bash
fablex dev examples/bounty-board --once --game "C:/Program Files (x86)/Steam/steamapps/common/Fable"
fablex dev examples/bounty-hunter --once --game "C:/Program Files (x86)/Steam/steamapps/common/Fable"
```

`--once` copies the mod and exits, so you can add both.

All the code is in [`scripts/init.lua`](./scripts/init.lua). To write a library of your own, read
[Expose an API from your framework](https://fablex.dev/cookbook/expose-a-framework-api/).
