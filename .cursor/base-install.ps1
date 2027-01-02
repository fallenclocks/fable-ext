#Requires -Version 5.1
# Long-lived Windows toolchains for FableExt Cloud Agent builds.
# Idempotent: safe to re-run on a machine that already has these tools.
$ErrorActionPreference = 'Stop'
Set-Location $env:TEMP

$RustupVersion = '1.29.4'
$RustupSha256 = '0DC87B5146CAE6CC2F7DD73BA0C44D5937CDBB50B3937D6A5BB3B9A8F303876B'
$RustToolchain = '1.101.0'
$VsBuildToolsVersion = '17.14.47'
$VsBuildToolsUrl = 'https://download.microsoft.com/download/8a6bab7a-9b95-4f2e-a959-007365cb3d37/4d08b177-c0d6-4be8-bb36-12e202b63a4b/vs_BuildTools.exe'
$VsBuildToolsSha256 = 'DE480153078779146CADDA957CF99C535A54FAF6EC23BD7BD8B419DE8C55B929'
$CargoDenyVersion = '0.22.3'
$PwshVersion = '7.7.1'
$PwshZipUrl = 'https://github.com/PowerShell/PowerShell/releases/download/v7.7.1/PowerShell-7.7.1-win-x64.zip'
$PwshZipSha256 = '8F4C3878C8DA9A5A599C23294FD585AB3C4269A4EC140CF18B7904CDCA132A48'
$PwshInstallDir = Join-Path $env:ProgramFiles 'PowerShell\7'
$VsWhere = Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio\Installer\vswhere.exe'

function Write-Step([string]$Message) {
    Write-Host "==> $Message"
}

function Test-IsAdmin {
    $identity = [Security.Principal.WindowsIdentity]::GetCurrent()
    $principal = New-Object Security.Principal.WindowsPrincipal($identity)
    return $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)
}

