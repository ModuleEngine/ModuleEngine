#Requires -Version 7.5
[CmdletBinding()]
param([Parameter(Mandatory)][string]$VerifiedOutput)

$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
$root = (Resolve-Path -LiteralPath "$PSScriptRoot/..").Path
$source = (Resolve-Path -LiteralPath $VerifiedOutput).Path
$head = git -C $root rev-parse HEAD
$common = git -C $root rev-parse --path-format=absolute --git-common-dir
$metadata = Get-Content -Raw -LiteralPath "$source/binaries.json" | ConvertFrom-Json
$milestone = Get-Content -Raw -LiteralPath "$source/milestone/milestone.json" | ConvertFrom-Json
if ($metadata.head -cne $head) { throw 'The verified delivery must match the current HEAD' }

$dest = Join-Path (Split-Path -Parent $common) "outputs/mf-post-effect/$($head.Substring(0, 8))"
if (Test-Path -LiteralPath $dest) { throw "Delivery already exists: $dest" }
$hashes = @{
    'full/ModuleEngine.exe' = $metadata.editor_sha256
    'full/players/ui-vulkan/Player.exe' = $metadata.player_sha256
    'milestone/player-b-v1/Player.exe' = $metadata.player_sha256
    'milestone/demo/project.json' = $milestone.demo_project_sha256
}
foreach ($relative in $hashes.Keys) {
    if ((Get-FileHash -LiteralPath (Join-Path $source $relative)).Hash -ine $hashes[$relative]) {
        throw "Verified input hash mismatch: $relative"
    }
}

New-Item -ItemType Directory -Path $dest | Out-Null
Copy-Item -LiteralPath "$source/full", "$source/baseline", "$source/milestone" -Destination $dest -Recurse -Force
Copy-Item -LiteralPath "$source/binaries.json" -Destination $dest
Copy-Item -LiteralPath "$dest/full/examples/modular-post-effect/passes" -Destination "$dest/packages" -Recurse
Copy-Item -LiteralPath "$dest/milestone/demo" -Destination "$dest/milestone/demo-seed" -Recurse -Force
foreach ($relative in $hashes.Keys) {
    if ((Get-FileHash -LiteralPath (Join-Path $dest $relative)).Hash -ine $hashes[$relative]) {
        throw "Staged file hash mismatch: $relative"
    }
}

@'
@echo off
setlocal
set "DEMO_ROOT=%~dp0"
set "MODULE_ENGINE_DIAGNOSTIC_USER_ROOT=%DEMO_ROOT%personal"
set "MODULE_ENGINE_DXC=%DEMO_ROOT%full\tools\dxc\dxc.exe"
if not exist "%MODULE_ENGINE_DIAGNOSTIC_USER_ROOT%\" mkdir "%MODULE_ENGINE_DIAGNOSTIC_USER_ROOT%"
pushd "%DEMO_ROOT%full" || exit /b 1
start "" /wait "%DEMO_ROOT%full\ModuleEngine.exe" "%DEMO_ROOT%milestone\demo\project.json"
set "DEMO_EXIT=%ERRORLEVEL%"
popd
exit /b %DEMO_EXIT%
'@ | Set-Content -Encoding ascii -LiteralPath "$dest/OpenDemo.cmd"

@'
@echo off
setlocal
set "DEMO_ROOT=%~dp0"
set "MODULE_ENGINE_DXC="
set "PATH=%SystemRoot%\System32;%SystemRoot%"
if not exist "%DEMO_ROOT%player-state\" mkdir "%DEMO_ROOT%player-state"
pushd "%DEMO_ROOT%milestone\player-b-v1" || exit /b 1
start "" /wait "%DEMO_ROOT%milestone\player-b-v1\Player.exe" --state-root "%DEMO_ROOT%player-state"
set "DEMO_EXIT=%ERRORLEVEL%"
popd
exit /b %DEMO_EXIT%
'@ | Set-Content -Encoding ascii -LiteralPath "$dest/OpenPlayer.cmd"

Write-Output $dest
