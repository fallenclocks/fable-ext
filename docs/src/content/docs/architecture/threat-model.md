---
title: What FableExt protects against
description: The safety promises FableExt makes, the check and test behind each one, what it trusts without checking, and the known gaps.
---

FableExt runs inside the game and loads code written by other people. This page lists what it promises, what enforces each promise, and where the promise stops. To report a problem, follow [`SECURITY.md`](https://github.com/fallenclocks/fable-ext/blob/main/SECURITY.md).

What a mod can do depends on its trust level, which `fablex doctor`, `fablex check` and the MO2 plugin show for each mod:

| Trust level | Which mods | What limits them |
| :--- | :--- | :--- |
| **Sandboxed** | Data mods, and Lua mods without `requires_ids` | The Lua sandbox and every promise below |
| **Game memory access** | Lua mods that list IDs in `requires_ids` | No files, programs or network, but they can hook and call game functions. Trust them like a native mod. |
| **Native** | Mods with DLLs in `plugins/` | Nothing. They can do anything your Windows account can do. |

## Promises

Each test below breaks the protected thing on purpose, then expects FableExt to catch it.

### Single player only

Before FableExt installs any hook, and again on the first frame, it looks for a known anti-cheat module, a Microsoft Store build and the kill switch. If it finds one, no mod loads and the game starts without FableExt.

| What the test does | Test |
| :--- | :--- |
| Loads an anti-cheat module, with recon mode on as well | [`loaded_anti_cheat_disables_even_with_recon`](https://github.com/fallenclocks/fable-ext/blob/main/crates/fablex-stage/src/safety_gate.rs) |
| Uses a Microsoft Store build | [`store_build_refuses_and_recon_stays_passive`](https://github.com/fallenclocks/fable-ext/blob/main/crates/fablex-stage/src/safety_gate.rs) |
| Turns on the kill switch, then starts the default runtime | [`sledgehammer_runtime_honours_the_kill_switch`](https://github.com/fallenclocks/fable-ext/blob/main/crates/fablex-stage/src/lib.rs) |
| Turns on the kill switch, then starts the fallback runtime | [`kill_switch_file_stops_stage0_before_any_hook`](https://github.com/fallenclocks/fable-ext/blob/main/crates/fablex-stage/src/lib.rs) |

The first two tests cover the fallback runtime (`runtime = "fablex"`). The default runtime, Sledgehammer, does the same checks with its own code, and [its repository](https://github.com/fallenclocks/sledgehammer/blob/main/crates/sledgehammer-gate/src/lib.rs) has tests with the same names.

**Where it stops:** FableExt can't tell that you joined an online session. See [Known gaps](#known-gaps).

### One bad mod disables only itself

Each Lua mod runs in its own Lua state with limits on time and memory. A mod that keeps failing is turned off, everything it registered is removed, and the other mods keep running. A mod with a broken manifest or a missing game address doesn't load; mods that depend on it don't load either.

| What the test does | Test |
| :--- | :--- |
| Runs an endless loop next to a healthy mod | [`infinite_loop_is_quarantined_while_sibling_mod_keeps_running`](https://github.com/fallenclocks/fable-ext/blob/main/crates/fablex-script/tests/sandbox_adversarial.rs) |
| Uses up memory and the stack | [`memory_bomb_and_stack_overflow_are_contained`](https://github.com/fallenclocks/fable-ext/blob/main/crates/fablex-script/tests/sandbox_adversarial.rs) |
| Calls library functions that would never return | [`library_calls_that_never_return_are_cut_off`](https://github.com/fallenclocks/fable-ext/blob/main/crates/fablex-script/tests/sandbox_adversarial.rs) |
| Works on very long texts in a loop | [`slow_library_calls_run_out_of_time`](https://github.com/fallenclocks/fable-ext/blob/main/crates/fablex-script/tests/sandbox_adversarial.rs) |
| Sends a small table that is billions of values when written out | [`payloads_that_grow_in_conversion_are_refused`](https://github.com/fallenclocks/fable-ext/blob/main/crates/fablex-script/tests/sandbox_adversarial.rs) |
| Subscribes again and again without end | [`a_mod_that_keeps_subscribing_is_told_so`](https://github.com/fallenclocks/fable-ext/blob/main/crates/fablex-script/tests/sandbox_adversarial.rs) |
| Turns a mod off, then looks for anything it left behind | [`supervisor_escalated_quarantine_leaves_zero_residue_across_every_registry`](https://github.com/fallenclocks/fable-ext/blob/main/crates/fablex-script/tests/quarantine_residue.rs) |
| Installs a mod with a broken manifest | [`broken_manifest_does_not_block_other_mods`](https://github.com/fallenclocks/fable-ext/blob/main/crates/fablex-stage/src/isolation.rs) |
| Asks for a game address that isn't in the ID table | [`missing_id_disables_only_that_mod_and_its_dependents`](https://github.com/fallenclocks/fable-ext/blob/main/crates/fablex-scene/tests/required_ids.rs) |
| Loads a native plugin that keeps returning errors | [`failing_native_plugin_is_suspended_then_quarantined_and_its_detour_is_removed`](https://github.com/fallenclocks/fable-ext/blob/main/crates/fablex-stage/src/native_loader/tests.rs) |

**Where it stops:** a mod that works on very long texts in a loop can still freeze the game for about 2 seconds before it is stopped, or longer if its manifest sets a higher `lua_limits.max_run_ms`. If a native plugin crashes, the game crashes too. FableExt writes a crash report that names the mod it was running, and leaves that mod out at the next start. A mod with game memory access can also crash the game or damage a save.

### Sandboxed Lua mods can't reach your files, programs or network

The Lua functions for files, programs, debugging and loading DLLs are removed, and a mod can only load scripts from its own folder. The DLLs that run in the game contain no network library.

| What the test does | Test |
| :--- | :--- |
| Tries each removed function and a `require` outside the mod | [`sandbox_blocks_os_io_debug_loader_escapes_and_pathological_patterns`](https://github.com/fallenclocks/fable-ext/blob/main/crates/fablex-script/tests/sandbox_adversarial.rs) |
| Tries to load compiled Lua code | [`sandbox_strips_dangerous_globals_blocks_bytecode_and_confines_require`](https://github.com/fallenclocks/fable-ext/blob/main/crates/fablex-script/tests/script_suite.rs) |
| Links a mod's script to a file outside the mod | [`entry_script_linked_outside_the_mod_is_refused`](https://github.com/fallenclocks/fable-ext/blob/main/crates/fablex-script/tests/script_suite.rs) |
| Looks for a network library in each game DLL | [`test_runtime_dlls_have_no_network_dependencies`](https://github.com/fallenclocks/fable-ext/blob/main/tests/e2e/test_runtime_no_network.py) |
| Adds a network library and expects that check to fail | [`test_a_network_dependency_is_caught`](https://github.com/fallenclocks/fable-ext/blob/main/tests/e2e/test_runtime_no_network.py) |

FableExt itself opens Lua's `debug` library in each mod's Lua, to put local variables in error reports. The mod gets no reference to it ([test](https://github.com/fallenclocks/fable-ext/blob/main/crates/fablex-script/src/crash_locals.rs)).

**Where it stops:** a mod with `requires_ids` can call game functions, so it can get around the sandbox. Native mods never run in it. The network check knows a fixed list of common libraries.

### Only your own programs can use the live link

With `live_link = true` under `[dev]` in `fablex.toml`, programs on the same computer can run Lua in the game through a Windows pipe. It is off unless you or `fablex dev` turn it on. Windows lets only your own user open the pipe and refuses connections from other computers.

| What the test does | Test |
| :--- | :--- |
| Starts the game side without the setting, then with it | [`the_live_link_is_off_unless_asked_for`](https://github.com/fallenclocks/fable-ext/blob/main/crates/fablex-stage/src/lib.rs) |
| Reads who may open the pipe | [`only_the_same_user_may_open_the_pipe`](https://github.com/fallenclocks/fable-ext/blob/main/crates/fablex-stage/src/live_link/pipe.rs) |

**Where it stops:** any program that you run can use the link while it is on. Such a program could already change your mods' files.

### Memory writes never reach game code

When a mod changes a value through `fablex.addr.write_field`, or a gameplay call sets one, FableExt first asks Windows what kind of memory the address is in. It writes only to ordinary read-write data, never to code or read-only data.

| What the test does | Test |
| :--- | :--- |
| Writes to code and to read-only data (runs on Windows) | [`reads_and_writes_own_heap_but_not_code`](https://github.com/fallenclocks/fable-ext/blob/main/crates/fablex-stage/src/memory.rs) |
| Writes to code in the mock game | [`memory_refuses_code_and_unmapped_writes`](https://github.com/fallenclocks/fable-ext/blob/main/crates/fablex-addrlib/src/mockworld.rs) |
| Finds an address inside a function after a game update | [`issue297_stale_cache_holding_mid_function_rva_is_not_served`](https://github.com/fallenclocks/fable-ext/blob/main/crates/fablex-addrlib/tests/wave4a_addrlib.rs) |

**Where it stops:** hooks change game code on purpose, through the hook library. This promise covers value writes only. A write to the wrong piece of ordinary data is still allowed, because FableExt can't know what the data means. Native mods can write anywhere.

### No game code in the repository

Every pull request runs a check on all tracked files. It fails on game and program file types, on Windows and Linux programs under any name, and on files over 1 MiB. The one allowed game-format file is an example we wrote by hand, and the check pins its exact contents. The full policy is in [`CLEAN_ROOM.md`](https://github.com/fallenclocks/fable-ext/blob/main/CLEAN_ROOM.md).

| What the test does | Test |
| :--- | :--- |
| Adds files with forbidden types | [`test_forbidden_file_types_are_refused`](https://github.com/fallenclocks/fable-ext/blob/main/tests/e2e/test_repo_content_guard.py) |
| Hides a program under a harmless name | [`test_a_renamed_program_is_refused`](https://github.com/fallenclocks/fable-ext/blob/main/tests/e2e/test_repo_content_guard.py) |
| Adds a file over 1 MiB | [`test_a_large_file_is_refused`](https://github.com/fallenclocks/fable-ext/blob/main/tests/e2e/test_repo_content_guard.py) |
| Changes the allowed example | [`test_a_changed_allowed_file_is_refused`](https://github.com/fallenclocks/fable-ext/blob/main/tests/e2e/test_repo_content_guard.py) |

**Where it stops:** the check can't recognize game code pasted into a text file. Reviewers have to catch that.

## Trusted without a check

FableExt can't verify these while the game runs. If one is wrong or malicious, the promises above may not hold.

- **Native mods.** A DLL runs with the same access as the game.
- **Lua mods with `requires_ids`.** They can hook and call the game functions they list, and read and write game memory.
- **The meaning of an ID table entry.** FableExt checks that a table is well formed. It doesn't check that a `prototype` matches the real function, or that a gameplay recipe does what its name says. A wrong one can crash the game or damage a save. Use only tables from FableExt releases.
- **Everything in the game folder.** Windows and FableExt's loader load DLLs from there. For example, the loader loads `version_chain.dll` if it is next to `version.dll`, so that another tool can share that name. Anyone who can write to the game folder can run code in the game. Sledgehammer, the default loader, can also read a list of extra DLLs, but the version we ship has that turned off ([`shipped_proxy_ignores_the_extra_dll_list`](https://github.com/fallenclocks/fable-ext/blob/main/crates/fablex-proxy-sledgehammer/src/lib.rs)).
- **Your download.** Releases aren't code-signed. Compare them with the published checksums, as described in [Verifying downloads](/getting-started/verifying-downloads/).

## Known gaps

These are problems we know about and haven't solved. A pull request that closes or changes one also updates this list.

- **Online sessions aren't detected.** The default runtime refuses to start if the game was launched with a known online option, but it can't tell when you join a session from the game's menus. Don't use FableExt online.
- **The anti-cheat list is fixed.** FableExt recognizes common anti-cheat modules by file name and misses any that aren't on its list. It looks at start-up and on the first frame, so it misses a module that loads later. If it finds only an anti-cheat program's files next to the game, it warns (`FX-W503`) and keeps running.
- **ID table signatures don't protect you yet.** FableExt can check a signature file next to an ID table, but no release key exists, and a bad signature only logs a warning. If two tables are installed, the one with the higher revision wins, whoever made it.
- **Crash reports can contain personal data.** Folder paths can show your Windows user name. With the optional Crash Watcher, `crash.dmp` also holds parts of the game's memory. See [What is in a crash report?](/getting-started/faq/#what-is-in-a-crash-report)
- **None of this has run in Fable yet.** The game isn't out. The tests use a mock game and test programs, and maintainers run the self-test in another DirectX 12 game.
