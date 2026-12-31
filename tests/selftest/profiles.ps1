<#
.SYNOPSIS
  Checks the self-test game profiles (scripts/selftest/games/*.psd1) and the profile
  helpers in selftest.ps1 against fake install folders. No game files are used.

  Run: pwsh -NoProfile -File tests/selftest/profiles.ps1   (also Windows PowerShell 5.1)
  Exits 1 on the first failed check.
#>
Set-StrictMode -Version 2.0
$ErrorActionPreference = 'Stop'

$repo = Split-Path (Split-Path $PSScriptRoot -Parent) -Parent
$script = Join-Path $repo 'scripts/selftest/selftest.ps1'
$GamesDir = Join-Path $repo 'scripts/selftest/games'

# Load only the function definitions from selftest.ps1, without running its main part.
$errors = $null
$ast = [System.Management.Automation.Language.Parser]::ParseFile($script, [ref]$null, [ref]$errors)
if ($errors) { throw "selftest.ps1 does not parse: $($errors[0])" }
foreach ($fn in $ast.FindAll({ param($n) $n -is [System.Management.Automation.Language.FunctionDefinitionAst] }, $false)) {
    . ([scriptblock]::Create($fn.Extent.Text))
}
# Find-OtherMods returns its list with the unary comma, so callers assign it first.
# Keep the red text of expected stops out of the output.
function Write-Host { }

$failed = 0
function Check([string]$name, [bool]$ok) {
    if ($ok) { [Console]::WriteLine("ok    $name") } else { [Console]::WriteLine("FAIL  $name"); $script:failed++ }
}
function Stops([scriptblock]$sb) {
    try { & $sb | Out-Null; return $false } catch { return $true }
}
function New-Fake([string[]]$files) {
    $root = Join-Path ([System.IO.Path]::GetTempPath()) ("fablex-prof-" + [guid]::NewGuid().ToString('N'))
    foreach ($f in $files) {
        $p = Join-Path $root ($f -replace '\\', [System.IO.Path]::DirectorySeparatorChar)
        New-Item -ItemType Directory -Force -Path (Split-Path $p) | Out-Null
        Set-Content -LiteralPath $p -Value 'x'
    }
    New-Item -ItemType Directory -Force -Path $root | Out-Null
    return $root
}

# Every profile loads and has the keys the script uses.
$names = @(Get-ChildItem -LiteralPath $GamesDir -Filter '*.psd1' | ForEach-Object { $_.BaseName })
Check 'profiles: cyberpunk and fable exist' (($names -contains 'cyberpunk') -and ($names -contains 'fable'))
foreach ($n in $names) {
    $p = Import-GameProfile $n
    Check "$n loads" ($null -ne $p)
    Check "$n LaunchVia is steam, store or exe" (@('steam', 'store', 'exe') -contains $p.LaunchVia)
    foreach ($k in @('StartSeconds', 'NoBootSeconds', 'NoFramesSeconds', 'HangSeconds', 'TotalMinutes', 'CrashWaitSeconds')) {
        Check "$n Timeouts.$k is a positive number" ($p.Timeouts.ContainsKey($k) -and [int]$p.Timeouts[$k] -gt 0)
    }
    Check "$n SteamAppId is numeric" ($p.SteamAppId -match '^\d+$')
    Check "$n SaveArg is empty or has {0}" ((-not $p.SaveArg) -or ($p.SaveArg -like '*{0}*'))
    Check "$n SwitchedSettings needs SettingsFile" (($p.SwitchedSettings.Count -eq 0) -or [bool]$p.SettingsFile)
    foreach ($k in @('Args', 'OtherModFiles', 'OtherModFilesNextToExe', 'OtherModDirsNonEmpty', 'ExeCandidates')) {
        Check "$n $k holds no TODO value" (@(@($p[$k]) | Where-Object { Test-Todo $_ }).Count -eq 0)
    }
}
Check 'unknown profile stops' (Stops { Import-GameProfile 'no-such-game' })

# Cyberpunk is the confirmed stand-in: nothing left to fill in.
$cp = Import-GameProfile 'cyberpunk'
Check 'cyberpunk has no TODO list' (@($cp.Todo).Count -eq 0)
Check 'cyberpunk ExeRel is set' (-not (Test-Todo $cp.ExeRel))
Check 'cyberpunk keeps --launcher-skip' (@($cp.Args) -contains '--launcher-skip')
Check 'cyberpunk app id 1091500' ($cp.SteamAppId -eq '1091500')
Check 'cyberpunk accepts a hang after the crash' ([bool]$cp.CrashMayHang)
Check 'cyberpunk gets the between-launch defaults' ($cp.SteamMode -eq 'recommended' -and [int]$cp.ExitWaitSeconds -gt 0 -and [int]$cp.CloseSeconds -gt 0)
$rd = Import-GameProfile 'rdr2'
Check 'rdr2 runs with Steam online' ($rd.SteamMode -eq 'online')
Check 'rdr2 waits for PlayRDR2 and settles between launches' ((@($rd.HelperProcesses) -contains 'PlayRDR2') -and [int]$rd.SettleSeconds -ge 10)
Check 'Wait-GameExit returns at once when nothing runs' (@(Wait-GameExit @{ ProcessName = 'fx-selftest-no-such-process'; HelperProcesses = @() } 0).Count -eq 0)

# Fable: the Steam app ID is known, the rest is marked.
$fb = Import-GameProfile 'fable'
Check 'fable app id 2769570' ($fb.SteamAppId -eq '2769570')
Check 'fable lists what to confirm' (@($fb.Todo).Count -gt 0)
Check 'fable -Save is not supported yet' (-not $fb.SaveArg)

# Fable and FH6 are this repository's games: Sledgehammer's own harness runs them with
# these profiles (-GameProfile, Run-SledgehammerHarness-*.cmd). It reads only steam and
# exe launches, needs its Timeouts, and takes its frame counts from Sledgehammer = @{}.
foreach ($n in @('fable', 'fh6')) {
    $raw = Import-PowerShellDataFile -LiteralPath (Join-Path $GamesDir "$n.psd1")
    $sh = $raw['Sledgehammer']
    Check "$n has a Sledgehammer table" ($sh -is [hashtable])
    if ($sh -is [hashtable]) {
        Check "$n Sledgehammer frames: 0 < FaultAfterFrames < LiveFrames" ([int]$sh.FaultAfterFrames -gt 0 -and [int]$sh.FaultAfterFrames -lt [int]$sh.LiveFrames)
        Check "$n Sledgehammer Stage1FallbackSeconds is positive" ([int]$sh.Stage1FallbackSeconds -gt 0)
    }
    Check "$n launches in a way Sledgehammer's harness knows" (@('steam', 'exe') -contains $raw.LaunchVia)
    $wrapperName = @{ fable = 'Run-SledgehammerHarness-Fable.cmd'; fh6 = 'Run-SledgehammerHarness-FH6.cmd' }[$n]
    $wrapper = Join-Path $repo "scripts/selftest/$wrapperName"
    Check "$n has a Sledgehammer harness wrapper" ((Test-Path -LiteralPath $wrapper) -and ((Get-Content -LiteralPath $wrapper -Raw) -match [regex]::Escape("-GameProfile `"%~dp0games\$n.psd1`"")))
}
Check 'fh6 keeps the firewall rule for both harnesses' ([bool](Import-PowerShellDataFile -LiteralPath (Join-Path $GamesDir 'fh6.psd1')).RequireFirewallBlock)

# EXE resolution.
$d = New-Fake @('bin\x64\Cyberpunk2077.exe')
Check 'cyberpunk EXE from the profile' ((Resolve-GameExe $cp $d $cp.ExeRel).How -eq 'profile')
Check 'missing profile EXE stops' (Stops { Resolve-GameExe $cp (New-Fake @('other.txt')) $cp.ExeRel })

$d = New-Fake @('Fable.exe', 'CrashReporter.exe')
$r = Resolve-GameExe $fb $d $fb.ExeRel
Check 'fable TODO ExeRel uses a candidate' (($r.Rel -eq 'Fable.exe') -and ($r.How -ne 'profile'))

$d = New-Fake @('Game\Binaries\FableGame.exe', 'CrashReporter.exe', 'Redist\vc_redist.x64.exe', 'GameLaunchHelper.exe')
$r = Resolve-GameExe $fb $d $fb.ExeRel
Check 'fable picks the only game-like EXE' ((($r.Rel -replace '/', '\') -eq 'Game\Binaries\FableGame.exe'))

$d = New-Fake @('A.exe', 'B.exe')
Check 'two game-like EXEs stop with a list' (Stops { Resolve-GameExe $fb $d $fb.ExeRel })
Check '-ExeRel override wins' ((Resolve-GameExe $fb $d 'B.exe').Rel -eq 'B.exe')

Set-ProfileExe $fb 'Fable.exe'
Check 'process name comes from the EXE' ($fb.ProcessName -eq 'Fable')

# Other-mod detection.
$d = New-Fake @('bin\x64\Cyberpunk2077.exe', 'archive\pc\mod\.stub')
Set-ProfileExe $cp $cp.ExeRel
$found = Find-OtherMods $cp $d
Check 'cyberpunk: vanilla .stub is not a mod' (@($found).Count -eq 0)
$d = New-Fake @('bin\x64\Cyberpunk2077.exe', 'mods\somemod\info.json', 'mods\notamod.txt', 'bin\x64\dxgi.dll')
$found = Find-OtherMods $cp $d
Check 'cyberpunk: REDmod package and dxgi.dll found' (@($found).Count -eq 2)

$d = New-Fake @('Fable.exe')
Set-ProfileExe $fb 'Fable.exe'
$found = Find-OtherMods $fb $d
Check 'fable: clean install has no other mods' (@($found).Count -eq 0)
$d = New-Fake @('Game\Fable.exe', 'Game\dxgi.dll', 'dxgi.dll')
Set-ProfileExe $fb 'Game\Fable.exe'
$found = Find-OtherMods $fb $d
Check 'fable: proxy DLL next to a nested EXE is found' ((@($found).Count -eq 1) -and (@($found)[0] -like 'dxgi.dll*'))

# RDR2: the Sledgehammer gate game on RAGE. Known values from backlot's live runs.
Check 'profiles: rdr2 and fh6 exist' (($names -contains 'rdr2') -and ($names -contains 'fh6'))
$rd = Import-GameProfile 'rdr2'
Check 'rdr2 app id 1174180' ($rd.SteamAppId -eq '1174180')
Check 'rdr2 EXE is RDR2.exe' ($rd.ExeRel -eq 'RDR2.exe')
Check 'rdr2 has no frame generation' (-not $rd.HasFrameGen)
Check 'rdr2 refuses the gamepass scenario' ($null -ne (Get-ScenarioRefusal $rd @('gamepass')))
Check 'rdr2 runs the default scenarios' ($null -eq (Get-ScenarioRefusal $rd @('full', 'late-boot', 'crash', 'overlay')))
Check 'rdr2 does not need the firewall rule' (-not $rd.RequireFirewallBlock)
Check 'rdr2 checks the DX12 setting' (@($rd.SettingsChecks).Count -eq 1)
$d = New-Fake @('RDR2.exe', 'lml\stream\some.ytd', 'ScriptHookRDR2.dll', 'Backlot\.keep')
Set-ProfileExe $rd $rd.ExeRel
$found = Find-OtherMods $rd $d
Check 'rdr2: LML, ScriptHook and Backlot found' (@($found).Count -eq 3)
$found = Find-OtherMods $rd (New-Fake @('RDR2.exe', 'x64\data.rpf', 'PlayRDR2.exe'))
Check 'rdr2: clean install has no other mods' (@($found).Count -eq 0)

# The DX12 check reads the game's system.xml.
$xmlDir = New-Fake @('settings\placeholder')
$chk = Import-GameProfile 'rdr2'
$chk.SettingsChecks = @(@{ File = (Join-Path $xmlDir 'system.xml'); MustMatch = $rd.SettingsChecks[0].MustMatch; Message = 'm' })
Check 'settings: missing file is reported, not failed' (@(Test-SettingsChecks $chk)[0].Status -eq 'missing')
Set-Content -LiteralPath (Join-Path $xmlDir 'system.xml') -Value "<rage__fwuiSystemSettingsCollection>`n  <API>kSettingAPI_Vulkan</API>`n</rage__fwuiSystemSettingsCollection>"
Check 'settings: Vulkan is refused' (@(Test-SettingsChecks $chk)[0].Status -eq 'wrong')
Set-Content -LiteralPath (Join-Path $xmlDir 'system.xml') -Value "<rage__fwuiSystemSettingsCollection>`n  <API>kSettingAPI_DX12</API>`n</rage__fwuiSystemSettingsCollection>"
Check 'settings: DX12 passes' (@(Test-SettingsChecks $chk)[0].Status -eq 'ok')
Check 'settings: {Documents} is expanded' (-not ((Expand-ProfilePath '{Documents}\x') -like '*{Documents}*'))

# FH6: offline only, behind the firewall rule.
$fh = Import-GameProfile 'fh6'
Check 'fh6 app id 2483190' ($fh.SteamAppId -eq '2483190')
Check 'fh6 requires the firewall rule' ([bool]$fh.RequireFirewallBlock)
Check 'fh6 refuses the gamepass scenario' ($null -ne (Get-ScenarioRefusal $fh @('full', 'gamepass')))
Check 'fh6 lists what to confirm' (@($fh.Todo).Count -gt 0)
Check 'fh6 names the ForzaTech engine pack' ($fh.EnginePack -eq 'forzatech.json' -and $fh.PackTitle -eq 'fh6')
$ftPack = Get-Content -LiteralPath (Join-Path $repo 'engine-packs/forzatech.json') -Raw | ConvertFrom-Json
Check 'the ForzaTech pack lists fh6 and refuses discovery probes there' ((@($ftPack.titles | ForEach-Object { $_.id }) -contains 'fh6') -and (@($ftPack.hazards | Where-Object { $_.effect -eq 'refuse_discovery_probes' -and @($_.titles) -contains 'fh6' }).Count -gt 0))
$d = New-Fake @('ForzaHorizon6.exe', 'CrashReporter.exe')
$r = Resolve-GameExe $fh $d $fh.ExeRel
Check 'fh6 TODO ExeRel uses ForzaHorizon6.exe' ($r.Rel -eq 'ForzaHorizon6.exe')
Check 'profiles without the key need no firewall rule' ((-not $cp.RequireFirewallBlock) -and (-not $fb.RequireFirewallBlock))

# Firewall gate: pure decision on rules read from Windows Firewall.
$exe = 'C:\Games\Steam\steamapps\common\ForzaHorizon6\ForzaHorizon6.exe'
function New-Rule([hashtable]$over) {
    $r = @{ Name = 'block'; Enabled = $true; Direction = 'Outbound'; Action = 'Block'; Program = $exe; Profiles = @('Any')
        Protocol = 'Any'; RemoteAddress = 'Any'; LocalAddress = 'Any'; InterfaceType = 'Any'; Service = 'Any' }
    foreach ($k in $over.Keys) { $r[$k] = $over[$k] }
    return $r
}
function New-FwState($rules, [string[]]$active = @('Private'), [bool]$on = $true) {
    return @{ Available = $true; Error = ''; Rules = @($rules); ActiveProfiles = $active
        ProfileEnabled = @{ Domain = $on; Private = $on; Public = $on } }
}
$onWin = [System.IO.Path]::DirectorySeparatorChar -eq '\'
Check 'firewall: matching block rule passes' ((Test-FirewallBlock @($exe) (New-FwState @(New-Rule @{}))).Ok)
Check 'firewall: no rules fails' (-not (Test-FirewallBlock @($exe) (New-FwState @())).Ok)
Check 'firewall: unreadable firewall fails' (-not (Test-FirewallBlock @($exe) @{ Available = $false; Error = 'x'; Rules = @(); ActiveProfiles = @(); ProfileEnabled = @{} }).Ok)
Check 'firewall: firewall off fails' (-not (Test-FirewallBlock @($exe) (New-FwState @(New-Rule @{}) @('Private') $false)).Ok)
Check 'firewall: disabled rule fails' (-not (Test-FirewallBlock @($exe) (New-FwState @(New-Rule @{ Enabled = $false }))).Ok)
Check 'firewall: allow rule fails' (-not (Test-FirewallBlock @($exe) (New-FwState @(New-Rule @{ Action = 'Allow' }))).Ok)
Check 'firewall: inbound-only rule fails' (-not (Test-FirewallBlock @($exe) (New-FwState @(New-Rule @{ Direction = 'Inbound' }))).Ok)
Check 'firewall: rule for another EXE fails' (-not (Test-FirewallBlock @($exe) (New-FwState @(New-Rule @{ Program = 'C:\Other\Game.exe' }))).Ok)
Check 'firewall: port-limited rule fails' (-not (Test-FirewallBlock @($exe) (New-FwState @(New-Rule @{ Protocol = 'TCP' }))).Ok)
Check 'firewall: address-limited rule fails' (-not (Test-FirewallBlock @($exe) (New-FwState @(New-Rule @{ RemoteAddress = @('10.0.0.0/8') }))).Ok)
Check 'firewall: rule missing the active profile fails' (-not (Test-FirewallBlock @($exe) (New-FwState @(New-Rule @{ Profiles = @('Public') }) @('Private'))).Ok)
Check 'firewall: rule naming the active profile passes' ((Test-FirewallBlock @($exe) (New-FwState @(New-Rule @{ Profiles = @('Private', 'Public') }) @('Private'))).Ok)
Check 'firewall: no active network needs every profile' (-not (Test-FirewallBlock @($exe) (New-FwState @(New-Rule @{ Profiles = @('Private') }) @())).Ok)
Check 'firewall: every listed EXE needs a rule' (-not (Test-FirewallBlock @($exe, 'C:\Games\x\Launcher.exe') (New-FwState @(New-Rule @{}))).Ok)
if ($onWin) {
    Check 'firewall: program path matches case-insensitively' ((Test-FirewallBlock @($exe) (New-FwState @(New-Rule @{ Program = $exe.ToUpper() }))).Ok)
    $env:FABLEX_FW_TEST = 'C:\Games'
    Check 'firewall: environment variables in the rule path expand' ((Test-FirewallBlock @($exe) (New-FwState @(New-Rule @{ Program = '%FABLEX_FW_TEST%\Steam\steamapps\common\ForzaHorizon6\ForzaHorizon6.exe' }))).Ok)
    Remove-Item Env:FABLEX_FW_TEST
}
Check 'firewall: fix text names the EXE' ((Get-FirewallFixText $fh @($exe)) -like "*-Program `"$exe`"*")

# The crash report's mod name: mod_id on FableExt's own runtime, owner on Sledgehammer.
$zipDir = New-Fake @()
foreach ($c in @(
        @{ Name = 'mod_id (own runtime)'; Json = '{"mod_id":"mod_a"}'; Want = 'mod_a' },
        @{ Name = 'owner (Sledgehammer)'; Json = '{"owner":"mod_b"}'; Want = 'mod_b' },
        @{ Name = 'neither'; Json = '{"error_code":"FX-E405"}'; Want = $null })) {
    $src = Join-Path $zipDir ([guid]::NewGuid().ToString('N'))
    New-Item -ItemType Directory -Force -Path $src | Out-Null
    [System.IO.File]::WriteAllText((Join-Path $src 'attribution.json'), $c.Json)
    Add-Type -AssemblyName System.IO.Compression.FileSystem
    [System.IO.Compression.ZipFile]::CreateFromDirectory($src, "$src.zip")
    Check "crash attribution: $($c.Name)" ((Get-CrashAttribution "$src.zip") -eq $c.Want)
}

# Gameplay tests: the real ID table only for a build it lists, and no save-changing run
# without a verified copy of the save folder.
$gp = New-Fake @('Saves\a\one.sav', 'Saves\two.sav')
$tbl = Join-Path $gp 'ids.json'
Set-Content -LiteralPath $tbl -Value '{"format":1,"ids":{},"builds":{"abc":{"offsets":{}}}}'
Check 'gameplay: a listed build uses the table' ((Get-GameplayTable $tbl 'abc') -eq $tbl)
Check 'gameplay: an unlisted build does not' ((Get-GameplayTable $tbl 'def') -eq '')
Check 'gameplay: a missing table does not' ((Get-GameplayTable (Join-Path $gp 'none.json') 'abc') -eq '')
Set-Content -LiteralPath $tbl -Value '{"format":1,"ids":{},"builds":{}}'
Check 'gameplay: a table with no builds does not' ((Get-GameplayTable $tbl 'abc') -eq '')
$run = New-Fake @()
$prof1 = @{ Name = 'Game'; File = 'game.psd1'; SaveDir = (Join-Path $gp 'Saves') }
Check 'gameplay: saves are copied first' (@(Get-ChildItem -LiteralPath (Backup-SaveFolder $prof1 $run) -Recurse -File).Count -eq 2)
foreach ($bad in @('', 'TODO', (Join-Path $gp 'nowhere'), (New-Fake @()))) {
    $prof1.SaveDir = $bad
    Check "gameplay: refuses a save folder it cannot copy" (Stops { Backup-SaveFolder $prof1 (New-Fake @()) })
}

# The file to replace: a loose file, or a whole archive in a game without loose files.
$BundleDir = New-Fake @('bench-mods\catalogue.toml', 'bench-mods\bench_files\manifest.json')
$gameFiles = New-Fake @('Data\loose.txt', 'Data\small.zip')
function Test-Replaced([string]$file, [string]$archive) {
    $m = New-Fake @('_selftest\.keep')
    $kind = Install-BenchMods $m @{ BenchFile = $file; BenchArchive = $archive } $gameFiles
    $assets = Join-Path (Join-Path $m 'bench_files') 'assets'
    $placed = @(Get-ChildItem -LiteralPath $assets -Recurse -File -ErrorAction SilentlyContinue | ForEach-Object { $_.Name })
    return @{ Mods = $m; Kind = $kind; Placed = ($placed -join ',') }
}
$loose = Join-Path 'Data' 'loose.txt'
$zip = Join-Path 'Data' 'small.zip'
$r = Test-Replaced $loose $zip
Check 'gameplay: a loose file is preferred' ($r.Kind -eq 'file' -and $r.Placed -eq 'loose.txt')
foreach ($none in @('', 'TODO')) {
    $r = Test-Replaced $none $zip
    Check "gameplay: BenchFile '$none' uses the archive" ($r.Kind -eq 'archive' -and $r.Placed -eq 'small.zip')
}
Remove-Item -LiteralPath $r.Mods -Recurse -Force
Check 'gameplay: removing the test install keeps the archive' ((Get-Content -LiteralPath (Join-Path $gameFiles $zip) -Raw).Trim() -eq 'x')
$r = Test-Replaced (Join-Path 'Data' 'gone.txt') $zip
Check 'gameplay: a wrong BenchFile is not hidden by the archive' ($r.Kind -eq '' -and $r.Placed -eq '')
$r = Test-Replaced 'TODO' 'TODO'
Check 'gameplay: nothing chosen replaces nothing' ($r.Kind -eq '' -and $r.Placed -eq '')

$noReport = Get-BenchCompareRow 'fablex' (Join-Path $gp 'none.json') $gp
Check 'gameplay: no report is a failure' ($noReport.Status -eq 'FAIL')

# The planned crash: a game may die of it, hang in its own crash window, or catch it and exit.
function New-CrashLaunch([string]$outcome, $mod) { return [pscustomobject]@{ Outcome = $outcome; CrashMod = $mod } }
$own = 'fablex_selftest_native'
Check 'crash: an unhandled crash passes' ((Get-CrashDiedRow (New-CrashLaunch 'crashed-as-planned' $null) $false).Status -eq 'PASS')
Check 'crash: an exit after a crash report about the test plugin passes' ((Get-CrashDiedRow (New-CrashLaunch 'exited' $own) $false).Status -eq 'PASS')
Check 'crash: an exit without a crash report fails' ((Get-CrashDiedRow (New-CrashLaunch 'exited' $null) $true).Status -eq 'FAIL')
Check 'crash: an exit after a crash of something else fails' ((Get-CrashDiedRow (New-CrashLaunch 'exited' 'other_mod') $true).Status -eq 'FAIL')
Check 'crash: a hang passes only where the profile allows it' (
    (Get-CrashDiedRow (New-CrashLaunch 'hang' $own) $true).Status -eq 'PASS' -and (Get-CrashDiedRow (New-CrashLaunch 'hang' $own) $false).Status -eq 'FAIL')
Check 'crash: a game that never crashed fails' ((Get-CrashDiedRow (New-CrashLaunch 'no-crash' $null) $true).Status -eq 'FAIL')

# The start after the planned crash.
function New-Restart([string]$outcome) { return [pscustomobject]@{ Outcome = $outcome; Note = '' } }
Check 'restart: a finished start needs no extra row' (@(Get-RestartResult (New-Restart 'done')).Count -eq 0)
Check 'restart: another crash fails' ((Get-RestartResult (New-Restart 'crash')).Status -eq 'FAIL')
Check 'restart: a game that does not start again is skipped' ((Get-RestartResult (New-Restart 'no-start')).Status -eq 'SKIP')

# DLLs of the game for the check of addresses in a DLL.
$g = New-Fake @('Bin\Game.exe', 'Bin\core.dll', 'Engine\core.dll', 'Engine\render.dll', 'Bin\version.dll', 'Bin\steam_api64.dll', 'Engine\unused.dll')
Set-Content -LiteralPath (Join-Path $g (Join-Path 'Engine' 'render.dll')) -Value ('x' * 100)
$dlls = @(Get-GameDlls $g (Join-Path $g (Join-Path 'Bin' 'Game.exe')) @('core.dll', 'render.dll', 'version.dll', 'steam_api64.dll', 'kernel32.dll'))
Check 'dlls: the game''s own imports, largest first, the copy next to the EXE' (
    $dlls.Count -eq 2 -and (Split-Path -Leaf $dlls[0]) -eq 'render.dll' -and $dlls[1] -eq (Join-Path $g (Join-Path 'Bin' 'core.dll')))
Check 'dlls: no imports, no DLLs' (@(Get-GameDlls $g (Join-Path $g 'Game.exe') @()).Count -eq 0)

# Loading a save.
$sv = New-Fake @('one.sav', 'sub\two words.sav', 'settings.dat')
(Get-Item -LiteralPath (Join-Path $sv 'one.sav')).LastWriteTime = (Get-Date).AddDays(-2)
$log = Join-Path $sv 'game.log'
$saveProf = @{ Name = 'Test'; File = 'test.psd1'; SaveDir = $sv; SavePattern = '*.sav'; SaveSkip = @(); SaveArg = @('-a', '-load={0}'); SaveLoadedLog = $log; SaveLoadedPattern = 'loaded {0}!'; SaveLoadSeconds = 0 }
Check 'save: newest takes the newest file that looks like a save' ((Get-NewestSave $saveProf) -eq 'two words')
$saveProf.SaveSkip = @('two*')
Check 'save: newest leaves out what the profile skips' ((Get-NewestSave $saveProf) -eq 'one')
$saveProf.SaveSkip = @()
Check 'save: newest stops without a pattern' (Stops { Get-NewestSave (Import-GameProfile 'fable') })
$a = @(Get-SaveArgs $saveProf 'two words')
Check 'save: an argument with a space is quoted' ($a.Count -eq 2 -and $a[0] -eq '-a' -and $a[1] -eq '"-load=two words"')
Check 'save: cyberpunk''s argument is as before' (@(Get-SaveArgs $cp 'ManualSave-0')[0] -eq '-save=ManualSave-0')
$copy = Backup-SaveFolder $saveProf (New-Fake @())
Check 'save: nothing changed' ((Get-SaveChanges $sv $copy).Changed -eq 0)
Set-Content -LiteralPath (Join-Path $sv 'one.sav') -Value 'other'
Remove-Item -LiteralPath (Join-Path $sv 'settings.dat')
Check 'save: changed and missing files are counted' ((Get-SaveChanges $sv $copy).Changed -eq 2)

$res = Join-Path $sv 'results.jsonl'
Set-Content -LiteralPath $res -Value '{"type":"heartbeat","frame":5}'
$alive = [pscustomobject]@{ HasExited = $false }
Set-Content -LiteralPath $log -Value 'loaded two words!'
$rows = @(Get-SaveLoadedRows $saveProf 'two words' $alive (Get-Date).AddMinutes(-1) $res 0)
Check 'save: loaded, but a game without new frames is not running' ($rows.Count -eq 2 -and $rows[0].Status -eq 'PASS' -and $rows[1].Status -eq 'FAIL')
Check 'save: the report does not name the save' (@($rows | Where-Object { $_.Detail -like '*two words*' }).Count -eq 0)
$rows = @(Get-SaveLoadedRows $saveProf 'one' $alive (Get-Date).AddMinutes(-1) $res 0)
Check 'save: another save in the log is not enough' ($rows.Count -eq 1 -and $rows[0].Status -eq 'FAIL')
$rows = @(Get-SaveLoadedRows $saveProf 'two words' $alive (Get-Date).AddMinutes(1) $res 0)
Check 'save: a log from before the launch is not enough' ($rows[0].Status -eq 'FAIL')
$cp.SettingsWaitSeconds = 0
Check 'save: no log in the profile is a skip' (@(Get-SaveLoadedRows $cp 'x' $alive (Get-Date) $res 0)[0].Status -eq 'SKIP')

# The overlay in a picture: magenta line above a green line in the top left.
$BundleDir = Join-Path $repo 'scripts/selftest'
Initialize-ScreenCheck
function New-Picture([int]$first, [int]$second, [int]$left = 2) {
    $px = New-Object 'int[]' (100 * 100)
    $px[9999] = 0x808080
    for ($x = $left; $x -lt $left + 20; $x++) { foreach ($y in 5, 6, 7) { $px[$y * 100 + $x] = $first; $px[($y + 10) * 100 + $x] = $second } }
    return , $px
}
Check 'picture: both lines are found' ([FablexScreenCheck]::Judge((New-Picture 0xFF00FF 0x00FF00), 100, 100) -eq 'visible')
Check 'picture: dimmed lines are found' ([FablexScreenCheck]::Judge((New-Picture 0xB040B0 0x30A030), 100, 100) -eq 'visible')
Check 'picture: the wrong order is not the panel' ([FablexScreenCheck]::Judge((New-Picture 0x00FF00 0xFF00FF), 100, 100) -eq 'missing')
Check 'picture: one line is not the panel' ([FablexScreenCheck]::Judge((New-Picture 0xFF00FF 0xFFFFFF), 100, 100) -eq 'missing')
$sign = New-Picture 0xFF00FF 0x00FF00
for ($y = 25; $y -lt 49; $y++) { for ($x = 25; $x -lt 49; $x++) { $sign[$y * 100 + $x] = 0xFF00FF } }
Check 'picture: a magenta sign in the game does not hide the panel' ([FablexScreenCheck]::Judge($sign, 100, 100) -eq 'visible')
$apart = New-Picture 0xFF00FF 0x808080
for ($x = 25; $x -lt 45; $x++) { foreach ($y in 15, 16, 17) { $apart[$y * 100 + $x] = 0x00FF00 } }
Check 'picture: colours that are not below each other are not the panel' ([FablexScreenCheck]::Judge($apart, 100, 100) -eq 'missing')
Check 'picture: the other half of the screen does not count' ([FablexScreenCheck]::Judge((New-Picture 0xFF00FF 0x00FF00 70), 100, 100) -eq 'missing')
Check 'picture: one colour everywhere is no picture' ([FablexScreenCheck]::Judge((New-Object 'int[]' 10000), 100, 100) -eq 'unreadable')
if ($env:OS -eq 'Windows_NT') {
    # A real window with the two colours, read the way the game's window is.
    Add-Type -AssemblyName System.Windows.Forms, System.Drawing
    $form = New-Object System.Windows.Forms.Form
    $form.ClientSize = New-Object System.Drawing.Size(400, 300)
    # A fixed place: where Windows puts a new window by itself can be under another one.
    $form.StartPosition = 'Manual'
    $form.Location = New-Object System.Drawing.Point(200, 200)
    $form.TopMost = $true
    foreach ($c in @(@('Magenta', 10), @('Lime', 40))) {
        $panel = New-Object System.Windows.Forms.Panel
        $panel.BackColor = [System.Drawing.Color]::FromName($c[0])
        $panel.SetBounds(10, $c[1], 100, 15)
        $form.Controls.Add($panel)
    }
    function Look-AtForm([bool]$fromScreen, [string]$want) {
        # Looks until it sees $want, like the self-test does; the screen can lag behind the window.
        $view = ''
        for ($i = 0; $i -lt 100 -and $view -ne $want; $i++) {
            [System.Windows.Forms.Application]::DoEvents()
            Start-Sleep -Milliseconds 100
            $view = [FablexScreenCheck]::Look($form.Handle, $fromScreen)
        }
        if ($view -ne $want) {
            $others = @(Get-Process | Where-Object { $_.MainWindowTitle } | ForEach-Object { "$($_.ProcessName) '$($_.MainWindowTitle)'" })
            [Console]::WriteLine("      saw '$view', window at $($form.Bounds); open windows: $($others -join ', ')")
        }
        return $view -eq $want
    }
    try {
        $form.Show()
        Check 'window: found in the window''s own picture' (Look-AtForm $false 'visible')
        [FablexScreenCheck]::Restore($form.Handle)
        Check 'window: found on the screen' (Look-AtForm $true 'visible')
        [FablexScreenCheck]::Minimise($form.Handle)
        Check 'window: minimised gives no picture' ((Look-AtForm $true 'unreadable') -and [FablexScreenCheck]::IsMinimised($form.Handle))
        [FablexScreenCheck]::Restore($form.Handle)
        Check 'window: found again after it is restored' (Look-AtForm $true 'visible')
        # One line stays: an empty window has one colour everywhere, which is no picture.
        $form.Controls.RemoveAt(1)
        Check 'window: missing when only one line is there' (Look-AtForm $true 'missing')
    } finally { $form.Dispose() }
}

# The right mouse button question reads what the native test plugin logged.
$took = '{"message":"self-test mouse taken=true (Ok)"}'
$down = '{"message":"self-test right button down"}'
$up = '{"message":"self-test right button up"}'
Check 'button: a release passes' ((Get-RightButtonResult ($took + $down + $up)).Status -eq 'PASS')
Check 'button: still held fails' ((Get-RightButtonResult ($took + $down + $up + $down)).Status -eq 'FAIL')
Check 'button: skipped without F7' ((Get-RightButtonResult ($down + $up)).Status -eq 'SKIP')
Check 'button: skipped without a press' ((Get-RightButtonResult $took).Status -eq 'SKIP')

# The overlay check asks only what the automatic checks did not settle.
function Open([object[]]$done, [bool]$frameGen) {
    $rows = @($done | ForEach-Object { [pscustomobject]@{ Id = $_[0]; Status = $_[1] } })
    @(Get-OpenQuestions @{ FrameGenSetting = 'x'; HasFrameGen = $frameGen; SwitchedSettings = @{} } $rows) | ForEach-Object { $_ } | ForEach-Object { $_[0] }
}
$auto = @('notice.mods_off', 'menu.f10', 'console.opens', 'console.typing', 'console.history', 'console.mouse', 'console.closes',
    'display.resize', 'input.button_outside', 'overlay.on_screen', 'overlay.steady', 'overlay.after_minimise') | ForEach-Object { , @($_, 'PASS') }
Check 'questions: all of them when nothing was checked' (@(Open @() $true).Count -eq 18)
Check 'questions: only the settings of the game are left' ((@(Open $auto $true) -join ' ') -eq 'overlay.visible_fg_on overlay.game_ok_fg_on overlay.toggle_ok console.fg_on display.hdr display.upscaling')
Check 'questions: none about frame generation without it' ((@(Open $auto $false) -join ' ') -eq 'display.hdr display.upscaling')
$one = @($auto | Where-Object { $_[0] -ne 'console.mouse' })
Check 'questions: a failed check is not asked again' (@(Open ($one + , @('console.mouse', 'FAIL')) $false) -notcontains 'console.mouse')
Check 'questions: a check that could not run is asked' (@(Open ($one + , @('console.mouse', 'SKIP')) $false) -contains 'console.mouse')

# Switching the game's own settings changes only those, and puts everything back.
$offText = @'
{ "version": 1, "data": [
  { "group_name": "/a", "options": [
    { "name": "Gen", "type": "string_list", "is_dynamic": true, "value": "Off", "index": 0 },
    { "name": "GenBool", "type": "bool", "value": false, "default_value": false },
    { "name": "Sharp", "type": "float", "value": 0.0500000007, "default_value": 0.5 } ] },
  { "group_name": "/b", "options": [ { "name": "Gen", "type": "string_list", "value": "Off", "index": 0, "values": ["Off", "On"] },
    { "name": "HDR", "type": "string_list", "value": "None", "index": 0 } ] } ] }
'@
$onText = $offText.Replace('"is_dynamic": true, "value": "Off", "index": 0', '"is_dynamic": true, "value": "Fancy 3.1", "index": 12').Replace('"value": false', '"value": true')
Check 'settings: reads a value with its place in the list' ((Get-Setting $onText '/a|Gen') -ceq '"Fancy 3.1"@12' -and (Get-Setting $onText '/b|Gen') -ceq '"Off"@0')
$SettingsHome = New-Fake @()
$own = Join-Path $SettingsHome 'game.json'
Write-Utf8 $own $offText
$sp = @{ Key = 'test'; SettingsFile = $own }
$made = Set-Setting (Set-Setting $offText '/a|Gen' '"Fancy 3.1"@12') '/a|GenBool' 'true@'
Check 'settings: writes the same file the game would' ($made -ceq $onText)
Check 'settings: an unknown one changes nothing' ((Set-Setting $offText '/a|Gone' 'true@') -ceq $offText)
Protect-Settings $sp
Write-Utf8 $own $made
Protect-Settings $sp
Check 'settings: the own file comes back' ((Restore-Settings $sp) -and (Read-SharedText $own) -ceq $offText)
Check 'settings: and only once' (-not (Restore-Settings $sp))
Remove-Item -Recurse -Force $SettingsHome

# A program that writes a note does not end the script (Windows PowerShell 5.1 takes it for an error).
$shell = (Get-Process -Id $PID).Path
$say = @('-NoProfile', '-Command', "[Console]::Error.WriteLine('a note'); 'the output'; exit 3")
$heard = @(Invoke-Tool $shell $say -withNotes)
Check 'tool: a note is no error' (($heard -contains 'a note') -and ($heard -contains 'the output') -and $LASTEXITCODE -eq 3)
Check 'tool: notes are left out' ((@(Invoke-Tool $shell $say) -join '|') -eq 'the output' -and $LASTEXITCODE -eq 3)

# A process that ended but is still listed does not count as the running game.
$listed = @([pscustomobject]@{ Id = 1; Threads = @() }, [pscustomobject]@{ Id = 2; Threads = @(1, 2) })
Check 'processes: one without threads is not running' ((@(Select-Running $listed) | ForEach-Object { $_.Id }) -eq 2)
Check 'processes: none' (@(Select-Running @()).Count -eq 0)

# The closing event counts only when the game closed by itself.
$heard = '{"message":"self-test heard that the game closes"}'
function Closing([string]$close, [string]$log) {
    (Get-ClosingRow ([pscustomobject]@{ Scenario = 'full'; Outcome = 'done'; Close = $close }) $log).Status
}
Check 'closing: heard passes' ((Closing 'closed (WM_CLOSE)' $heard) -eq 'PASS')
Check 'closing: not heard fails' ((Closing 'closed (WM_CLOSE)' '') -eq 'FAIL')
Check 'closing: a killed game is skipped' ((Closing 'killed after WM_CLOSE timed out' '') -eq 'SKIP')

# Store discovery needs Windows; elsewhere it must quietly find nothing.
if ($env:OS -eq 'Windows_NT') {
    $fbNoStore = Import-GameProfile 'fable'
    $fbNoStore.StoreFolderName = 'fablex-no-such-folder'
    Check 'store lookup with a TODO pattern and no folder finds nothing' ($null -eq (Find-StoreGame $fbNoStore))
}

if ($failed -gt 0) { [Console]::WriteLine("$failed check(s) failed"); exit 1 }
[Console]::WriteLine('all profile checks passed')
