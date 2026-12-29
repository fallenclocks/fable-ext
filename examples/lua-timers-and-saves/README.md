# Timers and Saves (`lua-timers-and-saves`)

Four short patterns that most Lua mods end up needing. It only writes to the log, so it's meant for
copying from:

- run something once, after a delay (`fablex.after`)
- run something again and again, then stop it (`fablex.every`, `fablex.cancel`)
- spread slow work over several frames (`fablex.task`, `fablex.yield`)
- remember a value with the player's save (`fablex.cosave`, `on_save`)

## Quick check in the mock game

Run the commands from the folder that contains `examples/`. [How to get `fablex`](../README.md#get-the-tools).

```bash
fablex run examples/lua-timers-and-saves --save-reload
```

`--save-reload` saves and loads once along the way, so you can see the visit counter go up:

```text
Visit number 1 in this save
Task finished over several frames: total 15
Half a second has passed
Three heartbeats, stopping the timer
Visit number 2 in this save
```

## Try it in the game

```bash
fablex dev examples/lua-timers-and-saves --game "C:/Program Files (x86)/Steam/steamapps/common/Fable"
```

Load a save and look for the same lines in the in-game console.

All the code is in [`scripts/init.lua`](./scripts/init.lua).
