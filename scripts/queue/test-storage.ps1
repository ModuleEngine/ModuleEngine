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
$migrated = @('python', '-B', 'scripts/queue/visibility_route.py')
try { Assert-QueueStorageRoute $work $migrated; throw 'Accepted an old build route' }
catch { if ($_.Exception.Message -notlike 'Legacy build route*') { throw } }
Assert-QueueStorageRoute (Get-Location).Path $migrated
Assert-QueueStorageRoute $work @('cargo', 'test')
try { Assert-QueueSpace 2GB; throw 'Accepted exhausted volume' }
catch [IO.IOException] { Write-Output $_.Exception.Message }
Assert-QueueSpace (2GB + 1)
$denied = Get-QueueStorageInfo $work $work 1
$denied.free_before = $denied.reserve_bytes
try { Initialize-QueueStorage $denied; throw 'Created a low-space workspace' }
catch [IO.IOException] {
    if ((Test-Path -LiteralPath $denied.work) -or !$denied.target -or $denied.inventory_complete) {
        throw 'Invalid storage state after early refusal'
    }
}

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
# Exercise the same closeout command the author uses. Simulate a clean checkout,
# a failed inventory and an overlooked nested target without deleting evidence.
$stand = Join-Path $work 'stand'
$out = Join-Path $stand 'results/1'
[IO.Directory]::CreateDirectory($out) | Out-Null
$token = [guid]::NewGuid().ToString('N')
$request = @{ id = 1; token = $token; commit = 'a' * 40 }
Write-QueueJson "$out/request.json" $request
$report = $request + @{ finished_at = 'done'; storage = @{ inventory_complete = $false; extra_roots = @() } }
Write-QueueJson "$out/report.json" $report
try { & "$PSScriptRoot/check-storage.ps1" -Id 1 -QueueRoot $stand; throw 'Accepted incomplete inventory' }
catch { if ($_.Exception.Message -notlike 'No complete*') { throw } }
$out = Join-Path $stand 'results/2'
[IO.Directory]::CreateDirectory($out) | Out-Null
$request.id = $report.id = 2
Write-QueueJson "$out/request.json" $request
$report.storage.inventory_complete = $true
Write-QueueJson "$out/report.json" $report
& "$PSScriptRoot/check-storage.ps1" -Id 2 -QueueRoot $stand
[IO.Directory]::CreateDirectory("$out/work/Full/.work/player-native-target") | Out-Null
try { & "$PSScriptRoot/check-storage.ps1" -Id 2 -QueueRoot $stand; throw 'Accepted nested target' }
catch { if ($_.Exception.Message -notlike 'Job 2 still has build*') { throw } }
# Remove only the empty fixture leaves and the one byte-checked fake marker.
$marker = Join-Path $other '.rustc_info.json'
if ([IO.File]::ReadAllText($marker) -cne '{}') { throw 'Changed fixture marker' }
[IO.File]::Delete($marker)
foreach ($path in @("$out/work/Full/.work/player-native-target", $other, $nested,
                     "$outer/Full/.work", "$outer/Full", $outer)) {
    [IO.Directory]::Delete($path, $false)
}
Write-Output 'Queue storage checks passed.'
