<#
.SYNOPSIS
  Patch day: update the FableExt ID table for a new game build, from detection to a
  pull request, with an AI agent triaging what the tools could not settle.

.DESCRIPTION
  Run on the maintainer's PC (or the self-hosted runner) after Steam updates the game.
  Double-click Run-PatchDay.cmd, or run this from a clone of the repository. Steps:

    1. find     Finds the install, the game EXE, its Steam build and SHA-256. Stops
                early (nothing to do) if the table already lists this build.
    2. baseline Finds the local copy of the previous build's EXE that this script
                saved last time (in -StoreDir, never in the repository).
    3. build    Builds fablex (cargo build --release) unless -Fablex is given.
    4. patch    fablex addrlib patch: regenerates every ID, checks each result,
                repairs broken IDs by comparing the two builds, and applies the
                repairs it is sure about. Writes patch-report.json / .md.
       cross    When Sledgehammer's sledgehammer-discover tool is found (-Discover),
                matches every function of the two builds and carries every registry
                (match-builds --carry-registries) as a second opinion. Report only:
                it never changes the table. Its counts go into the pull request.
    5. agent    When IDs still need review and an agent is available, runs it
                headless with scripts/patchday/AGENT.md. It may only write
                accept.txt and agent-notes.md in the run folder.
    6. apply    Restores the table and re-runs the patch with the agent's accepts, so
                the result is reproducible from the report and accept.txt alone.
    7. store    Saves this build's EXE in -StoreDir as the baseline for next time.
    8. pr       Commits only data/addrlib/fablex-ids.json on addrlib/steam-build-<id>,
                pushes, and opens a pull request (a draft while IDs still need
                review). The maintainer runs the in-game self-test, reviews, merges.
                After the merge, the "Address library publish" workflow releases the
                table for players.

  Nothing here uploads game files. The run folder (local\patchday\<run>, git-ignored)
  holds reports that are SAFE TO PASTE (IDs, RVAs, scores, counts, signatures) and the
  agent's transcript, which is local only.

.PARAMETER Game
  Game profile in scripts\selftest\games: fable (default) or cyberpunk (rehearsal).
.PARAMETER Exe
  Game EXE path. Skips Steam discovery (CI, rehearsals with downloaded depots).
.PARAMETER OldExe
  Previous build's EXE, overriding the stored baseline (rehearsals).
.PARAMETER SteamBuildId
  Steam build ID, overriding the app manifest.
.PARAMETER Table
  ID table to update. Default: data\addrlib\fablex-ids.json in this repository.
.PARAMETER StoreDir
  Where baseline EXEs are kept. Default: %LOCALAPPDATA%\FableExt\patchday.
.PARAMETER Agent
  auto (default: claude when the claude CLI is on PATH), claude, or none.
.PARAMETER AgentModel
  Model for the agent (claude --model), e.g. opus. Default: the CLI's own default.
.PARAMETER Discover
  Path to sledgehammer-discover(.exe) for the cross-check. Default: the
  SLEDGEHAMMER_DISCOVER variable, then tools\ in the Sledgehammer self-test bundle
  (SLEDGEHAMMER_SELFTEST, or sledgehammer-selftest next to this repository). Pass
  'none' to skip the cross-check.
.PARAMETER NoPr
  Stop after step 7: leave the updated table in the working tree.
.PARAMETER Ci
  Non-interactive: never prompt, exit codes only. Used by the self-hosted workflow and
  the hosted dry run.
#>
[CmdletBinding()]
param(
    [ValidatePattern('^[a-z0-9-]+$')]
    [string]$Game = 'fable',
    [string]$GameDir = '',
    [string]$ExeRel = '',
    [string]$Exe = '',
    [string]$OldExe = '',
    [string]$SteamBuildId = '',
    [string]$Table = '',
    [string]$StoreDir = '',
    [string]$Fablex = '',
    [ValidateSet('auto', 'claude', 'none')]
    [string]$Agent = 'auto',
    [string]$AgentModel = '',
    [int]$AgentMaxTurns = 80,
    [int]$KeepBuilds = 3,
    [string]$Discover = '',
    [switch]$NoPr,
    [switch]$Ci
)

Set-StrictMode -Version 2.0
$ErrorActionPreference = 'Stop'

