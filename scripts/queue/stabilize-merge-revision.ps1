#Requires -Version 7.5
[CmdletBinding()]
param([Parameter(Mandatory)][string]$Artifacts)
$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
$root = (Get-Location).Path
$Artifacts = (Resolve-Path -LiteralPath $Artifacts).Path
$built = Join-Path $env:CARGO_TARGET_DIR 'x86_64-pc-windows-msvc/release/module-engine-editor.exe'
$editor = Join-Path $Artifacts 'MergeEditor.exe'
Copy-Item -LiteralPath $built -Destination $editor
$head = (git rev-parse HEAD).Trim()
$mode = 'fixed'
$summary = @()
foreach ($scenario in 'edit','open','save-as','failed-open','failed-prepare','conflict') {
    $folder = Join-Path $Artifacts $scenario
    New-Item -ItemType Directory -Path $folder | Out-Null
    $a = Join-Path $folder 'a.json'
    & $editor --new empty $a
    if ($LASTEXITCODE -ne 0) { throw 'Creating isolated empty project failed' }
    $base = Get-Content -Raw -LiteralPath $a | ConvertFrom-Json -Depth 100
    $base.name = 'A original'
    # Use an explicit, valid empty registry so Assets has no lazy null initialization.
    $base.asset_manifest = @{ schema_version = 1; assets = @{} }
    $base | ConvertTo-Json -Depth 100 | Set-Content -Encoding utf8 $a
    Copy-Item -LiteralPath $a -Destination (Join-Path $folder 'base.json')
    $base.name = 'Other contributor'
    $base | ConvertTo-Json -Depth 100 | Set-Content -Encoding utf8 (Join-Path $folder 'theirs.json')
    $base.name = 'B compatible copy'
    $base | ConvertTo-Json -Depth 100 | Set-Content -Encoding utf8 (Join-Path $folder 'b.json')
    if ($scenario -eq 'conflict') {
        $base.name = 'Our name'
        $base | ConvertTo-Json -Depth 100 | Set-Content -Encoding utf8 $a
    }
    $binding = "${a}.module-engine-project.json"
    foreach ($copy in 'base.json','theirs.json','b.json') {
        Copy-Item -LiteralPath $binding -Destination (Join-Path $folder "$copy.module-engine-project.json")
    }
    $inputFiles = @('a.json','base.json','theirs.json','b.json') | ForEach-Object { Join-Path $folder $_ }
    $inputFiles += @('a.json','base.json','theirs.json','b.json') | ForEach-Object { Join-Path $folder "$_.module-engine-project.json" }
    $inputHashes = (Get-FileHash -LiteralPath $inputFiles).Hash -join ','
    $personal = Join-Path $folder 'personal'
    New-Item -ItemType Directory -Path $personal | Out-Null
    $info = [Diagnostics.ProcessStartInfo]::new($editor)
    $info.ArgumentList.Add($a)
    $info.WorkingDirectory = $root
    $info.UseShellExecute = $false
    $info.CreateNoWindow = $true
    $info.RedirectStandardOutput = $true
    $info.RedirectStandardError = $true
    $info.Environment['MODULE_ENGINE_DIAGNOSTIC_USER_ROOT'] = $personal
    $info.Environment['MODULE_ENGINE_UI_SCREENSHOT_TO'] = Join-Path $folder 'after.png'
    $info.Environment['MODULE_ENGINE_CAPTURE_SIZE'] = if ($scenario -eq 'conflict') { '1280x1200' } else { '1280x960' }
    $info.Environment['MODULE_ENGINE_CAPTURE_VIEW'] = 'history'
    $info.Environment['MODULE_ENGINE_MERGE_PROBE'] = $scenario
    $info.Environment['MODULE_ENGINE_MERGE_EVIDENCE'] = $folder
    $process = [Diagnostics.Process]::Start($info)
    try {
        $stdout = $process.StandardOutput.ReadToEndAsync()
        $stderr = $process.StandardError.ReadToEndAsync()
        $completed = $process.WaitForExit(90000)
        if (!$completed) { $process.Kill(); $process.WaitForExit() }
        $stdout.Result | Set-Content -Encoding utf8 (Join-Path $folder 'stdout.log')
        $stderr.Result | Set-Content -Encoding utf8 (Join-Path $folder 'stderr.log')
        if (!$completed -or $process.ExitCode -ne 0) { throw "Native Merge $scenario failed, see logs" }
    } finally { $process.Dispose() }
    if (!(Test-Path -LiteralPath (Join-Path $folder 'after.png'))) { throw 'Native screenshot missing' }
    $report = Get-Content -Raw -LiteralPath (Join-Path $folder 'report.json') | ConvertFrom-Json
    if (((Get-FileHash -LiteralPath $inputFiles).Hash -join ',') -cne $inputHashes) { throw 'Native Merge changed source JSON on disk' }
    if (!$report.disk_preserved) { throw 'Apply changed current disk document' }
    if ($scenario -in @('edit','open','save-as','failed-prepare')) {
        if (!$report.document_preserved -or !$report.history_preserved) { throw 'Rejected Merge changed document/history' }
        if ($scenario -eq 'failed-prepare') {
            if ($report.prepared_result_present) { throw 'Failed Prepare retained prior candidate' }
        } elseif ($report.status -notmatch 'Prepared merge is stale') { throw 'Stale Merge diagnostic missing' }
    } else {
        if ($report.document_preserved -or $report.history_preserved -or $report.name -cne 'Other contributor') { throw 'Current resolved Merge did not apply' }
        if ($scenario -eq 'conflict' -and !$report.undo_restored_ours) { throw 'Native Ctrl+Z did not restore ours' }
    }
    $summary += $report
}
@{ head=$head; mode=$mode; editor_sha256=(Get-FileHash -LiteralPath $editor).Hash.ToLowerInvariant(); scenarios=$summary } |
    ConvertTo-Json -Depth 30 | Set-Content -Encoding utf8 (Join-Path $Artifacts 'merge-window.json')
