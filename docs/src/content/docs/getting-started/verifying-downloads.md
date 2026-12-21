---
title: Verifying Downloads
description: Check FableExt downloads against their SHA-256 hashes, and why the binaries are not code-signed.
---

FableExt binaries are **not code-signed**. That is normal for game script extenders: SKSE, RED4ext and Cyber Engine Tweaks ship unsigned too. Instead, every release publishes SHA-256 hashes so you can confirm that what you downloaded is exactly what the release build produced.

## Where the hashes are

| File | Covers | Where |
| :--- | :--- | :--- |
| `SHA256SUMS.txt` | Every release archive (`.zip`, `.tar.gz`) | On the [GitHub Releases](https://github.com/fallenclocks/fable-ext/releases) page, next to the archives |
| `FableExtMods/SHA256SUMS.txt` | Every DLL in the runtime archive, with paths relative to the game root | Inside `fable-ext-<tag>-win64-runtime.zip` |
| `FableExtMods/SHA256SUMS-diagnostics.txt` | `fablex-crashwatch.exe` and `fablex.exe` (slim player CLI) | Inside `fable-ext-<tag>-win64-diagnostics.zip` |
| `SHA256SUMS.txt` | `fablex.exe` / `fablex` | Inside the SDK & CLI archives |

All files use the standard `sha256sum` format: `<64 hex characters>  <path>`.

## Check an archive before extracting

```powershell
# Windows (PowerShell), in the folder you downloaded to
Get-FileHash .\fable-ext-<tag>-win64-runtime.zip -Algorithm SHA256
```

Compare the hash with the matching line in `SHA256SUMS.txt` (case does not matter).

```bash
# Linux / SteamOS
sha256sum -c SHA256SUMS.txt --ignore-missing
```

Every file you downloaded should print `OK`.

## Check the installed DLLs

Run this from the game root (the folder with `Fable.exe`) after extracting the runtime archive:

```powershell
# Windows (PowerShell)
Get-Content .\FableExtMods\SHA256SUMS.txt | ForEach-Object {
  $hash, $path = $_ -split '  ', 2
  if (-not (Test-Path $path)) { "MISSING  $path"; return }
  $ok = (Get-FileHash $path -Algorithm SHA256).Hash -eq $hash
  "{0}  {1}" -f ($(if ($ok) { 'OK' } else { 'MISMATCH' })), $path
}
```

```bash
# Steam Deck / Linux, from the game root
sha256sum -c FableExtMods/SHA256SUMS.txt
```

`fallback-winhttp/winhttp.dll` shows as missing if you moved it to the game root as the fallback proxy. That is expected. Any `MISMATCH` means the file is not the one we released: delete it and download again from the Releases page or the Nexus Mods page.

## Windows Defender and antivirus

Because the DLLs are new and unsigned, Windows Defender may hold `version.dll` or `fablex_core.dll` for a few seconds the first time the game starts while it runs a cloud check. The game launches normally once the check finishes. If your antivirus quarantines a file:

1. Check the file's hash as shown above.
2. If it matches, restore the file and add an exclusion for the game folder, or report a false positive to your antivirus vendor (for Defender, at the Microsoft Security Intelligence submission site).
3. If it does not match, do not restore it. Download a fresh copy.

## Code signing later

Code signing is planned after launch through the SignPath Foundation, which signs open-source projects for free. The rules it will sign under are in the [code signing policy](/reference/code-signing-policy/). Until then, the hashes above are the way to check a download.
