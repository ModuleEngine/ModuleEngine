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
$mode = if (Select-String -LiteralPath 'crates/editor/src/panels.rs' -SimpleMatch 'merge_is_current' -Quiet) { 'fixed' } else { 'baseline' }
$summary = @()
foreach ($scenario in 'edit','open') {
    $folder = Join-Path $Artifacts $scenario
    New-Item -ItemType Directory -Path $folder | Out-Null
    $a = Join-Path $folder 'a.json'
    & $editor --new empty $a
    if ($LASTEXITCODE -ne 0) { throw 'Creating isolated empty project failed' }
    $base = Get-Content -Raw -LiteralPath $a | ConvertFrom-Json -Depth 100
    $base.name = 'A original'
    $base | ConvertTo-Json -Depth 100 | Set-Content -Encoding utf8 $a
    Copy-Item -LiteralPath $a -Destination (Join-Path $folder 'base.json')
    $base.name = 'Other contributor'
    $base | ConvertTo-Json -Depth 100 | Set-Content -Encoding utf8 (Join-Path $folder 'theirs.json')
    $base.name = 'B compatible copy'
    $base | ConvertTo-Json -Depth 100 | Set-Content -Encoding utf8 (Join-Path $folder 'b.json')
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
    $info.Environment['MODULE_ENGINE_CAPTURE_SIZE'] = '1280x960'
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
    if ($mode -eq 'baseline' -and $report.document_preserved) { throw 'Baseline did not reproduce stale Merge' }
    if ($mode -eq 'fixed' -and (!$report.document_preserved -or !$report.history_preserved)) { throw 'Stale Merge changed document/history' }
    $summary += $report
}
@{ head=$head; mode=$mode; editor_sha256=(Get-FileHash -LiteralPath $editor).Hash.ToLowerInvariant(); scenarios=$summary } |
    ConvertTo-Json -Depth 30 | Set-Content -Encoding utf8 (Join-Path $Artifacts 'merge-window.json')
