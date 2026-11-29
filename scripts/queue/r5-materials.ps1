#Requires -Version 7.5
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Artifacts,
    [Parameter(Mandatory)][string]$FixtureRoot,
    [switch]$MaterialDetails
)

$ErrorActionPreference = 'Stop'
$snapshot = (Get-Location).Path
$artifactsRoot = (Resolve-Path -LiteralPath $Artifacts).Path
$fixtures = (Resolve-Path -LiteralPath $FixtureRoot).Path
$dxc = (Resolve-Path -LiteralPath $env:MODULE_ENGINE_DXC).Path
$full = Join-Path $artifactsRoot 'full'
$evidence = Join-Path $artifactsRoot 'material-check'
$archive = Join-Path $env:CARGO_TARGET_DIR 'r5-material-source.tar'
if (Test-Path -LiteralPath $archive) { throw "Source archive already exists: $archive" }

New-Item -ItemType Directory -Path $full | Out-Null
& git -C $snapshot archive --format=tar --output=$archive HEAD
if ($LASTEXITCODE -ne 0) { throw "git archive failed: $LASTEXITCODE" }
& tar.exe -xf $archive -C $full
if ($LASTEXITCODE -ne 0) { throw "Extracting the Full source delivery failed: $LASTEXITCODE" }

$dxcDirectory = Split-Path -Parent $dxc
foreach ($file in @($dxc, (Join-Path $dxcDirectory 'dxcompiler.dll'), (Join-Path $dxcDirectory 'dxil.dll'))) {
    Copy-Item -LiteralPath $file -Destination (Join-Path $full 'tools/dxc')
}
$built = Join-Path $env:CARGO_TARGET_DIR 'x86_64-pc-windows-msvc/release/module-engine-editor.exe'
$editor = Join-Path $full 'ModuleEngine.exe'
Copy-Item -LiteralPath $built -Destination $editor
$editorHash = (Get-FileHash -LiteralPath $editor).Hash.ToLowerInvariant()
if ($editorHash -cne (Get-FileHash -LiteralPath $built).Hash.ToLowerInvariant()) {
    throw 'The retained Editor differs from the built executable.'
}
$binaryProof = @{
    editor_sha256 = $editorHash
    full_source_tar_sha256 = (Get-FileHash -LiteralPath $archive).Hash.ToLowerInvariant()
    dxc_sha256 = (Get-FileHash -LiteralPath $dxc).Hash.ToLowerInvariant()
}
$binaryProofFile = Join-Path $artifactsRoot 'material-binaries.json'
$binaryProof | ConvertTo-Json | Set-Content -Encoding utf8 -LiteralPath $binaryProofFile
& $editor --seal-source-project $full
if ($LASTEXITCODE -ne 0) { throw "Sealing the Full source delivery failed: $LASTEXITCODE" }
$project = Join-Path $full 'r5-material-source.json'
if (Test-Path -LiteralPath $project) { throw "Verification starter already exists: $project" }
& $editor --new-game $project
if ($LASTEXITCODE -ne 0) { throw "Creating the current SDK project failed: $LASTEXITCODE" }
& $editor --material-check $project $fixtures $evidence
if ($LASTEXITCODE -ne 0) { throw "Material verification exited with $LASTEXITCODE" }

if ($MaterialDetails) {
    $probe = Join-Path $artifactsRoot 'material-details'
    New-Item -ItemType Directory -Path $probe | Out-Null
    $author = Join-Path $evidence 'author/project.json'
    $material = Join-Path $evidence 'author/assets/Helmet surface.material'
    $sourcePins = (Get-FileHash -LiteralPath $author,$material).Hash -join ','
    $applyRoot = Join-Path $probe 'apply-author'
    Copy-Item -LiteralPath (Split-Path -Parent $author) -Destination $applyRoot -Recurse -Force
    $appliedProject = Join-Path $applyRoot 'project.json'
    $appliedMaterial = Join-Path $applyRoot 'assets/Helmet surface.material'
    foreach ($phase in 'before', 'open', 'compact', 'edit', 'apply') {
        $personal = Join-Path $probe "$phase-personal"
        New-Item -ItemType Directory -Path $personal | Out-Null
        $capture = Join-Path $probe "$phase.png"
        $info = [Diagnostics.ProcessStartInfo]::new($editor)
        $info.ArgumentList.Add($(if ($phase -eq 'apply') { $appliedProject } else { $author }))
        $info.WorkingDirectory = $full
        $info.UseShellExecute = $false
        $info.CreateNoWindow = $true
        $info.RedirectStandardOutput = $true
        $info.RedirectStandardError = $true
        $info.Environment['MODULE_ENGINE_DIAGNOSTIC_USER_ROOT'] = $personal
        $info.Environment['MODULE_ENGINE_UI_SCREENSHOT_TO'] = $capture
        $info.Environment['MODULE_ENGINE_CAPTURE_SIZE'] = if ($phase -eq 'compact') { '640x1100' } else { '1280x960' }
        $info.Environment['MODULE_ENGINE_CAPTURE_VIEW'] = 'assets'
        $info.Environment['MODULE_ENGINE_CAPTURE_MATERIAL'] = if ($phase -eq 'compact') { 'open' } else { $phase }
        $process = [Diagnostics.Process]::Start($info)
        try {
            $stdout = $process.StandardOutput.ReadToEndAsync()
            $stderr = $process.StandardError.ReadToEndAsync()
            $completed = $process.WaitForExit(90000)
            if (!$completed) {
                $process.Kill()
                $process.WaitForExit()
            }
            $stdout.Result | Set-Content -LiteralPath (Join-Path $probe "$phase.stdout.log") -Encoding utf8
            $stderr.Result | Set-Content -LiteralPath (Join-Path $probe "$phase.stderr.log") -Encoding utf8
            if (!$completed -or $process.ExitCode -ne 0 -or !(Test-Path -LiteralPath $capture -PathType Leaf)) {
                throw "Material Details capture failed at $phase. See $probe."
            }
        } finally {
            $process.Dispose()
        }
    }
    if (((Get-FileHash -LiteralPath $author,$material).Hash -join ',') -cne $sourcePins) {
        throw 'Opening Details or editing without Apply changed authored data.'
    }
    foreach ($phase in 'open', 'compact') {
        $observations = Get-Content -Raw -LiteralPath (Join-Path $probe "$phase.stderr.log")
        if ($observations -notmatch 'clicked Helmet surface\.material once' -or $observations -notmatch 'sphere ready and Roughness visible' -or $observations -notmatch 'File menu opened with Details visible') {
            throw "A single click did not show Material Details and its sphere at $phase. See $probe."
        }
    }
    $edit = Get-Content -Raw -LiteralPath (Join-Path $probe 'edit.stderr.log')
    if ($edit -notmatch 'dragged Roughness [0-9.]+ -> [0-9.]+, sphere ready') {
        throw "Dragging Roughness did not update the draft and sphere. See $probe."
    }
    $applied = Get-Content -Raw -LiteralPath (Join-Path $probe 'apply.stderr.log')
    $saved = Get-Content -Raw -LiteralPath $appliedMaterial | ConvertFrom-Json
    if ($applied -notmatch 'Apply completed with Roughness ([0-9.]+)' -or [double]$Matches[1] -ne $saved.roughness -or $saved.roughness -le 0.22) {
        throw "Apply did not save the edited Roughness. See $probe."
    }
    & $editor --material-applied-check $appliedProject (Join-Path $evidence 'after-authored.png') (Join-Path $probe 'saved')
    if ($LASTEXITCODE -ne 0) { throw "Material Details Player verification exited with $LASTEXITCODE" }
}
