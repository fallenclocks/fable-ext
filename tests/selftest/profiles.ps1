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

# Fable: the Steam app ID is known, the rest is marked.
$fb = Import-GameProfile 'fable'
Check 'fable app id 2769570' ($fb.SteamAppId -eq '2769570')
Check 'fable lists what to confirm' (@($fb.Todo).Count -gt 0)
Check 'fable -Save is not supported yet' (-not $fb.SaveArg)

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

# Store discovery needs Windows; elsewhere it must quietly find nothing.
if ($env:OS -eq 'Windows_NT') {
    $fbNoStore = Import-GameProfile 'fable'
    $fbNoStore.StoreFolderName = 'fablex-no-such-folder'
    Check 'store lookup with a TODO pattern and no folder finds nothing' ($null -eq (Find-StoreGame $fbNoStore))
}

if ($failed -gt 0) { [Console]::WriteLine("$failed check(s) failed"); exit 1 }
[Console]::WriteLine('all profile checks passed')
