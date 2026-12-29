<#
.SYNOPSIS
  Release-day recon: everything FableExt needs to learn about a new game build, in one
  run, with a timer on every step.

.DESCRIPTION
  Double-click Run-Recon-Fable.cmd on release day (or Run-ReconDrill.cmd to rehearse
  on Cyberpunk 2077). Steps, in order:

    1. find   Finds the install through Steam, the game EXE, its Steam build ID, file
              version and SHA-256.
    2. pe     Reads the EXE's import table (fablex recon): which proxy DLL loads, and
              whether DirectStorage, Streamline and Steam are linked.
    3. assets Surveys the install (fablex recon --assets): archives, compression and
              encryption, .modelbin meshes (a parsed sample), middleware DLLs,
              anti-cheat files.
    4. tools  Proves the ID discovery tools on this EXE (fablex addrlib find
              --self-check) and writes one sample ID into a scratch table,
              then regenerates that table, so the whole ID pipeline has run once.
    5. ids    Searches the EXE for the lifecycle functions FableExt hooks
              (game.world_loaded, game.save_game, game.load_game) with the search
              terms in the game profile, and lists candidates for a person to pick.
    6. test   Runs the in-game self-test (selftest.ps1) unless -SkipSelfTest.

  Nothing runs the game except step 6. Nothing is uploaded. Output goes to
  local\recon\<run>\:
    A step is "ok", "failed", "skipped", or "check": it ran, but look at its result.
    recon-summary.md   SAFE TO PASTE into an issue or pull request: build ID, short
                       hash, timings, counts and findings. No strings or bytes from the
                       game and no absolute paths. It does name files in the
                       install folder: the EXE, middleware DLLs, archives.
    candidates.md      LOCAL ONLY: the game's own strings and RVAs for the lifecycle
                       candidates. Use it to pick IDs; do not post it.
    fablex-ids.sample.json, fablex-ids.candidates.json, pe.json, assets.json, assets.md, selfcheck.json
                       Working files. The sample is for the drill only. The candidate
                       table starts empty and is reserved for reviewed IDs.

.PARAMETER Game
  Game profile in the games folder: fable (default), cyberpunk (the drill), rdr2 or fh6.

.PARAMETER GameDir
  Install folder. Found from Steam when omitted.

.PARAMETER ExeRel
  Game EXE inside GameDir, overriding the profile (day one, while ExeRel is TODO).

.PARAMETER Drill
  Rehearsal mode: labels the summary as a drill and compares the total time with the
  target in the runbook.

.PARAMETER SkipSelfTest
  Stop after step 5 (no game launch).

.PARAMETER NoClipboard
  Skip copying the final recon summary to the clipboard.

.PARAMETER Fablex
  Path to fablex.exe. Default: bin\fablex.exe next to this script (the self-test bundle).
#>
[CmdletBinding()]
param(
    [ValidatePattern('^[a-z0-9-]+$')]
    [string]$Game = 'fable',
    [string]$GameDir = '',
    [string]$ExeRel = '',
    [switch]$Drill,
    [switch]$SkipSelfTest,
    [switch]$NoOpen,
    [string]$Fablex = '',
    [int]$Samples = 20,
    [switch]$NoClipboard
)

Set-StrictMode -Version 2.0
$ErrorActionPreference = 'Stop'

$BundleDir = $PSScriptRoot
$GamesDir = Join-Path $PSScriptRoot 'games'
# Drill target: the whole recon, self-test included, should fit in this many minutes.
$TargetMinutes = 45
# A main EXE with fewer functions than this only starts a game. The code is then in a DLL.
$StarterFunctions = 5000

# Reuse the profile and Steam helpers from selftest.ps1 without running its main part.
$errors = $null
$ast = [System.Management.Automation.Language.Parser]::ParseFile((Join-Path $PSScriptRoot 'selftest.ps1'), [ref]$null, [ref]$errors)
if ($errors) { throw "selftest.ps1 does not parse: $($errors[0])" }
foreach ($fn in $ast.FindAll({ param($n) $n -is [System.Management.Automation.Language.FunctionDefinitionAst] }, $false)) {
    . ([scriptblock]::Create($fn.Extent.Text))
}

if (-not $Fablex) { $Fablex = Join-Path $BundleDir 'bin\fablex.exe' }
if (-not (Test-Path -LiteralPath $Fablex)) {
    Stop-WithMessage "fablex.exe not found at $Fablex. Extract the whole self-test bundle and run this from inside it."
}