$RepoRoot = (Resolve-Path (Join-Path $PSScriptRoot '..\..')).Path
$GamesDir = Join-Path $RepoRoot 'scripts\selftest\games'
$AgentBrief = Join-Path $PSScriptRoot 'AGENT.md'
$TableRel = 'data/addrlib/fablex-ids.json'
$OnWindows = [System.IO.Path]::DirectorySeparatorChar -eq '\'

# Reuse the profile and Steam helpers from selftest.ps1 without running its main part.
$errors = $null
$ast = [System.Management.Automation.Language.Parser]::ParseFile((Join-Path $RepoRoot 'scripts\selftest\selftest.ps1'), [ref]$null, [ref]$errors)
if ($errors) { throw "selftest.ps1 does not parse: $($errors[0])" }
foreach ($fn in $ast.FindAll({ param($n) $n -is [System.Management.Automation.Language.FunctionDefinitionAst] }, $false)) {
    . ([scriptblock]::Create($fn.Extent.Text))
}

function Get-FileSha256([string]$path) {
    $sha = [System.Security.Cryptography.SHA256]::Create()
    $fs = [System.IO.File]::OpenRead($path)
    try { return (($sha.ComputeHash($fs) | ForEach-Object { $_.ToString('x2') }) -join '') }
    finally { $fs.Dispose(); $sha.Dispose() }
}

function Invoke-Native([string]$exe, [string[]]$argv) {
    & $exe @argv
    return $LASTEXITCODE
}

# Paste-safety check for text an agent wrote: no long runs of hex bytes, no
# disassembly-looking lines, bounded size. Returns a reason, or '' when safe.
function Test-PasteSafe([string]$text) {
    if ($text.Length -gt 20000) { return 'longer than 20000 characters' }
    if ($text -match '(?:\b[0-9A-Fa-f]{2}\b[ ,]+){24,}') { return 'contains a long run of hex bytes' }
    if ($text -match '(?im)^\s*(?:[0-9A-F]{8,16}\s+)?(?:mov|lea|call|jmp|push|pop|sub|add|cmp|test|xor)\s+[a-z0-9\[]') { return 'contains disassembly' }
    return ''
}

if (-not $Table) { $Table = Join-Path $RepoRoot $TableRel }
$Table = (Resolve-Path -LiteralPath $Table).Path
$tableIsRepo = ((Join-Path $RepoRoot $TableRel) -replace '\\', '/') -eq ($Table -replace '\\', '/')
if (-not $StoreDir) {
    $base = if ($env:LOCALAPPDATA) { $env:LOCALAPPDATA } else { Join-Path $HOME '.local/share' }
    $StoreDir = Join-Path $base 'FableExt\patchday'
}
$stamp = Get-Date -Format 'yyyyMMdd-HHmmss'
$runDir = Join-Path $RepoRoot "local\patchday\$stamp"
New-Item -ItemType Directory -Force -Path $runDir | Out-Null
$runDir = (Resolve-Path $runDir).Path
Write-Host "Run folder: $runDir"

# 1. Find the game ---------------------------------------------------------------------
Write-Step '1. Find the new build'
if ($Exe) {
    $exePath = (Resolve-Path -LiteralPath $Exe).Path
} else {
    $prof = Import-GameProfile $Game
    if (-not $GameDir) {
        $found = Find-SteamGame (Get-SteamRoot) $prof.SteamAppId
        if (-not $found) { throw "Could not find $($prof.Name) in Steam (app $($prof.SteamAppId)). Run again with -GameDir or -Exe." }
        $GameDir = $found.Dir
        if (-not $SteamBuildId) { $SteamBuildId = [string]$found.BuildId }
    }
    $want = if ($ExeRel) { $ExeRel } else { $prof.ExeRel }
    $exePath = Join-Path $GameDir (Resolve-GameExe $prof $GameDir $want).Rel
}
$newSha = Get-FileSha256 $exePath
$exeVersion = ''
if ($OnWindows) { $exeVersion = [string](Get-Item -LiteralPath $exePath).VersionInfo.FileVersion }
Write-Ok "build $(if ($SteamBuildId) { $SteamBuildId } else { 'unknown' }), version $(if ($exeVersion) { $exeVersion } else { 'unknown' }), sha $($newSha.Substring(0, 12))"

