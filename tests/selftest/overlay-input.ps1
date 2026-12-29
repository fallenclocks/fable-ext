<#
.SYNOPSIS
  Runs the part of the overlay check that presses keys and moves the mouse against the small
  test game (dummy-dx12-host), so that a change can be tried without a real game. Windows only.

.PARAMETER GameDir
  A folder with the test game and FableExt, as the self-test bundle workflow stages it.
#>
param([Parameter(Mandatory = $true)][string]$GameDir)
Set-StrictMode -Version 2.0
$ErrorActionPreference = 'Stop'

$repo = Split-Path (Split-Path $PSScriptRoot -Parent) -Parent
$BundleDir = Join-Path $repo 'scripts/selftest'
$errors = $null
$ast = [System.Management.Automation.Language.Parser]::ParseFile((Join-Path $BundleDir 'selftest.ps1'), [ref]$null, [ref]$errors)
if ($errors) { throw "selftest.ps1 does not parse: $($errors[0])" }
foreach ($fn in $ast.FindAll({ param($n) $n -is [System.Management.Automation.Language.FunctionDefinitionAst] }, $false)) {
    . ([scriptblock]::Create($fn.Extent.Text))
}

$GameDir = (Resolve-Path $GameDir).Path
$mods = Join-Path $GameDir 'FableExtMods'
if (Test-Path "$mods/_runtime") { Remove-Item "$mods/_runtime" -Recurse -Force }
Write-Utf8 "$mods/_config/fablex_selftest_native.toml" 'watch_right_button = true'
Write-Utf8 "$mods/_selftest/plan.json" (@{
        nonce = 'ci-overlay'; scenario = 'overlay'; watch_overlay = $true
        cases = @('boot.stage0', 'console.window', 'console.lua', 'console.capture', 'native.input')
        budgets = @{ live_frames = 6000; world_ready_frames = 6000; world_case_frames = 3000; hot_reload_frames = 4000; tick_sample_frames = 120 }
    } | ConvertTo-Json -Depth 4)

# GitHub's Windows machines start with a small screen.
if (Get-Command Set-DisplayResolution -ErrorAction SilentlyContinue) { Set-DisplayResolution -Width 1920 -Height 1080 -Force | Out-Null }
Add-Type -AssemblyName System.Windows.Forms
Write-Host "screen: $([System.Windows.Forms.Screen]::PrimaryScreen.Bounds)"

$game = Start-Process -FilePath "$GameDir/dummy-dx12-host.exe" -PassThru -WorkingDirectory $GameDir `
    -ArgumentList @('--mode', 'selftest', '--stay', '--mods-dir', "`"$mods`"")
$rows = @()
try {
    $results = "$mods/_runtime/selftest/results.jsonl"
    $until = (Get-Date).AddSeconds(90)
    while (@((Read-JsonLines $results) | Where-Object { $_.type -eq 'done' }).Count -eq 0) {
        if ($game.HasExited -or (Get-Date) -gt $until) { throw 'the test game did not finish its own checks' }
        Start-Sleep -Milliseconds 500
    }
    $s = Wait-OverlayState $mods { $_.drawn -gt 0 } 20
    if (-not $s.Ok) { throw 'the overlay did not draw' }
    $game.Refresh()
    # The game's window opens once its own checks are done.
    for ($i = 0; $i -lt 50 -and $game.MainWindowHandle -eq [IntPtr]::Zero; $i++) { Start-Sleep -Milliseconds 200; $game.Refresh() }
    Initialize-InputDriver
    [void][FablexInput]::BringToFront($game.MainWindowHandle)
    # As large as a game on a common screen: the overlay's own windows need the room.
    [void][FablexInput]::SetPlace($game.MainWindowHandle, @(0, 0, 1600, 900))
    if (-not (Wait-OverlayState $mods { $_.width -gt 1200 } 15).Ok) { throw 'the window of the test game did not become larger' }
    $rows += Get-OverlayScreenRows $game
    $rows += Get-OverlayInputRows $game $mods
    # The checks after a start with changed settings. The test game has none, so this shows
    # that they pass on an ordinary picture, and that HDR is not claimed without HDR.
    $rows += Get-SwitchedRows $game $mods 'framegen'
    $rows += Get-SwitchedRows $game $mods 'upscaling'
    $hdr = @(Get-SwitchedRows $game $mods 'hdr')
    if ($hdr.Count -ne 1 -or $hdr[0].Status -ne 'SKIP') { throw 'HDR was not skipped in a game without HDR' }
} finally {
    Write-Host "last state: $(Read-OverlayState $mods | ConvertTo-Json -Compress)"
    if (-not $game.HasExited) {
        [void]$game.CloseMainWindow()
        if (-not $game.WaitForExit(20000)) { $game.Kill() }
    }
}
foreach ($r in $rows) { Write-Host ('{0,-5} {1,-28} {2}' -f $r.Status, $r.Id, $r.Detail) }
$bad = @($rows | Where-Object { $_.Status -ne 'PASS' })
$want = 16
if ($bad.Count -gt 0 -or $rows.Count -ne $want) { throw "$($bad.Count) of $($rows.Count) overlay checks did not pass (expected $want passes)" }
