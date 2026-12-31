#Requires -Version 7.5
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Artifacts,
    [Parameter(Mandatory)][string]$Python
)

$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
$target = 'x86_64-pc-windows-msvc'
$cargoOptions = @('--offline', '--locked', '--release', '--target', $target)

function Invoke-Tests([string]$LogName, [string[]]$TestArguments) {
    $log = Join-Path $Artifacts $LogName
    cargo test @cargoOptions @TestArguments 2>&1 | Tee-Object -LiteralPath $log
    if (-not (Select-String -LiteralPath $log -Pattern 'test result: ok\. [1-9][0-9]* passed; 0 failed;' -Quiet)) {
        throw "No successful tests recorded in $LogName"
    }
}

Invoke-Tests 'services.log' @('-p','module-engine-host-services','--features','audio,persistence','--lib','--','--test-threads=1')
Invoke-Tests 'legacy-audio.log' @('-p','module-engine-editor','--features','verification','--bin','module-engine-editor','game_package::tests::legacy_game_audio_uses_the_installed_playback_alias_and_host_asset_resolver','--','--exact','--test-threads=1')
Invoke-Tests 'host-settings.log' @('-p','module-engine-host','--lib','game_host::player_settings::tests::','--','--test-threads=1')

$treeOptions = @('--offline','--locked','--target',$target,'--edges','normal,build','--prefix','none','--format','{p}')
$serviceTree = cargo tree @treeOptions -p module-engine-host-services --no-default-features --features audio
$serviceTree | Set-Content -Encoding utf8 -LiteralPath (Join-Path $Artifacts 'audio-cargo-tree.txt')
if ($serviceTree -match '^module-engine-project ') { throw 'Host audio links project-tools' }

cargo build @cargoOptions -p module-engine-editor --features verification
$targetRoot = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { 'target' }
$built = Join-Path $targetRoot "$target/release/module-engine-editor.exe"
$backend = Join-Path $Artifacts 'full'
$null = New-Item -ItemType Directory -Path $backend
$archive = Join-Path $Artifacts 'full.tar'
git archive --format=tar "--output=$archive" HEAD
tar.exe -xf $archive -C $backend
$dxc = Split-Path -Parent (Resolve-Path -LiteralPath $env:MODULE_ENGINE_DXC).Path
foreach ($name in 'dxc.exe', 'dxcompiler.dll', 'dxil.dll') {
    Copy-Item -LiteralPath "$dxc/$name" -Destination "$backend/tools/dxc/$name"
}
$editor = Join-Path $backend 'ModuleEngine.exe'
Copy-Item -LiteralPath $built -Destination $editor
$editorHash = (Get-FileHash -LiteralPath $editor).Hash.ToLowerInvariant()
if ($editorHash -ne (Get-FileHash -LiteralPath $built).Hash) { throw 'Editor copy differs from the Cargo artifact' }

$sample = Join-Path $Artifacts 'sample'
$package = Join-Path $Artifacts 'player'
$state = Join-Path $Artifacts 'profile'
Push-Location -LiteralPath $backend
try {
    & $editor --seal-source-project $backend
    & $Python -X utf8 -B "$PSScriptRoot/native_settings_fixture.py" $backend $sample --prepare
    & $editor --export-game (Join-Path $backend 'native-settings.json') $package
} finally {
    Pop-Location
}
$manifest = Get-Content -LiteralPath (Join-Path $package 'player.json') -Raw | ConvertFrom-Json
$features = @($manifest.native_features)
if ($features -notcontains 'arpg' -or $features -notcontains 'persistence' -or $features -contains 'audio') {
    throw 'Settings sample export must select persistence and omit audio'
}
$playerTree = cargo tree @treeOptions -p module-engine-player --no-default-features --features ($features -join ',')
$playerTree | Set-Content -Encoding utf8 -LiteralPath (Join-Path $Artifacts 'player-cargo-tree.txt')
if ($playerTree -match '^(kira|cpal) ') { throw 'Audio-free Player links an audio backend' }

$choice = Get-Content -LiteralPath (Join-Path $sample 'sample-report.json') -Raw | ConvertFrom-Json
$option = $choice.options | Where-Object id -ne $choice.authored_selection | Select-Object -First 1 -ExpandProperty id
if (-not $option) { throw 'Settings fixture needs a different choice' }
$player = Join-Path $package 'Player.exe'
$playerHash = (Get-FileHash -LiteralPath $player).Hash.ToLowerInvariant()
$write = Join-Path $Artifacts 'write'
$reopen = Join-Path $Artifacts 'reopen'
& $player --settings-check $write --state-root $state --choose $choice.setting $option
& $player --settings-check $reopen --state-root $state
$first = Get-Content -LiteralPath (Join-Path $write 'settings-report.json') -Raw | ConvertFrom-Json -AsHashtable
$second = Get-Content -LiteralPath (Join-Path $reopen 'settings-report.json') -Raw | ConvertFrom-Json -AsHashtable
$saves = @(Get-ChildItem -LiteralPath $state -Recurse -File -Filter '*.json')
if ($first.kind -cne 'standalone-player-native-menu' -or $second.kind -cne $first.kind -or
    $first.before[$choice.setting].selected -ne $choice.authored_selection -or
    $first.process_id -eq $second.process_id -or $saves.Count -ne 1 -or
    $first.after[$choice.setting].selected -ne $option -or $second.before[$choice.setting].selected -ne $option -or
    -not $first.after[$choice.setting].persistence.saved -or -not $second.before[$choice.setting].persistence.saved -or
    -not $first.package_files_unchanged -or -not $second.package_files_unchanged -or
    $first.source_compilation -or $second.source_compilation -or
    $playerHash -ne (Get-FileHash -LiteralPath $player).Hash) {
    throw 'The sealed Player did not preserve and restore the selected settings choice'
}
@{
    head = git rev-parse HEAD
    target = $target
    native_features = $features
    editor_sha256 = $editorHash
    player_sha256 = $playerHash
    save_sha256 = (Get-FileHash -LiteralPath $saves[0].FullName).Hash.ToLowerInvariant()
    setting = $choice.setting
    saved_option = $option
    write_process = $first.process_id
    reopen_process = $second.process_id
} | ConvertTo-Json -Depth 6 | Set-Content -Encoding utf8 -LiteralPath (Join-Path $Artifacts 'build.json')
