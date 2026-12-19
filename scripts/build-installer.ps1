<#
.SYNOPSIS
    Builds saintclip.exe and the Windows installer (Inno Setup).

.DESCRIPTION
    Requirements on this PC:
      - Rust (cargo) in PATH
      - Inno Setup 6 or 7, for example:
          winget install --id JRSoftware.InnoSetup -e -s winget --scope user

    Result: dist\saintclip-<Version>-setup.exe (version from Cargo.toml).

.PARAMETER SkipBuild
    Skips `cargo build --release` and packages the existing
    target\release\saintclip.exe.

.EXAMPLE
    powershell -ExecutionPolicy Bypass -File scripts\build-installer.ps1
#>
param(
    [switch]$SkipBuild
)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot

# Version from Cargo.toml ([package] version = "x.y.z").
$version = $null
foreach ($line in Get-Content (Join-Path $root 'Cargo.toml')) {
    if ($line -match '^\s*version\s*=\s*"([^"]+)"') {
        $version = $Matches[1]
        break
    }
}
if (-not $version) {
    throw 'Could not read the version from Cargo.toml.'
}
Write-Host "saintclip version: $version"

if (-not $SkipBuild) {
    Push-Location $root
    try {
        & cargo build --release
        if ($LASTEXITCODE -ne 0) {
            throw "cargo build --release failed (exit code $LASTEXITCODE)."
        }
    } finally {
        Pop-Location
    }
}

$exe = Join-Path $root 'target\release\saintclip.exe'
if (-not (Test-Path $exe)) {
    throw "saintclip.exe not found: $exe. Build without -SkipBuild."
}

# Find ISCC.exe (Inno Setup compiler): PATH first, then common install folders.
$iscc = $null
$cmd = Get-Command 'ISCC.exe' -ErrorAction SilentlyContinue
if ($cmd) {
    $iscc = $cmd.Source
}
if (-not $iscc) {
    $candidates = @(
        (Join-Path $env:LOCALAPPDATA 'Programs\Inno Setup 6\ISCC.exe'),
        (Join-Path $env:LOCALAPPDATA 'Programs\Inno Setup 7\ISCC.exe'),
        (Join-Path ${env:ProgramFiles(x86)} 'Inno Setup 6\ISCC.exe'),
        (Join-Path $env:ProgramFiles 'Inno Setup 6\ISCC.exe'),
        (Join-Path $env:ProgramFiles 'Inno Setup 7\ISCC.exe')
    )
    foreach ($c in $candidates) {
        if ($c -and (Test-Path $c)) {
            $iscc = $c
            break
        }
    }
}
if (-not $iscc) {
    $found = Get-ChildItem -Path @(
        (Join-Path $env:LOCALAPPDATA 'Programs'),
        ${env:ProgramFiles(x86)},
        $env:ProgramFiles
    ) -Filter 'ISCC.exe' -Recurse -Depth 4 -ErrorAction SilentlyContinue |
        Where-Object { $_.FullName -like '*Inno Setup*' } |
        Select-Object -First 1
    if ($found) {
        $iscc = $found.FullName
    }
}
if (-not $iscc) {
    throw @'
Inno Setup (ISCC.exe) was not found.
Install it with:
  winget install --id JRSoftware.InnoSetup -e -s winget --scope user
Then run this script again.
'@
}
Write-Host "Inno Setup: $iscc"

$iss = Join-Path $root 'installer\saintclip.iss'
& $iscc "/DAppVersion=$version" $iss
if ($LASTEXITCODE -ne 0) {
    throw "ISCC failed (exit code $LASTEXITCODE)."
}

$setup = Join-Path $root "dist\saintclip-$version-setup.exe"
if (-not (Test-Path $setup)) {
    throw "Installer was not created: $setup"
}
$sizeKb = [math]::Round((Get-Item $setup).Length / 1KB)
Write-Host "Done: $setup ($sizeKb KB)"
