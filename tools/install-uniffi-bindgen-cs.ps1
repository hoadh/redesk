# Installs the pinned uniffi C# generator (ADR 0002). Must match the workspace uniffi pin (=0.32.2).
# Usage: pwsh tools/install-uniffi-bindgen-cs.ps1 [-Force]
param([switch]$Force)
$ErrorActionPreference = 'Stop'

$tag = 'v0.12.1+v0.32.2'
# Commit of that tag (verified 2026-12-08). Tags are mutable; install by commit.
$rev = 'b9c7a749336545753068aff0e454cefe392ae22d'
$expected = 'uniffi-bindgen 0.12.1+v0.32.2'

$existing = Get-Command uniffi-bindgen-cs -ErrorAction SilentlyContinue
if ($existing -and -not $Force) {
    $version = (& uniffi-bindgen-cs --version).Trim()
    if ($version -eq $expected) {
        Write-Output "uniffi-bindgen-cs already pinned: $version"
        exit 0
    }
    Write-Output "Found '$version', expected '$expected'; reinstalling."
}

cargo install --locked --force --git https://github.com/NordSecurity/uniffi-bindgen-cs --rev $rev uniffi-bindgen-cs
if ($LASTEXITCODE -ne 0) { throw "cargo install failed ($LASTEXITCODE)" }

$version = (& uniffi-bindgen-cs --version).Trim()
if ($version -ne $expected) { throw "Installed '$version', expected '$expected'" }
Write-Output "Installed $version"