function Add-MachinePathEntry([string]$Directory) {
    if (-not (Test-Path -LiteralPath $Directory)) {
        return
    }
    $machinePath = [Environment]::GetEnvironmentVariable('Path', 'Machine')
    $parts = @()
    if ($machinePath) {
        $parts = $machinePath.Split(';', [System.StringSplitOptions]::RemoveEmptyEntries)
    }
    $already = $false
    foreach ($part in $parts) {
        if ($part.TrimEnd('\') -ieq $Directory.TrimEnd('\')) {
            $already = $true
            break
        }
    }
    if (-not $already) {
        $newPath = ($parts + $Directory) -join ';'
        [Environment]::SetEnvironmentVariable('Path', $newPath, 'Machine')
    }
    if ($env:Path -notlike "*$Directory*") {
        $env:Path = "$Directory;$env:Path"
    }
}

function Invoke-ElevatedScript([string]$ScriptPath, [string]$LogPath) {
    if (Test-Path -LiteralPath $LogPath) {
        Remove-Item -LiteralPath $LogPath -Force
    }
    $argumentList = @(
        '-NoProfile',
        '-ExecutionPolicy', 'Bypass',
        '-File', $ScriptPath
    )
    $process = Start-Process -FilePath 'powershell.exe' -Verb RunAs -Wait -PassThru -ArgumentList $argumentList
    if (Test-Path -LiteralPath $LogPath) {
        Get-Content -LiteralPath $LogPath | ForEach-Object { Write-Host $_ }
    }
    if ($null -eq $process -or $process.ExitCode -ne 0) {
        $code = if ($null -eq $process) { 'unknown' } else { $process.ExitCode }
        throw "Elevated step failed with exit code $code. See $LogPath"
    }
}

function Test-VsCppTools {
    if (-not (Test-Path -LiteralPath $VsWhere)) {
        return $false
    }
    $installPath = & $VsWhere -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
    return [bool]$installPath
}

function Find-VcVars64 {
    if (-not (Test-Path -LiteralPath $VsWhere)) {
        return $null
    }
    $installPath = & $VsWhere -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
    if (-not $installPath) {
        return $null
    }
    $vcvars = Join-Path $installPath 'VC\Auxiliary\Build\vcvars64.bat'
    if (Test-Path -LiteralPath $vcvars) {
        return $vcvars
    }
    return $null
}

# --- Rust -------------------------------------------------------------------
$cargoBin = Join-Path $env:USERPROFILE '.cargo\bin'
$rustupExe = Join-Path $cargoBin 'rustup.exe'
if (-not (Test-Path -LiteralPath $rustupExe)) {
    Write-Step "Installing rustup $RustupVersion"
    $rustupInit = Join-Path $env:TEMP "rustup-init-$RustupVersion.exe"
    $rustupUrl = "https://static.rust-lang.org/rustup/archive/$RustupVersion/x86_64-pc-windows-msvc/rustup-init.exe"
    & curl.exe -fsSL -o $rustupInit $rustupUrl
    if ($LASTEXITCODE -ne 0) {
        throw "Failed to download rustup-init $RustupVersion"
    }
    $actualHash = (Get-FileHash -LiteralPath $rustupInit -Algorithm SHA256).Hash
    if ($actualHash -ne $RustupSha256) {
        throw "rustup-init SHA-256 mismatch: got $actualHash"
    }
    & $rustupInit -y --default-toolchain none --profile minimal
    if ($LASTEXITCODE -ne 0) {
        throw "rustup-init failed with exit code $LASTEXITCODE"
    }
}

$env:Path = "$cargoBin;$env:Path"
Write-Step "Installing Rust $RustToolchain with clippy and rustfmt"
& rustup toolchain install $RustToolchain --profile minimal --component clippy --component rustfmt
if ($LASTEXITCODE -ne 0) {
    throw "rustup toolchain install $RustToolchain failed"
}
& rustup default $RustToolchain
if ($LASTEXITCODE -ne 0) {
    throw "rustup default $RustToolchain failed"
}

# --- Visual Studio Build Tools (MSVC + Windows SDK) -------------------------
if (-not (Test-VsCppTools)) {
    Write-Step "Installing Visual Studio 2022 Build Tools $VsBuildToolsVersion"
    $bootstrapper = Join-Path $env:TEMP "vs_BuildTools-$VsBuildToolsVersion.exe"
    & curl.exe -fsSL -o $bootstrapper $VsBuildToolsUrl
    if ($LASTEXITCODE -ne 0) {
        throw "Failed to download Visual Studio Build Tools $VsBuildToolsVersion"
    }
    $actualVsHash = (Get-FileHash -LiteralPath $bootstrapper -Algorithm SHA256).Hash
    if ($actualVsHash -ne $VsBuildToolsSha256) {
        throw "vs_BuildTools.exe SHA-256 mismatch: got $actualVsHash"
    }

    $elevated = Join-Path $env:TEMP 'fablex-install-vs-build-tools.ps1'
    $logPath = Join-Path $env:TEMP 'fablex-install-vs-build-tools.log'
    @"
`$ErrorActionPreference = 'Stop'
`$logPath = '$logPath'
function Write-Log([string]`$Message) {
    `$Message | Tee-Object -FilePath `$logPath -Append
}
try {
    Write-Log 'Installing Visual Studio 2022 Build Tools $VsBuildToolsVersion'
    `$bootstrapper = '$bootstrapper'
    `$installArgs = @(
        '--quiet',
        '--wait',
        '--norestart',
        '--add', 'Microsoft.VisualStudio.Workload.VCTools',
        '--includeRecommended'
    )
    `$process = Start-Process -FilePath `$bootstrapper -ArgumentList `$installArgs -Wait -PassThru
    if (`$null -eq `$process) {
        throw 'VS Build Tools installer did not start'
    }
    # 0 = success, 3010 = success reboot required
    if (`$process.ExitCode -ne 0 -and `$process.ExitCode -ne 3010) {
        throw "VS Build Tools install failed with exit code `$(`$process.ExitCode)"
    }
    Write-Log "VS Build Tools install finished with exit code `$(`$process.ExitCode)"
    exit 0
} catch {
    Write-Log (`$_ | Out-String)
    exit 1
}
"@ | Set-Content -LiteralPath $elevated -Encoding ASCII

    if (Test-IsAdmin) {
        & powershell.exe -NoProfile -ExecutionPolicy Bypass -File $elevated
        if ($LASTEXITCODE -ne 0) {
            throw "VS Build Tools install failed with exit code $LASTEXITCODE"
        }
        if (Test-Path -LiteralPath $logPath) {
            Get-Content -LiteralPath $logPath | ForEach-Object { Write-Host $_ }
        }
    } else {
        Invoke-ElevatedScript -ScriptPath $elevated -LogPath $logPath
    }

    if (-not (Test-VsCppTools)) {
        throw 'Visual Studio C++ tools are still missing after install'
    }
} else {
    Write-Step 'Visual Studio C++ tools already installed'
}

# --- PowerShell 7 (needed by scripts/onboarding/check_examples.py) ----------
$pwshExe = Join-Path $PwshInstallDir 'pwsh.exe'
$pwshReady = $false
if (Test-Path -LiteralPath $pwshExe) {
    $pwshVersionText = & $pwshExe -NoProfile -Command '$PSVersionTable.PSVersion.ToString()'
    if ($pwshVersionText -eq $PwshVersion) {
        $pwshReady = $true
    }
}
if (-not $pwshReady) {
    Write-Step "Installing PowerShell $PwshVersion"
    $pwshZip = Join-Path $env:TEMP "PowerShell-$PwshVersion-win-x64.zip"
    & curl.exe -fsSL -o $pwshZip $PwshZipUrl
    if ($LASTEXITCODE -ne 0) {
        throw "Failed to download PowerShell $PwshVersion"
    }
    $actualPwshHash = (Get-FileHash -LiteralPath $pwshZip -Algorithm SHA256).Hash
    if ($actualPwshHash -ne $PwshZipSha256) {
        throw "PowerShell zip SHA-256 mismatch: got $actualPwshHash"
    }

    $elevatedPwsh = Join-Path $env:TEMP 'fablex-install-pwsh.ps1'
    $pwshLog = Join-Path $env:TEMP 'fablex-install-pwsh.log'
    @"
`$ErrorActionPreference = 'Stop'
`$logPath = '$pwshLog'
function Write-Log([string]`$Message) {
    `$Message | Tee-Object -FilePath `$logPath -Append
}
try {
    `$installDir = '$PwshInstallDir'
    `$zip = '$pwshZip'
    if (Test-Path -LiteralPath `$installDir) {
        Remove-Item -LiteralPath `$installDir -Recurse -Force
    }
    New-Item -ItemType Directory -Force -Path `$installDir | Out-Null
    Add-Type -AssemblyName System.IO.Compression.FileSystem
    [System.IO.Compression.ZipFile]::ExtractToDirectory(`$zip, `$installDir)
    Write-Log "Extracted PowerShell to `$installDir"
    exit 0
} catch {
    Write-Log (`$_ | Out-String)
    exit 1
}
"@ | Set-Content -LiteralPath $elevatedPwsh -Encoding ASCII

    if (Test-IsAdmin) {
        & powershell.exe -NoProfile -ExecutionPolicy Bypass -File $elevatedPwsh
        if ($LASTEXITCODE -ne 0) {
            throw "PowerShell install failed with exit code $LASTEXITCODE"
        }
    } else {
        Invoke-ElevatedScript -ScriptPath $elevatedPwsh -LogPath $pwshLog
    }
    if (-not (Test-Path -LiteralPath $pwshExe)) {
        throw "pwsh.exe missing after install at $pwshExe"
    }
} else {
    Write-Step "PowerShell $PwshVersion already installed"
}

# --- PATH for later non-interactive shells ---------------------------------
$pythonUserScripts = Join-Path $env:APPDATA 'Python\Python312\Scripts'
New-Item -ItemType Directory -Force -Path $pythonUserScripts | Out-Null
$pathScript = Join-Path $env:TEMP 'fablex-update-machine-path.ps1'
$pathLog = Join-Path $env:TEMP 'fablex-update-machine-path.log'
@"
`$ErrorActionPreference = 'Stop'
`$logPath = '$pathLog'
function Write-Log([string]`$Message) {
    `$Message | Tee-Object -FilePath `$logPath -Append
}
function Add-MachinePathEntry([string]`$Directory) {
    if (-not (Test-Path -LiteralPath `$Directory)) { return }
    `$machinePath = [Environment]::GetEnvironmentVariable('Path', 'Machine')
    `$parts = @()
    if (`$machinePath) {
        `$parts = `$machinePath.Split(';', [System.StringSplitOptions]::RemoveEmptyEntries)
    }
    foreach (`$part in `$parts) {
        if (`$part.TrimEnd('\') -ieq `$Directory.TrimEnd('\')) { return }
    }
    `$newPath = (`$parts + `$Directory) -join ';'
    [Environment]::SetEnvironmentVariable('Path', `$newPath, 'Machine')
    Write-Log "Added `$Directory to machine PATH"
}
try {
    Add-MachinePathEntry '$cargoBin'
    Add-MachinePathEntry '$PwshInstallDir'
    Add-MachinePathEntry (Join-Path $env:APPDATA 'Python\Python312\Scripts')
    `$vsWhere = '$VsWhere'
    if (Test-Path -LiteralPath `$vsWhere) {
        `$installPath = & `$vsWhere -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
        if (`$installPath) {
            `$msvcRoot = Join-Path `$installPath 'VC\Tools\MSVC'
            if (Test-Path -LiteralPath `$msvcRoot) {
                `$msvcVer = Get-ChildItem -LiteralPath `$msvcRoot -Directory | Sort-Object Name -Descending | Select-Object -First 1
                if (`$msvcVer) {
                    Add-MachinePathEntry (Join-Path `$msvcVer.FullName 'bin\Hostx64\x64')
                }
            }
            `$sdkBinRoot = Join-Path `${env:ProgramFiles(x86)} 'Windows Kits\10\bin'
            if (Test-Path -LiteralPath `$sdkBinRoot) {
                `$sdkVer = Get-ChildItem -LiteralPath `$sdkBinRoot -Directory | Where-Object { `$_.Name -like '10.*' } | Sort-Object Name -Descending | Select-Object -First 1
                if (`$sdkVer) {
                    Add-MachinePathEntry (Join-Path `$sdkVer.FullName 'x64')
                }
            }
        }
    }
    exit 0
} catch {
    Write-Log (`$_ | Out-String)
    exit 1
}
"@ | Set-Content -LiteralPath $pathScript -Encoding ASCII

if (Test-IsAdmin) {
    & powershell.exe -NoProfile -ExecutionPolicy Bypass -File $pathScript
    if ($LASTEXITCODE -ne 0) {
        throw "Machine PATH update failed with exit code $LASTEXITCODE"
    }
} else {
    Invoke-ElevatedScript -ScriptPath $pathScript -LogPath $pathLog
}

if ($env:Path -notlike "*$cargoBin*") {
    $env:Path = "$cargoBin;$env:Path"
}

# --- cargo-deny -------------------------------------------------------------
$denyExe = Join-Path $cargoBin 'cargo-deny.exe'
$needDeny = $true
if (Test-Path -LiteralPath $denyExe) {
    $denyVersion = & cargo deny --version
    if ($denyVersion -match [regex]::Escape($CargoDenyVersion)) {
        $needDeny = $false
    }
}
if ($needDeny) {
    Write-Step "Installing cargo-deny $CargoDenyVersion"
    & cargo install cargo-deny --locked --version $CargoDenyVersion
    if ($LASTEXITCODE -ne 0) {
        throw "cargo install cargo-deny failed"
    }
} else {
    Write-Step "cargo-deny $CargoDenyVersion already installed"
}

Write-Step 'Toolchain versions'
& rustc --version
& cargo --version
& cargo deny --version
& (Join-Path $PwshInstallDir 'pwsh.exe') -NoProfile -Command '$PSVersionTable.PSVersion.ToString()'
$vcvars = Find-VcVars64
if (-not $vcvars) {
    throw 'vcvars64.bat not found after toolchain install'
}
Write-Host "MSVC environment: $vcvars"
Write-Host 'baseInstall complete'
