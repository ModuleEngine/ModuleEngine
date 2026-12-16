#Requires -Version 7.5
param([Parameter(Mandatory)][string]$Artifacts)
$ErrorActionPreference = 'Stop'
$root = Join-Path $env:LOCALAPPDATA 'MEP5/hiz'
$commit = (& git rev-parse HEAD).Trim()
$own = Join-Path $root $commit
New-Item -ItemType Directory -Force -Path $own | Out-Null
$env:CARGO_TARGET_DIR = Join-Path $own 'target'
$env:TEMP = Join-Path $own 'temp'
$env:TMP = $env:TEMP
New-Item -ItemType Directory -Force -Path $env:TEMP | Out-Null
Get-PSDrive C,E | Select-Object Name,Free,Used | ConvertTo-Json | Set-Content (Join-Path $Artifacts 'space-before.json')
& cargo build --offline --locked --release -p module-engine-vulkan --example hiz_material_check
if ($LASTEXITCODE) { throw 'Hi-Z probe build failed' }
$exe = Join-Path $env:CARGO_TARGET_DIR 'x86_64-pc-windows-msvc/release/examples/hiz_material_check.exe'
if (!(Test-Path -LiteralPath $exe)) { $exe = Join-Path $env:CARGO_TARGET_DIR 'release/examples/hiz_material_check.exe' }
Copy-Item -LiteralPath $exe -Destination (Join-Path $Artifacts 'hiz_material_check.exe')
Get-FileHash -LiteralPath $exe | ConvertTo-Json | Set-Content (Join-Path $Artifacts 'exe.json')
& $exe (Join-Path $Artifacts 'hiz')
if ($LASTEXITCODE) { throw 'Hi-Z GPU probe failed' }
foreach ($test in @('gpu_culling_draws_zero_visible_items_and_respects_the_indirect_limit', 'masked_and_blended_surfaces_respect_alpha_order_and_opaque_depth')) {
    $testOutput = & cargo test --offline --locked --release -p module-engine-vulkan --lib $test -- --nocapture --test-threads=1 2>&1
    $status = $LASTEXITCODE
    $testOutput | Tee-Object -FilePath (Join-Path $Artifacts "$test.log")
    if ($status -or ($testOutput -match 'MODULEENGINE_TEST_SKIP')) { throw "Native regression failed or skipped: $test" }
}
Get-PSDrive C,E | Select-Object Name,Free,Used | ConvertTo-Json | Set-Content (Join-Path $Artifacts 'space-after.json')
