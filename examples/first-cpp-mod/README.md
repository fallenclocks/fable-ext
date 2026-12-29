# Milestone Herald (`first-cpp-mod`)

Counts frames and announces each second of play to other mods. It's the finished mod from the
[first C++ mod tutorial](https://fablex.dev/tutorials/first-cpp-mod/) and uses the `fablex.hpp`
wrapper.

## Quick check in the mock game

You need CMake and a C++17 compiler. Run the commands from the folder that contains `examples/`. [How to get `fablex`](../README.md#get-the-tools).

```bash
cmake -S examples/first-cpp-mod -B examples/first-cpp-mod/build
cmake --build examples/first-cpp-mod/build
fablex run examples/first-cpp-mod
```

```text
Milestone Herald ready (announcing every 1 second(s))
The world is ready; counting play time
Second 1 of play (61 frames)
Goodbye
```

## Try it in the game

The game needs a Windows DLL, so build this on Windows:

```bash
cmake -S examples/first-cpp-mod -B examples/first-cpp-mod/build
cmake --build examples/first-cpp-mod/build --config Release
```

Copy `first_cpp_mod.dll` from `examples/first-cpp-mod/build/` (or `build/Release/`) into `examples/first-cpp-mod/plugins/`, then:

```bash
fablex dev examples/first-cpp-mod --game "C:/Program Files (x86)/Steam/steamapps/common/Fable"
```

`fablex dev` copies the mod into the game and keeps the copy up to date. A plugin loads when the
game starts, so restart the game after each build.

## Settings

`announce_every_seconds` in `config.defaults.toml` sets how often it announces, in whole seconds.

## Listen from another mod

```lua
fablex.events.on("first-cpp-mod.second", function(event)
  fablex.log.info("Second " .. event.second)
end)
```

All the code is in [`src/plugin.cpp`](./src/plugin.cpp).
