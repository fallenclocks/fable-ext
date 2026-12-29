# Muscle Morph (`lua-muscle-morph`)

The hero's body gets more muscular as strength goes up, a little at a time, like in the classic Fable
games. The [smooth body morphing](https://fablex.dev/cookbook/smooth-body-morphing/) page explains
how it works.

## Quick check in the mock game

Run the commands from the folder that contains `examples/`. [How to get `fablex`](../README.md#get-the-tools).

```bash
fablex run examples/lua-muscle-morph
```

```text
Muscle Morph loaded
Muscle heading to 0.00 over 1 s (applied)
Trained: strength is now 60.0
Muscle heading to 0.60 over 1 s (applied)
Muscle on screen: 0.60
```

## Try it in the game

```bash
fablex dev examples/lua-muscle-morph --game "C:/Program Files (x86)/Steam/steamapps/common/Fable"
```

You won't see the body change yet. FableExt can't change the body in the real game until that part
of the game is mapped, and you also need a body mesh with a shape key named
`lua-muscle-morph:muscle`, which this example doesn't include.

## Before you reuse it

- The script adds 60 strength by itself so that the mock game has something to show. Remove the part
  marked `Demo only`.
- `SECONDS` at the top of the script is how long each change takes. It's 1 here, and 30 or more looks
  better in a real mod.

## Files

- [`character/morphs.json`](./character/morphs.json) declares the morph channel and its range.
- [`scripts/init.lua`](./scripts/init.lua) watches strength and moves the channel.
