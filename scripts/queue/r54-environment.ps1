#Requires -Version 7.5
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Artifacts,
    [Parameter(Mandatory)][string]$ModelFixture,
    [Parameter(Mandatory)][string]$ReferenceFixture,
    [Parameter(Mandatory)][ValidateRange(0.001,1.0)][double]$MaxOutsideFraction
)

$ErrorActionPreference = 'Stop'
$modelRoot = (Resolve-Path -LiteralPath $ModelFixture).Path
$reference = (Resolve-Path -LiteralPath $ReferenceFixture).Path
$renderer = Join-Path $reference 'glTF-Sample-Renderer-35f36a9a5469c6da73dc639fa3f013b11f8398d1'
$archive = Join-Path $reference 'renderer-35f36a9a.tar.gz'
$panorama = Join-Path $reference 'Cannon_Exterior.hdr'
$archiveSha = 'b51b1bc5a5ccbeb9a12c99d956c686b28ee3d2eb36d3ca33971d7714381d3b61'
$panoramaSha = '7d65926ed2fa41c121738af2addf1fd5f1ae42d12ff77255e2679777f06c984b'
$lockSha = 'b1288fe7c78f22e1e5e41afd4602a825cc6da9b4bcaf971d9882fa5487c67b10'
if ((Get-FileHash -LiteralPath $archive).Hash.ToLowerInvariant() -cne $archiveSha -or
    (Get-FileHash -LiteralPath $panorama).Hash.ToLowerInvariant() -cne $panoramaSha -or
    (Get-FileHash -LiteralPath (Join-Path $renderer 'package-lock.json')).Hash.ToLowerInvariant() -cne $lockSha) {
    throw 'A pinned Khronos fixture has a different hash'
}

function Test-RendererSource([string]$Archive, [string]$Renderer) {
    $file = [IO.File]::OpenRead($Archive)
    try {
        $gzip = [IO.Compression.GZipStream]::new($file, [IO.Compression.CompressionMode]::Decompress)
        $tar = [System.Formats.Tar.TarReader]::new($gzip)
        try {
            $directory = Split-Path -Leaf $Renderer
            $verified = 0
            $emptyHash = [Convert]::ToHexString([Security.Cryptography.SHA256]::HashData([byte[]]::new(0)))
            while ($null -ne ($entry = $tar.GetNextEntry())) {
                if ($entry.EntryType -notin @('RegularFile', 'V7RegularFile')) { continue }
                $parts = $entry.Name -split '/'
                if ($parts.Count -lt 2 -or $parts[0] -cne $directory -or $parts -contains '..') {
                    throw "Unexpected renderer archive path: $($entry.Name)"
                }
                $installed = Join-Path $Renderer ($parts[1..($parts.Count - 1)] -join '/')
                $archivedHash = if ($entry.Length -eq 0) {
                    $emptyHash
                } else {
                    [Convert]::ToHexString([Security.Cryptography.SHA256]::HashData([IO.Stream]$entry.DataStream))
                }
                if ((Get-FileHash -LiteralPath $installed).Hash -cne $archivedHash) {
                    throw "The installed renderer source differs: $installed"
                }
                $verified++
            }
            if ($verified -eq 0) { throw 'The pinned renderer archive contains no files' }
            return $verified
        } finally {
            $tar.Dispose()
        }
    } finally {
        $file.Dispose()
    }
}
$verifiedSourceFiles = Test-RendererSource $archive $renderer

$assetRoot = Join-Path (Get-Location).Path '.tools/bench-assets/r54'
New-Item -ItemType Directory -Path $assetRoot | Out-Null
foreach ($line in Get-Content -LiteralPath 'crates/editor/src/material_khronos_sha256.txt') {
    if ($line -cnotmatch '^([a-f0-9]{64})  (Models/(?:DamagedHelmet|FlightHelmet)/[A-Za-z0-9_./-]+)$') {
        throw 'Unexpected entry in the Khronos model manifest'
    }
    $hash = $Matches[1]
    $relative = $Matches[2]
    if (($relative -split '/') -contains '..') { throw 'Unexpected model path traversal' }
    $source = Join-Path $modelRoot $relative
    if ((Get-FileHash -LiteralPath $source).Hash.ToLowerInvariant() -cne $hash) {
        throw "Model fixture hash differs: $relative"
    }
    $target = Join-Path $assetRoot $relative
    New-Item -ItemType Directory -Force -Path (Split-Path -Parent $target) | Out-Null
    Copy-Item -LiteralPath $source -Destination $target
}
Copy-Item -LiteralPath $panorama -Destination $assetRoot

$output = (Resolve-Path -LiteralPath $Artifacts).Path
$built = Join-Path $env:CARGO_TARGET_DIR 'x86_64-pc-windows-msvc/release/module-engine-editor.exe'
$editor = Join-Path $output 'ModuleEngine.exe'
Copy-Item -LiteralPath $built -Destination $editor
$editorSha = (Get-FileHash -LiteralPath $editor).Hash.ToLowerInvariant()
if ($editorSha -cne (Get-FileHash -LiteralPath $built).Hash.ToLowerInvariant()) {
    throw 'Retained Editor hash differs from the build'
}
$chrome = 'C:/Program Files/Google/Chrome/Application/chrome.exe'
if (-not (Test-Path -LiteralPath $chrome -PathType Leaf)) {
    throw 'The reference check requires the Chrome installation on this stand'
}

& npm.cmd --prefix $renderer run build
if ($LASTEXITCODE -ne 0) { throw "Building the pinned Khronos renderer failed with $LASTEXITCODE" }
$dist = Join-Path $renderer 'dist'
Copy-Item -LiteralPath $dist -Destination (Join-Path $output 'khronos-dist') -Recurse
$distFiles = @(Get-ChildItem -LiteralPath $dist -File -Recurse | ForEach-Object {
    $relative = [IO.Path]::GetRelativePath($dist, $_.FullName)
    $hash = (Get-FileHash -LiteralPath $_.FullName).Hash.ToLowerInvariant()
    $retained = Join-Path (Join-Path $output 'khronos-dist') $relative
    if ($hash -cne (Get-FileHash -LiteralPath $retained).Hash.ToLowerInvariant()) {
        throw "Retained Khronos file hash differs: $relative"
    }
    [ordered]@{path = $relative; sha256 = $hash}
})
[ordered]@{
    editor_sha256 = $editorSha
    khronos_renderer_archive_sha256 = $archiveSha
    panorama_sha256 = $panoramaSha
    package_lock_sha256 = $lockSha
    renderer_source_files_verified = [int]$verifiedSourceFiles
    dist = $distFiles
} | ConvertTo-Json -Depth 5 | Set-Content -Encoding utf8 (Join-Path $output 'environment-binary.json')
$captures = Join-Path $output 'r54'
& $editor --bench-scene R54-environment $captures
if ($LASTEXITCODE -ne 0) { throw "The Engine environment check exited with $LASTEXITCODE" }
& node.exe (Join-Path $PSScriptRoot 'r54-reference.mjs') $renderer $assetRoot $captures $chrome (
    $MaxOutsideFraction.ToString([System.Globalization.CultureInfo]::InvariantCulture)
)
if ($LASTEXITCODE -ne 0) { throw "The Khronos comparison exited with $LASTEXITCODE" }
