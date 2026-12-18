#Requires -Version 7.5
[CmdletBinding()]
param(
    [Parameter(Mandatory)][uint64]$Id,
    [string]$QueueRoot = 'E:\ModuleEngine-queue'
)
. "$PSScriptRoot/common.ps1"
. "$PSScriptRoot/storage.ps1"

$QueueRoot = Get-QueueRoot $QueueRoot
$directory = Join-Path $QueueRoot "results/$Id"
Assert-QueueStoragePath $directory
$request = Read-QueueJson (Join-Path $directory 'request.json')
$report = Read-QueueJson (Join-Path $directory 'report.json')
if ($report.id -ne $Id -or $request.id -ne $Id -or !$report.finished_at -or
    $request.token -cnotmatch '^[a-f0-9]{32}$' -or $report.token -cne $request.token -or
    $report.commit -cne $request.commit -or !$report.storage.inventory_complete) {
    throw "No complete, source-bound build inventory for job $Id."
}

if ($report.storage.cleanup.state -eq 'retired') {
    $manifest = Join-Path $directory 'retained-builds.json'
    $archive = Join-Path $directory 'retained-builds.zip'
    if ((Get-FileHash -LiteralPath $manifest).Hash -ne $report.storage.cleanup.manifest_sha256 -or
        (Get-FileHash -LiteralPath $archive).Hash -ne $report.storage.cleanup.archive_sha256) {
        throw "Job $Id retention hashes do not match."
    }
    $runtimePath = Join-Path $QueueRoot 'runtime.json'
    $python = if (Test-Path -LiteralPath $runtimePath -PathType Leaf) {
        (Read-QueueJson $runtimePath).python
    } else { (Get-Command python -CommandType Application).Source }
    & $python -I -B -X utf8 "$PSScriptRoot/audit_retention.py" $directory
    if ($LASTEXITCODE -ne 0) { throw "Job $Id retained evidence validation failed." }
}
$report.storage.cleanup | ConvertTo-Json -Depth 8
$roots = @((Join-Path $QueueRoot "snapshots/$($report.token)"),
           (Join-Path $QueueRoot "work/$Id"), $directory)
$remaining = @(Find-QueueBuildDirectory ($roots + $report.storage.extra_roots))
if ($remaining.Count) {
    $remaining
    throw "Job $Id still has build directories. Preserve verified artifacts and review ownership before removal."
}
"Job $Id has no remaining build directories in its recorded roots."