$tableJson = Get-Content -LiteralPath $Table -Raw | ConvertFrom-Json
$builds = @($tableJson.builds.PSObject.Properties)
$latest = $builds | Sort-Object { [int64](Get-Prop $_.Value 'steam_build_id' 0) } | Select-Object -Last 1
function Save-Baseline {
    # Keep this build's EXE (local only) so the next patch can be compared with it.
    $dest = Join-Path $StoreDir "builds\$newSha"
    New-Item -ItemType Directory -Force -Path $dest | Out-Null
    $target = Join-Path $dest (Split-Path $exePath -Leaf)
    if (-not (Test-Path -LiteralPath $target)) { Copy-Item -LiteralPath $exePath -Destination $target -Force }
    $all = @(Get-ChildItem -LiteralPath (Join-Path $StoreDir 'builds') -Directory | Sort-Object LastWriteTime -Descending)
    foreach ($old in ($all | Select-Object -Skip $KeepBuilds)) { Remove-Item -LiteralPath $old.FullName -Recurse -Force }
    Write-Ok "$dest (keeping the newest $KeepBuilds)"
}

if ($builds | Where-Object { $_.Name -eq $newSha }) {
    Write-Ok 'This build is already in the ID table: nothing to regenerate.'
    Save-Baseline
    exit 0
}

# 2. Baseline --------------------------------------------------------------------------
Write-Step '2. Find the previous build''s EXE'
$oldPath = ''
if ($OldExe) {
    $oldPath = (Resolve-Path -LiteralPath $OldExe).Path
} elseif ($latest) {
    $dir = Join-Path $StoreDir "builds\$($latest.Name)"
    if (Test-Path -LiteralPath $dir) {
        $f = Get-ChildItem -LiteralPath $dir -Filter '*.exe' -File | Select-Object -First 1
        if ($f) { $oldPath = $f.FullName }
    }
}
if ($oldPath) {
    Write-Ok "comparing with $oldPath"
} elseif ($latest) {
    Write-Warn2 "No local copy of the previous build ($($latest.Name.Substring(0, 12))). Repairs will be weak and nothing is applied automatically. From now on this script keeps one."
} else {
    Write-Ok 'First build in the table: no baseline needed.'
}

# 3. fablex ----------------------------------------------------------------------------
Write-Step '3. Build fablex'
if (-not $Fablex) {
    if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
        throw 'cargo (Rust) is not installed. Install it from https://rustup.rs, or pass -Fablex <path to fablex.exe> (the self-test bundle has one in its bin folder).'
    }
    Push-Location $RepoRoot
    try {
        $code = Invoke-Native 'cargo' @('build', '--release', '--locked', '-p', 'fablex-cli')
        if ($code -ne 0) { throw "cargo build failed ($code)" }
    } finally { Pop-Location }
    $Fablex = Join-Path $RepoRoot ('target\release\fablex' + $(if ($OnWindows) { '.exe' } else { '' }))
}
$Fablex = (Resolve-Path -LiteralPath $Fablex).Path
Write-Ok $Fablex

$tableBefore = Join-Path $runDir 'fablex-ids.before.json'
Copy-Item -LiteralPath $Table -Destination $tableBefore -Force

