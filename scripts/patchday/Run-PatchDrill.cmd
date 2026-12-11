@echo off
rem FableExt patch-day drill: rehearses a game patch on two real Cyberpunk 2077 builds.
rem Usage: Run-PatchDrill.cmd -OldExe "D:\path\to\old\Cyberpunk2077.exe"
rem See docs: Patch-Day Runbook > The drill.
cd /d "%~dp0"
powershell.exe -NoProfile -ExecutionPolicy Bypass -File "%~dp0patch-drill.ps1" %*
echo.
pause
