#Requires -Version 7.5
# Executed by the queue-storage check in a disposable, pinned Windows checkout.
. "$PSScriptRoot/common.ps1"
. "$PSScriptRoot/storage.ps1"
$work = $env:MODULE_ENGINE_QUEUE_WORK
if (!$work) { throw 'Use the queue-storage route.' }
foreach ($path in @($work, $env:TEMP, $env:TMP, $env:TMPDIR, $env:CARGO_TARGET_DIR)) {
    Assert-QueueStoragePath $path
}
foreach ($path in @('C:\build', 'E:relative', '\\server\share')) {
    try { Assert-QueueStoragePath $path; throw "Accepted $path" }
    catch { if ($_.Exception.Message -notlike 'Queue builds require*') { throw } }
}
try { Assert-QueueSpace 2GB; throw 'Accepted exhausted volume' }
catch [IO.IOException] { Write-Output $_.Exception.Message }
Assert-QueueSpace (2GB + 1)

# Force a shortage in a disposable job object without filling the actual drive.
Add-Type -Path "$PSScriptRoot/JobProcess.cs"
$log = Join-Path $work 'reserve.log'
[IO.File]::Open($log, 'CreateNew').Dispose()
try {
    $arguments = @('-NoProfile', '-NonInteractive', '-Command', 'Start-Sleep -Seconds 8')
    $null = [QueueJob]::Run((Get-Process -Id $PID).Path, $arguments, $work, $log,
        [TimeSpan]::FromSeconds(12), [long]::MaxValue)
    throw 'A low-space job was allowed to run'
} catch {
    if ($_.Exception.GetBaseException().Message -notlike 'Insufficient space on *') { throw }
    Write-Output $_.Exception.GetBaseException().Message
}

# Reproduce a Full export containing a second Cargo build below a top-level target.
$outer = Join-Path $work 'fixture/target'
$nested = Join-Path $outer 'Full/.work/player-native-target'
$other = Join-Path $work 'fixture/private-build'
foreach ($path in @($nested, $other)) { [IO.Directory]::CreateDirectory($path) | Out-Null }
[IO.File]::WriteAllText((Join-Path $other '.rustc_info.json'), '{}')
$actual = @(Find-QueueBuildDirectory @($work))
if ($actual.Count -ne 3 -or (Compare-Object @($outer, $nested, $other) $actual)) {
    throw "Incorrect nested inventory: $actual"
}
$actual
if (@(Find-QueueBuildDirectory @($env:TEMP)).Count) { throw 'Unexpected build in temporary root' }
Write-Output 'Queue storage checks passed.'
