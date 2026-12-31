<#
.SYNOPSIS
  FableExt in-game self-test: installs a scratch copy of FableExt into a test game,
  launches it, lets the in-game runner check every feature, closes the game and writes
  a report.

.DESCRIPTION
  Double-click Run-SelfTest.cmd instead of running this directly.

  For each scenario the script:
    1. checks the PC is safe to test on (Steam offline, no other mods hooking the game),
    2. installs version.dll and a scratch FableExtMods folder (test mods only) next to
       the game EXE, plus a local-only address-library table made from the EXE,
    3. launches the game and watches the results file and its heartbeat,
    4. closes the game when the runner says it is done (WM_CLOSE, then kills only the
       process it launched),
    5. on a crash, names the case or test mod that was running and relaunches once
       without it,
  then removes everything it installed and writes local\selftest\<run>\report.html,
  results.jsonl, the runtime log and summary.txt (safe to paste: IDs, counts and short
  reasons only, no paths or game data).

  Nothing from the game is uploaded anywhere. Captured logs and the local ID table stay
  on this PC.

.PARAMETER Game
  Test game profile: the name of a file in the games folder next to this script.
    cyberpunk  Cyberpunk 2077, the pre-release stand-in (default)
    fable      Fable, from Early Access (values marked TODO are filled in on day one)
    rdr2       Red Dead Redemption 2 (Steam, DX12, Story Mode), a Sledgehammer gate game
    fh6        Forza Horizon 6 (Steam), a Sledgehammer gate game. Offline only: refuses
               to run unless Windows Firewall blocks the game EXE
  Everything game-specific (EXE, Steam app ID, launch arguments, other mod tools to
  refuse, crash reporter behaviour, timeouts) lives in games\<name>.psd1.

