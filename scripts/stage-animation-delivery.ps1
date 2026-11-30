#Requires -Version 7.5
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$VerifiedOutput,
    [Parameter(Mandatory)][string]$Contract,
    [Parameter(Mandatory)][string]$SecondSolver,
    [Parameter(Mandatory)][string]$SolverPackage,
    [string]$Python = 'python'
)

$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
$root = (Resolve-Path -LiteralPath "$PSScriptRoot/..").Path
$source = (Resolve-Path -LiteralPath $VerifiedOutput).Path
$head = git -C $root rev-parse HEAD
$common = git -C $root rev-parse --path-format=absolute --git-common-dir
$metadata = Get-Content -Raw -LiteralPath "$source/binaries.json" | ConvertFrom-Json
$proof = Get-Content -Raw -LiteralPath "$source/animation/animation.json" | ConvertFrom-Json
if ($metadata.head -cne $head -or -not $proof.extension) { throw 'Use the verified two-solver output from HEAD' }
$dest = Join-Path (Split-Path -Parent $common) "outputs/mf-animation-solvers/$($head.Substring(0, 8))"
if (Test-Path -LiteralPath $dest) { throw "Use a new destination: $dest" }

New-Item -ItemType Directory -Path $dest | Out-Null
Copy-Item -LiteralPath "$source/full", "$source/animation" -Destination $dest -Recurse
Copy-Item -LiteralPath "$source/animation-seed" -Destination "$dest/scene" -Recurse
Copy-Item -LiteralPath "$source/animation/player-extension" -Destination "$dest/player" -Recurse
Copy-Item -LiteralPath "$source/binaries.json" -Destination $dest
$hashes = @{
    'full/ModuleEngine.exe' = $metadata.editor_sha256
    'full/players/ui-vulkan/Player.exe' = $metadata.player_sha256
    'full/players/animation-gltf-ui-vulkan/Player.exe' = $metadata.gltf_player_sha256
    'full/players/animation-solvers-ui-vulkan/Player.exe' = $metadata.extension_player_sha256
    'full/players/animation-gltf-animation-solvers-ui-vulkan/Player.exe' = $metadata.combined_player_sha256
    'player/Player.exe' = $proof.extension.player.exe_sha256
    'scene/project.json' = $proof.legacy_project_sha256
}
foreach ($relative in $hashes.Keys) {
    if ((Get-FileHash -LiteralPath (Join-Path $dest $relative)).Hash -ine $hashes[$relative]) {
        throw "Delivered file differs from the evidence: $relative"
    }
}
& $Python "$PSScriptRoot/verify_animation_boundary.py" $Contract $SecondSolver --package $SolverPackage |
    Set-Content -Encoding utf8 -LiteralPath "$dest/boundary.json"

@'
@echo off
setlocal
set "DEMO_ROOT=%~dp0"
if not defined MODULE_ENGINE_DIAGNOSTIC_USER_ROOT set "MODULE_ENGINE_DIAGNOSTIC_USER_ROOT=%DEMO_ROOT%personal"
set "DEMO_PROJECT=%~1"
if not defined DEMO_PROJECT set "DEMO_PROJECT=%DEMO_ROOT%scene\project.json"
set "MODULE_ENGINE_DXC=%DEMO_ROOT%full\tools\dxc\dxc.exe"
if not exist "%MODULE_ENGINE_DIAGNOSTIC_USER_ROOT%\" mkdir "%MODULE_ENGINE_DIAGNOSTIC_USER_ROOT%"
pushd "%DEMO_ROOT%full" || exit /b 1
start "" /wait "%DEMO_ROOT%full\ModuleEngine.exe" "%DEMO_PROJECT%"
set "DEMO_EXIT=%ERRORLEVEL%"
popd
exit /b %DEMO_EXIT%
'@ | Set-Content -Encoding ascii -LiteralPath "$dest/OpenEditor.cmd"

@'
@echo off
setlocal
set "DEMO_ROOT=%~dp0"
set "MODULE_ENGINE_DXC="
set "PATH=%SystemRoot%\System32;%SystemRoot%"
if not exist "%DEMO_ROOT%player-state\" mkdir "%DEMO_ROOT%player-state%"
pushd "%DEMO_ROOT%player" || exit /b 1
start "" /wait "%DEMO_ROOT%player\Player.exe" --state-root "%DEMO_ROOT%player-state%"
set "DEMO_EXIT=%ERRORLEVEL%"
popd
exit /b %DEMO_EXIT%
'@ | Set-Content -Encoding ascii -LiteralPath "$dest/OpenPlayer.cmd"

$hashes | ConvertTo-Json | Set-Content -Encoding utf8 -LiteralPath "$dest/sha256.json"
Write-Output $dest
