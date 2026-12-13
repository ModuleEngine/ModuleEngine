#Requires -Version 7.5
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Target,
    [string]$Output = "outputs/verification/mf-post-effect-$([guid]::NewGuid().ToString('N').Substring(0, 8))"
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
$playerBuilt = Join-Path $targetRoot "$Target/release/module-engine-player.exe"
$editor = Join-Path $full 'ModuleEngine.exe'
$player = Join-Path $full 'players/ui-vulkan/Player.exe'

Push-Location -LiteralPath $root
try {
    if (git status --porcelain) {
        throw 'Commit the verification inputs before building the Editor and archiving HEAD'
    }
    cargo build --offline --locked --release --target $Target -p module-engine-editor --features verification
    cargo build --offline --locked --release --target $Target -p module-engine-player --no-default-features --features ui,vulkan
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
    New-Item -ItemType Directory -Path (Split-Path -Parent $player) | Out-Null
    Copy-Item -LiteralPath $playerBuilt -Destination $player
    $playerHash = (Get-FileHash -LiteralPath $player).Hash
    if ($playerHash -cne (Get-FileHash -LiteralPath $playerBuilt).Hash) {
        throw 'The retained Player differs from the Cargo artifact'
    }
    $minimalTree = cargo tree --offline --locked --target $Target -p module-engine-player --no-default-features --edges normal
    $minimalTree | Set-Content -Encoding utf8 -LiteralPath "$outputRoot/minimal-player-tree.txt"
    if ($minimalTree -match 'module-engine-animation-(gltf|bone-sway)\s') {
        throw 'The minimal Player links an animation provider'
    }
    cargo build --offline --locked --release --target $Target -p module-engine-player --no-default-features --features ui,vulkan,animation-gltf
    $gltfPlayer = Join-Path $full 'players/animation-gltf-ui-vulkan/Player.exe'
    New-Item -ItemType Directory -Path (Split-Path -Parent $gltfPlayer) | Out-Null
    Copy-Item -LiteralPath $playerBuilt -Destination $gltfPlayer
    cargo build --offline --locked --release --target $Target -p module-engine-player --no-default-features --features ui,vulkan,animation-solvers
    $extensionPlayer = Join-Path $full 'players/animation-solvers-ui-vulkan/Player.exe'
    New-Item -ItemType Directory -Path (Split-Path -Parent $extensionPlayer) | Out-Null
    Copy-Item -LiteralPath $playerBuilt -Destination $extensionPlayer
    cargo build --offline --locked --release --target $Target -p module-engine-player --no-default-features --features ui,vulkan,animation-gltf,animation-solvers
    $combinedPlayer = Join-Path $full 'players/animation-gltf-animation-solvers-ui-vulkan/Player.exe'
    New-Item -ItemType Directory -Path (Split-Path -Parent $combinedPlayer) | Out-Null
    Copy-Item -LiteralPath $playerBuilt -Destination $combinedPlayer
    $dxc = (Resolve-Path -LiteralPath $env:MODULE_ENGINE_DXC).Path
    $dxcDirectory = Split-Path -Parent $dxc
    $dxcTarget = Join-Path $full 'tools/dxc'
    New-Item -ItemType Directory -Force -Path $dxcTarget | Out-Null
    Copy-Item -LiteralPath $dxc, "$dxcDirectory/dxcompiler.dll", "$dxcDirectory/dxil.dll" -Destination $dxcTarget
    @{
        head = git rev-parse HEAD
        editor_sha256 = $editorHash
        player_sha256 = $playerHash
        gltf_player_sha256 = (Get-FileHash -LiteralPath $gltfPlayer).Hash
        extension_player_sha256 = (Get-FileHash -LiteralPath $extensionPlayer).Hash
        combined_player_sha256 = (Get-FileHash -LiteralPath $combinedPlayer).Hash
        source_archive_sha256 = $archiveHash
        dxc_sha256 = (Get-FileHash -LiteralPath $dxc).Hash
        target = $Target
        features = 'default + verification'
        player_features = 'ui,vulkan'
    } | ConvertTo-Json | Set-Content -Encoding utf8 -LiteralPath "$outputRoot/binaries.json"
    Push-Location -LiteralPath $full
    try {
        & $editor --seal-source-project $full
        $starter = Join-Path $full 'starter.json'
        & $editor --new-game $starter
        & $editor --post-effect-baseline $starter (Join-Path $outputRoot 'baseline')
        $baseline = Join-Path $outputRoot 'baseline/post-effect/project.json'
        & $editor --post-effect-check $baseline (Join-Path $outputRoot 'milestone')
        $effectProject = Join-Path $outputRoot 'milestone/verification-project/project.json'
        $effectTeam = Join-Path $outputRoot 'effect-team'
        & $editor --export-team $effectProject $effectTeam
        $profiles = [ordered]@{}
        $profiles.full = & $editor --capabilities $effectProject | ConvertFrom-Json
        $teamEditor = Join-Path $effectTeam 'ModuleEngine.exe'
        $teamProject = Join-Path $effectTeam 'project.json'
        & $teamEditor --check $teamProject
        $profiles.effect_team = & $teamEditor --capabilities $teamProject | ConvertFrom-Json
        $animation = Join-Path $outputRoot 'animation-seed'
        Copy-Item -LiteralPath (Join-Path $full 'examples/modular-animation/p0') -Destination $animation -Recurse
        New-Item -ItemType Directory -Path "$animation/assets/models" | Out-Null
        Copy-Item -LiteralPath (Join-Path $full 'examples/modular-post-effect/wave.gltf') -Destination "$animation/assets/models/wave.gltf"
        & $editor --animation-contract-check "$animation/project.json" (Join-Path $outputRoot 'animation')

        $poseTeam = Join-Path $outputRoot 'animation/team'
        $teamEditor = Join-Path $poseTeam 'ModuleEngine.exe'
        $profiles.pose_team = & $teamEditor --capabilities (Join-Path $poseTeam 'project.json') | ConvertFrom-Json
        if ($profiles.full.profile -cne 'full' -or $profiles.full.engine_available -ne $true) {
            throw 'The sealed sample Full must allow Engine authoring'
        }
        foreach ($team in @($profiles.effect_team, $profiles.pose_team)) {
            if ($team.profile -cne 'team' -or $team.engine_available -ne $false) {
                throw 'The exported sample Team must freeze Engine authoring'
            }
        }
        $profiles | ConvertTo-Json -Depth 8 | Set-Content -Encoding utf8 -LiteralPath "$outputRoot/profiles.json"
    } finally {
        Pop-Location
    }
} finally {
    Pop-Location
}