.PARAMETER GameDir
  Game install folder (the one that holds the profile's ExeRel). Found from Steam
  automatically when omitted, or from the Xbox app's folder for -Scenario gamepass.

.PARAMETER ExeRel
  Game EXE path inside GameDir, overriding the profile (use on day one if the profile
  still says TODO and the script cannot pick the EXE by itself).

.PARAMETER Scenario
  One or more of: full, late-boot, crash, overlay, gamepass, gameplay.
    full       every automated check (default)
    late-boot  same checks with the proxy's fallback boot thread forced
    crash      a test plugin crashes the game on purpose; checks the crash dump
    overlay    turns the overlay on, looks for it on the screen, and asks you about the rest
    gamepass   expects FableExt to refuse a Microsoft Store / Game Pass copy
    gameplay   runs the gameplay test mods (health, gold, files) and compares the result
               with the last good run in this game (Run-GameplayTests*.cmd)
  Default: full, late-boot, crash.

.PARAMETER Save
  Optional save name, passed with the profile's SaveArg (Cyberpunk: -save=<name>) to load
  straight into a save. 'newest' takes the newest one in the game's save folder. Refused
  when the profile has no SaveArg. The save folder is copied into the run folder first, and
  the report says whether the game changed any of the files.

.PARAMETER ThrowawaySave
  gameplay only: also run the checks that change the save. The script copies the game's
  save folder into the run folder first and refuses when it does not know that folder
  (SaveDir in the profile). Load a save you don't mind losing.

.PARAMETER NoQuestions
  overlay only: run the automatic checks and leave out the questions, so nobody has to watch.

.PARAMETER IdTable
  gameplay only: ID table to test instead of the one in the bundle. When the table does
  not list this game build, a local stand-in table is used and gameplay checks report
  NOT_MAPPED.

.PARAMETER RenderReport
  Only rebuild report.html and summary.txt from an existing run folder.

.PARAMETER SignKey
  Optional SSH private key (trusted testers only) used to sign ingame-report.json with
  ssh-keygen -Y sign. Defaults to the FABLEXT_SIGNING_KEY environment variable.

.PARAMETER NoPost
  Do not offer to post the report comment to the pull request at the end, and leave the
  clipboard alone (the comment is in pr-comment.md). Without it, the
  script asks first (naming the GitHub account) and posts only with the GitHub CLI (gh)
  you signed in with yourself.

.PARAMETER PostReport
  Only offer to post the report of an earlier run: the path of its local\selftest\<run>
  folder. Use it after gh auth login or gh auth switch.

.PARAMETER Pr
  Pull request number to post to, when the bundle does not name one.

.PARAMETER Runtime
  Which plumbing FableExt boots on: sledgehammer (default, what ships) or fablex
  (FableExt's own, the fallback). sledgehammer installs bin\version.dll and every scenario
  also checks that FableExt really booted on it (runtime.sledgehammer). fablex installs
  bin\fablex\version.dll, FableExt's own proxy; the *-OwnRuntime.cmd files pass it. The
  script writes the value as `[core] runtime` either way.
#>
[CmdletBinding()]
param(
    [ValidatePattern('^[a-z0-9-]+$')]
    [string]$Game = 'cyberpunk',
    [string]$GameDir = '',
    [string]$ExeRel = '',
    [ValidateSet('full', 'late-boot', 'crash', 'overlay', 'gamepass', 'gameplay')]
    [string[]]$Scenario = @('full', 'late-boot', 'crash'),
    [string]$Save = '',
    [switch]$ThrowawaySave,
    [switch]$NoQuestions,
    [string]$IdTable = '',
    [switch]$SkipOfflineCheck,
    [switch]$AllowOtherMods,
    [switch]$KeepInstalled,
    [switch]$NoOpen,
    [string]$RenderReport = '',
    [string]$SignKey = $env:FABLEXT_SIGNING_KEY,
    [switch]$NoPost,
    [string]$PostReport = '',
    [int]$Pr = 0,
    [ValidateSet('fablex', 'sledgehammer')]
    [string]$Runtime = 'sledgehammer'
)

Set-StrictMode -Version 2.0
$ErrorActionPreference = 'Stop'

$BundleDir = $PSScriptRoot
. (Join-Path $PSScriptRoot 'ingame-report.ps1')
$GamesDir = Join-Path $PSScriptRoot 'games'
$MarkerName = '.fablex-selftest'
$ResultsRel = '_runtime\selftest\results.jsonl'
# gameplay: how long the tester has to load a save before the checks give up.
$LoadSaveSeconds = 600
# gameplay: the last good run of each game, kept between bundles.
$BenchHistory = Join-Path ([Environment]::GetFolderPath('LocalApplicationData')) 'FableExt\bench'
# overlay: the player's own settings file of a game, while a run has changed it.
$SettingsHome = Join-Path ([Environment]::GetFolderPath('LocalApplicationData')) 'FableExt\selftest-settings'

# ------------------------------------------------------------------------------------
# Small helpers (Windows PowerShell 5.1 compatible)
# ------------------------------------------------------------------------------------
function Write-Step([string]$msg) { Write-Host ''; Write-Host "==> $msg" -ForegroundColor Cyan }
function Write-Ok([string]$msg) { Write-Host "    OK  $msg" -ForegroundColor Green }
function Write-Warn2([string]$msg) { Write-Host "    !!  $msg" -ForegroundColor Yellow }
function Write-Bad([string]$msg) { Write-Host "    XX  $msg" -ForegroundColor Red }

function Stop-WithMessage([string]$msg) {
    Write-Host ''
    Write-Host $msg -ForegroundColor Red
    Write-Host ''
    throw 'Self-test stopped before launching the game (see the message above).'
}

function Read-SharedText([string]$path) {
    # The game holds the results file open; read it without locking it.
    if (-not (Test-Path -LiteralPath $path)) { return '' }
    $fs = [System.IO.File]::Open($path, 'Open', 'Read', 'ReadWrite')
    try {
        $sr = New-Object System.IO.StreamReader($fs, [System.Text.Encoding]::UTF8)
        return $sr.ReadToEnd()
    } finally { $fs.Dispose() }
}

function Read-JsonLines([string]$path) {
    $out = New-Object System.Collections.ArrayList
    foreach ($line in ((Read-SharedText $path) -split "`n")) {
        $t = $line.Trim()
        if ($t.Length -eq 0) { continue }
        try { [void]$out.Add(($t | ConvertFrom-Json)) } catch { }
    }
    return , $out
}

function Write-Utf8([string]$path, [string]$text) {
    $enc = New-Object System.Text.UTF8Encoding($false)
    [System.IO.File]::WriteAllText($path, $text, $enc)
}

function Get-Prop($obj, [string]$name, $default = $null) {
    if ($null -eq $obj) { return $default }
    $p = $obj.PSObject.Properties[$name]
    if ($null -eq $p -or $null -eq $p.Value) { return $default }
    return $p.Value
}

function Invoke-Tool([string]$exe, [string[]]$arguments, [switch]$withNotes) {
    # Runs one of our programs and returns its output; $LASTEXITCODE says whether it worked.
    # Windows PowerShell 5.1 takes a redirected note (stderr) for an error, and 'Stop' would
    # end the script there although the program goes on.
    $ErrorActionPreference = 'Continue'
    if ($withNotes) { & $exe @arguments 2>&1 | ForEach-Object { "$_" } } else { & $exe @arguments 2>$null }
}

function HtmlEnc([string]$s) { return [System.Net.WebUtility]::HtmlEncode($s) }

# ------------------------------------------------------------------------------------
# Game profiles (games\<name>.psd1)
# ------------------------------------------------------------------------------------
function Test-Todo($value) {
    # Profile values starting with TODO are unknown and are never used as they are.
    return ($value -is [string]) -and ($value -like 'TODO*')
}

function Import-GameProfile([string]$name) {
    $file = Join-Path $script:GamesDir "$name.psd1"
    if (-not (Test-Path -LiteralPath $file)) {
        $known = @(Get-ChildItem -LiteralPath $script:GamesDir -Filter '*.psd1' -ErrorAction SilentlyContinue | ForEach-Object { $_.BaseName })
        Stop-WithMessage "There is no game profile '$name'. Known profiles: $($known -join ', ')."
    }
    $p = Import-PowerShellDataFile -LiteralPath $file
    foreach ($k in @('Name', 'SteamAppId', 'ExeRel', 'LaunchVia', 'Timeouts', 'FrameBudgets')) {
        if (-not $p.ContainsKey($k)) { Stop-WithMessage "Game profile $file is missing $k." }
    }
    $defaults = @{
        ExeCandidates = @(); Args = @(); SaveArg = ''; SaveHint = ''; SaveDir = ''; SavePattern = ''; SaveSkip = @()
        SaveLoadedLog = ''; SaveLoadedPattern = ''; SaveLoadSeconds = 300; BenchFile = ''; BenchArchive = ''; OtherModFiles = @(); OtherModFilesNextToExe = @()
        OtherModDirsNonEmpty = @(); IgnoreInModDirs = @(); ModPackageDirs = @(); ModPackageManifest = ''
        OtherModHint = 'other mod tools'; VersionDllOwnerHint = 'another mod loader'
        StorePackagePattern = ''; StoreFolderName = ''; StoreExeRel = ''; CrashMayHang = $false
        CrashReporterHint = ''; WorldReadyAfterFrames = 900; FrameGenSetting = "the game's graphics settings"; Todo = @()
        HasFrameGen = $true; SettingsFile = ''; SwitchedSettings = @{}; SettingsWaitSeconds = 60; SettingsChecks = @(); RefuseScenarios = @{}; RequireFirewallBlock = $false; FirewallBlockAlso = @()
        # Between launches: other processes of the game to wait for (besides the EXE),
        # how long WM_CLOSE gets, how long to wait for everything to exit, and a pause
        # after that so Steam and the game's launcher notice the game has gone.
        HelperProcesses = @(); CloseSeconds = 30; ExitWaitSeconds = 180; SettleSeconds = 10
        # 'recommended': Steam must run and offline is recommended. 'online': the game
        # needs Steam online (RDR2: the Rockstar Games Launcher must validate the copy).
        SteamMode = 'recommended'
    }
    foreach ($k in $defaults.Keys) { if (-not $p.ContainsKey($k)) { $p[$k] = $defaults[$k] } }
    $p.Key = $name
    $p.File = $file
    $p.ProcessName = ''
    return $p
}

function Set-ProfileExe($prof, [string]$rel) {
    $prof.ExeRelUsed = $rel
    $prof.ProcessName = [System.IO.Path]::GetFileNameWithoutExtension($rel)
}

function Resolve-GameExe($prof, [string]$gameDir, [string]$rel) {
    # Returns @{ Rel; How } or stops. $rel is the -ExeRel override or the profile value.
    if ($rel -and -not (Test-Todo $rel)) {
        if (Test-Path -LiteralPath (Join-Path $gameDir $rel)) { return @{ Rel = $rel; How = 'profile' } }
        Stop-WithMessage ("Game EXE not found: $(Join-Path $gameDir $rel)`n" +
            "Check -GameDir, or fix ExeRel in $($prof.File).")
    }
    foreach ($c in @($prof.ExeCandidates)) {
        if ($c -and (Test-Path -LiteralPath (Join-Path $gameDir $c))) { return @{ Rel = $c; How = 'guessed from the profile''s candidates' } }
    }
    # Last resort: the only EXE that is not a launcher, crash reporter or installer.
    $skip = 'crash|report|launch|helper|redist|setup|unins|install|anticheat|easyanticheat|battleye|dxsetup|prereq|vc_?redist|dotnet|cef|webhelper|update|benchmark|editor'
    $root = (Resolve-Path -LiteralPath $gameDir).Path.TrimEnd('\')
    $found = @(Get-ChildItem -LiteralPath $root -Filter '*.exe' -Recurse -Depth 3 -File -ErrorAction SilentlyContinue |
        Where-Object { $_.Name -notmatch $skip } |
        Sort-Object Length -Descending |
        ForEach-Object { $_.FullName.Substring($root.Length + 1) })
    if ($found.Count -eq 1) { return @{ Rel = $found[0]; How = 'the only game-like EXE in the install folder' } }
    $list = if ($found.Count -gt 0) { ($found | ForEach-Object { "  - $_" }) -join "`n" } else { '  (no .exe files found)' }
    Stop-WithMessage ("The $($prof.Name) profile does not name the game EXE yet (ExeRel is TODO), and the script could not pick one.`n" +
        "EXE files in the install folder, largest first:`n$list`n" +
        "Run again with -ExeRel `"<one of the above>`", and write it into ExeRel in $($prof.File).")
}

function Find-StoreGame($prof) {
    # Microsoft Store / PC Game Pass copy. Returns @{ Dir; Aumid } or $null.
    $aumid = $null
    $dir = $null
    $pat = [string]$prof.StorePackagePattern
    if ($pat -and -not (Test-Todo $pat)) {
        try {
            $pkgs = @(Get-AppxPackage -ErrorAction Stop | Where-Object { -not $_.IsFramework -and $_.SignatureKind -eq 'Store' })
            foreach ($pkg in $pkgs) {
                $m = $null
                $hit = $pkg.Name -like $pat
                if (-not $hit) {
                    try { $m = Get-AppxPackageManifest -Package $pkg.PackageFullName; $hit = ([string]$m.Package.Properties.DisplayName) -like $pat } catch { }
                }
                if (-not $hit) { continue }
                if ($null -eq $m) { try { $m = Get-AppxPackageManifest -Package $pkg.PackageFullName } catch { } }
                $appId = $null
                try { $appId = @($m.Package.Applications.Application)[0].Id } catch { }
                if ($appId) { $aumid = "$($pkg.PackageFamilyName)!$appId" }
                $dir = [string]$pkg.InstallLocation
                break
            }
        } catch { }
    }
    # Xbox app installs live in <drive>:\XboxGames\<folder>\Content. The package's own
    # InstallLocation can point into WindowsApps instead.
    if ($prof.StoreFolderName -and (-not $dir -or $dir -match '\\WindowsApps\\')) {
        foreach ($d in @(Get-PSDrive -PSProvider FileSystem -ErrorAction SilentlyContinue)) {
            $c = Join-Path $d.Root "XboxGames\$($prof.StoreFolderName)\Content"
            if (Test-Path -LiteralPath $c) { $dir = $c; break }
        }
    }
    if (-not $dir) { return $null }
    return @{ Dir = $dir; Aumid = $aumid }
}

function Get-VdfValues([string]$text, [string]$key) {
    $rx = '"' + [regex]::Escape($key) + '"\s+"([^"]*)"'
    $opts = [System.Text.RegularExpressions.RegexOptions]::IgnoreCase
    return @([regex]::Matches($text, $rx, $opts) | ForEach-Object { $_.Groups[1].Value })
}

# ------------------------------------------------------------------------------------
# Steam discovery and safety checks
# ------------------------------------------------------------------------------------
function Get-SteamRoot {
    foreach ($k in @('HKCU:\Software\Valve\Steam', 'HKLM:\SOFTWARE\WOW6432Node\Valve\Steam', 'HKLM:\SOFTWARE\Valve\Steam')) {
        try {
            $item = Get-ItemProperty -Path $k -ErrorAction Stop
            foreach ($name in @('SteamPath', 'InstallPath')) {
                $v = Get-Prop $item $name
                if ($v -and (Test-Path -LiteralPath $v)) { return ($v -replace '/', '\') }
            }
        } catch { }
    }
    return $null
}

function Find-SteamGame([string]$steamRoot, [string]$appId) {
    if (-not $steamRoot) { return $null }
    $libs = @($steamRoot)
    $vdf = Join-Path $steamRoot 'steamapps\libraryfolders.vdf'
    if (Test-Path -LiteralPath $vdf) {
        $libs += Get-VdfValues (Get-Content -LiteralPath $vdf -Raw) 'path' | ForEach-Object { $_ -replace '\\\\', '\' }
    }
    foreach ($lib in ($libs | Select-Object -Unique)) {
        $acf = Join-Path $lib "steamapps\appmanifest_$appId.acf"
        if (Test-Path -LiteralPath $acf) {
            $text = Get-Content -LiteralPath $acf -Raw
            $dir = (Get-VdfValues $text 'installdir') | Select-Object -First 1
            $build = (Get-VdfValues $text 'buildid') | Select-Object -First 1
            if ($dir) {
                return @{ Dir = (Join-Path $lib "steamapps\common\$dir"); BuildId = $build }
            }
        }
    }
    return $null
}

function Test-SteamOffline([string]$steamRoot) {
    # Returns @{ Running; Offline; Detail }.
    $running = $null -ne (Get-Process -Name steam -ErrorAction SilentlyContinue)
    $offline = $false
    $detail = 'Steam not found'
    if ($steamRoot) {
        $users = Join-Path $steamRoot 'config\loginusers.vdf'
        if (Test-Path -LiteralPath $users) {
            $text = Get-Content -LiteralPath $users -Raw
            # Each user block holds MostRecent and WantsOfflineMode.
            foreach ($m in [regex]::Matches($text, '"\d{17}"\s*\{([^}]*)\}')) {
                $block = $m.Groups[1].Value
                if (((Get-VdfValues $block 'MostRecent') -contains '1')) {
                    $offline = ((Get-VdfValues $block 'WantsOfflineMode') -contains '1')
                }
            }
            $detail = "Steam running=$running, offline mode=$offline"
        }
    }
    return @{ Running = $running; Offline = $offline; Detail = $detail }
}

function Find-OtherMods($prof, [string]$gameDir) {
    $found = @()
    foreach ($rel in @($prof.OtherModFiles)) {
        if ($rel -and (Test-Path -LiteralPath (Join-Path $gameDir $rel))) { $found += $rel }
    }
    # Proxy DLLs and loaders sit next to the game EXE, wherever it is in the install.
    $exeDir = Split-Path (Join-Path $gameDir $prof.ExeRelUsed)
    foreach ($name in @($prof.OtherModFilesNextToExe)) {
        if ($name -and (Test-Path -LiteralPath (Join-Path $exeDir $name))) { $found += "$name (next to the game EXE)" }
    }
    foreach ($rel in $prof.OtherModDirsNonEmpty) {
        $p = Join-Path $gameDir $rel
        # Some games ship empty mod folders holding only a placeholder (Cyberpunk: .stub).
        if ((Test-Path -LiteralPath $p) -and (Get-ChildItem -LiteralPath $p -Force -ErrorAction SilentlyContinue | Where-Object { @($prof.IgnoreInModDirs) -notcontains $_.Name } | Select-Object -First 1)) {
            $found += "$rel\ (not empty)"
        }
    }
    foreach ($rel in @($prof.ModPackageDirs)) {
        if (-not $rel -or -not $prof.ModPackageManifest) { continue }
        $p = Join-Path $gameDir $rel
        if (-not (Test-Path -LiteralPath $p)) { continue }
        foreach ($d in @(Get-ChildItem -LiteralPath $p -Directory -Force -ErrorAction SilentlyContinue)) {
            if (Test-Path -LiteralPath (Join-Path $d.FullName $prof.ModPackageManifest)) { $found += "$rel\$($d.Name) (mod package)" }
        }
    }
    return , $found
}

function Get-ScenarioRefusal($prof, [string[]]$scenarios) {
    # Message for the first scenario the profile refuses, or $null.
    $refuse = $prof.RefuseScenarios
    if ($null -eq $refuse) { return $null }
    foreach ($sc in @($scenarios)) {
        if ($refuse.ContainsKey($sc)) { return "The $($prof.Name) profile does not run the $sc scenario: $($refuse[$sc])" }
    }
    return $null
}

function Expand-ProfilePath([string]$path) {
    # {Documents} follows a Documents folder moved to OneDrive or another drive.
    $docs = [Environment]::GetFolderPath('MyDocuments')
    $local = [Environment]::GetFolderPath('LocalApplicationData')
    return [Environment]::ExpandEnvironmentVariables($path.Replace('{Documents}', $docs).Replace('{LocalAppData}', $local))
}

function Test-SettingsChecks($prof) {
    # Game settings the run depends on (RDR2: DirectX 12, not Vulkan). Returns one entry
    # per check: @{ Status = 'ok' | 'wrong' | 'missing'; File; Message }.
    $out = @()
    foreach ($c in @($prof.SettingsChecks)) {
        if ($null -eq $c) { continue }
        $file = Expand-ProfilePath ([string]$c.File)
        if (-not (Test-Path -LiteralPath $file)) {
            $out += @{ Status = 'missing'; File = $file; Message = [string]$c.Message }
            continue
        }
        $text = Get-Content -LiteralPath $file -Raw
        $ok = $text -match [string]$c.MustMatch
        $out += @{ Status = $(if ($ok) { 'ok' } else { 'wrong' }); File = $file; Message = [string]$c.Message }
    }
    return , $out
}

# ------------------------------------------------------------------------------------
# The game's own graphics settings (overlay scenario; profiles with SettingsFile)
# ------------------------------------------------------------------------------------
# The overlay check writes what the profile names (SwitchedSettings) into the game's settings
# file before a start, and puts the player's own file back afterwards.

function Get-SettingSpan([string]$text, [string]$key) {
    # Where a setting is in the file: @(start, length) of its value and of its index (length 0
    # without one). $key is "<group>|<name>". Returns nothing when it is not there. The text is
    # changed in place, because reading and writing it as JSON would change its other numbers.
    $group, $name = $key -split '\|', 2
    $g = [regex]::Match($text, '"group_name"\s*:\s*"' + [regex]::Escape($group) + '"')
    if (-not $g.Success) { return }
    $next = [regex]::new('"group_name"\s*:').Match($text, $g.Index + $g.Length)
    $end = if ($next.Success) { $next.Index } else { $text.Length }
    $n = [regex]::new('"name"\s*:\s*"' + [regex]::Escape($name) + '"').Match($text, $g.Index, $end - $g.Index)
    if (-not $n.Success) { return }
    $after = [regex]::new('"name"\s*:').Match($text, $n.Index + $n.Length, $end - $n.Index - $n.Length)
    if ($after.Success) { $end = $after.Index }
    $from = $n.Index + $n.Length
    $v = [regex]::new('"value"\s*:\s*("(?:[^"\\]|\\.)*"|[^,\s}\]]+)').Match($text, $from, $end - $from)
    if (-not $v.Success) { return }
    $i = [regex]::new('"index"\s*:\s*(\d+)').Match($text, $from, $end - $from)
    return @($v.Groups[1].Index, $v.Groups[1].Length, $i.Groups[1].Index, $i.Groups[1].Length)
}

function Get-Setting([string]$text, [string]$key) {
    # The value as written in the file, with its index: '"Off"@0', 'true@'. '' when not there.
    $at = Get-SettingSpan $text $key
    if ($null -eq $at) { return '' }
    return $text.Substring($at[0], $at[1]) + '@' + $text.Substring($at[2], $at[3])
}

function Set-Setting([string]$text, [string]$key, [string]$setting) {
    $at = Get-SettingSpan $text $key
    if ($null -eq $at) { return $text }
    $cut = $setting.LastIndexOf('@')
    $edits = @([pscustomobject]@{ At = $at[0]; Length = $at[1]; New = $setting.Substring(0, $cut) })
    if ($at[3] -gt 0) { $edits += [pscustomobject]@{ At = $at[2]; Length = $at[3]; New = $setting.Substring($cut + 1) } }
    # From the back, so that the first edit does not move the second.
    foreach ($e in @($edits | Sort-Object At -Descending)) { $text = $text.Remove($e.At, $e.Length).Insert($e.At, $e.New) }
    return $text
}

function Protect-Settings($prof) {
    # Keeps the player's own settings file until Restore-Settings. A copy that is already there
    # is from a run that was cut off, and is the real one.
    if (-not $prof.SettingsFile) { return }
    $file = Expand-ProfilePath ([string]$prof.SettingsFile)
    if (-not (Test-Path -LiteralPath $file)) { return }
    $copy = Join-Path $script:SettingsHome "$($prof.Key)-own-settings"
    if (Test-Path -LiteralPath $copy) { return }
    New-Item -ItemType Directory -Force -Path $script:SettingsHome | Out-Null
    # Under another name first, so that a half-written copy is never taken for the real one.
    Copy-Item -LiteralPath $file -Destination "$copy.part" -Force
    Move-Item -LiteralPath "$copy.part" -Destination $copy
}

function Restore-Settings($prof) {
    # Puts the player's own settings back. True when there was something to put back.
    if (-not $prof.SettingsFile) { return $false }
    $copy = Join-Path $script:SettingsHome "$($prof.Key)-own-settings"
    if (-not (Test-Path -LiteralPath $copy)) { return $false }
    Copy-Item -LiteralPath $copy -Destination (Expand-ProfilePath ([string]$prof.SettingsFile)) -Force
    Remove-Item -LiteralPath $copy -Force
    return $true
}

# ------------------------------------------------------------------------------------
# Firewall gate (profiles with RequireFirewallBlock, such as Forza Horizon 6)
# ------------------------------------------------------------------------------------
# The game's own anti-cheat is not one the runtime's safety gate recognises, so for these
# games the self-test only runs while Windows Firewall blocks the game from the network.

function Test-AnyValue($value) {
    # Firewall filter values: 'Any' (or nothing) means the rule is not narrowed.
    $vals = @(@($value) | Where-Object { $null -ne $_ -and [string]$_ -ne '' })
    if ($vals.Count -eq 0) { return $true }
    return ($vals.Count -eq 1) -and ([string]$vals[0] -ieq 'Any')
}

function ConvertTo-FullPath([string]$path) {
    $p = [Environment]::ExpandEnvironmentVariables($path.Trim().Trim('"'))
    try { $p = [System.IO.Path]::GetFullPath($p) } catch { }
    return $p.TrimEnd('\', '/')
}

function Test-FirewallRuleBlocks($rule, [string]$exePath, [string[]]$needProfiles) {
    # $rule: Enabled, Direction, Action, Program, Profiles (names, or 'Any'), Protocol,
    # RemoteAddress, LocalAddress, InterfaceType, Service. True when the rule blocks every
    # outbound connection of $exePath on each profile in $needProfiles.
    if (-not $rule.Enabled) { return $false }
    if ([string]$rule.Direction -ne 'Outbound' -or [string]$rule.Action -ne 'Block') { return $false }
    $prog = [string]$rule.Program
    if (-not (Test-AnyValue $prog)) {
        if ((ConvertTo-FullPath $prog) -ine (ConvertTo-FullPath $exePath)) { return $false }
    }
    foreach ($k in @('Protocol', 'RemoteAddress', 'LocalAddress', 'InterfaceType', 'Service')) {
        if (-not (Test-AnyValue $rule[$k])) { return $false }
    }
    $profiles = @(@($rule.Profiles) | ForEach-Object { [string]$_ })
    if (($profiles.Count -eq 0) -or ($profiles -contains 'Any')) { return $true }
    foreach ($n in $needProfiles) { if ($profiles -notcontains $n) { return $false } }
    return $true
}

function Test-FirewallBlock([string[]]$exePaths, $state) {
    # $state from Get-FirewallState: @{ Available; Error; Rules; ActiveProfiles; ProfileEnabled }.
    # Returns @{ Ok; Problems }: fail-closed, anything unknown is a problem.
    $problems = @()
    if (-not $state.Available) {
        return @{ Ok = $false; Problems = @("Windows Firewall could not be read ($($state.Error)). A third-party firewall cannot be checked; use Windows Firewall for this game.") }
    }
    # With no active network the rule must cover every profile the PC could join.
    $need = @($state.ActiveProfiles)
    if ($need.Count -eq 0) { $need = @('Domain', 'Private', 'Public') }
    foreach ($n in $need) {
        if (-not ($state.ProfileEnabled.ContainsKey($n) -and $state.ProfileEnabled[$n])) {
            $problems += "Windows Firewall is off for the $n network profile. Turn it on (Windows Security > Firewall & network protection)."
        }
    }
    foreach ($exe in $exePaths) {
        $hit = @($state.Rules | Where-Object { Test-FirewallRuleBlocks $_ $exe $need }) | Select-Object -First 1
        if (-not $hit) {
            $problems += "No enabled outbound Block rule covers $exe for all traffic on the $($need -join ', ') profile(s)."
        }
    }
    return @{ Ok = ($problems.Count -eq 0); Problems = $problems }
}

function Get-FirewallState {
    # Reads Windows Firewall's effective (ActiveStore) policy. Never throws.
    $state = @{ Available = $false; Error = ''; Rules = @(); ActiveProfiles = @(); ProfileEnabled = @{} }
    if (-not (Get-Command Get-NetFirewallRule -ErrorAction SilentlyContinue)) {
        $state.Error = 'the NetSecurity module is not available'
        return $state
    }
    try {
        foreach ($p in @(Get-NetFirewallProfile -PolicyStore ActiveStore -ErrorAction Stop)) {
            $state.ProfileEnabled[[string]$p.Name] = ([string]$p.Enabled -eq 'True')
        }
        foreach ($c in @(Get-NetConnectionProfile -ErrorAction SilentlyContinue)) {
            $cat = [string]$c.NetworkCategory
            if ($cat -eq 'DomainAuthenticated') { $cat = 'Domain' }
            if ($cat -and $state.ActiveProfiles -notcontains $cat) { $state.ActiveProfiles += $cat }
        }
        $rules = @(Get-NetFirewallRule -PolicyStore ActiveStore -Direction Outbound -Action Block -Enabled True -ErrorAction SilentlyContinue)
        foreach ($r in $rules) {
            $app = $r | Get-NetFirewallApplicationFilter -ErrorAction SilentlyContinue
            $port = $r | Get-NetFirewallPortFilter -ErrorAction SilentlyContinue
            $addr = $r | Get-NetFirewallAddressFilter -ErrorAction SilentlyContinue
            $itf = $r | Get-NetFirewallInterfaceTypeFilter -ErrorAction SilentlyContinue
            $svc = $r | Get-NetFirewallServiceFilter -ErrorAction SilentlyContinue
            $state.Rules += @{
                Name          = [string]$r.DisplayName
                Enabled       = ([string]$r.Enabled -eq 'True')
                Direction     = [string]$r.Direction
                Action        = [string]$r.Action
                Program       = $(if ($app) { [string]$app.Program } else { 'Any' })
                Profiles      = @(([string]$r.Profile) -split ',\s*' | Where-Object { $_ })
                Protocol      = $(if ($port) { $port.Protocol } else { 'Any' })
                RemoteAddress = $(if ($addr) { $addr.RemoteAddress } else { 'Any' })
                LocalAddress  = $(if ($addr) { $addr.LocalAddress } else { 'Any' })
                InterfaceType = $(if ($itf) { $itf.InterfaceType } else { 'Any' })
                Service       = $(if ($svc) { $svc.Service } else { 'Any' })
            }
        }
        $state.Available = $true
    } catch {
        $state.Error = $_.Exception.Message
    }
    return $state
}

function Get-FirewallFixText($prof, [string[]]$exePaths) {
    $lines = @("Add the rule from an administrator PowerShell window:")
    $i = 0
    foreach ($exe in $exePaths) {
        $i++
        $label = if ($exePaths.Count -gt 1) { "$($prof.Name) offline $i" } else { "$($prof.Name) offline" }
        $lines += "  New-NetFirewallRule -DisplayName `"$label (FableExt self-test)`" -Direction Outbound -Action Block -Profile Any -Program `"$exe`""
    }
    $lines += 'Then make sure the game cannot connect (it should say it is offline) before the first run.'
    return ($lines -join "`n")
}

# ------------------------------------------------------------------------------------
# Install / uninstall the scratch copy
# ------------------------------------------------------------------------------------
function Get-InstallPaths([string]$exeDir) {
    return @{
        Proxy   = Join-Path $exeDir 'version.dll'
        Mods    = Join-Path $exeDir 'FableExtMods'
        Marker  = Join-Path (Join-Path $exeDir 'FableExtMods') $MarkerName
        # Older self-test builds created steam_appid.txt; it is removed if they left it.
        AppId   = Join-Path $exeDir 'steam_appid.txt'
        AppIdOurs = Join-Path (Join-Path $exeDir 'FableExtMods') '.selftest-created-steam_appid'
    }
}

function Test-OurInstall($paths) {
    # Our scratch install leaves a marker with the hash of the version.dll it placed.
    if (-not (Test-Path -LiteralPath $paths.Marker)) { return $false }
    $want = (Get-Content -LiteralPath $paths.Marker -Raw).Trim()
    if (-not (Test-Path -LiteralPath $paths.Proxy)) { return $true }
    return ((Get-FileHash -LiteralPath $paths.Proxy -Algorithm SHA256).Hash -eq $want)
}

function Assert-CanInstall($paths) {
    if (Test-OurInstall $paths) { return }
    if (Test-Path -LiteralPath $paths.Proxy) {
        Stop-WithMessage ("Another mod already uses version.dll in the game folder:`n  $($paths.Proxy)`n" +
            "That is usually $($script:prof.VersionDllOwnerHint). Switch Vortex to an empty profile (or Purge), " +
            "then run the self-test again.")
    }
    if (Test-Path -LiteralPath $paths.Mods) {
        Stop-WithMessage ("A FableExtMods folder that the self-test did not create is in the game folder:`n  $($paths.Mods)`n" +
            "Move it somewhere else first; the self-test will not overwrite it.")
    }
}

function Uninstall-Scratch($paths) {
    if (-not (Test-OurInstall $paths)) { return }
    if ((Test-Path -LiteralPath $paths.AppIdOurs) -and (Test-Path -LiteralPath $paths.AppId)) {
        Remove-Item -LiteralPath $paths.AppId -Force
    }
    if (Test-Path -LiteralPath $paths.Proxy) { Remove-Item -LiteralPath $paths.Proxy -Force }
    if (Test-Path -LiteralPath $paths.Mods) { Remove-Item -LiteralPath $paths.Mods -Recurse -Force }
}

function Get-GameplayTable([string]$path, [string]$exeHash) {
    # The ID table to test, when it lists this exact EXE; otherwise '' (stand-in table).
    if (-not (Test-Path -LiteralPath $path)) { return '' }
    $builds = Get-Prop (Get-Content -LiteralPath $path -Raw | ConvertFrom-Json) 'builds'
    if ($null -eq (Get-Prop $builds $exeHash)) { return '' }
    return $path
}

function Get-NewestSave($prof) {
    # The name of the newest save, for -Save newest. A profile says what a save looks like
    # (SavePattern), because games keep other files in the same folder. SaveSkip names those
    # that still match: Satisfactory's list of servers ends in .sav and is often the newest.
    $dir = [string]$prof.SaveDir
    $pattern = [string]$prof.SavePattern
    if (-not $dir -or (Test-Todo $dir) -or -not $pattern -or (Test-Todo $pattern)) {
        Stop-WithMessage "The $($prof.Name) profile does not say how to find a save (SaveDir and SavePattern in $($prof.File)). Name one: -Save `"<save name>`"."
    }
    $dir = Expand-ProfilePath $dir
    $found = @(Get-ChildItem -LiteralPath $dir -Filter $pattern -Recurse -ErrorAction SilentlyContinue |
        Where-Object { $name = $_.Name; @($prof.SaveSkip | Where-Object { $name -like $_ }).Count -eq 0 } |
        Sort-Object LastWriteTime -Descending)
    if ($found.Count -eq 0) { Stop-WithMessage "No save like '$pattern' was found in:`n  $dir" }
    # Some games keep each save in a folder of its own.
    if ($found[0].PSIsContainer) { return $found[0].Name }
    return $found[0].BaseName
}

function Get-SaveArgs($prof, [string]$save) {
    # The launch arguments that load $save. Start-Process joins arguments with spaces and
    # does not quote them.
    if ($save.Contains('"')) { Stop-WithMessage 'A save name with a quotation mark cannot be passed to the game.' }
    foreach ($a in @($prof.SaveArg)) {
        $arg = $a.Replace('{0}', $save)
        if ($arg -match '\s' -and -not $arg.Contains('"')) { $arg = "`"$arg`"" }
        $arg
    }
}

function Get-SaveChanges([string]$dir, [string]$copy) {
    # How many of the copied save files are no longer the same in the game's folder.
    $root = (Resolve-Path -LiteralPath $copy).Path
    $files = @(Get-ChildItem -LiteralPath $root -Recurse -File -Force)
    $changed = 0
    foreach ($f in $files) {
        $now = Join-Path $dir $f.FullName.Substring($root.Length + 1)
        if (-not (Test-Path -LiteralPath $now) -or (Get-FileHash -LiteralPath $now).Hash -ne (Get-FileHash -LiteralPath $f.FullName).Hash) { $changed++ }
    }
    return @{ Changed = $changed; Total = $files.Count }
}

function Get-GameDlls([string]$gameDir, [string]$exePath, [string[]]$imports) {
    # DLLs of the game itself that Windows loads with the EXE, largest first, for the check
    # of addresses in a DLL. Windows' own DLLs, version.dll (FableExt's) and the DLLs of
    # stores and anti-cheats stay out.
    $names = @($imports | Where-Object { $_ -and $_ -ne 'version.dll' -and $_ -notmatch 'anticheat|battleye|steam_api|eossdk' })
    if ($names.Count -eq 0) { return }
    $exeDir = Split-Path $exePath
    $all = @(Get-ChildItem -LiteralPath $gameDir -Filter '*.dll' -Recurse -File -ErrorAction SilentlyContinue)
    $found = foreach ($n in $names) {
        # Windows takes the copy next to the EXE first.
        $all | Where-Object { $_.Name -eq $n } | Sort-Object { $_.DirectoryName -ne $exeDir } | Select-Object -First 1
    }
    return @($found | Sort-Object Length -Descending | Select-Object -First 5 | ForEach-Object { $_.FullName })
}

function Backup-SaveFolder($prof, [string]$runDir) {
    # Copies the whole save folder before a check may change a save. Returns the copy.
    $dir = [string]$prof.SaveDir
    if (-not $dir -or (Test-Todo $dir)) {
        Stop-WithMessage ("The $($prof.Name) profile does not say where the game keeps its saves (SaveDir in $($prof.File)), " +
            "so they cannot be backed up. Fill it in, or run without -Save and -ThrowawaySave.")
    }
    $dir = Expand-ProfilePath $dir
    if (-not (Test-Path -LiteralPath $dir -PathType Container)) {
        Stop-WithMessage "The save folder of $($prof.Name) was not found:`n  $dir`nStart the game once and save, or fix SaveDir in $($prof.File)."
    }
    $copy = Join-Path $runDir 'save-backup'
    Copy-Item -LiteralPath $dir -Destination $copy -Recurse -Force
    $from = @(Get-ChildItem -LiteralPath $dir -Recurse -File -Force)
    $to = @(Get-ChildItem -LiteralPath $copy -Recurse -File -Force)
    if ($from.Count -eq 0 -or $from.Count -ne $to.Count) { Stop-WithMessage "The save folder of $($prof.Name) could not be copied (or is empty):`n  $dir" }
    return $copy
}

function Install-BenchMods([string]$mods, $prof, [string]$gameDir) {
    # The gameplay test mods and their check list. The replaced file is a byte-for-byte
    # copy of the player's own file, made here and removed with the rest. Returns 'file',
    # 'archive' or '' (nothing to replace).
    $src = Join-Path $BundleDir 'bench-mods'
    foreach ($m in (Get-ChildItem -LiteralPath $src -Directory)) {
        Copy-Item -LiteralPath $m.FullName -Destination (Join-Path $mods $m.Name) -Recurse -Force
    }
    Copy-Item -LiteralPath (Join-Path $src 'catalogue.toml') -Destination (Join-Path $mods '_selftest\bench-catalogue.toml') -Force
    # A loose file proves more, so the archive is only for a game without one.
    $kind = 'file'
    $rel = [string]$prof.BenchFile
    if (-not $rel -or (Test-Todo $rel)) {
        $kind = 'archive'
        $rel = [string]$prof.BenchArchive
    }
    if (-not $rel -or (Test-Todo $rel)) { return '' }
    $from = Join-Path $gameDir $rel
    if (-not (Test-Path -LiteralPath $from -PathType Leaf)) { return '' }
    $dest = Join-Path (Join-Path $mods 'bench_files\assets') $rel
    New-Item -ItemType Directory -Force -Path (Split-Path $dest) | Out-Null
    if ($kind -eq 'archive') {
        # Archives can be many gigabytes. A second name for the same data takes no space, and
        # removing it leaves the game's file alone. The game cannot write through it:
        # FableExt never redirects an open that may change the file.
        try {
            New-Item -ItemType HardLink -Path $dest -Value $from -ErrorAction Stop | Out-Null
            return $kind
        } catch { Write-Verbose "no hard link, copying instead: $_" }
    }
    Copy-Item -LiteralPath $from -Destination $dest -Force
    return $kind
}

function Install-Scratch($paths, [string]$exePath, [string]$scenario, [string]$nonce, [string[]]$exclude, [string[]]$dropMods, [string]$runDir) {
    $bin = Join-Path $BundleDir 'bin'
    $mods = $paths.Mods
    if ($scenario -eq 'crash-restart') {
        # The start after the crash uses the folder that the crash left behind.
        Write-Utf8 (Join-Path $mods '_selftest\plan.json') (@{
                nonce = $nonce; scenario = $scenario; cases = @('boot.stage0', 'boot.safety_armed'); exclude = @()
                budgets = $script:prof.FrameBudgets; watch_overlay = $false
            } | ConvertTo-Json -Depth 5)
        return $true
    }
    Uninstall-Scratch $paths
    New-Item -ItemType Directory -Force -Path (Join-Path $mods '_bin'), (Join-Path $mods '_config'), (Join-Path $mods '_selftest') | Out-Null
    # bin\version.dll is the proxy that ships. FableExt's own runtime also boots through
    # FableExt's own proxy (fablex-proxy), same install layout.
    $proxySrc = if ($Runtime -eq 'fablex') { Join-Path $bin 'fablex\version.dll' } else { Join-Path $bin 'version.dll' }
    Copy-Item -LiteralPath $proxySrc -Destination $paths.Proxy -Force
    $hash = (Get-FileHash -LiteralPath $paths.Proxy -Algorithm SHA256).Hash
    Write-Utf8 $paths.Marker $hash
    if ($scenario -eq 'late-boot') {
        # Read by version.dll at load. An environment variable would not survive a
        # launch through Steam.
        Write-Utf8 (Join-Path $mods '_selftest\force_fallback') "1`r`n"
    }
    foreach ($f in @('fablex_core.dll', 'fablex-crashwatch.exe')) {
        Copy-Item -LiteralPath (Join-Path $bin $f) -Destination (Join-Path $mods "_bin\$f") -Force
    }
    $gameplay = $scenario -eq 'gameplay'
    $replaced = if ($gameplay) { Install-BenchMods $mods $script:prof $script:GameDir } else { '' }
    foreach ($m in (Get-ChildItem -LiteralPath (Join-Path $BundleDir 'mods') -Directory)) {
        if ($gameplay) { break }
        if ($dropMods -contains $m.Name) { continue }
        Copy-Item -LiteralPath $m.FullName -Destination (Join-Path $mods $m.Name) -Recurse -Force
    }

    # Local-only address-library table for this exact EXE (never leaves this PC).
    $table = Join-Path $mods '_bin\fablex-ids.json'
    # A table bundled with a release runtime could outrank the stand-in (FableExt uses the newer one).
    Remove-Item -LiteralPath (Join-Path $mods '_bin\fablex-ids.bundled.json') -Force -ErrorAction SilentlyContinue
    $realTable = if ($gameplay) { $script:gameplayTable } else { '' }
    if ($realTable) {
        Copy-Item -LiteralPath $realTable -Destination $table -Force
        $out = 'not used: the ID table lists this build'
        $tableOk = $true
    } else {
        $out = @(Invoke-Tool (Join-Path $bin 'fablex.exe') (@('addrlib', 'standin-table', '--exe', $exePath, '--out', $table) + @($script:dllArgs)) -withNotes)
        $tableOk = ($LASTEXITCODE -eq 0)
    }
    Add-Content -LiteralPath (Join-Path $runDir 'orchestrator.log') -Value ("standin-table: " + ($out -join ' '))

    $overlay = if ($scenario -eq 'overlay') { 'true' } else { 'false' }
    # Off in the other scenarios, as it is for players.
    $liveLink = if (@('full', 'crash') -contains $scenario) { 'true' } else { 'false' }
    $exeName = Split-Path -Leaf $exePath
    # With the real table the game says itself when a save is loaded.
    $worldReady = if ($realTable) { '' } else { "world_ready_after_frames = $($script:prof.WorldReadyAfterFrames)" }
    $toml = @"
# Written by the FableExt self-test. Removed when the run ends.
[core]
runtime = "$Runtime"

[boot]
allowed_exes = ["$exeName"]
stage1_fallback_seconds = 90

[ui]
overlay_enabled = $overlay

[fablex]
# Recon records why the overlay did or did not draw (logs\recon_report.json).
recon = $overlay

[dev]
hot_reload = true
live_link = $liveLink
$worldReady

[selftest]
enabled = true
"@
    Write-Utf8 (Join-Path $mods '_config\fablex.toml') ($toml + "`r`n")
    if ($scenario -eq 'crash') {
        Write-Utf8 (Join-Path $mods '_config\fablex_selftest_native.toml') "fault_on_tick = true`r`n"
    }
    if ($scenario -eq 'overlay') {
        # For the question about the right mouse button.
        Write-Utf8 (Join-Path $mods '_config\fablex_selftest_native.toml') "watch_right_button = true`r`n"
    }

    $cases = @()
    if ($scenario -eq 'crash') {
        $cases = @('boot.stage0', 'boot.safety_armed', 'mods.native_loaded', 'native.handshake')
    }
    $plan = @{
        nonce    = $nonce
        scenario = $scenario
        cases    = $cases
        exclude  = @($exclude)
        budgets  = $script:prof.FrameBudgets
        watch_overlay = $scenario -eq 'overlay'
    }
    if ($gameplay) {
        $plan.throwaway_save = [bool]$ThrowawaySave
        $plan.replaced_archive = $replaced -eq 'archive'
        $plan.world_ready_seconds = $script:LoadSaveSeconds
    }
    Write-Utf8 (Join-Path $mods '_selftest\plan.json') ($plan | ConvertTo-Json -Depth 5)
    return $tableOk
}

# ------------------------------------------------------------------------------------
# Launch and watch
# ------------------------------------------------------------------------------------
function Find-GameProcess($prof, [string]$exePath, [datetime]$after) {
    foreach ($p in @(Get-Process -Name $prof.ProcessName -ErrorAction SilentlyContinue)) {
        try {
            if ($p.StartTime -lt $after.AddSeconds(-2)) { continue }
            # A Store (packaged) process can hide its path; then the name and start time decide.
            $path = $null
            try { $path = $p.Path } catch { }
            if ((-not $path) -or ($path -ieq $exePath)) { return $p }
        } catch { }
    }
    return $null
}

# Hex literals such as 0xC0000000 are negative Int32 values in PowerShell, so these
# are written in decimal.
$UInt32Mask = [int64]4294967295
$NtStatusError = [int64]3221225472   # 0xC0000000

function Format-ExitCode($code) {
    if ($null -eq $code) { return 'unknown' }
    return ('0x{0:X8}' -f ([int64]$code -band $UInt32Mask))
}

function Test-CrashExitCode($code) {
    # NTSTATUS error codes (0xC0000005 access violation, 0xC0000409 fail-fast and
    # so on) mean the process died; 0 or a small number is a normal exit.
    if ($null -eq $code) { return $true }
    return (([int64]$code -band $UInt32Mask) -ge $NtStatusError)
}

function Start-Game($ctx, [string[]]$gameArgs, [datetime]$started) {
    # Returns the game process, or $null if it never appears.
    #   steam: steam.exe -applaunch <id>. Cyberpunk2077.exe started on its own closes
    #          again (exit code 0) and hands over to Steam, and players start through Steam.
    #   store: the Store app through its AUMID (shell:AppsFolder), else the EXE directly.
    #   exe:   the EXE directly.
    $prof = $ctx.Profile
    $via = $prof.LaunchVia
    if ($ctx.GamePass) { $via = 'store' }
    if ($via -eq 'steam' -and -not $ctx.SteamRoot) { $via = 'exe' }
    if ($via -eq 'store' -and -not $ctx.StoreAumid) { $via = 'exe' }
    if ($via -eq 'exe') {
        $p = Start-Process -FilePath $ctx.ExePath -ArgumentList $gameArgs -WorkingDirectory (Split-Path $ctx.ExePath) -PassThru
        $null = $p.Handle   # keeps ExitCode readable after exit (Windows PowerShell 5.1)
        return $p
    }
    if ($via -eq 'steam') {
        $steamExe = Join-Path $ctx.SteamRoot 'steam.exe'
        Start-Process -FilePath $steamExe -ArgumentList (@('-applaunch', $prof.SteamAppId) + $gameArgs) | Out-Null
    } else {
        # Store apps take no command line through shell:AppsFolder.
        Start-Process -FilePath 'explorer.exe' -ArgumentList "shell:AppsFolder\$($ctx.StoreAumid)" | Out-Null
    }
    $until = (Get-Date).AddSeconds([int]$prof.Timeouts.StartSeconds)
    while ((Get-Date) -lt $until) {
        $p = Find-GameProcess $prof $ctx.ExePath $started
        if ($p) { $null = $p.Handle; return $p }
        Start-Sleep -Seconds 1
    }
    return $null
}

function Stop-LeftoverGame($prof, [string]$exePath, [datetime]$after) {
    # A game this launch started (or that Steam started for it) must not outlive it.
    $p = Find-GameProcess $prof $exePath $after
    if ($p) { return (Close-Game $p ([int]$prof.CloseSeconds)) }
    return $null
}

function Select-Running($processes) {
    # Windows can go on listing a process that ended long ago, while another program still
    # refers to it. It has no threads left.
    return @($processes | Where-Object { $_ -and $_.Threads.Count -gt 0 })
}

function Get-GameProcesses($prof) {
    # Every running process of the game: its EXE (whoever started it) and its helpers.
    $found = @()
    foreach ($n in (@($prof.ProcessName) + @($prof.HelperProcesses) | Where-Object { $_ })) {
        $found += @(Select-Running @(Get-Process -Name $n -ErrorAction SilentlyContinue))
    }
    return $found
}

function Wait-GameExit($prof, [int]$seconds) {
    # Waits until no process of the game is left. Returns what is still running after
    # $seconds ("name (pid N)"), or nothing. Callers wrap it in @().
    $until = (Get-Date).AddSeconds($seconds)
    while ($true) {
        $left = @(Get-GameProcesses $prof)
        if ($left.Count -eq 0) { return }
        if ((Get-Date) -ge $until) { return ($left | ForEach-Object { "$($_.ProcessName) (pid $($_.Id))" }) }
        Start-Sleep -Seconds 2
    }
}

function Wait-GameGoneBeforeLaunch($prof) {
    # A game still shutting down (from the previous launch, or left open) makes Steam
    # refuse or stall the next launch. Returns what is still running, or nothing.
    if (@(Get-GameProcesses $prof).Count -eq 0) { return }
    Write-Host "    waiting for $($prof.Name) to finish closing..."
    $left = @(Wait-GameExit $prof ([int]$prof.ExitWaitSeconds))
    if ($left.Count -eq 0 -and [int]$prof.SettleSeconds -gt 0) { Start-Sleep -Seconds ([int]$prof.SettleSeconds) }
    return $left
}

function Close-Game($proc, [int]$closeSeconds = 30) {
    if ($null -eq $proc -or $proc.HasExited) { return 'already exited' }
    # Ask again every few seconds: a game that is loading can miss the first time.
    $until = (Get-Date).AddSeconds($closeSeconds)
    while ((Get-Date) -lt $until) {
        try { $proc.Refresh(); [void]$proc.CloseMainWindow() } catch { }
        if ($proc.WaitForExit(5000)) { return 'closed (WM_CLOSE)' }
    }
    # Kill only the process this script launched.
    Stop-Process -Id $proc.Id -Force -ErrorAction SilentlyContinue
    [void]$proc.WaitForExit(10000)
    return 'killed after WM_CLOSE timed out'
}

function Invoke-Launch($ctx, [string]$scenario, [string[]]$exclude, [string[]]$dropMods, [int]$attempt) {
    $prof = $ctx.Profile
    $nonce = [guid]::NewGuid().ToString('N')
    $switched = [string]$ctx['Switched']
    $launchDir = Join-Path $ctx.RunDir ("{0}{1}-{2}" -f $scenario, $(if ($switched) { "-$switched" }), $attempt)
    New-Item -ItemType Directory -Force -Path $launchDir | Out-Null
    $stillRunning = @(Wait-GameGoneBeforeLaunch $prof)
    if ($stillRunning.Count -gt 0) {
        return [pscustomobject]@{
            Scenario = $scenario; Attempt = $attempt; Nonce = $nonce; Outcome = 'no-start'
            Note = "not launched: $($prof.Name) was still running after $($prof.ExitWaitSeconds) s ($($stillRunning -join ', '))"
            Close = ''; Relaunched = $false; TableOk = $false; Lines = @(); LastStarted = $null
            CrashZips = 0; CrashMod = $null; CrashCheck = $null; Dir = $launchDir
            Excluded = @($exclude); Dropped = @($dropMods)
        }
    }
    $tableOk = Install-Scratch $ctx.Paths $ctx.ExePath $scenario $nonce $exclude $dropMods $ctx.RunDir
    $resultsPath = Join-Path $ctx.Paths.Mods $ResultsRel

    $gameArgs = @($prof.Args)
    # The overlay check works at the game's menu. Only frame generation needs the world.
    $withSave = $Save -and $scenario -ne 'crash-restart' -and ($scenario -ne 'overlay' -or $switched -eq 'framegen')
    if ($withSave) { $gameArgs += @(Get-SaveArgs $prof $Save) }
    if ($scenario -eq 'late-boot') { $env:FABLEX_PROXY_FORCE_FALLBACK = '1' }
    $started = Get-Date
    Write-Host "    launching $($prof.Name) ($scenario, attempt $attempt)..."
    try {
        $proc = Start-Game $ctx $gameArgs $started
    } finally {
        Remove-Item Env:FABLEX_PROXY_FORCE_FALLBACK -ErrorAction SilentlyContinue
    }
    if ($null -eq $proc) {
        $lines = Read-JsonLines $resultsPath
        return [pscustomobject]@{
            Scenario = $scenario; Attempt = $attempt; Nonce = $nonce; Outcome = 'no-start'
            Note = "the game process never appeared within $($prof.Timeouts.StartSeconds) s of asking to start it"
            Close = ''; Relaunched = $false; TableOk = $tableOk; Lines = @(); LastStarted = $null
            CrashZips = 0; CrashMod = $null; CrashCheck = $null; Dir = $launchDir
            Excluded = @($exclude); Dropped = @($dropMods)
        }
    }

    $outcome = 'timeout'
    $doneAt = $null
    $note = ''
    $relaunched = $false
    $firstHeartbeatAt = $null
    $lastHeartbeat = $null
    $lastHeartbeatChange = Get-Date
    $limits = $prof.Timeouts
    $deadline = $started.AddMinutes([int]$limits.TotalMinutes)
    if ($scenario -eq 'gameplay') { $deadline = $deadline.AddSeconds($LoadSaveSeconds) }
    $lines = New-Object System.Collections.ArrayList
    $extra = @()
    $fablexExe = Join-Path (Join-Path $BundleDir 'bin') 'fablex.exe'

    while ((Get-Date) -lt $deadline) {
        Start-Sleep -Seconds 2
        $lines = Read-JsonLines $resultsPath
        $mine = @($lines | Where-Object { (Get-Prop $_ 'nonce') -eq $nonce })
        $hb = @($mine | Where-Object { $_.type -eq 'heartbeat' }) | Select-Object -Last 1
        if ($hb) {
            if ($null -eq $firstHeartbeatAt) { $firstHeartbeatAt = Get-Date }
            if ($null -eq $lastHeartbeat -or $hb.frame -ne $lastHeartbeat) {
                $lastHeartbeat = $hb.frame
                $lastHeartbeatChange = Get-Date
            }
        }
        if (@($mine | Where-Object { $_.type -eq 'done' }).Count -gt 0) {
            # The crash scenario's few cases finish on the first frame; the test plugin
            # faults on its 30th tick, so keep watching until the game dies.
            if ($scenario -ne 'crash') {
                $outcome = 'done'
                # The game is still running: look at what the checks inside it cannot see.
                if ($scenario -eq 'overlay' -and $switched) {
                    $extra += Get-SwitchedRows $proc $ctx.Paths.Mods $switched ([int]$(if ($withSave) { $prof.SettingsWaitSeconds }))
                } elseif ($scenario -eq 'overlay') {
                    $extra += Get-OverlayScreenRows $proc
                    $extra += Get-OverlayInputRows $proc $ctx.Paths.Mods
                }
                if ($scenario -eq 'full') { $extra += Get-LiveRows $fablexExe $ctx.Paths.Mods }
                if ($scenario -eq 'crash-restart') { $extra += Get-RestartRows $fablexExe $ctx.Paths.Mods $proc }
                if ($Save -and $scenario -eq 'full') { $extra += Get-SaveLoadedRows $prof $Save $proc $started $resultsPath }
                break
            }
            if ($null -eq $doneAt) { $doneAt = Get-Date }
            if (((Get-Date) - $doneAt).TotalSeconds -gt [int]$limits.CrashWaitSeconds) { $outcome = 'no-crash'; break }
        }

        if ($proc.HasExited) {
            $exitCode = $null
            try { $exitCode = $proc.ExitCode } catch { }
            # Steam can restart the game through itself; follow the new process once.
            # Steam takes a few seconds to start it, so wait for it.
            $other = $null
            if (-not $relaunched) {
                $waitUntil = (Get-Date).AddSeconds(60)
                while ((Get-Date) -lt $waitUntil) {
                    $other = Find-GameProcess $prof $ctx.ExePath $started
                    if ($other -and $other.Id -ne $proc.Id) { break }
                    $other = $null
                    Start-Sleep -Seconds 2
                }
            }
            if ($other) {
                $proc = $other
                $relaunched = $true
                $note = "The game exited (code $(Format-ExitCode $exitCode)) and Steam started it again; environment-based switches were lost."
                continue
            }
            $isCrash = Test-CrashExitCode $exitCode
            if (-not $isCrash) { $outcome = 'exited' }
            elseif ($scenario -eq 'crash') { $outcome = 'crashed-as-planned' }
            else { $outcome = 'crash' }
            $note = ($note + " Exit code $(Format-ExitCode $exitCode).").Trim()
            break
        }
        $sinceStart = ((Get-Date) - $started).TotalSeconds
        if (@($mine).Count -eq 0 -and $sinceStart -gt [int]$limits.NoBootSeconds) { $outcome = 'no-boot'; break }
        if ($null -eq $firstHeartbeatAt -and $sinceStart -gt [int]$limits.NoFramesSeconds) { $outcome = 'no-frames'; break }
        if ($firstHeartbeatAt -and ((Get-Date) - $lastHeartbeatChange).TotalSeconds -gt [int]$limits.HangSeconds) { $outcome = 'hang'; break }
    }

    $closeNote = Close-Game $proc ([int]$prof.CloseSeconds)
    $left = Stop-LeftoverGame $prof $ctx.ExePath $started
    if ($left) { $closeNote += "; another game process was still running: $left" }
    # The game's launcher and helpers can take a while longer; the next launch starts
    # only once they have gone.
    $still = @(Wait-GameExit $prof ([int]$prof.ExitWaitSeconds))
    if ($still.Count -gt 0) { $closeNote += "; still running after $($prof.ExitWaitSeconds) s: $($still -join ', ')" }
    elseif ([int]$prof.SettleSeconds -gt 0) { Start-Sleep -Seconds ([int]$prof.SettleSeconds) }
    if ($scenario -eq 'crash') {
        # The watcher writes the dump and the bundle after the game dies.
        Start-Sleep -Seconds 10
    }

    # Collect what this launch produced (stays on this PC).
    $lines = Read-JsonLines $resultsPath
    $mine = @($lines | Where-Object { (Get-Prop $_ 'nonce') -eq $nonce })
    $mine | ForEach-Object { $_ | ConvertTo-Json -Compress -Depth 6 } | Set-Content -LiteralPath (Join-Path $launchDir 'results.jsonl') -Encoding UTF8
    foreach ($f in @('bench-report.json', 'canary-report.json')) {
        $p = Join-Path (Split-Path $resultsPath) $f
        if (Test-Path -LiteralPath $p) { Copy-Item -LiteralPath $p -Destination $launchDir -Force }
    }
    $logDir = Join-Path $ctx.Paths.Mods '_runtime\logs'
    if (Test-Path -LiteralPath $logDir) { Copy-Item -LiteralPath $logDir -Destination (Join-Path $launchDir 'logs') -Recurse -Force }
    $crashDir = Join-Path $ctx.Paths.Mods '_runtime\crash_reports'
    $crashZips = @()
    if (Test-Path -LiteralPath $crashDir) {
        $crashZips = @(Get-ChildItem -LiteralPath $crashDir -Filter 'crash_report_*.zip' -ErrorAction SilentlyContinue |
                Where-Object { $_.LastWriteTime -ge $started })
        if ($crashZips.Count -gt 0) {
            New-Item -ItemType Directory -Force -Path (Join-Path $launchDir 'crash_reports') | Out-Null
            $crashZips | ForEach-Object { Copy-Item -LiteralPath $_.FullName -Destination (Join-Path $launchDir 'crash_reports') -Force }
        }
    }

    # Which case or test mod was running when the game died.
    $settled = @{}
    foreach ($l in $mine) { if ($l.type -eq 'case' -and $l.status -ne 'started') { $settled[$l.id] = $true } }
    $lastStarted = $null
    foreach ($l in $mine) { if ($l.type -eq 'case' -and $l.status -eq 'started' -and -not $settled.ContainsKey($l.id)) { $lastStarted = $l.id } }
    $crashMod = $null
    if ($crashZips.Count -gt 0) {
        $crashMod = Get-CrashAttribution ($crashZips | Sort-Object LastWriteTime | Select-Object -Last 1).FullName
    }

    return [pscustomobject]@{
        Scenario    = $scenario
        Attempt     = $attempt
        Nonce       = $nonce
        Outcome     = $outcome
        Note        = $note
        Close       = $closeNote
        Relaunched  = $relaunched
        TableOk     = $tableOk
        Lines       = $mine
        LastStarted = $lastStarted
        CrashZips   = $crashZips.Count
        CrashMod    = $crashMod
        CrashCheck  = if ($crashZips.Count -gt 0) { Test-CrashBundle ($crashZips | Sort-Object LastWriteTime | Select-Object -Last 1).FullName } else { $null }
        Dir         = $launchDir
        Extra       = $extra
        Excluded    = @($exclude)
        Dropped     = @($dropMods)
    }
}

function Open-Zip([string]$zip) {
    Add-Type -AssemblyName System.IO.Compression.FileSystem
    return [System.IO.Compression.ZipFile]::OpenRead($zip)
}

function Get-CrashAttribution([string]$zip) {
    try {
        $z = Open-Zip $zip
        try {
            $e = $z.GetEntry('attribution.json')
            if ($null -eq $e) { return $null }
            $sr = New-Object System.IO.StreamReader($e.Open())
            $j = $sr.ReadToEnd() | ConvertFrom-Json
            $sr.Dispose()
            # FableExt's crashwatch names the mod in mod_id, Sledgehammer's in owner.
            return (Get-Prop $j 'mod_id' (Get-Prop $j 'owner'))
        } finally { $z.Dispose() }
    } catch { return $null }
}

function Test-CrashBundle([string]$zip) {
    $need = @('crash.dmp', 'attribution.json', 'load_order.json', 'mod_graph.json', 'domains.json', 'environment.json', 'recent_logs.jsonl')
    try {
        $z = Open-Zip $zip
        try {
            $names = @($z.Entries | ForEach-Object { $_.FullName })
            $missing = @($need | Where-Object { $names -notcontains $_ })
            $dmp = $z.GetEntry('crash.dmp')
            $dmpSize = if ($dmp) { $dmp.Length } else { 0 }
            return [pscustomobject]@{ Missing = $missing; DumpBytes = $dmpSize }
        } finally { $z.Dispose() }
    } catch { return [pscustomobject]@{ Missing = @('(zip unreadable)'); DumpBytes = 0 } }
}

# ------------------------------------------------------------------------------------
# Scenario evaluation: turns launches into report rows
# ------------------------------------------------------------------------------------
function New-Row([string]$scenario, [string]$id, [string]$status, [string]$detail, [bool]$canary = $false, [string]$title = '') {
    return [pscustomobject]@{ Scenario = $scenario; Id = $id; Status = $status; Detail = $detail; Canary = $canary; Title = $title }
}

function Get-CaseRows($launch) {
    $rows = @()
    $final = [ordered]@{}
    $planned = @()
    foreach ($l in $launch.Lines) {
        if ($l.type -eq 'run_start') { $planned = @($l.cases) }
        if ($l.type -eq 'case' -and $l.status -ne 'started' -and -not $final.Contains($l.id)) { $final[$l.id] = $l }
    }
    foreach ($id in $planned) {
        if ($final.Contains($id)) {
            $l = $final[$id]
            $rows += New-Row $launch.Scenario $id $l.status (Get-Prop $l 'detail' '') ([bool](Get-Prop $l 'canary' $false))
        } else {
            # A planned case with no result from this run's nonce is a failure.
            $why = 'no result'
            if ($launch.Outcome -ne 'done') { $why = "no result (game outcome: $($launch.Outcome); $($launch.Note))" }
            if ($launch.LastStarted -eq $id) { $why = "running when the game stopped ($($launch.Outcome))" }
            $rows += New-Row $launch.Scenario $id 'FAIL' $why
        }
    }
    return , $rows
}

function Get-BenchCompareRow([string]$fablex, [string]$report, [string]$history) {
    # What stopped working since the last good run in this game.
    if (-not (Test-Path -LiteralPath $report)) { return New-Row 'gameplay' 'bench.compare' 'FAIL' 'the game wrote no gameplay report' }
    $out = (Invoke-Tool $fablex @('bench', 'compare', $report, '--history', $history, '--json')) -join "`n"
    if (@(0, 2) -notcontains $LASTEXITCODE) { return New-Row 'gameplay' 'bench.compare' 'FAIL' "fablex bench compare failed (exit code $LASTEXITCODE)" }
    $c = $out | ConvertFrom-Json
    $detail = if (@($c.regressions).Count -gt 0) { "stopped working: $(@($c.regressions) -join '; ')" }
    elseif ($null -eq (Get-Prop $c 'baseline_build')) { 'no earlier good run to compare with' }
    else { "nothing stopped working; newly passing: $(@($c.progress).Count), not checked this time: $(@($c.not_checked).Count)" }
    if (Get-Prop $c 'frame_cost') { $detail += "; FableExt's cost per frame: $($c.frame_cost)" }
    if ($c.saved) { $detail += '; saved as the last good run' }
    return New-Row 'gameplay' 'bench.compare' ($(if (@($c.regressions).Count -gt 0) { 'FAIL' } else { 'PASS' })) $detail
}

function Get-CrashDiedRow($launch, [bool]$mayHang) {
    # Some games' own crash reporter freezes the game instead of closing it (Cyberpunk does),
    # which the watcher sees as a hang once the heartbeats stop. Others catch the crash, show
    # a window and then exit with a code of their own (Unreal Engine: 3). That looks like a
    # normal exit, so it counts only with a crash report that blames the test plugin.
    $blamed = $launch.CrashMod -eq 'fablex_selftest_native'
    $died = $launch.Outcome -eq 'crashed-as-planned' -or ($mayHang -and $launch.Outcome -eq 'hang') -or
        ($launch.Outcome -eq 'exited' -and $blamed)
    $detail = "outcome: $($launch.Outcome)"
    if ($died -and $launch.Outcome -eq 'exited') { $detail += ' after a crash that the game caught itself' }
    return New-Row 'crash' 'crash.game_died' ($(if ($died) { 'PASS' } else { 'FAIL' })) $detail
}

function Get-LiveRows([string]$fablex, [string]$mods) {
    # Talks to the running game the way a mod author does (fablex live).
    $rows = @()
    $title = @{
        'live.status' = 'fablex live reaches the running game'
        'live.lua'    = 'fablex live runs Lua in the running game'
        'live.watch'  = 'fablex live follows a value while the game runs'
        'live.reload' = 'fablex live reloads a mod'
    }
    $out = (Invoke-Tool $fablex @('live', 'status', '--game', $mods, '--json') -withNotes) -join "`n"
    if ($LASTEXITCODE -ne 0) { return New-Row 'full' 'live.status' 'FAIL' $out $false $title['live.status'] }
    $s = $out | ConvertFrom-Json
    $names = @($s.mods | ForEach-Object { $_.mod })
    $ok = [int64]$s.stats.frame -gt 0 -and $names -contains 'fablex_selftest_lua'
    $rows += New-Row 'full' 'live.status' ($(if ($ok) { 'PASS' } else { 'FAIL' })) `
        "frame $($s.stats.frame), $($names.Count) Lua mods, an answer takes $($s.answer_ms) ms" $false $title['live.status']

    $out = (Invoke-Tool $fablex @('live', 'lua', '6 * 7', '--mod', 'fablex_selftest_lua', '--game', $mods, '--json') -withNotes) -join "`n"
    $rows += New-Row 'full' 'live.lua' ($(if ($LASTEXITCODE -eq 0 -and $out.Trim() -eq '42') { 'PASS' } else { 'FAIL' })) "6 * 7 = $out" $false $title['live.lua']

    # A new value at every look, so the values must be 1, 2 and 3.
    $code = '_selftest_looks = (_selftest_looks or 0) + 1; return _selftest_looks'
    $seen = @(Invoke-Tool $fablex @('live', 'watch', $code, '--mod', 'fablex_selftest_lua', '--every-ms', '0', '--changes', '3', '--game', $mods) -withNotes) -join ', '
    $rows += New-Row 'full' 'live.watch' ($(if ($LASTEXITCODE -eq 0 -and $seen -eq '1, 2, 3') { 'PASS' } else { 'FAIL' })) "values: $seen" $false $title['live.watch']

    $out = (Invoke-Tool $fablex @('live', 'reload', 'fablex_selftest_lua', '--game', $mods) -withNotes) -join "`n"
    $reloaded = $LASTEXITCODE -eq 0
    if ($reloaded) {
        # A reload starts the mod afresh, so the counter from above is gone.
        $left = (Invoke-Tool $fablex @('live', 'lua', '_selftest_looks == nil', '--mod', 'fablex_selftest_lua', '--game', $mods, '--json') -withNotes) -join "`n"
        $reloaded = $LASTEXITCODE -eq 0 -and $left.Trim() -eq 'true'
        $out += " Started afresh: $left"
    }
    $rows += New-Row 'full' 'live.reload' ($(if ($reloaded) { 'PASS' } else { 'FAIL' })) $out $false $title['live.reload']
    return $rows
}

function Get-RestartRows([string]$fablex, [string]$mods, $proc) {
    # The start after the planned crash: the test plugin is still set to crash on its 30th
    # tick, so the game only gets far when FableExt leaves the plugin out.
    $log = Read-SharedText (Join-Path $mods '_runtime\logs\fablex.jsonl')
    $line = @($log -split "`n" | Where-Object { $_ -match 'FX-W432' -and $_ -match 'fablex_selftest_native' }).Count -gt 0
    $rows = @(New-Row 'crash' 'crash.plugin_left_out' ($(if ($line) { 'PASS' } else { 'FAIL' })) ($(if ($line) { 'FX-W432 names the test plugin' } else { 'no FX-W432 for the test plugin in the log' })))
    $frame = 0
    $until = (Get-Date).AddSeconds(60)
    while ($frame -lt 300 -and -not $proc.HasExited -and (Get-Date) -lt $until) {
        $out = (Invoke-Tool $fablex @('live', 'status', '--game', $mods, '--json')) -join "`n"
        if ($LASTEXITCODE -eq 0) { $frame = [int64]($out | ConvertFrom-Json).stats.frame }
        Start-Sleep -Milliseconds 500
    }
    $rows += New-Row 'crash' 'crash.restart_runs' ($(if ($frame -ge 300 -and -not $proc.HasExited) { 'PASS' } else { 'FAIL' })) "the next start got to frame $frame"
    return $rows
}

function Get-RestartResult($launch) {
    # The row for a start after the crash that never got as far as its checks. When it did,
    # its own rows (Extra) say everything.
    if ($launch.Outcome -eq 'done') { return }
    # A game that does not start again says nothing about FableExt.
    $status = if ($launch.Outcome -eq 'no-start') { 'SKIP' } else { 'FAIL' }
    return New-Row 'crash' 'crash.restart_runs' $status "outcome: $($launch.Outcome) $($launch.Note)"
}

function Stop-CrashReporter([string]$gameDir, [datetime]$after) {
    # A crash reporter that the game opened keeps Steam from starting the game again. Only
    # programs from the game's folder that started after this launch.
    $root = $gameDir.TrimEnd('\', '/') + [System.IO.Path]::DirectorySeparatorChar
    foreach ($p in @(Get-Process -ErrorAction SilentlyContinue)) {
        try {
            if ($p.Path -and $p.Path.StartsWith($root, [StringComparison]::OrdinalIgnoreCase) -and $p.StartTime -ge $after) {
                Write-Host "    closing $($p.ProcessName), which the crash opened"
                Stop-Process -Id $p.Id -Force
            }
        } catch { }
    }
}

function Get-ScenarioRows($scenario, $launches, $ctx) {
    $rows = @()
    $last = $launches[-1]
    switch ($scenario) {
        'crash' {
            $first = $launches[0]
            $rows += Get-CrashDiedRow $first ([bool]$ctx.Profile.CrashMayHang)
            if ($first.CrashCheck) {
                $ok = ($first.CrashCheck.Missing.Count -eq 0) -and ($first.CrashCheck.DumpBytes -gt 0)
                $detail = "dump $([math]::Round($first.CrashCheck.DumpBytes / 1MB, 1)) MB"
                if ($first.CrashCheck.Missing.Count -gt 0) { $detail += "; missing: $($first.CrashCheck.Missing -join ', ')" }
                $rows += New-Row $scenario 'crash.bundle_written' ($(if ($ok) { 'PASS' } else { 'FAIL' })) $detail
                $attrOk = $first.CrashMod -eq 'fablex_selftest_native'
                $rows += New-Row $scenario 'crash.attributed_to_mod' ($(if ($attrOk) { 'PASS' } else { 'FAIL' })) $(if ($first.CrashMod) { "attribution: $($first.CrashMod)" } else { 'the crash report names no mod' })
            } else {
                $rows += New-Row $scenario 'crash.bundle_written' 'FAIL' 'no crash_report_*.zip written'
                $rows += New-Row $scenario 'crash.attributed_to_mod' 'FAIL' 'no crash bundle'
            }
            foreach ($r in (Get-CaseRows $first)) { if ($r.Status -ne 'FAIL' -or $r.Detail -notlike 'no result*') { $rows += $r } }
            if ($launches.Count -gt 1) { $rows += @(Get-RestartResult $last) }
            else { $rows += New-Row $scenario 'crash.restart_runs' 'SKIP' 'not tried, because no crash report blames the test plugin' }
        }
        'gamepass' {
            $log = Join-Path $last.Dir 'logs\fablex.jsonl'
            $text = if (Test-Path -LiteralPath $log) { Get-Content -LiteralPath $log -Raw } else { '' }
            $refused = $text -match 'FX-E502'
            $rows += New-Row $scenario 'gamepass.refused' ($(if ($refused) { 'PASS' } else { 'FAIL' })) ($(if ($refused) { 'FX-E502 logged, no mods loaded' } else { 'FX-E502 not found in the runtime log' }))
            $ran = @($last.Lines | Where-Object { $_.type -eq 'run_start' }).Count -gt 0
            $rows += New-Row $scenario 'gamepass.no_selftest' ($(if (-not $ran) { 'PASS' } else { 'FAIL' })) ($(if ($ran) { 'runtime armed on a Store build' } else { 'runtime stayed off' }))
        }
        default {
            foreach ($l in $launches) {
                if ($l.Attempt -gt 1 -or $launches.Count -eq 1) {
                    $rows += Get-CaseRows $l
                }
            }
            if ($launches.Count -gt 1) {
                $c = $launches[0]
                $culprit = if ($c.CrashMod) { "test mod $($c.CrashMod)" } elseif ($c.LastStarted) { "case $($c.LastStarted)" } else { 'unknown' }
                $rows += New-Row $scenario 'launch.first_attempt' 'FAIL' "game $($c.Outcome) on the first launch; running: $culprit; relaunched without it"
            }
            if ($scenario -eq 'late-boot') {
                $s0 = @($last.Lines | Where-Object { $_.type -eq 'case' -and $_.id -eq 'boot.stage0' -and $_.status -eq 'PASS' }) | Select-Object -First 1
                $detail = Get-Prop $s0 'detail' ''
                if ($last.Relaunched) {
                    $rows += New-Row $scenario 'late_boot.fallback_thread' 'SKIP' 'Steam relaunched the game, which dropped the switch that forces the fallback thread'
                } elseif ($detail -match 'proxy boot path=fallback-thread') {
                    $rows += New-Row $scenario 'late_boot.fallback_thread' 'PASS' 'booted from the fallback thread'
                } else {
                    if (-not $detail) { $detail = 'no boot.stage0 result from this launch' }
                    $rows += New-Row $scenario 'late_boot.fallback_thread' 'FAIL' "boot path: $detail"
                }
            }
        }
    }
    if ($scenario -eq 'gameplay') {
        $rows += Get-BenchCompareRow (Join-Path $BundleDir 'bin\fablex.exe') (Join-Path $last.Dir 'bench-report.json') $BenchHistory
    }
    if (@('full', 'late-boot', 'overlay') -contains $scenario) {
        $log = Join-Path $last.Dir 'logs\fablex.jsonl'
        $rows += Get-ClosingRow $last $(if (Test-Path -LiteralPath $log) { Get-Content -LiteralPath $log -Raw } else { '' })
    }
    if ($Runtime -eq 'sledgehammer' -and $scenario -ne 'gamepass') {
        # The run only counts for the runtime that ships if FableExt really booted on it:
        # FX-I001 names the runtime, FX-W004 means it fell back to its own plumbing.
        # The crash scenario's own start is its first; the game may not start again after it.
        $log = Join-Path $(if ($scenario -eq 'crash') { $launches[0].Dir } else { $last.Dir }) 'logs\fablex.jsonl'
        $text = if (Test-Path -LiteralPath $log) { Get-Content -LiteralPath $log -Raw } else { '' }
        $onSh = $text -match [regex]::Escape('"runtime":"sledgehammer"')
        $fellBack = $text -match 'FX-W004'
        $ok = $onSh -and -not $fellBack
        $detail = if ($ok) { 'FX-I001 runtime=sledgehammer' } elseif ($fellBack) { 'FX-W004: fell back to the fablex runtime' } elseif ($text) { 'FX-I001 did not name the sledgehammer runtime' } else { 'no runtime log' }
        $rows += New-Row $scenario 'runtime.sledgehammer' ($(if ($ok) { 'PASS' } else { 'FAIL' })) $detail
    }
    foreach ($l in $launches) {
        $rows += @(Get-Prop $l 'Extra' @())
        if ($l.Note) { $rows += New-Row $scenario 'launch.note' 'SKIP' $l.Note }
    }
    return , $rows
}

# ------------------------------------------------------------------------------------
# Checks from outside the running game
# ------------------------------------------------------------------------------------
function Initialize-ScreenCheck {
    if ('FablexScreenCheck' -as [type]) { return }
    Add-Type -TypeDefinition (Get-Content -LiteralPath (Join-Path $script:BundleDir 'screen-check.cs') -Raw)
}

function Initialize-InputDriver {
    if ('FablexInput' -as [type]) { return }
    Add-Type -TypeDefinition (Get-Content -LiteralPath (Join-Path $script:BundleDir 'input-driver.cs') -Raw)
}

function Get-OverlayView($proc) {
    # 'visible' when the two coloured lines of the test panel are on screen, 'missing' when
    # they are not, 'unreadable' when Windows gives no picture of the game (exclusive
    # fullscreen can do that). The picture is only counted, never saved.
    $proc.Refresh()
    $view = [FablexScreenCheck]::Look($proc.MainWindowHandle, $true)
    # Another window can cover the game: ask for the game's own picture.
    if ($view -ne 'visible') {
        $own = [FablexScreenCheck]::Look($proc.MainWindowHandle, $false)
        if ($own -eq 'visible' -or $view -eq 'unreadable') { $view = $own }
    }
    return $view
}

function Wait-OverlayView($proc, [int]$seconds) {
    # Waits until the overlay is visible; returns the last view.
    $until = (Get-Date).AddSeconds($seconds)
    while ($true) {
        if ($proc.HasExited) { return 'missing' }
        $view = Get-OverlayView $proc
        if ($view -eq 'visible' -or (Get-Date) -ge $until) { return $view }
        Start-Sleep -Milliseconds 500
    }
}

function New-OverlayRow([string]$id, [string]$view, [string]$detail) {
    $status = @{ visible = 'PASS'; missing = 'FAIL'; unreadable = 'SKIP' }[$view]
    if ($view -eq 'unreadable') { $detail = 'Windows gave no picture of the game window (exclusive fullscreen?); set the game to borderless' }
    return New-Row 'overlay' $id $status $detail
}

function Get-OverlayScreenRows($proc) {
    Write-Host '    looking for the overlay on the screen; please leave the game in front...'
    try { Initialize-ScreenCheck } catch {
        return New-Row 'overlay' 'overlay.on_screen' 'SKIP' "Windows could not run the screen check: $($_.Exception.Message)"
    }
    $view = Wait-OverlayView $proc 10
    New-OverlayRow 'overlay.on_screen' $view "test panel $view in the game window"
    if ($view -ne 'visible') { return }

    $looks = 40
    $seen = 0
    for ($i = 0; $i -lt $looks; $i++) {
        if ((Get-OverlayView $proc) -eq 'visible') { $seen++ }
        Start-Sleep -Milliseconds 100
    }
    New-OverlayRow 'overlay.steady' ($(if ($seen -eq $looks) { 'visible' } else { 'missing' })) "visible in $seen of $looks pictures"

    [FablexScreenCheck]::Minimise($proc.MainWindowHandle)
    Start-Sleep -Seconds 4
    $wasMinimised = [FablexScreenCheck]::IsMinimised($proc.MainWindowHandle)
    [FablexScreenCheck]::Restore($proc.MainWindowHandle)
    if (-not $wasMinimised) {
        New-Row 'overlay' 'overlay.after_minimise' 'SKIP' 'the game window did not minimise'
        return
    }
    $view = Wait-OverlayView $proc 30
    New-OverlayRow 'overlay.after_minimise' $view "test panel $view after the game was minimised and restored"
}

function Read-OverlayState([string]$mods) {
    # What the overlay does right now, written by FableExt about ten times a second.
    try { return (Read-SharedText (Join-Path $mods '_runtime\selftest\overlay.json')) | ConvertFrom-Json } catch { return $null }
}

function Wait-OverlayState([string]$mods, [scriptblock]$until, [int]$seconds = 5) {
    # Waits until $until holds for the state ($_). Returns the last state and whether it held.
    $end = (Get-Date).AddSeconds($seconds)
    $state = $null
    while ($true) {
        $new = Read-OverlayState $mods
        if ($null -ne $new) {
            $state = $new
            if (@($state | Where-Object $until).Count -gt 0) { return @{ Ok = $true; State = $state } }
        }
        if ((Get-Date) -ge $end) { return @{ Ok = $false; State = $state } }
        Start-Sleep -Milliseconds 100
    }
}

function Get-OverlayInputRows($proc, [string]$mods) {
    # Uses the overlay like a player: presses keys, types, moves the mouse and resizes the
    # window. The game says what arrived. Results have the IDs of the questions they answer.
    $ids = [System.Collections.ArrayList]@('notice.mods_off', 'menu.f10', 'console.opens', 'console.typing', 'console.history', 'console.mouse',
        'console.closes', 'display.resize', 'input.button_outside')
    $row = { param($id, $ok, $detail) New-Row 'overlay' $id $(if ($ok) { 'PASS' } else { 'FAIL' }) "automatic: $detail" }
    $skipRest = { param($from, $why) foreach ($id in $ids[$ids.IndexOf($from)..($ids.Count - 1)]) { New-Row 'overlay' $id 'SKIP' $why } }

    $s = (Wait-OverlayState $mods { $_.attached -and $_.drawn -gt 0 } 10).State
    if ($null -eq $s) { & $skipRest 'notice.mods_off' 'FableExt wrote no overlay state'; return }
    # The two broken test mods cause this message (FX-E407).
    & $row 'notice.mods_off' (@($s.notices) -contains 'FX-E407') "messages drawn: $(@($s.notices) -join ', ')"

    try { Initialize-InputDriver } catch {
        & $skipRest 'menu.f10' "Windows could not run the input check: $($_.Exception.Message)"
        return
    }
    $proc.Refresh()
    $window = $proc.MainWindowHandle
    if (-not [FablexInput]::BringToFront($window)) {
        & $skipRest 'menu.f10' 'the game window did not come to the front'
        return
    }
    Write-Host '    pressing keys and moving the mouse in the game; please leave keyboard and mouse alone...'

    # The menu.
    [void][FablexInput]::Tap(0x79)
    $menu = Wait-OverlayState $mods { @($_.open) -contains 'fablex.settings' -and $_.windows_drawn -gt 0 }
    if (-not $menu.Ok) {
        & $row 'menu.f10' $false 'F10 did not open the menu'
    } else {
        Start-Sleep -Milliseconds 500
        $wide = [double](Read-OverlayState $mods).cut_off
        [void][FablexInput]::Tap(0x1B)
        $shut = Wait-OverlayState $mods { @($_.open).Count -eq 0 }
        $detail = if ($wide -gt 1) { "$([int]$wide) pixels of its text are cut off" } elseif (-not $shut.Ok) { 'Escape did not close it' } else { 'opened, all text fits, closed with Escape' }
        & $row 'menu.f10' ($wide -le 1 -and $shut.Ok) $detail
    }

    # The console: open it, type, bring the line back, scroll, close it.
    [void][FablexInput]::TapPlace(0x29)
    $open = Wait-OverlayState $mods { @($_.open) -contains 'fablex.console' -and $_.windows_drawn -gt 0 -and $_.keyboard_taken -and $_.mouse_taken }
    if (-not $open.Ok) {
        & $row 'console.opens' $false 'the key left of 1 did not open the console'
        foreach ($id in 'console.typing', 'console.history', 'console.mouse', 'console.closes') { New-Row 'overlay' $id 'SKIP' 'the console did not open' }
    } else {
        & $row 'console.opens' $true 'the key left of 1 opened it'
        Start-Sleep -Milliseconds 500
        $before = Read-OverlayState $mods
        # Often enough to fill a console on a 4K screen, so that there is something to scroll.
        foreach ($i in 1..15) {
            foreach ($c in 'HELP'.ToCharArray()) { [void][FablexInput]::Tap([int]$c) }
            [void][FablexInput]::Tap(0x0D)
            Start-Sleep -Milliseconds 150
        }
        $typed = Wait-OverlayState $mods { $_.console_last_line -eq 'help' }
        $leak = [long]$typed.State.keys_to_game - [long]$before.keys_to_game
        $detail = if (-not $typed.Ok) { "the console did not run the typed line (it has '$($typed.State.console_last_line)')" } elseif ($leak) { "the game saw $leak of the key presses" } else { 'help ran, and the game saw none of the keys' }
        & $row 'console.typing' ($typed.Ok -and $leak -eq 0) $detail

        [void][FablexInput]::Tap(0x26)
        $back = Wait-OverlayState $mods { $_.console_input -eq 'help' }
        & $row 'console.history' $back.Ok "after the Up arrow the input line says '$($back.State.console_input)'"
        # Run it, so that the input line is empty again.
        [void][FablexInput]::Tap(0x0D)
        [void](Wait-OverlayState $mods { $_.console_input -eq '' })

        $before = Read-OverlayState $mods
        # Over the console, also when it kept its size from a smaller picture of the game.
        [void][FablexInput]::MoveInside($window, 0.1, 0.1)
        foreach ($i in 1..10) { [void][FablexInput]::MoveBy(2, 1); Start-Sleep -Milliseconds 20 }
        foreach ($i in 1..5) { [void][FablexInput]::Wheel(1); Start-Sleep -Milliseconds 50 }
        $scrolled = Wait-OverlayState $mods { -not $_.console_at_bottom }
        $leak = [long]$scrolled.State.mouse_to_game - [long]$before.mouse_to_game
        $detail = if (-not $scrolled.Ok) { 'the wheel did not scroll the console' } elseif ($leak) { "the game saw $leak mouse movements" } else { 'the console scrolled, and the game saw none of it' }
        & $row 'console.mouse' ($scrolled.Ok -and $leak -eq 0) $detail
    }

    # Another size, with the console still open. A game that fills one monitor also gets an
    # outside this way, for the check of the mouse button.
    $place = [FablexInput]::Place($window)
    $old = Read-OverlayState $mods
    $smaller = @($place[0], $place[1], [int]($place[2] * 0.75), [int]($place[3] * 0.75))
    [void][FablexInput]::SetPlace($window, $smaller)
    $resized = Wait-OverlayState $mods { $_.width -ne $old.width -or $_.height -ne $old.height } 8
    if ($resized.Ok) {
        $still = Wait-OverlayState $mods { $_.windows_drawn -gt 0 }
        $size = "$($resized.State.width)x$($resized.State.height)"
    }

    if ($open.Ok) {
        [void][FablexInput]::Tap(0x1B)
        $shut = Wait-OverlayState $mods { @($_.open).Count -eq 0 -and -not $_.keyboard_taken -and -not $_.mouse_taken }
        # F13 does nothing in games. It must arrive now, and so must the mouse.
        [void][FablexInput]::Tap(0x7C)
        foreach ($i in 1..5) { [void][FablexInput]::MoveBy(2, 1); Start-Sleep -Milliseconds 20 }
        $given = Wait-OverlayState $mods { $_.keys_to_game -gt $shut.State.keys_to_game -and $_.mouse_to_game -gt $shut.State.mouse_to_game }
        $detail = if (-not $shut.Ok) { 'Escape did not close the console' } elseif (-not $given.Ok) { 'keys or mouse did not reach the game afterwards' } else { 'closed with Escape, and the game gets keys and mouse again' }
        & $row 'console.closes' ($shut.Ok -and $given.Ok) $detail
    }

    # The console covers the test panel, so look for the panel once it is closed.
    if ($resized.Ok) { $view = Wait-OverlayView $proc 10 }

    Get-ButtonOutsideRow $window $mods

    [void][FablexInput]::SetPlace($window, $place)
    if (-not $resized.Ok) {
        New-Row 'overlay' 'display.resize' 'SKIP' 'the game kept its picture size when its window was made smaller'
        return
    }
    $full = Wait-OverlayState $mods { $_.width -eq $old.width -and $_.height -eq $old.height } 8
    $again = Wait-OverlayView $proc 10
    $detail = "overlay $view at $size, $again at $($full.State.width)x$($full.State.height) again"
    if ($view -eq 'unreadable' -or $again -eq 'unreadable') {
        New-Row 'overlay' 'display.resize' 'SKIP' 'Windows gave no picture of the game window'
    } else {
        & $row 'display.resize' ($view -eq 'visible' -and $again -eq 'visible' -and $full.Ok -and (-not $open.Ok -or $still.Ok)) $detail
    }
}

function Get-SwitchedRows($proc, [string]$mods, [string]$switched, [int]$wait = 0) {
    # The overlay in a game started with frame generation, upscaling or HDR on.
    # $wait: how long the game gets to load the save, because some games only generate frames
    # in the world and not in their menus.
    $row = { param($id, $ok, $detail) New-Row 'overlay' $id $(if ($ok) { 'PASS' } else { 'FAIL' }) "automatic: $detail" }
    if ($wait -gt 0) {
        Write-Host "    giving the game $wait s to load the save..."
        Start-Sleep -Seconds $wait
    }
    try { Initialize-ScreenCheck; Initialize-InputDriver } catch { return New-Row 'overlay' 'launch.note' 'SKIP' "Windows could not run the checks: $($_.Exception.Message)" }
    if ($proc.HasExited) { return New-Row 'overlay' "overlay.$switched" 'FAIL' 'the game closed' }
    $proc.Refresh()
    $window = $proc.MainWindowHandle
    [void][FablexInput]::BringToFront($window)
    $view = Wait-OverlayView $proc 10
    $looks = 40
    $seen = 0
    $first = Read-OverlayState $mods
    $watch = [System.Diagnostics.Stopwatch]::StartNew()
    for ($i = 0; $i -lt $looks; $i++) {
        if ((Get-OverlayView $proc) -eq 'visible') { $seen++ }
        Start-Sleep -Milliseconds 100
    }
    $last = Read-OverlayState $mods
    $rate = [int](([long](Get-Prop $last 'drawn' 0) - [long](Get-Prop $first 'drawn' 0)) / $watch.Elapsed.TotalSeconds)
    $where = if ($wait -gt 0) { 'in the save' } else { "at the game's menu" }
    $steady = "visible in $seen of $looks pictures, $rate drawn per second, $where"

    # The console: it opens, takes typing and is drawn. The Escape at the end closes it.
    $typed = @{ Ok = $false }
    if ([FablexInput]::BringToFront($window)) {
        Write-Host '    typing into the console; please leave keyboard and mouse alone...'
        [void][FablexInput]::TapPlace(0x29)
        $open = Wait-OverlayState $mods { @($_.open) -contains 'fablex.console' -and $_.windows_drawn -gt 0 -and $_.keyboard_taken }
        if ($open.Ok) {
            foreach ($c in 'MODS'.ToCharArray()) { [void][FablexInput]::Tap([int]$c) }
            [void][FablexInput]::Tap(0x0D)
            $typed = Wait-OverlayState $mods { $_.console_last_line -eq 'mods' }
        }
        if ($open.Ok) { [void][FablexInput]::Tap(0x1B) }
        [void](Wait-OverlayState $mods { @($_.open).Count -eq 0 })
        # The console covers the test panel, so look for the panel once it is closed.
        $afterwards = Wait-OverlayView $proc 5
        $console = if (-not $open.Ok) { 'the console did not open' } elseif (-not $typed.Ok) { 'the console did not run the typed line' } else { "the console ran a typed line, overlay $afterwards afterwards" }
    } else {
        $afterwards = 'unreadable'
        $console = 'the game window did not come to the front'
    }
    $s = Wait-OverlayState $mods { @($_.open).Count -eq 0 }
    $drawing = [long](Get-Prop $s.State 'drawn' 0) -gt [long](Get-Prop $last 'drawn' 0) -and -not $proc.HasExited

    if ($switched -eq 'framegen') {
        if ($view -eq 'unreadable') { New-OverlayRow 'overlay.visible_fg_on' $view '' }
        else { & $row 'overlay.visible_fg_on' ($seen -eq $looks) $steady }
        & $row 'overlay.game_ok_fg_on' $drawing $(if ($drawing) { 'the game kept running and drawing (nobody judged its looks)' } else { 'the game stopped drawing' })
        if ($afterwards -eq 'unreadable') { New-Row 'overlay' 'console.fg_on' 'SKIP' $console }
        else { & $row 'console.fg_on' ($typed.Ok -and $afterwards -eq 'visible') $console }
        return
    }
    $ok = $seen -eq $looks -and $typed.Ok -and $afterwards -eq 'visible'
    if ($switched -eq 'upscaling') {
        if ($view -eq 'unreadable') { New-OverlayRow 'display.upscaling' $view '' }
        else { & $row 'display.upscaling' $ok "$steady; $console" }
    }
    if ($switched -eq 'hdr') {
        # Windows turns an HDR picture into an ordinary one before the script sees it, so
        # missing colours there can be Windows' doing: a person must look then.
        if (-not (Get-Prop $last 'hdr' $false)) { New-Row 'overlay' 'display.hdr' 'SKIP' 'the game did not draw in HDR (is HDR on in Windows?)' }
        elseif ($ok) { & $row 'display.hdr' $true "colours found in the HDR picture; $steady; $console" }
        else { New-Row 'overlay' 'display.hdr' 'SKIP' "the script could not judge the HDR picture: $steady; $console" }
    }
}

function Invoke-SwitchedLaunches($ctx) {
    # Starts the game with the settings switched on and looks at the overlay. The caller puts
    # the player's settings back.
    $prof = $ctx.Profile
    $file = Expand-ProfilePath ([string]$prof.SettingsFile)
    # As the game left it after the start before this one, in the format this version writes.
    $base = Read-SharedText $file
    foreach ($run in @('framegen', 'upscaling', 'hdr' | Where-Object { $prof.SwitchedSettings.ContainsKey($_) })) {
        [void](Wait-GameGoneBeforeLaunch $prof)
        $key, $want = $prof.SwitchedSettings[$run]
        Write-Utf8 $file (Set-Setting $base $key $want)
        $ctx['Switched'] = $run
        try { $l = Invoke-Launch $ctx 'overlay' @() @() 1 } finally { $ctx.Remove('Switched') }
        Add-Content -LiteralPath (Join-Path $ctx.RunDir 'orchestrator.log') -Value ("launch overlay with $run on: outcome=$($l.Outcome) note=$($l.Note) close=$($l.Close)")
        Write-Host "    outcome with $($run): $($l.Outcome) $($l.Note)"
        # A game that does not know a value, or can't use it here, puts another one in its file.
        # The number after the @ is a place in a list that depends on the graphics card.
        $now = Get-Setting (Read-SharedText $file) $key
        if ($l.Outcome -ne 'done') {
            New-Row 'overlay' "overlay.start_with_$run" 'FAIL' "with $run on the game did not finish the checks ($($l.Outcome); $($l.Note))"
        } elseif (($now -replace '@.*$') -ne ($want -replace '@.*$')) {
            New-Row 'overlay' "overlay.start_with_$run" 'SKIP' "the game changed the setting to $now, so nothing was checked with it"
        } else { @(Get-Prop $l 'Extra' @()) }
    }
}

function Get-ButtonOutsideRow([IntPtr]$window, [string]$mods) {
    $title = 'input.button_outside'
    $log = Join-Path $mods '_runtime\logs\fablex.jsonl'
    $result = { Get-RightButtonResult $(if (Test-Path -LiteralPath $log) { Read-SharedText $log } else { '' }) }
    [void][FablexInput]::MoveInside($window, 0.5, 0.5)
    # F7 makes the native test plugin take the mouse, so that the game does not hold it inside.
    [void][FablexInput]::Tap(0x76)
    Start-Sleep -Milliseconds 500
    [void][FablexInput]::RightButton($true)
    try {
        Start-Sleep -Milliseconds 300
        $out = [FablexInput]::MoveOutside($window)
        Start-Sleep -Milliseconds 300
    } finally { [void][FablexInput]::RightButton($false) }
    Start-Sleep -Seconds 1
    $r = & $result
    # Back to the game, in case the button opened a menu of another program.
    [void][FablexInput]::BringToFront($window)
    [void][FablexInput]::Tap(0x76)
    if (-not $out) { return New-Row 'overlay' $title 'SKIP' 'the game covers every monitor, so there is no outside' }
    return New-Row 'overlay' $title $r.Status "automatic: $($r.Detail)"
}

function Get-LastHeartbeatFrame([string]$resultsPath) {
    $hb = @((Read-JsonLines $resultsPath) | Where-Object { $_.type -eq 'heartbeat' }) | Select-Object -Last 1
    return [int64](Get-Prop $hb 'frame' 0)
}

function Get-SaveLoadedRows($prof, [string]$save, $proc, [datetime]$started, [string]$resultsPath, [int]$watchSeconds = 20) {
    # Whether the game loaded the save given with -Save, read from the game's own log, and
    # whether it goes on with all test mods. The save's name stays out of the report.
    if (-not $prof.SaveLoadedLog -or -not $prof.SaveLoadedPattern) {
        New-Row 'full' 'save.loaded' 'SKIP' 'the profile does not say how the game shows that a save is loaded (SaveLoadedLog, SaveLoadedPattern)'
        # It still gets the time to load, so that a crash there would show.
        Write-Host "    giving the game $($prof.SettingsWaitSeconds) s to load the save..."
        Start-Sleep -Seconds ([int]$prof.SettingsWaitSeconds)
        Get-KeepsRunningRow $proc $resultsPath $watchSeconds
        return
    }
    $log = Expand-ProfilePath ([string]$prof.SaveLoadedLog)
    $pattern = ([string]$prof.SaveLoadedPattern).Replace('{0}', [regex]::Escape($save))
    Write-Host '    waiting for the game to load the save...'
    $until = $started.AddSeconds([int]$prof.SaveLoadSeconds)
    $loaded = $false
    while ($true) {
        # A log from before this launch says nothing about it.
        if ((Test-Path -LiteralPath $log) -and (Get-Item -LiteralPath $log).LastWriteTime -ge $started) {
            $loaded = (Read-SharedText $log) -match $pattern
        }
        if ($loaded -or $proc.HasExited -or (Get-Date) -ge $until) { break }
        Start-Sleep -Seconds 2
    }
    if (-not $loaded) {
        $why = if ($proc.HasExited) { 'the game closed first' } else { "not in the game's log $($prof.SaveLoadSeconds) s after the start" }
        return New-Row 'full' 'save.loaded' 'FAIL' $why
    }
    New-Row 'full' 'save.loaded' 'PASS' "the game's log says the save is loaded"
    Get-KeepsRunningRow $proc $resultsPath $watchSeconds
}

function Get-KeepsRunningRow($proc, [string]$resultsPath, [int]$watchSeconds) {
    $before = Get-LastHeartbeatFrame $resultsPath
    Start-Sleep -Seconds $watchSeconds
    $frames = (Get-LastHeartbeatFrame $resultsPath) - $before
    $ok = $frames -gt 0 -and -not $proc.HasExited
    return New-Row 'full' 'save.keeps_running' ($(if ($ok) { 'PASS' } else { 'FAIL' })) "$frames frames in $watchSeconds s after the time to load the save"
}

function Get-RightButtonResult([string]$log) {
    # What the native test plugin logged about the right mouse button (F7 takes the mouse).
    $lines = @([regex]::Matches($log, 'self-test (mouse taken=\w+|right button \w+)') | ForEach-Object { $_.Groups[1].Value })
    if ($lines -notcontains 'mouse taken=true') { return @{ Status = 'SKIP'; Detail = 'F7 was not pressed in the game' } }
    $button = @($lines | Where-Object { $_ -like 'right button*' })
    if ($button -notcontains 'right button down') { return @{ Status = 'SKIP'; Detail = 'the right button was not pressed in the game' } }
    if ($button[-1] -eq 'right button up') { return @{ Status = 'PASS'; Detail = 'the release arrived' } }
    return @{ Status = 'FAIL'; Detail = 'the right button still counts as held' }
}

function Invoke-RightButtonQuestion($ctx) {
    $title = 'A right mouse button let go outside the game window does not stay held'
    Write-Host '  This one needs a second monitor and the game in a window or borderless.' -ForegroundColor Yellow
    Write-Host '  In the game: press F7 (the mouse is now free), hold the RIGHT mouse button over the game,'
    Write-Host '  move onto the second monitor, let go there, and come back to this window with Alt+Tab.'
    $a = (Read-Host '  Press Enter when done [s = skip]').Trim().ToLower()
    if ($a -eq 's') { return New-Row 'overlay' 'input.button_outside' 'SKIP' 'manual: skipped' $false $title }
    Start-Sleep -Seconds 1
    $log = Join-Path $ctx.Paths.Mods '_runtime\logs\fablex.jsonl'
    $r = Get-RightButtonResult $(if (Test-Path -LiteralPath $log) { Read-SharedText $log } else { '' })
    Write-Host "    $($r.Status): $($r.Detail)"
    Write-Host '  Press F7 in the game once more to give the mouse back.'
    return New-Row 'overlay' 'input.button_outside' $r.Status $r.Detail $false $title
}

function Get-ClosingRow($launch, [string]$log) {
    # The mod event "the game closes" is only sent when the game closes by itself.
    if ($launch.Outcome -ne 'done' -or $launch.Close -notlike 'closed*') {
        return New-Row $launch.Scenario 'close.event' 'SKIP' 'the game did not close by itself'
    }
    $heard = $log -match 'self-test heard that the game closes'
    return New-Row $launch.Scenario 'close.event' ($(if ($heard) { 'PASS' } else { 'FAIL' })) ($(if ($heard) { 'a mod heard it' } else { 'no mod heard it' }))
}

function Get-OpenQuestions($prof, $done) {
    # The questions nothing answered yet. $done: the rows of the automatic checks. A check that
    # failed is not asked again either; one that could not run is.
    $seen = @{ 'overlay.visible_fg_off' = 'overlay.on_screen'; 'overlay.no_flicker_fg_off' = 'overlay.steady'; 'display.minimise' = 'overlay.after_minimise' }
    $settled = @($done | Where-Object { $_.Status -eq 'PASS' -or $_.Status -eq 'FAIL' } | ForEach-Object { $_.Id })
    $fg = $prof.FrameGenSetting
    $questions = @(
        @('notice.mods_off', 'When the first pictures of the game came up, did a message on screen say that mods are switched off because of a problem? (Two test mods are broken on purpose.)'),
        @('menu.f10', 'Press F10. Does the FableExt menu open, does all its text fit, and does the button for the support summary have its own place? Close it with Escape.'),
        @('overlay.visible_fg_off', 'With frame generation OFF in the game settings: is the FableExt overlay visible?'),
        @('overlay.no_flicker_fg_off', 'With frame generation OFF: is the overlay steady (no flicker or tearing)?'),
        @('overlay.visible_fg_on', "Now turn frame generation ON ($fg). Is the overlay still visible and steady?"),
        @('overlay.game_ok_fg_on', 'With frame generation ON: does the game itself still look and run normally?'),
        @('overlay.toggle_ok', 'Toggle frame generation OFF again. Did the game keep running without a crash or freeze?'),
        @('console.opens', 'Press the key left of 1 (` or ~). Does the FableExt Console window open?'),
        @('console.typing', 'Type help and press Enter. Is the list of commands shown, and did the game ignore your typing (no movement, no menus)?'),
        @('console.history', 'Press the Up arrow. Does help come back in the input line?'),
        @('console.mouse', 'Move the mouse and scroll over the console. Is there a cursor, does the log scroll, and does the camera stay still?'),
        @('console.fg_on', 'Turn frame generation ON and open the console again. Is it visible and steady, and does typing still work?'),
        @('display.resize', 'Keep the console open. Change the resolution in the game settings, then change it back. Is the console still visible, sharp and usable each time?'),
        @('display.minimise', 'Keep the console open. Minimise the game (Win+Down or Win+D), wait a few seconds and restore it. Do the game and the console come back normally?'),
        @('display.hdr', 'Keep the console open and switch HDR on in the game (s if your screen has no HDR). Are the console colours normal, not washed out or glaring?'),
        @('display.upscaling', 'Keep the console open and switch upscaling (DLSS, FSR or XeSS) on, then off. Is the console still steady and sharp?'),
        @('console.closes', 'Press Escape. Does the console close, and do keyboard, mouse and camera work normally again (no stuck keys)?')
    )
    # The script starts the game with frame generation on instead of switching it while it runs.
    if ($prof.SwitchedSettings.Count -gt 0) { $settled += 'overlay.toggle_ok' }
    # Asked only when the game has frame generation.
    $fgOnly = @('overlay.visible_fg_on', 'overlay.game_ok_fg_on', 'overlay.toggle_ok', 'console.fg_on')
    $open = @($questions | Where-Object {
        $by = if ($seen.ContainsKey($_[0])) { $seen[$_[0]] } else { $_[0] }
        ($settled -notcontains $by) -and ($prof.HasFrameGen -or $fgOnly -notcontains $_[0])
    })
    # The text of the last one is in Invoke-RightButtonQuestion.
    if ($settled -notcontains 'input.button_outside') { $open += , @('input.button_outside', '') }
    return , $open
}

function Invoke-OverlayQuestions($ctx, $questions) {
    $rows = @()
    Write-Host ''
    Write-Host '  The game is running with the FableExt overlay on. Answer y or n for each question.' -ForegroundColor Yellow
    Write-Host '  Switch to the game with Alt+Tab to look, then come back to this window.' -ForegroundColor Yellow
    foreach ($q in $questions) {
        if ($q[0] -eq 'input.button_outside') { $rows += Invoke-RightButtonQuestion $ctx; continue }
        $a = ''
        while ($a -notin @('y', 'n', 's')) { $a = (Read-Host "  $($q[1]) [y = yes, n = no, s = skip]").Trim().ToLower() }
        $st = @{ y = 'PASS'; n = 'FAIL'; s = 'SKIP' }[$a]
        $note = ''
        if ($a -eq 'n') { $note = (Read-Host '  What did you see? (one line, optional)') }
        $rows += New-Row 'overlay' $q[0] $st ("manual: " + $note) $false $q[1]
    }
    return , $rows
}

# ------------------------------------------------------------------------------------
# Report
# ------------------------------------------------------------------------------------
function Get-Verdict($row) {
    if ($row.Canary) {
        if ($row.Status -eq 'FAIL') { return 'OK' }
        return 'BROKEN'
    }
    return $row.Status
}

function Write-Report([string]$runDir, $rows, $meta) {
    $rows | ConvertTo-Json -Depth 4 | Set-Content -LiteralPath (Join-Path $runDir 'rows.json') -Encoding UTF8
    $meta | ConvertTo-Json -Depth 4 | Set-Content -LiteralPath (Join-Path $runDir 'meta.json') -Encoding UTF8

    $counts = @{ PASS = 0; FAIL = 0; SKIP = 0; OK = 0; BROKEN = 0; UNSTABLE = 0; NOT_MAPPED = 0; MANUAL = 0 }
    foreach ($r in $rows) { $counts[(Get-Verdict $r)]++ }
    # Only the gameplay scenario has these; shown when there are any.
    $extra = ''
    foreach ($k in @('UNSTABLE', 'NOT_MAPPED', 'MANUAL')) { if ($counts[$k]) { $extra += ", $(($k -replace '_', ' ').ToLower()) $($counts[$k])" } }
    $overall = if (($counts.FAIL + $counts.BROKEN + $counts.UNSTABLE) -eq 0) { 'PASSED' } else { 'FAILED' }

    # Redacted summary: IDs, statuses, counts and short reasons. No paths or user names.
    $sb = New-Object System.Text.StringBuilder
    [void]$sb.AppendLine("FableExt self-test: $overall")
    [void]$sb.AppendLine("game: $($meta.Game); exe sha256 $($meta.ExeHashShort)...; steam build $($meta.SteamBuild); bundle $($meta.BundleVersion)")
    [void]$sb.AppendLine("pass $($counts.PASS), fail $($counts.FAIL), skip $($counts.SKIP), canaries ok $($counts.OK), harness broken $($counts.BROKEN)$extra")
    foreach ($r in $rows) {
        $v = Get-Verdict $r
        $d = ($r.Detail -replace '[A-Za-z]:\\[^\s;,]*', '<path>') -replace '\s+', ' '
        if ($d.Length -gt 160) { $d = $d.Substring(0, 160) + '...' }
        [void]$sb.AppendLine(("{0,-10} {1,-10} {2} {3}" -f $v, $r.Scenario, $r.Id, $d))
    }
    $summary = $sb.ToString()
    Write-Utf8 (Join-Path $runDir 'summary.txt') $summary

    $color = @{ PASS = '#1f7a3a'; OK = '#1f7a3a'; FAIL = '#b3261e'; BROKEN = '#b3261e'; SKIP = '#666'; UNSTABLE = '#b3261e'; NOT_MAPPED = '#8a6100'; MANUAL = '#8a6100' }
    $html = New-Object System.Text.StringBuilder
    [void]$html.Append(@"
<!DOCTYPE html><html lang="en"><head><meta charset="utf-8"><title>FableExt self-test: $overall</title>
<style>
body{font:14px/1.45 system-ui,Segoe UI,sans-serif;margin:24px;color:#1b1b1b;max-width:1100px}
h1{margin:0 0 4px} .sub{color:#555;margin-bottom:16px}
.big{font-size:20px;font-weight:600;padding:10px 14px;border-radius:8px;display:inline-block;color:#fff}
table{border-collapse:collapse;width:100%;margin-top:12px} th,td{text-align:left;padding:6px 8px;border-bottom:1px solid #e3e3e3;vertical-align:top}
th{background:#f5f5f5} .st{font-weight:700} code{font-size:12px} pre{background:#f6f6f6;padding:10px;overflow:auto}
</style></head><body>
<h1>FableExt self-test</h1>
<div class="sub">$(HtmlEnc $meta.Game) &middot; $(HtmlEnc $meta.When) &middot; bundle $(HtmlEnc $meta.BundleVersion) &middot; exe $(HtmlEnc $meta.ExeHashShort)... &middot; Steam build $(HtmlEnc $meta.SteamBuild)</div>
<div class="big" style="background:$(if ($overall -eq 'PASSED') { '#1f7a3a' } else { '#b3261e' })">${overall}: $($counts.PASS) pass, $($counts.FAIL) fail, $($counts.SKIP) skip, $($counts.OK) canaries OK$extra$(if ($counts.BROKEN) { ", $($counts.BROKEN) HARNESS BROKEN" })</div>
<p>Canaries are checks that must fail on purpose; "OK" means they did. SKIP means the check could not run here (the reason says why). UNSTABLE means it passed only sometimes. NOT_MAPPED means FableExt does not know the game function yet, so nothing was tested. MANUAL means a person has to look.</p>
<table><tr><th>Result</th><th>Scenario</th><th>Check</th><th>Details</th></tr>
"@)
    foreach ($r in $rows) {
        $v = Get-Verdict $r
        $label = $v
        if ($r.Canary -and $v -eq 'OK') { $label = 'OK (canary)' }
        if ($v -eq 'BROKEN') { $label = 'HARNESS BROKEN' }
        $title = $r.Title
        $known = $script:Catalogue[$r.Id]
        if (-not $title -and $known) { $title = $known }
        [void]$html.Append("<tr><td class=`"st`" style=`"color:$($color[$v])`">$label</td><td>$(HtmlEnc $r.Scenario)</td><td><code>$(HtmlEnc $r.Id)</code><br>$(HtmlEnc $title)</td><td>$(HtmlEnc $r.Detail)</td></tr>`n")
    }
    [void]$html.Append("</table><h2>Summary to paste back</h2><pre>$(HtmlEnc $summary)</pre></body></html>")
    Write-Utf8 (Join-Path $runDir 'report.html') $html.ToString()
    return @{ Overall = $overall; Summary = $summary }
}

# Titles for report rows (mirrors the in-game catalogue; unknown IDs show without one).
$script:Catalogue = @{
    'boot.stage0' = 'Stage 0 ran inside the game process'
    'boot.safety_armed' = 'Safety gate armed (no store build, anti-cheat or kill switch)'
    'boot.build_identity' = 'Game build identified'
    'boot.broken_mod_isolated' = 'A broken mod is disabled and the others still boot'
    'addr.table_loaded' = 'Address library table loaded for this build'
    'addr.resolve_offset' = 'ID resolved from the stored offset'
    'addr.resolve_signature' = 'ID resolved by signature scan'
    'addr.dll_offset' = 'ID in a DLL of the game resolved from the stored offset'
    'addr.dll_signature' = 'ID in a DLL of the game resolved by signature scan'
    'addr.missing_id_disables_mod' = 'A mod needing a missing ID is disabled (FX-E304)'
    'lua.addr_call' = 'Lua called a game function and read its result'
    'lua.hook_threads' = 'A Lua hook changed the result of a call from a second thread'
    'frame.stage1_from_present' = "Stage 1 started from the game's own Present"
    'frame.ticking' = 'Runtime ticks every frame'
    'frame.dt_sane' = 'Frame times are plausible'
    'frame.cost' = 'FableExt''s time per frame, with the test mods and with mods paused'
    'integrity.inline_hook' = 'A harmless code hook stays in place; says if the game reads that code'
    'integrity.vtable_hook' = 'A harmless vtable hook stays in place; says if the game reads that code'
    'mods.lua_active' = 'Lua test mod loaded'
    'mods.native_loaded' = 'Native test plugin loaded'
    'hotreload.lua' = 'Editing a Lua file reloads it in-game'
    'native.hook_roundtrip' = 'Hook install and remove on real game code'
    'native.input' = 'A native plugin keeps the keyboard from the game and gives it back'
    'native.own_lua' = 'A mod''s Lua script calls a function of the mod''s own native plugin'
    'close.event' = 'Mods hear that the game closes'
    'input.button_outside' = 'A right mouse button let go outside the game window does not stay held'
    'console.window' = 'Console window registered and its toggle key hooked'
    'console.lua' = 'Console runs a Lua line typed into it'
    'console.capture' = 'Opening the console takes game input; closing gives it back'
    'overlay.on_screen' = 'The overlay is on the screen (seen in a picture of the game window)'
    'overlay.steady' = 'The overlay is in every one of many pictures taken in a row'
    'notice.mods_off' = 'A message on screen says that broken mods are switched off'
    'menu.f10' = 'F10 opens the menu, its text fits, and Escape closes it'
    'console.opens' = 'The key left of 1 opens the console'
    'console.typing' = 'A line typed into the console runs, and the game sees none of the keys'
    'console.history' = 'The Up arrow brings the last line back'
    'console.mouse' = 'The mouse scrolls the console, and the game sees none of it'
    'overlay.visible_fg_on' = 'The overlay is steady with frame generation on'
    'overlay.game_ok_fg_on' = 'The game keeps running with frame generation on'
    'overlay.toggle_ok' = 'The game goes on when its graphics settings are switched'
    'overlay.start_with_framegen' = 'The game starts with frame generation on'
    'overlay.start_with_hdr' = 'The game starts with HDR on'
    'overlay.start_with_upscaling' = 'The game starts with upscaling on'
    'console.fg_on' = 'The console works with frame generation on'
    'display.hdr' = 'The overlay is right in HDR'
    'display.upscaling' = 'The overlay and the console work with upscaling on'
    'console.closes' = 'Escape closes the console, and the game gets keys and mouse again'
    'display.resize' = 'The overlay is there after the game picture changes its size, and back'
    'overlay.after_minimise' = 'The overlay is back after the game was minimised and restored'
    'save.loaded' = 'The game loaded a save with FableExt and the test mods running'
    'save.keeps_running' = 'The game goes on after the save is loaded'
    'save.files_unchanged' = 'The run left your save files as they were'
    'explorer.index' = 'Explorer indexed the game''s types and reads game memory'
    'world.ready' = 'World-ready event fired'
    'world.hook' = 'World-ready came from the game''s world-loaded hook (skips until the ID exists)'
    'cosave.disk_roundtrip' = 'Co-save written next to a save and read back'
    'domains.contract' = 'Gameplay domain contract (mock-backed domains skip)'
    'crash.game_died' = 'Test plugin crashed the game on purpose'
    'crash.bundle_written' = 'Crash dump and report bundle written'
    'crash.attributed_to_mod' = 'Crash blamed on the right mod'
    'crash.plugin_left_out' = 'The next start leaves the crashed plugin out'
    'crash.restart_runs' = 'The game runs again after the crash'
    'late_boot.fallback_thread' = 'Booted from the proxy fallback thread'
    'ids.resolve_all' = 'Every ID in the table resolves on this build'
    'files.override_served' = 'The game opened the replaced copy of a file'
    'health.read' = 'Health is above zero and not above max health'
    'health.round_trip' = 'Halved health reads back, and the old value returns'
    'gold.round_trip' = 'One gold added is exactly one more, and it can be taken back'
    'bench.compare' = 'Nothing stopped working since the last good run in this game'
    'gamepass.refused' = 'Store / Game Pass copy refused (FX-E502)'
}

# ------------------------------------------------------------------------------------
# Main
# ------------------------------------------------------------------------------------
if ($RenderReport) {
    $rows = Get-Content -LiteralPath (Join-Path $RenderReport 'rows.json') -Raw | ConvertFrom-Json
    $meta = Get-Content -LiteralPath (Join-Path $RenderReport 'meta.json') -Raw | ConvertFrom-Json
    $r = Write-Report $RenderReport @($rows) $meta
    Write-Host $r.Summary
    # Also rebuild the in-game report from the saved rows (CI uses this as a smoke test).
    $exe = [string](Get-Prop $meta 'ExeHash' ('0' * 64))
    [void](Write-IngameReport -RunDir $RenderReport -BundleDir $BundleDir -Rows @($rows) -Meta $meta -Overall $r.Overall `
        -Summary $r.Summary -ExeHash $exe -Stamp (Read-BundleStamp $BundleDir) -Digest (Get-BundleDigest $BundleDir).Digest -SignKey '')
    exit 0
}

if ($PostReport) {
    $reportFile = Join-Path $PostReport 'ingame-report.json'
    if (-not (Test-Path -LiteralPath $reportFile)) { Stop-WithMessage "No ingame-report.json in $PostReport. Pass the run folder from local\selftest." }
    $commit = [string](Get-Content -LiteralPath $reportFile -Raw | ConvertFrom-Json).commit
    [void](Send-ReportComment -RunDir $PostReport -Stamp (Read-BundleStamp $BundleDir) -Commit $commit -Pr $Pr)
    exit 0
}

$prof = Import-GameProfile $Game
$isGamePassRun = $Scenario -contains 'gamepass'
if ($isGamePassRun -and @($Scenario).Count -gt 1) {
    Stop-WithMessage 'Run the gamepass scenario on its own: .\selftest.ps1 -Game <game> -Scenario gamepass'
}
$refusal = Get-ScenarioRefusal $prof $Scenario
if ($refusal) { Stop-WithMessage $refusal }
if ($prof.RequireFirewallBlock -and $KeepInstalled) {
    Stop-WithMessage ("-KeepInstalled is refused for $($prof.Name): the proxy must never stay in the game folder, " +
        "where a later online launch would load it.")
}
if (($ThrowawaySave -or $IdTable) -and @($Scenario) -notcontains 'gameplay') {
    Stop-WithMessage '-ThrowawaySave and -IdTable only work with -Scenario gameplay (Run-GameplayTests.cmd).'
}
if ($IdTable -and -not (Test-Path -LiteralPath $IdTable)) { Stop-WithMessage "ID table not found: $IdTable" }
if ($Save -and -not $prof.SaveArg) {
    Stop-WithMessage "The $($prof.Name) profile has no launch argument for loading a save yet (SaveArg in $($prof.File)). Run without -Save."
}
if ($Save -eq 'newest') {
    $Save = Get-NewestSave $prof
    Write-Step "Newest save: $Save"
}
if (@($prof.Todo).Count -gt 0) {
    Write-Step "The $($prof.Name) profile still has values to confirm"
    foreach ($t in @($prof.Todo)) { Write-Warn2 $t }
    Write-Host "    The run carries on with safe defaults. Fill these in $($prof.File) (see the day-one checklist)."
}

$needFiles = @('bin\version.dll', 'bin\fablex_core.dll', 'bin\fablex-crashwatch.exe', 'bin\fablex.exe', 'mods')
if ($Scenario -contains 'gameplay') { $needFiles += 'bench-mods' }
if ($Runtime -eq 'fablex') { $needFiles += 'bin\fablex\version.dll' }
foreach ($f in $needFiles) {
    try {
        $present = Test-Path -LiteralPath (Join-Path $BundleDir $f) -ErrorAction Stop
    } catch [System.UnauthorizedAccessException] {
        Stop-WithMessage ("Windows blocked $f (access denied). This is usually Windows Security treating the file as a threat.`n" +
            "Open Windows Security > Virus & threat protection > Protection history, allow the FableExt file, then extract the zip again.")
    }
    if (-not $present) {
        Stop-WithMessage "This folder is missing $f. Extract the whole self-test zip and run Run-SelfTest.cmd from inside it. If you did, Windows Security may have removed it: check Protection history."
    }
}
$bundleVersion = 'unknown'
if (Test-Path -LiteralPath (Join-Path $BundleDir 'BUILD.txt')) { $bundleVersion = (Get-Content -LiteralPath (Join-Path $BundleDir 'BUILD.txt') -TotalCount 1).Trim() }
# Hash the bundle before anything runs: the in-game report names exactly what was tested.
$bundleStamp = Read-BundleStamp $BundleDir
$bundleDigest = (Get-BundleDigest $BundleDir).Digest

$stamp = Get-Date -Format 'yyyyMMdd-HHmmss'
$runDir = Join-Path $BundleDir "local\selftest\$stamp"
New-Item -ItemType Directory -Force -Path $runDir | Out-Null

Write-Step "Finding $($prof.Name)"
$steamRoot = Get-SteamRoot
$steamBuild = ''
$storeAumid = $null
$wantRel = if ($ExeRel) { $ExeRel } else { $prof.ExeRel }
if ($isGamePassRun) {
    if ($prof.StoreExeRel -and -not $ExeRel) { $wantRel = $prof.StoreExeRel }
    $store = Find-StoreGame $prof
    if ($store) {
        if (-not $GameDir) { $GameDir = $store.Dir }
        $storeAumid = $store.Aumid
    }
    if (-not $GameDir) {
        Stop-WithMessage ("Could not find a Microsoft Store / Game Pass copy of $($prof.Name). Run again with " +
            "-GameDir `"<drive>:\XboxGames\<game>\Content`" (the folder that holds the game EXE).")
    }
    if ($storeAumid) { Write-Ok "Store app found; it will be started through the Xbox app" }
    else { Write-Warn2 'Store app ID not found; the EXE will be started directly' }
} elseif (-not $GameDir) {
    $found = Find-SteamGame $steamRoot $prof.SteamAppId
    if (-not $found) { Stop-WithMessage "Could not find $($prof.Name) in Steam (app $($prof.SteamAppId)). Run again with -GameDir `"<install folder>`"." }
    $GameDir = $found.Dir
    $steamBuild = $found.BuildId
}
$exe = Resolve-GameExe $prof $GameDir $wantRel
Set-ProfileExe $prof $exe.Rel
$exePath = Join-Path $GameDir $exe.Rel
if ($exe.How -ne 'profile') {
    Write-Warn2 "using $($exe.Rel) ($($exe.How)). Write it into ExeRel in $($prof.File) once confirmed."
}
Write-Ok "game EXE found: $($exe.Rel)$(if ($steamBuild) { " (Steam build $steamBuild)" })"
$exeHash = (Get-FileHash -LiteralPath $exePath -Algorithm SHA256).Hash.ToLower()

Write-Step 'Safety checks'
if (@(Select-Running @(Get-Process -Name $prof.ProcessName -ErrorAction SilentlyContinue)).Count -gt 0) {
    Stop-WithMessage "$($prof.Name) is already running. Quit it first."
}
if ($prof.RequireFirewallBlock) {
    # Fail-closed: no switch skips this. The runtime's safety gate does not recognise this
    # game's anti-cheat, so the firewall rule is the gate.
    $fwExes = @($exePath) + @(@($prof.FirewallBlockAlso) | Where-Object { $_ -and -not (Test-Todo $_) } | ForEach-Object { Join-Path $GameDir $_ })
    $fw = Test-FirewallBlock $fwExes (Get-FirewallState)
    if (-not $fw.Ok) {
        Stop-WithMessage ("$($prof.Name) is tested offline only, and Windows Firewall does not block it yet:`n" +
            (($fw.Problems | ForEach-Object { "  - $_" }) -join "`n") + "`n" + (Get-FirewallFixText $prof $fwExes))
    }
    Write-Ok "Windows Firewall blocks $($prof.Name) from the network"
}
foreach ($c in (Test-SettingsChecks $prof)) {
    if ($c.Status -eq 'wrong') { Stop-WithMessage $c.Message }
    if ($c.Status -eq 'missing') { Write-Warn2 "could not check a game setting ($(Split-Path -Leaf $c.File) not found). $($c.Message)" }
}
if (-not $isGamePassRun -and $prof.SteamMode -eq 'online') {
    $st = Test-SteamOffline $steamRoot
    if (-not $st.Running) { Write-Warn2 'Steam is not running; the self-test will start it' }
    Write-Ok "Steam can stay online for $($prof.Name) (its launcher validates the game online)"
} elseif (-not $isGamePassRun) {
    $st = Test-SteamOffline $steamRoot
    if (-not $st.Running) {
        if (-not $SkipOfflineCheck) { Stop-WithMessage "Start Steam and switch it to offline mode first (Steam menu > Go Offline)." }
        Write-Warn2 'Steam is not running (check skipped on request)'
    } elseif (-not $st.Offline) {
        # Steam's files do not reliably show offline mode (it can be on while
        # loginusers.vdf still says otherwise), so this is a reminder, not a stop.
        Write-Warn2 "Could not confirm Steam is offline from its files. If the Steam menu shows 'Go Online', it is offline and you can ignore this."
    } else { Write-Ok 'Steam is in offline mode' }
}
$others = Find-OtherMods $prof $GameDir
if ($others.Count -gt 0) {
    $list = ($others | ForEach-Object { "  - $_" }) -join "`n"
    if (-not $AllowOtherMods) {
        Stop-WithMessage ("Other mods are installed in the game folder and could hook the game:`n$list`n" +
            "In Vortex, switch to an empty profile (or use Purge), then run the self-test again.")
    }
    Write-Warn2 "other mods present (allowed on request): $($others -join ', ')"
} else { Write-Ok 'no other mod frameworks in the game folder' }

$paths = Get-InstallPaths (Split-Path $exePath)
Assert-CanInstall $paths

Write-Step 'Checking the game imports version.dll (how FableExt loads)'
$recon = Invoke-Tool (Join-Path $BundleDir 'bin\fablex.exe') @('recon', $exePath, '--json')
$imports = @()
try { $imports = @((($recon -join "`n") | ConvertFrom-Json).pe_imports | ForEach-Object { $_.dll }) } catch { }
$importsVersion = $imports -contains 'version.dll'
# Passed to `fablex addrlib standin-table`: --dll <path> for each candidate.
$dllArgs = @(Get-GameDlls $GameDir $exePath $imports | ForEach-Object { '--dll'; $_ })
if ($importsVersion) { Write-Ok 'version.dll is imported by the EXE' } else { Write-Warn2 'version.dll is not a direct import; it may still load through another DLL' }

$gameplayTable = ''
if ($Scenario -contains 'gameplay') {
    $gameplayTable = Get-GameplayTable $(if ($IdTable) { $IdTable } else { Join-Path $BundleDir 'bin\fablex-ids.json' }) $exeHash
    if ($gameplayTable) {
        Write-Ok 'the ID table lists this game build'
        Write-Warn2 "When the game is at its menu, load a save within $([int]($LoadSaveSeconds / 60)) minutes."
    } else { Write-Warn2 'the ID table does not list this game build, so gameplay checks will report NOT_MAPPED' }
    if ($ThrowawaySave) {
        $saveCopy = Backup-SaveFolder $prof $runDir
        Write-Ok "saves copied to $saveCopy"
        Write-Warn2 'Load only a save you do not mind losing: these checks change health and gold in it.'
    } else { Write-Warn2 'checks that change the save are skipped (add -ThrowawaySave to run them)' }
}

$saveBackup = ''
if ($Save) {
    # The game may write to its save folder on its own, for example an autosave.
    $saveBackup = if ($ThrowawaySave) { $saveCopy } else { Backup-SaveFolder $prof $runDir }
    Write-Ok "the game will load '$Save'; your saves were copied to $saveBackup"
}

if (Restore-Settings $prof) { Write-Ok "put the game's own settings back, which an earlier run had changed" }

$ctx = @{ Profile = $prof; ExePath = $exePath; Paths = $paths; RunDir = $runDir; SteamRoot = $steamRoot; GamePass = $isGamePassRun; StoreAumid = $storeAumid }
$rows = @()
$rows += New-Row 'setup' 'setup.recon_imports_version_dll' ($(if ($importsVersion) { 'PASS' } else { 'SKIP' })) ($(if ($importsVersion) { 'direct import' } else { 'not a direct import' }))

try {
    # Before the first start: a game can change its settings when it starts or loads a save.
    Protect-Settings $prof
    if ($Scenario -contains 'overlay') {
        # Nobody may touch the PC for minutes, and a dark screen has no picture to check.
        try { Initialize-InputDriver; [FablexInput]::KeepScreenOn($true) } catch { Write-Warn2 'could not keep the screen on; please turn off the screen timeout' }
    }
    foreach ($sc in $Scenario) {
        Write-Step "Scenario: $sc"
        $launches = @()
        $crashStarted = Get-Date
        $first = Invoke-Launch $ctx $sc @() @() 1
        $launches += $first
        Add-Content -LiteralPath (Join-Path $runDir 'orchestrator.log') -Value ("launch $sc 1: outcome=$($first.Outcome) note=$($first.Note) close=$($first.Close)")
        if ($sc -eq 'crash') {
            Write-Host "    outcome: $($first.Outcome) $($first.Note)"
            if ($first.CrashMod -eq 'fablex_selftest_native') {
                Stop-CrashReporter $GameDir $crashStarted
                $again = Invoke-Launch $ctx 'crash-restart' @() @() 1
                $launches += $again
                Add-Content -LiteralPath (Join-Path $runDir 'orchestrator.log') -Value ("launch crash-restart 1: outcome=$($again.Outcome) note=$($again.Note) close=$($again.Close)")
                Write-Host "    outcome of the next start: $($again.Outcome) $($again.Note)"
            }
        } elseif (@('crash', 'hang', 'exited', 'no-start') -contains $first.Outcome) {
            # Relaunch once without whatever was running.
            $exclude = @()
            $drop = @()
            if ($sc -eq 'gameplay' -and $first.LastStarted) { $exclude += $first.LastStarted }
            elseif ($first.CrashMod -and $first.CrashMod -like 'fablex_selftest_*') { $drop += $first.CrashMod }
            elseif ($first.LastStarted) { $exclude += $first.LastStarted }
            $during = (@($first.LastStarted, $first.CrashMod) | Where-Object { $_ }) -join ', '
            if (-not $during) { $during = 'start-up, before any case ran' }
            Write-Warn2 "game $($first.Outcome) during $during ($($first.Note)); relaunching once"
            $launches += Invoke-Launch $ctx $sc $exclude $drop 2
        } else {
            Write-Host "    outcome: $($first.Outcome) $($first.Note)"
        }
        $auto = @(Get-Prop $first 'Extra' @())
        $questions = @()
        if ($sc -eq 'overlay' -and $first.Outcome -eq 'done') {
            if ($prof.SettingsFile -and (Test-Path -LiteralPath (Expand-ProfilePath ([string]$prof.SettingsFile)))) {
                $more = @(Invoke-SwitchedLaunches $ctx)
                $rows += $more
                $auto += $more
            }
            $questions = Get-OpenQuestions $prof $auto
        }
        if ($questions.Count -gt 0 -and -not $NoQuestions) {
            # Keep the game open for the questions: relaunch interactively.
            Write-Host "    starting the game again for $($questions.Count) questions the script can't answer..."
            if ($questions[0][0] -eq 'notice.mods_off') {
                Write-Host '    Watch the first pictures of the game: a message about switched-off mods should show for 15 seconds.' -ForegroundColor Yellow
            }
            [void](Wait-GameGoneBeforeLaunch $prof)
            [void](Install-Scratch $paths $exePath 'overlay' ([guid]::NewGuid().ToString('N')) @() @() $runDir)
            $p = Start-Game $ctx @($prof.Args) (Get-Date)
            $rows += Invoke-OverlayQuestions $ctx $questions
            [void](Close-Game $p ([int]$prof.CloseSeconds))
            [void](Wait-GameExit $prof ([int]$prof.ExitWaitSeconds))
            Start-Sleep -Seconds 2
            $ilogs = Join-Path $paths.Mods '_runtime\logs'
            if (Test-Path -LiteralPath $ilogs) {
                New-Item -ItemType Directory -Force -Path (Join-Path $runDir 'overlay-interactive') | Out-Null
                Copy-Item -LiteralPath $ilogs -Destination (Join-Path $runDir 'overlay-interactive\logs') -Recurse -Force
            }
        }
        $rows += Get-ScenarioRows $sc $launches $ctx
    }
} finally {
    if ('FablexInput' -as [type]) { [FablexInput]::KeepScreenOn($false) }
    if (Restore-Settings $prof) { Write-Ok "put the game's own settings back" }
    if (-not $KeepInstalled) {
        Uninstall-Scratch $paths
        Write-Ok 'removed the self-test files from the game folder'
    } else {
        Write-Warn2 'left the self-test files in the game folder (-KeepInstalled)'
    }
}

if ($saveBackup) {
    $c = Get-SaveChanges (Expand-ProfilePath ([string]$prof.SaveDir)) $saveBackup
    $rows += New-Row 'setup' 'save.files_unchanged' ($(if ($c.Changed -eq 0) { 'PASS' } else { 'MANUAL' })) "$($c.Changed) of $($c.Total) save files changed or gone; the copies are in save-backup in the run folder"
}

$meta = [pscustomobject]@{
    Game          = $(if ($Runtime -eq 'fablex') { "$($prof.Name) on FableExt's own runtime" } else { $prof.Name })
    When          = (Get-Date -Format 'yyyy-MM-dd HH:mm')
    BundleVersion = $bundleVersion
    ExeHashShort  = $exeHash.Substring(0, 12)
    ExeHash       = $exeHash
    SteamBuild    = $steamBuild
    Scenarios     = $Scenario
    Profile       = $Game
    ExeRel        = $exe.Rel
    Install       = $(if ($isGamePassRun) { 'store' } else { 'steam' })
    ProfileTodo   = @($prof.Todo).Count
}
$result = Write-Report $runDir $rows $meta

$ingame = Write-IngameReport -RunDir $runDir -BundleDir $BundleDir -Rows $rows -Meta $meta -Overall $result.Overall `
    -Summary $result.Summary -ExeHash $exeHash -Stamp $bundleStamp -Digest $bundleDigest -SignKey $SignKey

Write-Step "Done: $($result.Overall)"
Write-Host "    Report: $runDir\report.html"
Write-Host "    Summary:"
Write-Host ''
Write-Host $result.Summary
Write-Host "    In-game report for commit $($ingame.Commit) ($(if ($ingame.Signed) { 'signed' } else { 'unsigned' })): $runDir\ingame-report.json"
if ($NoPost) {
    Write-Host '    A pull request comment with the summary and the report is saved as pr-comment.md.'
} else {
    Write-Host '    A pull request comment with the summary and the report is copied to the clipboard'
    Write-Host '    and saved as pr-comment.md.'
    try { Set-Clipboard -Value $ingame.Comment } catch { }
}
$postedUrl = $null
if (-not $NoPost -and [Environment]::UserInteractive) {
    Write-Step 'Post the report to the pull request?'
    $postedUrl = Send-ReportComment -RunDir $runDir -Stamp $bundleStamp -Commit $ingame.Commit -Pr $Pr
}
if (-not $postedUrl -and -not $NoPost) {
    Write-Host '    Paste the comment from your clipboard on the pull request you tested (or into the chat).'
}
if (-not $NoOpen) { Start-Process (Join-Path $runDir 'report.html') }
