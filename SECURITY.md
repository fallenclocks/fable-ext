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

In scope, for example:

- A Lua mod that escapes the sandbox: reads or writes files outside its own folder and `_config`, runs programs, loads native code, or reaches the network.
- A mod archive or manifest that makes FableExt, `fablex` or the mod-manager plugins write outside the mod's folder (path traversal, reserved Windows names, links, archive bombs).
- Malformed co-saves, config files, ID tables or crash bundles that crash or take control of the game or the tools.
- The proxy DLL (`version.dll` / `winhttp.dll`) loading code from somewhere it should not.
- Crash bundles or logs that collect more personal data than the [crash privacy notes](https://fablex.dev/getting-started/faq/#what-is-in-a-crash-report) describe.

Not a vulnerability:

- **Native (DLL) mods can do anything.** A Tier 3 plugin runs with the same access as the game, by design. `fablex doctor` lists the installed mods that ship DLLs. Report a malicious mod to Nexus Mods.
- Cheating in the game. FableExt is single player only. It refuses to run when it finds a known anti-cheat module; it can't detect online sessions yet, so don't use it online.
- Problems in the game itself, in Steam, or in other mods.
