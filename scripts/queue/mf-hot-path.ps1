#Requires -Version 7.5
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Artifacts
)

$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
$target = 'x86_64-pc-windows-msvc'
rustc -vV
cargo build --offline --locked --release --target $target -p module-engine-editor --features mf-hot-path-probe
$built = Join-Path $env:CARGO_TARGET_DIR "$target/release/module-engine-editor.exe"
$editor = Join-Path $Artifacts 'module-engine-editor.exe'
Copy-Item -LiteralPath $built -Destination $editor
