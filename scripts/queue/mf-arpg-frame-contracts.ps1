#Requires -Version 7.5
[CmdletBinding()]
param([Parameter(Mandatory)][string]$Artifacts)

$ErrorActionPreference = 'Stop'
$target = 'x86_64-pc-windows-msvc'
$checks = @(
    @{ name = 'core'; package = 'module-engine-core'; args = @('tick_data_tests::') },
    @{ name = 'arpg'; package = 'module-engine-arpg'; args = @() },
    @{ name = 'bridge'; package = 'module-engine-physics-rapier'; args = @(
        'acceptance::custom_rust_queries_share_the_physics_step_and_rollback', '--exact', '--ignored'
    ) }
)
foreach ($check in $checks) {
    $log = Join-Path $Artifacts "$($check.name).log"
    $filters = $check.args
    cargo test --offline --locked --release --target $target -p $check.package --lib -- @filters --nocapture --test-threads=1 2>&1 |
        Tee-Object -LiteralPath $log
    $expected = if ($check.name -eq 'bridge') { 'test result: ok\. 1 passed; 0 failed;' }
                else { 'test result: ok\. [1-9][0-9]* passed; 0 failed;' }
    if ($LASTEXITCODE -ne 0 -or -not (Select-String -LiteralPath $log -Quiet -Pattern $expected)) {
        throw "Failed or empty ArpgFrame test run: $($check.name)"
    }
    if ($check.name -eq 'bridge' -and -not (Select-String -LiteralPath $log -Quiet -SimpleMatch 'ArpgFrame bridge: identical boundary/retry state and events')) {
        throw 'The Custom/Rapier bridge witness is missing'
    }
}
