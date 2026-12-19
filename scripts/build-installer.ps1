<#
.SYNOPSIS
    Baut saintclip.exe und den Windows-Installer (Inno Setup).

.DESCRIPTION
    Voraussetzungen auf dem PC:
      - Rust (cargo) im PATH
      - Inno Setup 6 oder 7, z. B.:
          winget install --id JRSoftware.InnoSetup -e -s winget --scope user

    Ergebnis: dist\saintclip-<Version>-setup.exe (Version aus Cargo.toml).

.PARAMETER SkipBuild
    Ueberspringt `cargo build --release` und packt das vorhandene
    target\release\saintclip.exe ein.

.EXAMPLE
    powershell -ExecutionPolicy Bypass -File scripts\build-installer.ps1
#>
param(
    [switch]$SkipBuild
)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot

# Version aus Cargo.toml ([package] version = "x.y.z").
$version = $null
foreach ($line in Get-Content (Join-Path $root 'Cargo.toml')) {
    if ($line -match '^\s*version\s*=\s*"([^"]+)"') {
        $version = $Matches[1]
        break
    }
}
if (-not $version) {
    throw 'Version konnte nicht aus Cargo.toml gelesen werden.'
}
Write-Host "saintclip Version: $version"

if (-not $SkipBuild) {
    Push-Location $root
    try {
        & cargo build --release
        if ($LASTEXITCODE -ne 0) {
            throw "cargo build --release fehlgeschlagen (Exitcode $LASTEXITCODE)."
        }
    } finally {
        Pop-Location
    }
}

$exe = Join-Path $root 'target\release\saintclip.exe'
if (-not (Test-Path $exe)) {
    throw "saintclip.exe nicht gefunden: $exe. Bitte ohne -SkipBuild bauen."
}

# ISCC.exe (Inno Setup Compiler) suchen: PATH, dann uebliche Installationsorte.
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
Inno Setup (ISCC.exe) wurde nicht gefunden.
Bitte installieren mit:
  winget install --id JRSoftware.InnoSetup -e -s winget --scope user
Danach dieses Skript erneut ausfuehren.
'@
}
Write-Host "Inno Setup: $iscc"

$iss = Join-Path $root 'installer\saintclip.iss'
& $iscc "/DAppVersion=$version" $iss
if ($LASTEXITCODE -ne 0) {
    throw "ISCC fehlgeschlagen (Exitcode $LASTEXITCODE)."
}

$setup = Join-Path $root "dist\saintclip-$version-setup.exe"
if (-not (Test-Path $setup)) {
    throw "Installer wurde nicht erzeugt: $setup"
}
$sizeKb = [math]::Round((Get-Item $setup).Length / 1KB)
Write-Host "Fertig: $setup ($sizeKb KB)"
