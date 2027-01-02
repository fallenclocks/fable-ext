#Requires -Version 5.1
# Idempotent repository bootstrap for FableExt Cloud Agent builds.
# Warms Cargo, the fablex CLI, the mock game, docs npm packages, and Python test tools.
$ErrorActionPreference = 'Stop'

$RepoRoot = 'C:\agent\repos\fable-ext'
if (Test-Path -LiteralPath $RepoRoot) {
    Set-Location -LiteralPath $RepoRoot
} elseif (Test-Path -LiteralPath (Join-Path (Get-Location) 'Cargo.toml')) {
    $RepoRoot = (Get-Location).Path
} else {
    throw "FableExt checkout not found at $RepoRoot"
}

$cargoBin = Join-Path $env:USERPROFILE '.cargo\bin'
if (Test-Path -LiteralPath $cargoBin) {
    $env:Path = "$cargoBin;$env:Path"
}
$pythonUserScripts = Join-Path $env:APPDATA 'Python\Python312\Scripts'
New-Item -ItemType Directory -Force -Path $pythonUserScripts | Out-Null
$env:Path = "$pythonUserScripts;$env:Path"
$pwshDir = Join-Path $env:ProgramFiles 'PowerShell\7'
if (Test-Path -LiteralPath (Join-Path $pwshDir 'pwsh.exe')) {
    $env:Path = "$pwshDir;$env:Path"
}

function Write-Step([string]$Message) {
    Write-Host "==> $Message"
}

function Import-MsvcEnvironment {
    $vswhere = Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio\Installer\vswhere.exe'
    if (-not (Test-Path -LiteralPath $vswhere)) {
        throw 'vswhere.exe is missing; run .cursor/base-install.ps1 first'
    }
    $installPath = & $vswhere -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
    if (-not $installPath) {
        throw 'Visual Studio C++ tools are missing; run .cursor/base-install.ps1 first'
    }
    $vcvars = Join-Path $installPath 'VC\Auxiliary\Build\vcvars64.bat'
    if (-not (Test-Path -LiteralPath $vcvars)) {
        throw "vcvars64.bat not found at $vcvars"
    }
    $tempFile = Join-Path $env:TEMP 'fablex-vcvars-env.txt'
    cmd.exe /c "`"$vcvars`" >nul && set" | Set-Content -LiteralPath $tempFile -Encoding ASCII
    Get-Content -LiteralPath $tempFile | ForEach-Object {
        if ($_ -match '^(.*?)=(.*)$') {
            [System.Environment]::SetEnvironmentVariable($matches[1], $matches[2], 'Process')
        }
    }
}

if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
    throw 'cargo is missing; run .cursor/base-install.ps1 first'
}
if (-not (Get-Command node -ErrorAction SilentlyContinue)) {
    throw 'node is missing from the Windows image'
}
if (-not (Get-Command python -ErrorAction SilentlyContinue)) {
    throw 'python is missing from the Windows image'
}

Import-MsvcEnvironment
$env:Path = "$cargoBin;$env:Path"

Write-Step 'Fetching locked Cargo dependencies'
& cargo fetch --locked
if ($LASTEXITCODE -ne 0) {
    throw "cargo fetch --locked failed with exit code $LASTEXITCODE"
}

Write-Step 'Building the workspace'
& cargo build --workspace --locked
if ($LASTEXITCODE -ne 0) {
    throw "cargo build --workspace --locked failed with exit code $LASTEXITCODE"
}

Write-Step 'Building fablex and the mock game'
& cargo build --locked -p fablex-cli --bin fablex
if ($LASTEXITCODE -ne 0) {
    throw "cargo build fablex failed with exit code $LASTEXITCODE"
}
& cargo build --locked -p fablex-stage --features mockgame --bin fablex-mock
if ($LASTEXITCODE -ne 0) {
    throw "cargo build fablex-mock failed with exit code $LASTEXITCODE"
}

Write-Step 'Compiling workspace tests without running them'
& cargo test --workspace --locked --no-run
if ($LASTEXITCODE -ne 0) {
    throw "cargo test --workspace --locked --no-run failed with exit code $LASTEXITCODE"
}

Write-Step 'Installing docs npm packages from the lockfile'
& npm --prefix docs ci
if ($LASTEXITCODE -ne 0) {
    throw "npm --prefix docs ci failed with exit code $LASTEXITCODE"
}

Write-Step 'Installing pinned Python test tools'
& python -m pip install --user --disable-pip-version-check `
    'pytest==9.2.0' `
    'pytest-xdist==3.9.0' `
    'filelock==4.7.0' `
    'ruff==0.17.8' `
    'mypy==2.5.0'
if ($LASTEXITCODE -ne 0) {
    throw "pip install of Python test tools failed with exit code $LASTEXITCODE"
}
if (Test-Path -LiteralPath $pythonUserScripts) {
    $env:Path = "$pythonUserScripts;$env:Path"
}

$fablex = Join-Path $RepoRoot 'target\debug\fablex.exe'
$mock = Join-Path $RepoRoot 'target\debug\fablex-mock.exe'
if (-not (Test-Path -LiteralPath $fablex)) {
    throw "missing $fablex after install"
}
if (-not (Test-Path -LiteralPath $mock)) {
    throw "missing $mock after install"
}

Write-Step 'Install outputs'
& $fablex --version
Write-Host "fablex-mock: $mock"
Write-Host 'install complete'
