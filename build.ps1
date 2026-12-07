# Builds the native Rust widget with Cargo and the MSVC Windows SDK.
#   .\build.ps1        # -> dist\TaskbarWidget.exe
#   .\build.ps1 -Portable  # also copy it next to the script for a quick test run
param([switch]$Portable, [switch]$Test)
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $MyInvocation.MyCommand.Path
Push-Location -LiteralPath $root
try {
    if ($Test) {
        & cargo test --locked
        if ($LASTEXITCODE -ne 0) { throw "Rust tests failed" }
    }
    $metadata = & cargo metadata --locked --no-deps --format-version 1
    if ($LASTEXITCODE -ne 0) { throw "cargo metadata failed" }
    $targetDir = ($metadata | ConvertFrom-Json).target_directory
    & cargo build --locked --release
    if ($LASTEXITCODE -ne 0) { throw "Rust build failed" }
    New-Item -ItemType Directory -Force "$root\dist" | Out-Null
    Copy-Item -LiteralPath "$targetDir\release\TaskbarWidget.exe" -Destination "$root\dist\TaskbarWidget.exe" -Force
    if ($Portable) { Copy-Item -LiteralPath "$root\dist\TaskbarWidget.exe" -Destination "$root\TaskbarWidget.exe" -Force }
    Get-Item -LiteralPath "$root\dist\TaskbarWidget.exe" | Select-Object Name, Length
} finally { Pop-Location }
