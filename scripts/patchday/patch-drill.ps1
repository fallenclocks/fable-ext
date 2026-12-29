<#
.SYNOPSIS
  Patch-day drill: rehearses a game patch end to end on two real builds of a game we
  already own (Cyberpunk 2077), before Fable ships.

.DESCRIPTION
  1. matcher  fablex addrlib drill: samples functions on the old build, finds where
              each one really went on the new build, and scores the repair matcher
              (with and without strings). Counts only.
  2. table    Writes a local-only rehearsal ID table of those functions, built and
              recorded on the OLD build, the way the real table is before a patch.
  3. patch    Runs patch-day.ps1 against the NEW build with that table: checks,
              repairs, agent triage (when the claude CLI is installed), but no pull
              request.
  4. summary  Writes drill-summary.md, SAFE TO PASTE on the drill issue: counts,
              timings and the patch report table (rehearsal IDs and RVAs only).

  The rehearsal table holds Cyberpunk's strings and byte patterns: it stays in
  local\patchday-drill (git-ignored). Nothing is uploaded.

  Without -OldExe, -Synthetic runs the same steps on the synthetic patch pair (no game
  needed), to check the scripts work on this PC.

.PARAMETER OldExe
  The older build's Cyberpunk2077.exe (see the runbook for how to get one).
.PARAMETER NewExe
  The newer build's EXE. Default: the installed Cyberpunk 2077, found through Steam.
#>
[CmdletBinding()]
param(
    [string]$OldExe = '',
    [string]$NewExe = '',
    [int]$Samples = 200,
    [string]$Fablex = '',
    [ValidateSet('auto', 'claude', 'none')]
    [string]$Agent = 'auto',
    [string]$AgentModel = '',
    [switch]$Synthetic
)

Set-StrictMode -Version 2.0
$ErrorActionPreference = 'Stop'
$RepoRoot = (Resolve-Path (Join-Path $PSScriptRoot '..\..')).Path
$GamesDir = Join-Path $RepoRoot 'scripts\selftest\games'
$errors = $null
$ast = [System.Management.Automation.Language.Parser]::ParseFile((Join-Path $RepoRoot 'scripts\selftest\selftest.ps1'), [ref]$null, [ref]$errors)
if ($errors) { throw "selftest.ps1 does not parse: $($errors[0])" }
foreach ($fn in $ast.FindAll({ param($n) $n -is [System.Management.Automation.Language.FunctionDefinitionAst] }, $false)) {
    . ([scriptblock]::Create($fn.Extent.Text))
}
$OnWindows = [System.IO.Path]::DirectorySeparatorChar -eq '\'
$clock = [System.Diagnostics.Stopwatch]::StartNew()
$stamp = Get-Date -Format 'yyyyMMdd-HHmmss'
$dir = Join-Path $RepoRoot "local\patchday-drill\$stamp"
New-Item -ItemType Directory -Force -Path $dir | Out-Null
$dir = (Resolve-Path $dir).Path

Write-Step 'Build fablex'
if (-not $Fablex) {
    if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
        throw 'cargo (Rust) is not installed. Install it from https://rustup.rs, or pass -Fablex <path to fablex.exe> (the self-test bundle has one in its bin folder).'
    }
    Push-Location $RepoRoot
    try {
        & cargo build --release --locked -p fablex-cli
        if ($LASTEXITCODE -ne 0) { throw "cargo build failed ($LASTEXITCODE)" }
    } finally { Pop-Location }
    $Fablex = Join-Path $RepoRoot ('target\release\fablex' + $(if ($OnWindows) { '.exe' } else { '' }))
}
$Fablex = (Resolve-Path -LiteralPath $Fablex).Path

Write-Step 'Find the two builds'
$label = 'Cyberpunk 2077'
if ($Synthetic) {
    & $Fablex addrlib sample --pair --out (Join-Path $dir 'pair') | Out-Null
    $OldExe = Join-Path $dir 'pair\patch_old.exe'
    $NewExe = Join-Path $dir 'pair\patch_new.exe'
    $label = 'synthetic pair'
} else {
    if (-not $OldExe) { throw 'Give -OldExe <older Cyberpunk2077.exe> (see the Patch-Day Runbook), or -Synthetic.' }
    if (-not $NewExe) {
        $prof = Import-GameProfile 'cyberpunk'
        $found = Find-SteamGame (Get-SteamRoot) $prof.SteamAppId
        if (-not $found) { throw 'Cyberpunk 2077 not found in Steam: pass -NewExe.' }
        $NewExe = Join-Path $found.Dir (Resolve-GameExe $prof $found.Dir $prof.ExeRel).Rel
    }
}
$OldExe = (Resolve-Path -LiteralPath $OldExe).Path
$NewExe = (Resolve-Path -LiteralPath $NewExe).Path
$oldVer = ''; $newVer = ''
if ($OnWindows) {
    $oldVer = [string](Get-Item -LiteralPath $OldExe).VersionInfo.FileVersion
    $newVer = [string](Get-Item -LiteralPath $NewExe).VersionInfo.FileVersion
}
Write-Ok "old $oldVer -> new $newVer"

