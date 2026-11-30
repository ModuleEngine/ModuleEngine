#Requires -Version 7.5
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Target,
    [string]$Output = "outputs/verification/mf-animation-load-$([guid]::NewGuid().ToString('N').Substring(0, 8))"
)

$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
$root = (Resolve-Path -LiteralPath "$PSScriptRoot/..").Path
$outputRoot = [IO.Path]::GetFullPath($Output, $root)
$targetRoot = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { Join-Path $root 'target' }
$editor = Join-Path $targetRoot "$Target/release/module-engine-editor.exe"

Push-Location -LiteralPath $root
try {
    cargo build --offline --locked --release --target $Target -p module-engine-editor --features verification
    New-Item -ItemType Directory -Force -Path (Split-Path -Parent $outputRoot) | Out-Null
    & $editor --animation-bench $outputRoot
    @{
        head = git rev-parse HEAD
        editor_sha256 = (Get-FileHash -LiteralPath $editor -Algorithm SHA256).Hash
        target = $Target
        features = 'default + verification'
    } | ConvertTo-Json | Set-Content -Encoding utf8 -LiteralPath "$outputRoot/build.json"
} finally {
    Pop-Location
}