function Invoke-Patch([string[]]$accepts, [string]$tag) {
    Copy-Item -LiteralPath $tableBefore -Destination $Table -Force
    $argv = @('addrlib', 'patch', '--table', $Table, '--exe', $exePath, '--apply', 'high', '--write',
        '--report-json', (Join-Path $runDir "patch-report$tag.json"),
        '--report-md', (Join-Path $runDir "patch-report$tag.md"))
    if ($oldPath) { $argv += @('--old-exe', $oldPath) }
    if ($SteamBuildId) { $argv += @('--steam-build-id', $SteamBuildId) }
    if ($exeVersion) { $argv += @('--exe-version', $exeVersion) }
    foreach ($a in $accepts) { $argv += @('--accept', $a) }
    $out = & $Fablex @argv
    $code = $LASTEXITCODE
    if ($code -ne 0 -and $code -ne 2) { throw "fablex addrlib patch failed ($code): $($out -join "`n")" }
    return (Get-Content -LiteralPath (Join-Path $runDir "patch-report$tag.json") -Raw | ConvertFrom-Json)
}

# 4. Patch -----------------------------------------------------------------------------
Write-Step '4. Regenerate, check and repair'
$report = Invoke-Patch @() ''
$counts = ($report.counts.PSObject.Properties | ForEach-Object { "$($_.Value) $($_.Name -replace '_', ' ')" }) -join ', '
Write-Ok $counts
$needs = [int]$report.needs_attention

# 4b. Cross-check ----------------------------------------------------------------------
# Sledgehammer's whole-binary matcher and registry carry, as a second opinion beside
# fablex's own repairs. Report only: nothing here changes the table, and the pull
# request still waits for the maintainer.
function Find-DiscoverTool {
    if ($Discover -eq 'none') { return '' }
    if ($Discover) { return (Resolve-Path -LiteralPath $Discover).Path }
    $name = 'sledgehammer-discover' + $(if ($OnWindows) { '.exe' } else { '' })
    $candidates = @()
    if ($env:SLEDGEHAMMER_DISCOVER) { $candidates += $env:SLEDGEHAMMER_DISCOVER }
    if ($env:SLEDGEHAMMER_SELFTEST) { $candidates += (Join-Path $env:SLEDGEHAMMER_SELFTEST "tools\$name") }
    $candidates += (Join-Path (Split-Path $RepoRoot -Parent) "sledgehammer-selftest\tools\$name")
    foreach ($c in $candidates) { if (Test-Path -LiteralPath $c -PathType Leaf) { return (Resolve-Path -LiteralPath $c).Path } }
    return ''
}

# Turns the two reports into Markdown that holds counts only (safe to paste).
function Format-CrossCheck($match, $carry) {
    $c = $match.counts
    $lines = @('### Cross-check (Sledgehammer match-builds, report only)',
        "- Functions matched: $($c.matched_total) of $($c.old_functions) ($('{0:N2}' -f ($c.match_rate_bps / 100))%): $($c.matched_rtti_slot) by RTTI slot, $($c.matched_registry) by registry, $($c.matched_strings) by strings, $($c.matched_fingerprint) by fingerprint, $($c.matched_callgraph_wave) by call graph; $($c.ambiguous) ambiguous, $($c.unmatched) unmatched.")
    if ($carry) {
        $k = $carry.counts
        $lines += "- Registries carried: $($k.carried) of $($k.registries) ($($k.keys_survive) keep their keys, $($k.keys_rotate) rotate them). Pairs: $($k.pairs_by_key) by key ($($k.pairs_two_witnesses) also seen by the matcher), $($k.pairs_by_function) by handler; $($k.conflicts) held back as conflicts, $($k.unresolved) unresolved."
        if ([int]$k.conflicts -gt 0) { $lines += '- Key and matcher disagree on some entries: look at registry-carry.json in the run folder before trusting a repair near a registry.' }
    } else {
        $lines += '- Registry carry: not available from this sledgehammer-discover (it needs a build with --carry-registries).'
    }
    $lines += '- Call-graph matches are about 4% wrong on the test fixture; exact matches have had none. These counts inform the review; they change nothing in the table.'
    return ($lines -join "`n")
}

$crossCheck = ''
$discoverTool = Find-DiscoverTool
if ($discoverTool -and $oldPath) {
    Write-Step '4b. Cross-check with Sledgehammer''s matcher (report only)'
    $matchJson = Join-Path $runDir 'match-report.json'
    $carryJson = Join-Path $runDir 'registry-carry.json'
    $argv = @('match-builds', '--old-exe', $oldPath, '--new-exe', $exePath, '--out-report', $matchJson)
    $help = (& $discoverTool --help 2>&1) -join "`n"
    $canCarry = $help -match '--carry-registries'
    if ($canCarry) { $argv += @('--carry-registries', $carryJson) }
    $out = & $discoverTool @argv 2>&1
    if ($LASTEXITCODE -ne 0 -or -not (Test-Path -LiteralPath $matchJson)) {
        Write-Warn2 "sledgehammer-discover match-builds failed ($LASTEXITCODE); no cross-check. $(($out | Select-Object -Last 3) -join ' ')"
    } else {
        $match = Get-Content -LiteralPath $matchJson -Raw | ConvertFrom-Json
        $carry = if ($canCarry -and (Test-Path -LiteralPath $carryJson)) { Get-Content -LiteralPath $carryJson -Raw | ConvertFrom-Json } else { $null }
        $crossCheck = Format-CrossCheck $match $carry
        Write-Ok "matched $($match.counts.matched_total)/$($match.counts.old_functions)$(if ($carry) { ", registries carried $($carry.counts.carried)/$($carry.counts.registries)" })"
    }
} elseif ($discoverTool) {
    Write-Ok 'Cross-check skipped: no previous build to compare with.'
} elseif ($Discover -ne 'none') {
    Write-Ok 'Cross-check skipped: sledgehammer-discover not found (pass -Discover, or unpack the Sledgehammer self-test bundle next to this repository).'
}

# 5. Agent -----------------------------------------------------------------------------
$accepts = @()
$notesPath = Join-Path $runDir 'agent-notes.md'
$agentNotes = ''
if ($needs -gt 0) {
    Write-Step "5. Agent triage ($needs ID(s) need review)"
    $useAgent = $Agent
    if ($useAgent -eq 'auto') {
        $useAgent = if (Get-Command claude -ErrorAction SilentlyContinue) { 'claude' } else { 'none' }
    }
    if ($useAgent -eq 'claude') {
        $fx = $Fablex -replace '\\', '/'
        $task = @"
Patch-day triage for the FableExt ID table. Follow the brief you were given exactly.
Run folder: $runDir
Report: $runDir/patch-report.json
ID table (read only; the script restores it): $Table
fablex command: $Fablex
New build EXE: $exePath
Old build EXE: $(if ($oldPath) { $oldPath } else { '(none available)' })
Write accept.txt and agent-notes.md in the run folder, then stop.
"@
        $argv = @('-p', $task, '--append-system-prompt-file', $AgentBrief,
            '--tools', 'Bash,Read,Write,Glob,Grep',
            '--allowedTools', "Bash($fx addrlib find *)", "Bash($fx addrlib patch *)", 'Read', 'Glob', 'Grep',
            "Write($($runDir -replace '\\', '/')/accept.txt)", "Write($($runDir -replace '\\', '/')/agent-notes.md)",
            '--disallowedTools', 'Bash(* --write*)', 'WebFetch', 'WebSearch',
            '--add-dir', $runDir,
            '--max-turns', [string]$AgentMaxTurns,
            '--output-format', 'text')
        if ($AgentModel) { $argv += @('--model', $AgentModel) }
        $transcript = Join-Path $runDir 'agent-transcript.local.txt'
        Push-Location $RepoRoot
        try {
            & claude @argv 2>&1 | Tee-Object -FilePath $transcript | Out-Host
            $agentCode = $LASTEXITCODE
        } finally { Pop-Location }
        # Whatever the agent did, the table goes back to the script's version.
        Copy-Item -LiteralPath $tableBefore -Destination $Table -Force
        if ($agentCode -ne 0) { Write-Warn2 "The agent exited with $agentCode; using whatever it wrote." }
    } else {
        Write-Warn2 'No agent (install the claude CLI or pass -Agent claude). The pull request will list the IDs for review.'
    }
    $acceptFile = Join-Path $runDir 'accept.txt'
    if (Test-Path -LiteralPath $acceptFile) {
        foreach ($line in (Get-Content -LiteralPath $acceptFile)) {
            $t = $line.Trim()
            if (-not $t -or $t.StartsWith('#')) { continue }
            if ($t -notmatch '^[a-z][a-z0-9_]*(\.[a-z0-9_]+)+=(#\d+|0x[0-9A-Fa-f]+)$') { throw "accept.txt: bad line '$line'" }
            $accepts += $t
        }
        Write-Ok "agent accepted $($accepts.Count): $($accepts -join ', ')"
    }
    if (Test-Path -LiteralPath $notesPath) {
        $agentNotes = Get-Content -LiteralPath $notesPath -Raw
        $why = Test-PasteSafe $agentNotes
        if ($why) {
            Write-Warn2 "agent-notes.md is not safe to paste ($why): it stays local and is left out of the pull request."
            $agentNotes = "_The agent's notes were withheld from this pull request: $why._"
        }
    }

    # 6. Apply -------------------------------------------------------------------------
    if ($accepts.Count -gt 0) {
        Write-Step '6. Apply the accepted candidates'
        $report = Invoke-Patch $accepts ''
        $needs = [int]$report.needs_attention
        Write-Ok "$needs ID(s) still need review"
    }
}
$mdPath = Join-Path $runDir 'patch-report.md'

# 7. Store baseline ----------------------------------------------------------------------
Write-Step '7. Keep this build as the next baseline (local only)'
Save-Baseline

$buildLabel = if ($SteamBuildId) { $SteamBuildId } else { $newSha.Substring(0, 12) }
$body = @"
$(Get-Content -LiteralPath $mdPath -Raw)

$agentNotes

$crossCheck

### Before merging
- [ ] Review the signatures in the diff (patterns and strings only, no other game content).
- [ ] Run the in-game self-test from this pull request's bundle on this build and post its report (the "In-game test" check).
- [ ] Run the gameplay tests with this table (``Run-GameplayTests-Fable.cmd -ThrowawaySave -IdTable <table>``).
- [ ] Every ID listed as needing review is fixed, or accepted as broken for now.

Generated by ``scripts/patchday/patch-day.ps1``. After merge, the "Address library publish" workflow releases the table.
"@
Write-Utf8 (Join-Path $runDir 'pr-body.md') $body

if ($NoPr -or -not $tableIsRepo) {
    Write-Step 'Done (no pull request)'
    Write-Host "Report: $mdPath"
    Write-Host "PR body: $(Join-Path $runDir 'pr-body.md')"
    exit $(if ($needs -gt 0) { 2 } else { 0 })
}

# 8. Pull request ----------------------------------------------------------------------
Write-Step '8. Commit, push and open the pull request'
Push-Location $RepoRoot
try {
    $changed = @(git status --porcelain | ForEach-Object { $_.Substring(3) } | Where-Object { $_ -and $_ -notlike 'local/*' -and $_ -notlike 'target/*' })
    $unexpected = @($changed | Where-Object { $_ -ne $TableRel })
    if ($unexpected.Count -gt 0) { throw "Unexpected changes besides the ID table: $($unexpected -join ', '). Commit or stash them first." }
    if ((Get-Item -LiteralPath $Table).Length -gt 4MB) { throw 'ID table is suspiciously large' }
    $branch = "addrlib/steam-build-$buildLabel"
    $baseBranch = 'main'
    git switch -C $branch | Out-Null
    git add -- $TableRel
    git commit -m "data(addrlib): IDs for Steam build $buildLabel" | Out-Null
    if ($LASTEXITCODE -ne 0) { throw 'git commit failed' }
    # The branch belongs to this script; a re-run replaces it.
    git push --force origin "HEAD:refs/heads/$branch"
    if ($LASTEXITCODE -ne 0) { throw "push to $branch failed" }

    $remote = git remote get-url origin
    if ($remote -notmatch 'github\.com[:/]([^/]+)/([^/.]+)') { throw "origin is not a GitHub remote: $remote" }
    $repo = "$($Matches[1])/$($Matches[2])"
    $title = "Address library: Steam build $buildLabel"
    if ($needs -gt 0) { $title += " ($needs ID(s) need review)" }
    $bodyFile = Join-Path $runDir 'pr-body.md'
    $open = gh api "repos/$repo/pulls?state=open&head=$($Matches[1]):$branch" --jq '.[0].number'
    if ($open) {
        gh api -X PATCH "repos/$repo/pulls/$open" -f title="$title" -F body=@"$bodyFile" | Out-Null
        Write-Ok "updated pull request #$open"
    } else {
        $draft = if ($needs -gt 0) { 'true' } else { 'false' }
        $num = gh api "repos/$repo/pulls" -f title="$title" -f head="$branch" -f base="$baseBranch" -F draft=$draft -F body=@"$bodyFile" --jq '.number'
        if ($LASTEXITCODE -ne 0) { throw 'could not open the pull request' }
        Write-Ok "opened https://github.com/$repo/pull/$num$(if ($needs -gt 0) { ' (draft)' })"
    }
    git switch - | Out-Null
} finally { Pop-Location }
exit $(if ($needs -gt 0) { 2 } else { 0 })
