#Requires -Version 7.5
[CmdletBinding()]
param([Parameter(Mandatory)][string]$Artifacts)
$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $false
$env:MODULE_ENGINE_PIPE_TRACE = '1'
$env:MODULE_ENGINE_VERIFY_SERIAL = '1'
$build = Join-Path $Artifacts 'build.jsonl'
cargo test --offline --locked --target x86_64-pc-windows-msvc -p module-engine-editor --features verification --bin module-engine-editor --no-run --message-format=json --config profile.test.debug=0 1> $build
if ($LASTEXITCODE) { throw 'Editor diagnostic test build failed.' }
$product = @(Get-Content -LiteralPath $build | ForEach-Object { $_ | ConvertFrom-Json } | Where-Object { $_.reason -eq 'compiler-artifact' -and $_.target.name -eq 'module-engine-editor' -and $_.executable })[-1].executable
$copy = Join-Path $Artifacts 'editor-test.exe'
Copy-Item -LiteralPath $product -Destination $copy
if ((Get-FileHash -LiteralPath $copy).Hash -ne (Get-FileHash -LiteralPath $product).Hash) { throw 'EXE copy differs' }
$results = @()
for ($i = 1; $i -le 8; $i++) {
    $start = [DateTimeOffset]::UtcNow
    $log = Join-Path $Artifacts "series-$i.log"
    & $copy --exact app::tests::editing_two_sources_then_switching_tabs_compiles_each_correct_source --nocapture --test-threads=1 *> $log
    $code = $LASTEXITCODE
    Get-Content -LiteralPath $log
    $results += @{ run=$i; start=$start.ToString('o'); finish=[DateTimeOffset]::UtcNow.ToString('o'); exit=$code; log=$log }
    $results | ConvertTo-Json -Depth 5 | Set-Content -Encoding utf8 -LiteralPath (Join-Path $Artifacts 'series.json')
}
@{ head=(git rev-parse HEAD); sha256=(Get-FileHash -LiteralPath $copy).Hash.ToLowerInvariant(); runs=$results } | ConvertTo-Json -Depth 6 | Set-Content -Encoding utf8 -LiteralPath (Join-Path $Artifacts 'series.json')
