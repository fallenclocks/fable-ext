# NPC Inspector (`lua-npc-inspector`)

Logs what a settlement thinks of the hero and whether an NPC remembers meeting them. It shows how to
check that a part of the game is available before you use it, and how to answer events from other
mods.

**It only does its job in the mock game for now.** It uses the
[RPG domains](https://fablex.dev/reference/rpg-domains/), which are on hold until the game has been
mapped. In the real game it still loads, logs a warning and carries on. Do the same in your own mods:
check that a domain is there in the script, and don't list it under `required_domains` in
`manifest.json`.

## Quick check in the mock game

Run the commands from the folder that contains `examples/`. [How to get `fablex`](../README.md#get-the-tools).

```bash
fablex run examples/lua-npc-inspector
```

The line to look for starts with `(world_ready) settlement=bowerstone`. To see what the script does
when the domains are missing, as in the real game today, add `--no-gameplay`.

## Settings

Change these in `config.defaults.toml`. The names are stand-ins until the game is out.

| Setting | Default | What it does |
| :--- | :--- | :--- |
| `target_settlement` | `"bowerstone"` | The settlement to look up. |
| `tracked_npc_id` | `"npc_blacksmith_bowerstone"` | The NPC to look up. |
| `tracked_memory_flag` | `"greeted_hero"` | The memory to check on that NPC. |
| `log_menu_transitions` | `true` | Also log when menus open and close. |

## Ask it from another mod

Send `npc_inspector:ping` and it logs the state again, then answers with `npc_inspector:pong`.

All the code is in [`scripts/init.lua`](./scripts/init.lua).