$Steps = New-Object System.Collections.ArrayList
$Findings = New-Object System.Collections.ArrayList
$NextSteps = New-Object System.Collections.ArrayList
$Clock = [System.Diagnostics.Stopwatch]::StartNew()

function Invoke-Step([string]$id, [string]$title, [scriptblock]$body) {
    Write-Step "$id. $title"
    $sw = [System.Diagnostics.Stopwatch]::StartNew()
    $status = 'ok'
    $note = ''
    try {
        $r = & $body
        if ($r -is [hashtable]) {
            if ($r.ContainsKey('Status')) { $status = $r.Status }
            if ($r.ContainsKey('Note')) { $note = $r.Note }
        }
    } catch {
        $status = 'failed'
        $note = ($_.Exception.Message -split "`n")[0]
        Write-Bad $note
    }
    $sw.Stop()
    [void]$Steps.Add([pscustomobject]@{ Id = $id; Title = $title; Seconds = [math]::Round($sw.Elapsed.TotalSeconds, 1); Status = $status; Note = $note })
    Write-Host ("    {0} in {1:N1} s" -f $status, $sw.Elapsed.TotalSeconds)
}

function Invoke-Fablex([string[]]$argv, [switch]$AllowNonZero) {
    # Windows PowerShell 5.1 turns a redirected note (stderr) into an error under 'Stop'.
    $ErrorActionPreference = 'Continue'
    $out = & $Fablex @argv 2>$null
    $code = $LASTEXITCODE
    if ($code -ne 0 -and -not $AllowNonZero) { throw "fablex $($argv[0]) $($argv[1]) exited with $code" }
    return @{ Text = ($out -join "`n"); Code = $code }
}

function ConvertFrom-JsonArray([string]$text) {
    # Windows PowerShell 5.1 emits a JSON array as ONE object down the pipeline; unroll it.
    $parsed = ConvertFrom-Json -InputObject $text
    $out = New-Object System.Collections.ArrayList
    foreach ($x in $parsed) { [void]$out.Add($x) }
    return , $out
}

function Get-FileSha256([string]$path) {
    $sha = [System.Security.Cryptography.SHA256]::Create()
    $fs = [System.IO.File]::OpenRead($path)
    try { return (($sha.ComputeHash($fs) | ForEach-Object { $_.ToString('x2') }) -join '') }
    finally { $fs.Dispose(); $sha.Dispose() }
}

$prof = Import-GameProfile $Game
$recon = if ($prof.ContainsKey('Recon')) { $prof.Recon } else { @{} }
$stamp = Get-Date -Format 'yyyyMMdd-HHmmss'
$runDir = Join-Path $BundleDir "local\recon\$stamp"
New-Item -ItemType Directory -Path $runDir | Out-Null
$exePath = ''
$CodeElsewhere = $false
$CodeClosed = $false
$facts = [ordered]@{ Game = $prof.Name; SteamBuild = ''; ExeVersion = ''; ExeHashShort = ''; ExeRel = '' }

# 1. Find the game -------------------------------------------------------------------
Invoke-Step 'find' "Find $($prof.Name), its EXE and build" {
    $build = ''
    if (-not $script:GameDir) {
        $found = Find-SteamGame (Get-SteamRoot) $prof.SteamAppId
        if (-not $found) { throw "Could not find $($prof.Name) in Steam (app $($prof.SteamAppId)). Run again with -GameDir." }
        $script:GameDir = $found.Dir
        $build = $found.BuildId
    } else {
        # A Steam library layout still has the manifest two folders up.
        $acf = Join-Path (Split-Path (Split-Path $script:GameDir -Parent) -Parent) "appmanifest_$($prof.SteamAppId).acf"
        if (Test-Path -LiteralPath $acf) { $build = (Get-VdfValues (Get-Content -LiteralPath $acf -Raw) 'buildid') | Select-Object -First 1 }
    }
    $want = if ($ExeRel) { $ExeRel } else { $prof.ExeRel }
    $exe = Resolve-GameExe $prof $script:GameDir $want
    $script:exePath = Join-Path $script:GameDir $exe.Rel
    $facts.ExeRel = $exe.Rel
    $facts.SteamBuild = [string]$build
    $facts.ExeVersion = [string](Get-Item -LiteralPath $script:exePath).VersionInfo.FileVersion
    $facts.ExeHashShort = (Get-FileSha256 $script:exePath).Substring(0, 12)
    Write-Ok "$($exe.Rel) ($($exe.How)), Steam build $(if ($build) { $build } else { 'unknown' }), version $($facts.ExeVersion)"
    if ($exe.How -ne 'profile') { [void]$NextSteps.Add("Write ExeRel = '$($exe.Rel)' into games\$Game.psd1 (it was $($exe.How)).") }
    if (-not $build) { [void]$NextSteps.Add('Steam build ID not found: check the appmanifest for the regeneration runner.') }
    @{ Note = "EXE $($exe.Rel)" }
}
if (-not $exePath) {
    Write-Bad 'Cannot continue without the game EXE.'
    exit 1
}

