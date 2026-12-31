#Requires -Version 7.5
[CmdletBinding()]
param([Parameter(Mandatory)][string]$Artifacts, [switch]$Acceptance)

$ErrorActionPreference = 'Stop'
$target = 'x86_64-pc-windows-msvc'
rustc -vV
$messages = Join-Path $Artifacts 'build.jsonl'
$featureArgs = @()
if (-not $Acceptance) { $featureArgs = @('--features', 'mf-hot-path-probe') }
cargo test --offline --locked --release --target $target -p module-engine-two-arenas @featureArgs --lib --no-run --message-format=json > $messages
if ($LASTEXITCODE -ne 0) { throw 'Rapier Release test build failed' }
$compiled = @(Get-Content -LiteralPath $messages | ForEach-Object {
    $record = ConvertFrom-Json -InputObject $_
    if ($record.reason -eq 'compiler-artifact' -and $record.target.name -eq 'module_engine_two_arenas' -and $record.profile.test -and $record.executable) {
        $record.executable
    }
})
if ($compiled.Count -ne 1) { throw 'Expected one Rapier Release test executable' }
$test = Join-Path $Artifacts 'module-engine-physics-probe.exe'
Copy-Item -LiteralPath $compiled[0] -Destination $test
if ($Acceptance) {
    $regressions = Join-Path $Artifacts 'regressions.log'
    cargo test --offline --locked --release --target $target -p module-engine-physics-rapier --lib -- --test-threads=1 2>&1 |
        Tee-Object -LiteralPath $regressions
    if ($LASTEXITCODE -ne 0) { throw 'Rapier contracts failed' }
    & $test --test-threads=1 2>&1 | Tee-Object -FilePath $regressions -Append
    if ($LASTEXITCODE -ne 0) { throw 'Two Arenas physics integration failed' }
    $names = @(
        @('acceptance::native_queries_share_the_physics_step_and_rollback', 'queries.log'),
        @('acceptance::release_s2_with_projectiles_stays_within_one_ms_per_tick', 'physics.log')
    )
} else {
    $env:MODULE_ENGINE_RAPIER_PROBE = $Artifacts
    $names = ,@('acceptance::release_s2_with_projectiles_stays_within_one_ms_per_tick', 'physics.log')
}
foreach ($entry in $names) {
    $log = Join-Path $Artifacts $entry[1]
    $scope = if ($entry[1] -eq 'physics.log') { '--ignored' } else { '--include-ignored' }
    & $test $entry[0] --exact $scope --nocapture --test-threads=1 2>&1 | Tee-Object -LiteralPath $log
    if ($LASTEXITCODE -ne 0 -or -not (Select-String -LiteralPath $log -SimpleMatch -Quiet 'test result: ok. 1 passed; 0 failed;')) {
        throw "Expected the Release test to finish: $($entry[0])"
    }
}
