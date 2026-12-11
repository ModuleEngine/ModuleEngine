#Requires -Version 7.5
[CmdletBinding()]
param([Parameter(Mandatory)][string]$Artifacts)

$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
$target = 'x86_64-pc-windows-msvc'
$features = 'desktop,arpg,puzzle,g1'
cargo build --offline --locked --release --target $target --package module-engine-editor --no-default-features --features $features

$folder = (New-Item -ItemType Directory -Path (Join-Path $Artifacts 'editor-no-physics')).FullName
$targetRoot = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { 'target' }
$binary = Join-Path $targetRoot "$target/release/module-engine-editor.exe"
$editor = Join-Path $folder 'ModuleEngine.exe'
Copy-Item -LiteralPath $binary -Destination $editor
$hash = (Get-FileHash -LiteralPath $editor).Hash.ToLowerInvariant()
if ($hash -ine (Get-FileHash -LiteralPath $binary).Hash) { throw 'Physics-free Editor copy differs from Cargo product.' }

$projectPath = Join-Path $folder 'two-arenas.json'
& $editor --new-game $projectPath
$project = Get-Content -LiteralPath $projectPath -Raw | ConvertFrom-Json
$scheduled = @($project.game.execution.stages | ForEach-Object { $_.nodes.module })
$offered = @($project.engine_profile.blueprint.available_modules)
if ($scheduled -notcontains 'game.collision' -or $scheduled -contains 'physics.rapier' -or
    $offered -contains 'physics.rapier') {
    throw 'The physics-free Two Arenas template did not select its planar collision schedule.'
}

@{
    head = git rev-parse HEAD
    target = $target
    features = $features
    editor_sha256 = $hash
    project_sha256 = (Get-FileHash -LiteralPath $projectPath).Hash.ToLowerInvariant()
    scheduled_modules = $scheduled
} | ConvertTo-Json -Depth 5 | Set-Content -Encoding utf8 -LiteralPath (Join-Path $folder 'build.json')