Write-Step '1-2. Score the matcher and build the rehearsal table'
$t = [System.Diagnostics.Stopwatch]::StartNew()
$table = Join-Path $dir 'drill-ids.local.json'
$json = & $Fablex addrlib drill --old-exe $OldExe --new-exe $NewExe --samples $Samples --json --table-out $table
$drillCode = $LASTEXITCODE
$drill = ($json -join "`n") | ConvertFrom-Json
$matcherSeconds = [math]::Round($t.Elapsed.TotalSeconds, 1)
Write-Ok "true location known for $($drill.with_truth) of $($drill.sampled); high-confidence right $($drill.full.high_correct)/$($drill.full.high), bytes only $($drill.bytes_only.high_correct)/$($drill.bytes_only.high)"
$group = $drill.without_string
$groupText = if ($group.known -eq 0) {
    'NOT CHECKED: no caller or vtable led to one whose new location is known.'
} else {
    @"
True new location known: $($group.known), sampled: $($group.sampled), own code changed: $($group.changed), moved: $($group.moved).

| Evidence | High confidence | ... right | Best candidate right | Right one listed | Nothing found |
| :-- | --: | --: | --: | --: | --: |
| all | $($group.full.high) | $($group.full.high_correct) | $($group.full.top1_correct) | $($group.full.in_candidates) | $($group.full.no_candidate) |
| bytes only | $($group.bytes_only.high) | $($group.bytes_only.high_correct) | $($group.bytes_only.top1_correct) | $($group.bytes_only.in_candidates) | $($group.bytes_only.no_candidate) |
"@
}
if ($group.known -eq 0) { Write-Ok 'functions without a unique string: not checked' }
else { Write-Ok "functions without a unique string: high-confidence right $($group.full.high_correct)/$($group.full.high), bytes only $($group.bytes_only.high_correct)/$($group.bytes_only.high)" }

Write-Step '3. Patch day against the new build (no pull request)'
$t.Restart()
$argv = @{
    Exe = $NewExe; OldExe = $OldExe; Table = $table; Fablex = $Fablex; Agent = $Agent
    StoreDir = (Join-Path $dir 'store'); NoPr = $true; Ci = $true
}
if ($AgentModel) { $argv.AgentModel = $AgentModel }
& (Join-Path $PSScriptRoot 'patch-day.ps1') @argv
$patchCode = $LASTEXITCODE
$patchSeconds = [math]::Round($t.Elapsed.TotalSeconds, 1)
$run = Get-ChildItem (Join-Path $RepoRoot 'local\patchday') -Directory | Sort-Object Name | Select-Object -Last 1
$report = Get-Content -LiteralPath (Join-Path $run.FullName 'patch-report.json') -Raw | ConvertFrom-Json
$md = Get-Content -LiteralPath (Join-Path $run.FullName 'patch-report.md') -Raw
$accepted = 0
$acceptFile = Join-Path $run.FullName 'accept.txt'
if (Test-Path -LiteralPath $acceptFile) {
    $accepted = @(Get-Content -LiteralPath $acceptFile | Where-Object { $_.Trim() -and -not $_.Trim().StartsWith('#') }).Count
}
$notes = ''
$notesFile = Join-Path $run.FullName 'pr-body.md'
if (Test-Path -LiteralPath $notesFile) {
    $body = Get-Content -LiteralPath $notesFile -Raw
    $i = $body.IndexOf('### Agent triage')
    if ($i -ge 0) { $notes = $body.Substring($i, $body.IndexOf('### Before merging') - $i) }
}

$counts = ($report.counts.PSObject.Properties | ForEach-Object { "$($_.Value) $($_.Name -replace '_', ' ')" }) -join ', '

$summary = @"
# Patch-day drill: $label

- Builds: $(if ($oldVer) { $oldVer } else { 'old' }) -> $(if ($newVer) { $newVer } else { 'new' })
- Total time: $([math]::Round($clock.Elapsed.TotalMinutes, 1)) min (matcher $matcherSeconds s, patch day $patchSeconds s)

## Matcher (fablex addrlib drill)

Functions sampled: $($drill.sampled), true new location known: $($drill.with_truth), moved: $($drill.moved).

| Evidence | High confidence | ... right | Best candidate right | Right one listed | Nothing found |
| :-- | --: | --: | --: | --: | --: |
| all | $($drill.full.high) | $($drill.full.high_correct) | $($drill.full.top1_correct) | $($drill.full.in_candidates) | $($drill.full.no_candidate) |
| bytes only | $($drill.bytes_only.high) | $($drill.bytes_only.high_correct) | $($drill.bytes_only.top1_correct) | $($drill.bytes_only.in_candidates) | $($drill.bytes_only.no_candidate) |

### Functions without a unique string

$groupText

Verdict: $(if ($drill.passed) { 'PASS (every high-confidence answer was right)' } else { 'FAIL (a high-confidence answer was wrong: this must be fixed before Fable)' })

## Patch day on the rehearsal table

$counts. Needs review after the agent: $($report.needs_attention). Agent accepted: $accepted. Exit code $patchCode.

$notes
<details><summary>Patch report</summary>

$md
</details>
"@
Write-Utf8 (Join-Path $dir 'drill-summary.md') $summary
Write-Step 'Done'
Write-Host "Summary (safe to paste): $(Join-Path $dir 'drill-summary.md')"
Write-Host 'The rehearsal table and the agent transcript stay on this PC.'
if (-not $drill.passed) { exit 1 }
exit 0