# 2. PE imports ----------------------------------------------------------------------
Invoke-Step 'pe' 'Read the EXE import table' {
    $r = Invoke-Fablex @('recon', $exePath, '--json')
    Set-Content -LiteralPath (Join-Path $runDir 'pe.json') -Value $r.Text -Encoding utf8
    $j = $r.Text | ConvertFrom-Json
    $dlls = @(@(Get-Prop $j 'pe_imports' @()) | ForEach-Object { ([string](Get-Prop $_ 'dll' '')).ToLower() })
    $proxy = if ($dlls -contains 'version.dll') { 'version.dll' } elseif ($dlls -contains 'winhttp.dll') { 'winhttp.dll (fallback proxy)' } else { 'none imported directly' }
    [void]$Findings.Add("Proxy: $proxy.")
    if ($proxy -notlike 'version.dll') { [void]$NextSteps.Add('version.dll is not imported: follow Decision Tree A in the Day-1 Recon Triage Playbook.') }
    foreach ($d in @('dstorage.dll', 'sl.interposer.dll', 'steam_api64.dll')) {
        if ($dlls -contains $d) { [void]$Findings.Add("Imports $d.") }
    }
    @{ Note = "proxy $proxy, $($dlls.Count) DLLs imported" }
}

# 3. Install survey ------------------------------------------------------------------
Invoke-Step 'assets' 'Survey archives, meshes and middleware' {
    $md = Join-Path $runDir 'assets.md'
    $r = Invoke-Fablex @('recon', $GameDir, '--assets', '--json', '--report-md', $md)
    Set-Content -LiteralPath (Join-Path $runDir 'assets.json') -Value $r.Text -Encoding utf8
    $j = $r.Text | ConvertFrom-Json
    foreach ($f in @(Get-Prop $j 'findings' @())) { [void]$Findings.Add([string]$f) }
    $mb = Get-Prop $j 'modelbin'
    @{ Note = "$(Get-Prop $j 'files' 0) files, $(@(Get-Prop $j 'archives' @()).Count) archives, modelbin parsed $(Get-Prop $mb 'parsed' 0)/$(Get-Prop $mb 'sampled' 0)" }
}

