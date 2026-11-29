#Requires -Version 7.5
[CmdletBinding()]
param([Parameter(Mandatory)][string]$Artifacts)

$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
$head = git rev-parse HEAD
$common = git rev-parse --path-format=absolute --git-common-dir
$bundle = Join-Path (Split-Path -Parent $common) "outputs/mf-post-effect/$($head.Substring(0, 8))"
$binaries = Get-Content -Raw -LiteralPath (Join-Path $bundle 'binaries.json') | ConvertFrom-Json
$editor = Join-Path $bundle 'full/ModuleEngine.exe'
$editorHash = (Get-FileHash -LiteralPath $editor).Hash
if ($binaries.head -cne $head -or $binaries.editor_sha256 -cne $editorHash) {
    throw 'The retained Editor does not match the queued source and binary evidence.'
}

$projectPath = Join-Path $bundle 'milestone/demo/project.json'
$beforeHash = (Get-FileHash -LiteralPath $projectPath).Hash
$before = Get-Content -Raw -LiteralPath $projectPath | ConvertFrom-Json -Depth 100
$beforePass = ($before.root.nodes | Where-Object module -eq 'render.vulkan').subgraph.nodes |
    Where-Object id -eq 'mf-effect'
if ($beforePass.params.post_effect_package.id -cne 'a') { throw 'Start with the supplied A project.' }

Write-Output "Operator: open the Post effect pass, install B 1.0.0, choose it in the inspector, save, then close the Editor."
& (Join-Path $bundle 'OpenDemo.cmd')

$after = Get-Content -Raw -LiteralPath $projectPath | ConvertFrom-Json -Depth 100
$afterPass = ($after.root.nodes | Where-Object module -eq 'render.vulkan').subgraph.nodes |
    Where-Object id -eq 'mf-effect'
$selected = $afterPass.params.post_effect_package
if ($selected.id -cne 'b' -or $selected.version -cne '1.0.0' -or
    $afterPass.params.gain -ne $beforePass.params.gain) {
    throw 'The operator did not save B 1.0.0 with the original gain in the delivered project.'
}
if ((Get-FileHash -LiteralPath $editor).Hash -cne $editorHash) { throw 'The launched Editor changed.' }
@{
    head = $head
    launcher = Join-Path $bundle 'OpenDemo.cmd'
    editor = $editor
    editor_sha256 = $editorHash
    project = $projectPath
    project_before_sha256 = $beforeHash
    project_after_sha256 = (Get-FileHash -LiteralPath $projectPath).Hash
    package = $selected
    gain = $afterPass.params.gain
} | ConvertTo-Json -Depth 5 | Set-Content -Encoding utf8 -LiteralPath (Join-Path $Artifacts 'post-effect-window.json')
