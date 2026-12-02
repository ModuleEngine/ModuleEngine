#Requires -Version 7.5
[CmdletBinding()]
param([Parameter(Mandatory)][string]$Artifacts)

$ErrorActionPreference = 'Stop'
$target = 'x86_64-pc-windows-msvc'
rustc -vV
$messages = Join-Path $Artifacts 'build.jsonl'
cargo test --offline --locked --release --target $target -p module-engine-physics-rapier --features mf-hot-path-probe --lib --no-run --message-format=json > $messages
if ($LASTEXITCODE -ne 0) { throw 'Rapier Release test build failed' }
$compiled = @(Get-Content -LiteralPath $messages | ForEach-Object {
    $record = ConvertFrom-Json -InputObject $_
    if ($record.reason -eq 'compiler-artifact' -and $record.target.name -eq 'module_engine_physics_rapier' -and $record.profile.test -and $record.executable) {
        $record.executable
    }
})
if ($compiled.Count -ne 1) { throw 'Expected one Rapier Release test executable' }
$test = Join-Path $Artifacts 'module-engine-physics-probe.exe'
Copy-Item -LiteralPath $compiled[0] -Destination $test
$env:MODULE_ENGINE_RAPIER_PROBE = $Artifacts
$log = Join-Path $Artifacts 'physics.log'
& $test 'acceptance::release_s2_with_projectiles_stays_within_one_ms_per_tick' --exact --ignored --nocapture --test-threads=1 2>&1 | Tee-Object -LiteralPath $log
if ($LASTEXITCODE -ne 0 -or -not (Select-String -LiteralPath $log -SimpleMatch -Quiet 'test result: ok. 1 passed; 0 failed;')) {
    throw 'Expected the Release CCD acceptance fixture to finish'
}
