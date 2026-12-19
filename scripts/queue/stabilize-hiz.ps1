#Requires -Version 7.5
param([Parameter(Mandatory)][string]$Artifacts)
$ErrorActionPreference = 'Stop'
$Artifacts = (Resolve-Path -LiteralPath $Artifacts).ProviderPath
$id = Split-Path -Leaf (Split-Path -Parent $Artifacts)
if ($id -notmatch '^\d+$') { throw 'Expected a numeric queue result ID.' }
. "$PSScriptRoot/storage.ps1"
$root = Join-Path 'E:/ModuleEngine-queue/work' $id
$own = Join-Path $root 'hiz-materials'
function Assert-NewHiZStagePath([string]$Path) {
    Assert-QueueStoragePath $Path
    if (Get-Item -LiteralPath $Path -Force -ErrorAction SilentlyContinue) {
        throw 'Owned stage exists or is redirected; preserve prior evidence and use a new queue ID.'
    }
}
Assert-NewHiZStagePath $own
$budget = 8GB
$reserve = 2GB
function Assert-StageSpace {
    Assert-QueueStoragePath $own
    $used = 0L
    if (Test-Path -LiteralPath $own) {
        $used = (Get-ChildItem -LiteralPath $own -File -Recurse | Measure-Object -Property Length -Sum).Sum
    }
    $free = (Get-PSDrive E).Free
    if ($used -gt $budget -or $free -lt ([Math]::Max(0L, $budget - $used) + $reserve)) {
        throw "Insufficient E: stage budget/reserve: used=$used free=$free budget=$budget reserve=$reserve. No C: fallback."
    }
}
Assert-StageSpace
New-Item -ItemType Directory -Path $own | Out-Null
$env:CARGO_TARGET_DIR = Join-Path $own 'target'
$env:TEMP = Join-Path $own 'temp'
$env:TMP = $env:TEMP
$env:CARGO_INCREMENTAL = '0'
New-Item -ItemType Directory -Path $env:TEMP | Out-Null
$protocol = @{ commit = (& git rev-parse HEAD).Trim(); stage = $own; target = $env:CARGO_TARGET_DIR; temp = $env:TEMP; budget_bytes = $budget; reserve_bytes = $reserve; free_before = (Get-PSDrive E).Free; tests = @() }
function Save-Protocol { $protocol | ConvertTo-Json -Depth 8 | Set-Content -LiteralPath (Join-Path $Artifacts 'protocol.json') -Encoding utf8 }
function Invoke-LoggedCargo([string[]]$Arguments, [string]$LogName) {
    Assert-StageSpace
    $log = Join-Path $Artifacts $LogName
    $output = @(& cargo @Arguments 2>&1 | Tee-Object -FilePath $log)
    $status = $LASTEXITCODE
    if ($status) { throw "Cargo failed ($status): $log" }
    return ($output | ForEach-Object { $_.ToString() }) -join "`n"
}
Save-Protocol
$common = @('--offline', '--locked', '--release', '--target', 'x86_64-pc-windows-msvc', '-p', 'module-engine-vulkan')
$null = Invoke-LoggedCargo (@('build') + $common + @('--example', 'hiz_material_check')) 'build.log'
$exe = Join-Path $env:CARGO_TARGET_DIR 'x86_64-pc-windows-msvc/release/examples/hiz_material_check.exe'
$saved = Join-Path $Artifacts 'hiz_material_check.exe'
Copy-Item -LiteralPath $exe -Destination $saved
$protocol.exe_sha256 = (Get-FileHash -LiteralPath $exe).Hash.ToLowerInvariant()
if ((Get-FileHash -LiteralPath $saved).Hash.ToLowerInvariant() -cne $protocol.exe_sha256) { throw 'Saved EXE hash differs.' }
Save-Protocol
Assert-StageSpace
& $saved (Join-Path $Artifacts 'hiz') *> (Join-Path $Artifacts 'gpu.log')
if ($LASTEXITCODE) { throw 'Hi-Z GPU probe failed; preserve gpu.log and images.' }
# Discover the real qualified names once. Neither a substring filter nor exit0
# alone establishes that the intended native regression actually ran.
$listed = Invoke-LoggedCargo (@('test') + $common + @('--lib', '--', '--list', '--format', 'terse')) 'test-list.log'
foreach ($test in @('gpu_culling_draws_zero_visible_items_and_respects_the_indirect_limit', 'masked_and_blended_surfaces_respect_alpha_order_and_opaque_depth')) {
    $pattern = '(?m)^(?<name>[A-Za-z0-9_:]+::' + [regex]::Escape($test) + '): test\r?$'
    $found = [regex]::Matches($listed, $pattern)
    if ($found.Count -ne 1) { throw "Expected exactly one discovered native test: $test, got $($found.Count)." }
    $qualified = $found[0].Groups['name'].Value
    $text = Invoke-LoggedCargo (@('test') + $common + @('--lib', $qualified, '--', '--exact', '--nocapture', '--test-threads=1')) "$test.log"
    if ($text -match 'MODULEENGINE_TEST_SKIP' -or $text -notmatch '(?m)^running 1 test\r?$' -or $text -notmatch '(?m)^test result: ok\. 1 passed; 0 failed; 0 ignored;') {
        throw "Native regression failed, skipped or did not execute exactly one test: $qualified"
    }
    $receipt = $null
    if ($test -eq 'gpu_culling_draws_zero_visible_items_and_respects_the_indirect_limit') {
        $receipt = 'MODULEENGINE_NATIVE_BODY_OK gpu_culling_zero_visible_and_indirect_limit'
        $receiptPattern = '(?m)^' + [regex]::Escape($receipt) + '\r?$'
        if ([regex]::Matches($text, $receiptPattern).Count -ne 1) {
            throw "Native GPU test did not confirm completion of its assertions: $qualified"
        }
    }
    $protocol.tests += @{ name = $qualified; passed = 1; failed = 0; ignored = 0; log = "$test.log"; body_receipt = $receipt }
    Save-Protocol
}
Assert-StageSpace
$protocol.free_after = (Get-PSDrive E).Free
$protocol.stage_bytes = (Get-ChildItem -LiteralPath $own -File -Recurse | Measure-Object -Property Length -Sum).Sum
Save-Protocol
