#Requires -Version 7.5
[CmdletBinding()]
param([Parameter(Mandatory)][string]$Artifacts)

$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
$head = git rev-parse HEAD
$common = git rev-parse --path-format=absolute --git-common-dir
$bundle = Join-Path (Split-Path -Parent $common) "outputs/mf-animation-solvers/$($head.Substring(0, 8))"
$binaries = Get-Content -Raw -LiteralPath "$bundle/binaries.json" | ConvertFrom-Json
$proof = Get-Content -Raw -LiteralPath "$bundle/animation/animation.json" | ConvertFrom-Json -AsHashtable
$editor = "$bundle/full/ModuleEngine.exe"
$player = "$bundle/player/Player.exe"
$working = Join-Path $Artifacts 'working'
Copy-Item -LiteralPath "$bundle/scene" -Destination $working -Recurse
$project = Join-Path $working 'project.json'
$env:MODULE_ENGINE_DIAGNOSTIC_USER_ROOT = Join-Path $Artifacts 'personal'
$extensionExport = Join-Path $Artifacts 'native-extension'
$gltfExport = Join-Path $Artifacts 'native-gltf'
$editorHash = (Get-FileHash -LiteralPath $editor).Hash
$playerHash = (Get-FileHash -LiteralPath $player).Hash
if ($binaries.head -cne $head -or $binaries.editor_sha256 -ine $editorHash -or
    $proof.extension.player.exe_sha256 -ine $playerHash) {
    throw 'The retained Editor and Player must match the verified source snapshot'
}
$scene = (Get-ChildItem -LiteralPath "$working/scenes" -Recurse -Filter '*.scene.json' -File).FullName
function Read-Animation {
    $source = Get-Content -LiteralPath $scene -Raw | ConvertFrom-Json -AsHashtable
    $object = $source.scene.objects | Where-Object { $_.object.id -eq 1 }
    return $object.components.mesh.animation
}
if (Read-Animation) { throw 'Start from the supplied unmodified P0 scene' }
Write-Output 'Operator: set glTF clip Wave, speed 1.75. Select the additional solver and Right arm. Play with amplitude 18 and 70. Save and close the Editor.'
& "$bundle/OpenEditor.cmd" $project
$selected = Read-Animation
$expected = $proof.extension.binding
if (-not $selected -or $selected.solver.id -cne $expected.solver.id -or
    ((ConvertTo-Json -Depth 20 -Compress -InputObject $selected.settings) -cne
     (ConvertTo-Json -Depth 20 -Compress -InputObject $expected.settings))) {
    throw 'The original scene did not save the expected choices and both providers settings'
}
Write-Output 'Operator: verify the standalone Player window, then close it.'
& "$bundle/OpenPlayer.cmd"
Write-Output "Operator: reopen and confirm the saved values. Export into $extensionExport. Restore glTF at the same clip and speed, save and close the Editor."
& "$bundle/OpenEditor.cmd" $project
$restored = Read-Animation
if ($restored.solver.id -ceq $selected.solver.id -or
    ((ConvertTo-Json -Depth 20 -Compress -InputObject $restored.settings) -cne
     (ConvertTo-Json -Depth 20 -Compress -InputObject $selected.settings))) {
    throw 'The restored selection did not keep both sets of parameters'
}
Write-Output "Operator: fully reopen the saved project. Confirm Wave at 1.75 and export to $gltfExport, then close the Editor."
& "$bundle/OpenEditor.cmd" $project
foreach ($variant in @(
    @{ folder = $extensionExport; expected = $proof.extension.player.png_sha256 },
    @{ folder = $gltfExport; expected = $proof.gltf_player.png_sha256 }
)) {
    $binary = Join-Path $variant.folder 'Player.exe'
    $receipt = $variant.folder + '-receipt'
    & $binary --verify-package $variant.folder $receipt
    if ((Get-FileHash -LiteralPath "$receipt/player-frame.png").Hash -ine $variant.expected) {
        throw "The Player exported in the native Editor differs from the reference: $binary"
    }
    Write-Output "Operator: confirm animation in the separate window and close it: $binary"
    Push-Location -LiteralPath $variant.folder
    try { & $binary --state-root (Join-Path $Artifacts 'player-state') }
    finally { Pop-Location }
}
@{
    commit = $head
    editor_sha256 = $editorHash
    player_sha256 = $playerHash
    project_sha256 = (Get-FileHash -LiteralPath $project).Hash
    selected = $selected
    restored = $restored
} | ConvertTo-Json -Depth 20 | Set-Content -Encoding utf8 -LiteralPath "$Artifacts/animation-window.json"
