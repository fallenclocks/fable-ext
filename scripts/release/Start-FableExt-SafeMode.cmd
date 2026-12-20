@echo off
setlocal DisableDelayedExpansion
set "FX_SAFE_DIR=%~dp0_config"
rem An empty marker requests NoMods. CreateNew preserves any pending request.
"%SystemRoot%\System32\WindowsPowerShell\v1.0\powershell.exe" -NoProfile -NonInteractive -Command ^
  "$ErrorActionPreference = 'Stop'; try {" ^
  "  $dir = [IO.Directory]::CreateDirectory($env:FX_SAFE_DIR);" ^
  "  if ($dir.Attributes -band [IO.FileAttributes]::ReparsePoint) { exit 1 }" ^
  "  $path = [IO.Path]::Combine($env:FX_SAFE_DIR, 'safe_mode_once');" ^
  "  [IO.File]::Open($path,[IO.FileMode]::CreateNew,[IO.FileAccess]::Write,[IO.FileShare]::None).Dispose();" ^
  "  exit 0" ^
  "} catch { exit 1 }"
if errorlevel 1 goto failed
if not errorlevel 0 goto failed

echo Requested the next FableExt start without mods.
echo Before loading a save, look for this launch's FX-W081 entry for no_mods in
echo FableExtMods\_runtime\logs\fablex.jsonl.
echo Back up saves and co-saves together. Use a separate save slot during recovery.
echo Recovery leaves existing co-saves in place and does not update mod data.
pause
exit /b 0

:failed
echo Could not create a new safe mode request.
echo Check write permissions and look for an existing _config\safe_mode_once request.
echo Keep any existing request intact.
pause
exit /b 1
