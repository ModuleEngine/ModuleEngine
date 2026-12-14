#Requires -Version 7.5
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Artifacts,
    [Parameter(Mandatory)][string]$FixtureRoot,
    [switch]$ExpectProtected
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

$probe = Join-Path $artifactsRoot 'material-details'
New-Item -ItemType Directory -Path $probe | Out-Null
$author = Join-Path $evidence 'author/project.json'
$material = Join-Path $evidence 'author/assets/Helmet surface.material'
$sourcePins = (Get-FileHash -LiteralPath $author,$material).Hash -join ','
$matrix = @('open-cancel','recent','hidden-open','new','close','save-as','apply-cancel','apply-success','apply-discard','apply-failure','open-failure','write-failure','picker-cancel')
$phases = @('edit', 'transition')
if ($ExpectProtected) { $phases += $matrix | ForEach-Object { "matrix-$_" } }
foreach ($phase in $phases) {
    $caseProject = $author
    if ($phase.StartsWith('matrix-')) {
        $caseRoot = Join-Path $probe "$phase-author"
        Copy-Item -LiteralPath (Split-Path -Parent $author) -Destination $caseRoot -Recurse
        $caseProject = Join-Path $caseRoot 'project.json'
    }
    $personal = Join-Path $probe "$phase-personal"
    New-Item -ItemType Directory -Path $personal | Out-Null
    $capture = Join-Path $probe "$phase.png"
    $info = [Diagnostics.ProcessStartInfo]::new($editor)
    $info.ArgumentList.Add($caseProject)
    $info.WorkingDirectory = $full
    $info.UseShellExecute = $false
    $info.CreateNoWindow = $true
    $info.RedirectStandardOutput = $true
    $info.RedirectStandardError = $true
    $info.Environment['MODULE_ENGINE_DIAGNOSTIC_USER_ROOT'] = $personal
    $info.Environment['MODULE_ENGINE_UI_SCREENSHOT_TO'] = $capture
    $info.Environment['MODULE_ENGINE_CAPTURE_SIZE'] = '1280x960'
    $info.Environment['MODULE_ENGINE_CAPTURE_VIEW'] = 'assets'
    $info.Environment['MODULE_ENGINE_CAPTURE_MATERIAL'] = $phase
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
$matrixReports = @()
if ($ExpectProtected) {
    foreach ($case in $matrix) {
        $file = Join-Path $probe "matrix-$case.json"
        $item = Get-Content -Raw -LiteralPath $file | ConvertFrom-Json
        if (!$item.passed -or $item.scenario -cne $case) { throw "Missing or failed native matrix report: $case" }
        $matrixReports += $item
    }
}
$observed = Get-Content -Raw -LiteralPath (Join-Path $probe 'transition.stderr.log')
$protected = $observed -match 'Material draft transition: after guard=true details=true unsaved=true'
$lost = $observed -match 'Material draft transition: after guard=false details=false unsaved=false'
if ((!$ExpectProtected -and !$lost) -or ($ExpectProtected -and !$protected)) {
    throw "Unexpected transition state. protected=$protected lost=$lost"
}
@{schema_version=1; expected_protected=[bool]$ExpectProtected; protected=$protected; lost=$lost; editor_sha256=$editorHash; phases=$phases; native_matrix=$matrixReports; input='egui pointer drag; transition invokes ordinary request_action(OpenPath) in live window'} |
    ConvertTo-Json -Depth 12 | Set-Content -Encoding utf8 -LiteralPath (Join-Path $artifactsRoot 'draft-report.json')
