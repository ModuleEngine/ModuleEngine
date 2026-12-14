#Requires -Version 7.5
[CmdletBinding()]
param([Parameter(Mandatory)][string]$Artifacts, [Parameter(Mandatory)][string]$Nextest)
$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $false
$env:MODULE_ENGINE_PIPE_TRACE = '1'
$env:MODULE_ENGINE_VERIFY_SERIAL = '1'
$env:CARGO_INCREMENTAL = '0'
$env:RUST_TEST_THREADS = '1'
$env:CARGO_TERM_COLOR = 'never'
$build = Join-Path $Artifacts 'build.jsonl'
$options = @('--offline','--locked','-p','module-engine-script','-p','module-engine-editor','--features','module-engine-editor/verification','--config','profile.test.debug=0','--config','target.x86_64-pc-windows-msvc.linker="rust-lld"')
cargo test @options --no-run --message-format=json 1> $build
if ($LASTEXITCODE) { throw 'Diagnostic test build failed.' }
$products = @(Get-Content -LiteralPath $build | ForEach-Object { $_ | ConvertFrom-Json } | Where-Object { $_.reason -eq 'compiler-artifact' -and $_.profile.test -and $_.executable })
$records = @()
foreach ($kind in @('editor','runtime')) {
    $product = if ($kind -eq 'editor') { @($products | Where-Object { $_.target.name -eq 'module-engine-editor' })[-1].executable } else { @($products | Where-Object { $_.target.src_path -like '*runtime-script*lib.rs' })[-1].executable }
    if (-not $product) { throw "Missing $kind test executable" }
    $copy = Join-Path $Artifacts "$kind-test.exe"
    Copy-Item -LiteralPath $product -Destination $copy
    if ((Get-FileHash -LiteralPath $copy).Hash -ne (Get-FileHash -LiteralPath $product).Hash) { throw 'EXE copy differs' }
    $records += @{ kind=$kind; path=$copy; sha256=(Get-FileHash -LiteralPath $copy).Hash.ToLowerInvariant() }
}
$runtime = Join-Path $Artifacts 'runtime-test.exe'
$env:MODULE_ENGINE_PIPE_CONTROL_ARTIFACTS = Join-Path $Artifacts 'owner-control'
$control = Join-Path $Artifacts 'owner-control.log'
& $runtime --exact tests::windows_pipe_owner_control --nocapture --test-threads=1 *> $control
$controlCode = $LASTEXITCODE
Get-Content -LiteralPath $control
if ($controlCode) { throw "Owned-pipe control failed ($controlCode)" }
$filter = 'test(editing_two_sources_then_switching_tabs_compiles_each_correct_source) | test(native_cargo_target_modes_use_actual_artifacts_and_cleanup_scopes) | test(actual_compiled_custom_hot_apply_changes_both_worlds_and_exposure_and_bounds_workers) | test(cargo_stream_capture_drains_large_output_and_cancellation_retires_owned_products) | test(cancelled_compilation_creates_no_candidate_and_owned_process_cancellation_waits_for_exit) | test(owned_job_kills_children_after_host_process_exits_without_running_drop) | test(real_persistent_state_is_transactional_hot_applicable_and_precompiled_relocatable)'
$series = @()
for ($round=1; $round -le 3; $round++) {
    $junit = Join-Path $env:CARGO_TARGET_DIR 'nextest/ci/workspace.xml'
    if (Test-Path -LiteralPath $junit) { Remove-Item -LiteralPath $junit }
    $log = Join-Path $Artifacts "nextest-$round.log"
    & $Nextest nextest run --profile ci @options -E $filter --success-output immediate-final --failure-output immediate-final *> $log
    $code = $LASTEXITCODE
    Get-Content -LiteralPath $log
    $junit = Join-Path $env:CARGO_TARGET_DIR 'nextest/ci/workspace.xml'
    if (-not (Test-Path -LiteralPath $junit)) { throw 'Nextest did not produce JUnit evidence' }
    Copy-Item -LiteralPath $junit -Destination (Join-Path $Artifacts "nextest-$round.xml")
    $series += @{ round=$round; exit=$code; log=$log }
    @{ head=(git rev-parse HEAD); controls_exit=$controlCode; executables=$records; nextest_sha256=(Get-FileHash -LiteralPath $Nextest).Hash.ToLowerInvariant(); runs=$series } | ConvertTo-Json -Depth 8 | Set-Content -Encoding utf8 -LiteralPath (Join-Path $Artifacts 'series.json')
}
