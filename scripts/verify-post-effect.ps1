#Requires -Version 7.5
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Target,
    [Parameter(Mandatory)][string]$Output
)

$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
$root = (Resolve-Path -LiteralPath "$PSScriptRoot/..").Path
$outputRoot = [IO.Path]::GetFullPath($Output, $root)
if (Test-Path -LiteralPath $outputRoot) { throw "Use a new evidence directory: $outputRoot" }
$full = Join-Path $outputRoot 'full'
$archive = Join-Path $outputRoot 'source.tar'
$targetRoot = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { Join-Path $root 'target' }
$built = Join-Path $targetRoot "$Target/release/module-engine-editor.exe"
$editor = Join-Path $full 'ModuleEngine.exe'

Push-Location -LiteralPath $root
try {
    cargo build --offline --locked --release --target $Target -p module-engine-editor --features verification
    New-Item -ItemType Directory -Path $full | Out-Null
    git archive --format=tar --output=$archive HEAD
    tar.exe -xf $archive -C $full
    $archiveHash = (Get-FileHash -LiteralPath $archive).Hash
    Remove-Item -LiteralPath $archive
    Copy-Item -LiteralPath $built -Destination $editor
    $editorHash = (Get-FileHash -LiteralPath $editor).Hash
    if ($editorHash -cne (Get-FileHash -LiteralPath $built).Hash) {
        throw 'The retained Editor differs from the Cargo artifact'
    }
    $dxc = (Resolve-Path -LiteralPath $env:MODULE_ENGINE_DXC).Path
    $dxcDirectory = Split-Path -Parent $dxc
    $dxcTarget = Join-Path $full 'tools/dxc'
    New-Item -ItemType Directory -Force -Path $dxcTarget | Out-Null
    Copy-Item -LiteralPath $dxc, "$dxcDirectory/dxcompiler.dll", "$dxcDirectory/dxil.dll" -Destination $dxcTarget
    @{
        head = git rev-parse HEAD
        editor_sha256 = $editorHash
        source_archive_sha256 = $archiveHash
        dxc_sha256 = (Get-FileHash -LiteralPath $dxc).Hash
        target = $Target
        features = 'default + verification'
    } | ConvertTo-Json | Set-Content -Encoding utf8 -LiteralPath "$outputRoot/binaries.json"
    Push-Location -LiteralPath $full
    try {
        & $editor --seal-source-project $full
        $starter = Join-Path $full 'starter.json'
        & $editor --new-game $starter
        & $editor --post-effect-baseline $starter (Join-Path $outputRoot 'baseline')
    } finally {
        Pop-Location
    }
} finally {
    Pop-Location
}
