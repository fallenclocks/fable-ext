# Security policy

FableExt runs inside the game process and loads code written by other people, so we take security reports seriously.

## Reporting a vulnerability

Please report privately, not in a public issue, discussion or Nexus comment:

1. Open the repository's **Security** tab on GitHub.
2. Choose **Report a vulnerability** and fill in the form.

Only the maintainers see the report. Include what an attacker can do, the FableExt version (`fablex --version`, or the release tag), and steps or a small mod that shows the problem. Please do not attach game files.

We aim to reply within 7 days and to ship a fix, or a clear plan, within 30 days. We will credit you in the release notes unless you would rather stay anonymous. Please give us a chance to release a fix before you publish details.

## Supported versions

FableExt is before 1.0. Only the latest release gets security fixes; please update before reporting. Each release publishes a `SHA256SUMS.txt` (see [Verifying downloads](https://fablex.dev/getting-started/verifying-downloads/)).

## What counts

[What FableExt protects against](https://fablex.dev/architecture/threat-model/) lists each safety promise with the test behind it, what FableExt trusts without checking, and the known gaps.

In scope, for example:

- A Lua mod that escapes the sandbox: reads or writes files outside its own folder and `_config`, runs programs, loads native code, or reaches the network. Files, programs, DLL loading and the network stay closed to every Lua mod.
- A mod archive or manifest that makes FableExt, `fablex` or the mod-manager plugins write outside the mod's folder (path traversal, reserved Windows names, links, archive bombs).
- Malformed co-saves, config files, ID tables or crash bundles that crash or take control of the game or the tools.
- The proxy DLL (`version.dll` / `winhttp.dll`) loading code from somewhere it should not.
- Crash bundles or logs that collect more personal data than the [crash privacy notes](https://fablex.dev/getting-started/faq/#what-is-in-a-crash-report) describe.

Not a vulnerability:

- **Native (DLL) mods run with the same access as the game.** A Tier 3 plugin can do anything your Windows account can, by design. `fablex doctor` and `fablex check` label them as **native**. Report a malicious mod to Nexus Mods.
- **Lua mods with `requires_ids` have native-equivalent trust (game memory access).** A Lua mod that declares address IDs in `requires_ids` can hook and call game functions and read or write game process memory through `fablex.addr` (labeled **game memory access** in `fablex doctor`, `fablex check`, and mod managers). Although Lua's `io`, `os`, and network globals remain removed, arbitrary in-process memory writes, function hooks or function calls can pivot to native code execution inside the game process, so treat `requires_ids` mods with the same trust as native DLL plugins. Only Lua mods *without* `requires_ids` (labeled **sandboxed**) are covered by FableExt's sandbox boundary.
- **A wrong ID table entry.** FableExt checks a table's shape, not its meaning. A `prototype` or gameplay recipe that describes the wrong function crashes the game or corrupts its memory, so use only tables from the FableExt releases. A malformed table that crashes FableExt while it is being read is in scope.
- Cheating in the game. FableExt is single player only. It refuses to run when it finds a known anti-cheat module; it can't detect online sessions yet, so don't use it online.
- Problems in the game itself, in Steam, or in other mods.