# 4. Discovery tools on this EXE -----------------------------------------------------
$sampleTable = Join-Path $runDir 'fablex-ids.sample.json'
# Keep the pipeline probe out of the first-build table, even if the probe fails.
$candidateTable = Join-Path $runDir 'fablex-ids.candidates.json'
Set-Content -LiteralPath $candidateTable -Encoding ascii -Value '{"format":1,"game":"fable","table_version":1,"ids":{},"builds":{}}'
Invoke-Step 'tools' 'Prove the ID tools on this EXE' {
    $r = Invoke-Fablex @('addrlib', 'find', '--exe', $exePath, '--self-check', "$Samples", '--json') -AllowNonZero
    Set-Content -LiteralPath (Join-Path $runDir 'selfcheck.json') -Value $r.Text -Encoding utf8
    $j = $r.Text | ConvertFrom-Json
    $sampled = [int](Get-Prop $j 'sampled' 0)
    $note = "functions $(Get-Prop $j 'runtime_functions' 0), anchors $(Get-Prop $j 'candidates' 0), string_ref $(Get-Prop $j 'string_ref_ok' 0)/$sampled, pattern $(Get-Prop $j 'pattern_ok' 0)/$sampled"
    $miss = $sampled - [int](Get-Prop $j 'pattern_ok' 0)
    if ($sampled -gt 0 -and $miss -gt 0) { $note += " ($miss without a unique pattern: their bytes repeat elsewhere in the EXE; string_ref still finds them)" }
    $functions = [int](Get-Prop $j 'runtime_functions' 0)
    if ($functions -eq 0) { [void]$Findings.Add('The EXE has no exception directory: function starts must be found by hand (packed or protected EXE?).') }
    $script:CodeClosed = [bool](Get-Prop $j 'code_unreadable' $false)
    if ($CodeClosed) {
        [void]$Findings.Add('The code of the main EXE is packed or encrypted on disk. The file cannot say what a function does, so candidates are missing or meaningless. Leave the protection alone and work from data files, saves and the running game.')
        Write-Bad 'The code of the main EXE cannot be read on disk.'
    }
    $script:CodeElsewhere = $functions -gt 0 -and $functions -lt $StarterFunctions
    if ($CodeElsewhere) {
        [void]$Findings.Add("The main EXE has only $functions functions, so the game's code is probably in a DLL. The ID steps below looked at the wrong file.")
        [void]$NextSteps.Add('Find the DLL with the game''s code (sledgehammer-discover first-look), and give it as --exe to fablex addrlib find, scan and regen. They write IDs that name the DLL.')
        # File names stay on this screen: the summary is meant for pasting.
        Write-Bad 'The main EXE only starts the game. Largest DLLs outside the engine and its plugins:'
        Get-ChildItem -LiteralPath $GameDir -Filter '*.dll' -Recurse -File -ErrorAction SilentlyContinue |
            Where-Object { $_.FullName.Substring($GameDir.TrimEnd('\').Length) -notmatch '\\(Engine|ThirdParty|Plugins|Redist|Redistributables)\\' } |
            Sort-Object Length -Descending | Select-Object -First 5 |
            ForEach-Object { Write-Host ("      {0,7:N1} MB  {1}" -f ($_.Length / 1MB), $_.FullName.Substring($GameDir.TrimEnd('\').Length + 1)) }
    }

    # One sample ID through emit + regen, so the full ID pipeline has run on this build.
    # 'e' matches most strings; an empty argument is dropped by Windows PowerShell 5.1.
    $g = Invoke-Fablex @('addrlib', 'find', '--exe', $exePath, '--grep', 'e', '--limit', '3000', '--json')
    $pick = (ConvertFrom-JsonArray $g.Text) | Where-Object { $_.unique -and @($_.refs).Count -eq 1 -and (Get-Prop $_.refs[0] 'function') -and $_.text.Length -ge 12 -and $_.text -notmatch '["\\]' } | Select-Object -First 1
    if (-not $pick) { return @{ Status = 'failed'; Note = "$note; no sample string for the pipeline run" } }
    $e = Invoke-Fablex @('addrlib', 'find', '--exe', $exePath, '--string', $pick.text, '--emit-id', 'recon.sample_function', '--description', 'Recon pipeline check (not a real ID)', '--into', $sampleTable) -AllowNonZero
    if ($e.Code -ne 0) { return @{ Status = 'failed'; Note = "$note; emitting the sample ID failed" } }
    $buildArg = if ($facts.SteamBuild) { $facts.SteamBuild } else { '0' }
    # Windows PowerShell 5.1 drops an empty argument, so never pass ''.
    $verArg = if ($facts.ExeVersion) { $facts.ExeVersion } else { 'unknown' }
    $g2 = Invoke-Fablex @('addrlib', 'regen', '--table', $sampleTable, '--exe', $exePath, '--steam-build-id', $buildArg, '--exe-version', $verArg, '--write', '--report-md', (Join-Path $runDir 'regen.md')) -AllowNonZero
    # Pass rule lives in fablex (SelfCheckReport::passed): every sample covered, 80%+ patterns.
    $ok = [bool](Get-Prop $j 'passed' $false) -and ($g2.Code -eq 0)
    @{ Status = $(if (-not $ok) { 'failed' } elseif ($CodeElsewhere -or $CodeClosed) { 'check' } else { 'ok' }); Note = "$note; sample ID emitted and regenerated (exit $($g2.Code))" }
}

# 5. Lifecycle candidates ------------------------------------------------------------
Invoke-Step 'ids' 'Search for the lifecycle functions' {
    $terms = if ($recon.ContainsKey('Grep')) { $recon.Grep } else { @{} }
    $lines = New-Object System.Collections.ArrayList
    [void]$lines.Add("# Lifecycle candidates ($($prof.Name), build $($facts.SteamBuild))")
    [void]$lines.Add('')
    [void]$lines.Add('LOCAL ONLY: game strings and RVAs. Pick one function per ID, then run:')
    [void]$lines.Add('')
    [void]$lines.Add('From the bundle folder, replace the placeholders. Repeat find for all three IDs. Review save success and path settings before scanning. Stop on any nonzero exit.')
    [void]$lines.Add('')
    [void]$lines.Add('    $exe = "<exe>"')
    [void]$lines.Add('    $table = ".\local\recon\' + $stamp + '\fablex-ids.candidates.json"')
    [void]$lines.Add('    .\bin\fablex.exe addrlib find --exe $exe --rva <function> --anchor "<string>" --emit-id <id> --into $table')
    [void]$lines.Add('    .\bin\fablex.exe addrlib scan --table $table --exe $exe')
    [void]$lines.Add('    .\bin\fablex.exe addrlib regen --table $table --exe $exe --steam-build-id <build> --write')
    [void]$lines.Add('    .\bin\fablex.exe addrlib validate $table --exe $exe')
    [void]$lines.Add('    .\bin\fablex.exe addrlib readiness --table $table --exe $exe')
    [void]$lines.Add('')
    [void]$lines.Add('Use only the checked candidate for the in-game self-test. Never install the sample table.')
    [void]$lines.Add('')
    $counts = @()
    $all = 0
    foreach ($id in @('game.world_loaded', 'game.save_game', 'game.load_game')) {
        [void]$lines.Add("## $id")
        [void]$lines.Add('')
        $fns = @{}
        foreach ($t in @($terms[$id])) {
            if (-not $t) { continue }
            $r = Invoke-Fablex @('addrlib', 'find', '--exe', $exePath, '--grep', $t, '--limit', '60', '--json')
            foreach ($h in (ConvertFrom-JsonArray $r.Text)) {
                foreach ($ref in @($h.refs)) {
                    $f = Get-Prop $ref 'function'
                    if (-not $f) { continue }
                    if (-not $fns.ContainsKey($f)) { $fns[$f] = New-Object System.Collections.ArrayList }
                    [void]$fns[$f].Add($h.text)
                }
            }
        }
        # Functions that reference several matching strings come first.
        foreach ($kv in ($fns.GetEnumerator() | Sort-Object { -$_.Value.Count }, Name | Select-Object -First 25)) {
            $strings = (@($kv.Value | Select-Object -Unique | Select-Object -First 4) | ForEach-Object { '"' + $_ + '"' }) -join ', '
            [void]$lines.Add("- $($kv.Name): $strings")
        }
        if ($fns.Count -eq 0) { [void]$lines.Add('- no candidates: add search terms under Recon.Grep in the game profile') }
        [void]$lines.Add('')
        $counts += "$id $($fns.Count)"
        $all += $fns.Count
    }
    Set-Content -LiteralPath (Join-Path $runDir 'candidates.md') -Value ($lines -join "`n") -Encoding utf8
    if ($all -gt 0 -and -not $CodeElsewhere -and -not $CodeClosed) {
        [void]$NextSteps.Add('Pick the lifecycle functions from candidates.md (local only), emit them into the candidate table, and confirm them in game (Release-Day Runbook, step 8).')
    }
    elseif (-not $CodeElsewhere -and -not $CodeClosed) {
        [void]$NextSteps.Add("No candidate was found: add search terms under Recon.Grep in games\$Game.psd1 and run this again.")
    }
    # Nothing found is no success, and neither is a search in the wrong file.
    @{ Status = $(if ($all -eq 0 -or $CodeElsewhere -or $CodeClosed) { 'check' } else { 'ok' }); Note = ($counts -join ', ') + ' candidate functions' }
}

# 6. Self-test -----------------------------------------------------------------------
if ($SkipSelfTest) {
    [void]$Steps.Add([pscustomobject]@{ Id = 'test'; Title = 'In-game self-test'; Seconds = 0; Status = 'skipped'; Note = '-SkipSelfTest' })
} else {
    Invoke-Step 'test' 'In-game self-test' {
        $argv = @('-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', (Join-Path $BundleDir 'selftest.ps1'), '-Game', $Game, '-GameDir', $GameDir, '-ExeRel', $facts.ExeRel, '-NoOpen')
        $ps = if ($PSVersionTable.PSEdition -eq 'Core') { 'pwsh' } else { 'powershell.exe' }
        & $ps @argv
        $code = $LASTEXITCODE
        $latest = Get-ChildItem -LiteralPath (Join-Path $BundleDir 'local\selftest') -Directory -ErrorAction SilentlyContinue | Sort-Object Name | Select-Object -Last 1
        $verdict = 'no report'
        if ($latest -and (Test-Path -LiteralPath (Join-Path $latest.FullName 'summary.txt'))) {
            $verdict = (Get-Content -LiteralPath (Join-Path $latest.FullName 'summary.txt') -TotalCount 3) -join ' '
        }
        @{ Status = $(if ($code -eq 0) { 'ok' } else { 'failed' }); Note = $verdict }
    }
}

# Summary ----------------------------------------------------------------------------
$Clock.Stop()
$total = [math]::Round($Clock.Elapsed.TotalMinutes, 1)
$md = New-Object System.Collections.ArrayList
$kind = if ($Drill) { 'Recon drill' } else { 'Release-day recon' }
[void]$md.Add("## $kind`: $($facts.Game)")
[void]$md.Add('')
[void]$md.Add("Steam build ``$($facts.SteamBuild)``, EXE version ``$($facts.ExeVersion)``, SHA-256 ``$($facts.ExeHashShort)...``, EXE ``$($facts.ExeRel)``.")
[void]$md.Add('')
[void]$md.Add('| Step | Status | Time | Result |')
[void]$md.Add('| :-- | :-- | --: | :-- |')
foreach ($s in $Steps) {
    $t = if ($s.Seconds -ge 90) { '{0:N1} min' -f ($s.Seconds / 60) } else { '{0:N1} s' -f $s.Seconds }
    [void]$md.Add("| $($s.Id): $($s.Title) | $($s.Status) | $t | $($s.Note -replace '\|', '/') |")
}
[void]$md.Add('')
$verdictLine = "Total: $total min."
if ($Drill) {
    $verdictLine += if ($total -le $TargetMinutes) { " Within the $TargetMinutes-minute target." } else { " Over the $TargetMinutes-minute target: note which step was slow." }
}
[void]$md.Add($verdictLine)
[void]$md.Add('')
if ($Findings.Count -gt 0) {
    [void]$md.Add('### Findings')
    [void]$md.Add('')
    foreach ($f in $Findings) { [void]$md.Add("- $f") }
    [void]$md.Add('')
}
if ($NextSteps.Count -gt 0) {
    [void]$md.Add('### Next steps')
    [void]$md.Add('')
    foreach ($n in $NextSteps) { [void]$md.Add("- [ ] $n") }
    [void]$md.Add('')
}
$assetsMd = Join-Path $runDir 'assets.md'
if (Test-Path -LiteralPath $assetsMd) {
    [void]$md.Add('<details><summary>Install survey</summary>')
    [void]$md.Add('')
    [void]$md.Add((Get-Content -LiteralPath $assetsMd -Raw))
    [void]$md.Add('</details>')
}
$summaryText = ($md -join "`n")
# The summary must never carry the install path (it can hold the user's name).
$summaryText = $summaryText.Replace($GameDir, '<install>')
if ($env:USERNAME) { $summaryText = $summaryText.Replace($env:USERNAME, '<user>') }
$summary = Join-Path $runDir 'recon-summary.md'
Set-Content -LiteralPath $summary -Value $summaryText -Encoding utf8

Write-Step "Done in $total min"
foreach ($s in $Steps) { Write-Host ("    {0,-7} {1,-8} {2,8:N1} s  {3}" -f $s.Id, $s.Status, $s.Seconds, $s.Note) }
Write-Host ''
Write-Host "    Safe to paste: $summary"
Write-Host "    Local only:    $(Join-Path $runDir 'candidates.md')"
if (-not $NoClipboard) {
    try { Set-Clipboard -Value $summaryText -ErrorAction Stop; Write-Host '    The summary is on the clipboard.' } catch { }
}
if (-not $NoOpen) { try { Invoke-Item -LiteralPath $runDir } catch { } }
if (@($Steps | Where-Object { $_.Status -eq 'failed' }).Count -gt 0) { exit 2 }
exit 0
