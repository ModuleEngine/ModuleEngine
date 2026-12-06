#Requires -Version 7.5
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Artifacts,
    [Parameter(Mandatory)][string]$FixtureRoot,
    [ValidateSet('R52-lighting', 'R53-shadows', 'R55-temporal')][string]$Benchmark = 'R52-lighting',
    [switch]$RendererBaseline
)

$ErrorActionPreference = 'Stop'
$cache = Join-Path (Get-Location).Path '.tools/bench-assets/sponza'
$fixture = (Resolve-Path -LiteralPath $FixtureRoot).Path
$manifest = Get-Content -Raw -LiteralPath 'examples/bench/sponza/manifest.json' | ConvertFrom-Json
New-Item -ItemType Directory -Path $cache | Out-Null
foreach ($item in $manifest.files) {
    if ($item.path -notmatch '^[A-Za-z0-9_.-]+$' -or $item.path -in '.','..') {
        throw "Unexpected Sponza file name: $($item.path)"
    }
    $from = Join-Path $fixture $item.path
    if ((Get-FileHash -LiteralPath $from).Hash.ToLowerInvariant() -cne $item.sha256) {
        throw "Sponza input hash differs: $($item.path)"
    }
    Copy-Item -LiteralPath $from -Destination (Join-Path $cache $item.path)
}

$artifactsRoot = (Resolve-Path -LiteralPath $Artifacts).Path
$built = Join-Path $env:CARGO_TARGET_DIR 'x86_64-pc-windows-msvc/release/module-engine-editor.exe'
$editor = Join-Path $artifactsRoot 'ModuleEngine.exe'
Copy-Item -LiteralPath $built -Destination $editor
$sha = (Get-FileHash -LiteralPath $editor).Hash.ToLowerInvariant()
if ($sha -cne (Get-FileHash -LiteralPath $built).Hash.ToLowerInvariant()) {
    throw 'Retained Editor hash differs from the built executable'
}
[pscustomobject]@{ editor_sha256 = $sha; sponza_revision = $manifest.commit } |
    ConvertTo-Json | Set-Content -Encoding utf8 (Join-Path $artifactsRoot 'lighting-binary.json')
if ($RendererBaseline) {
    $builtGpu = Join-Path $env:CARGO_TARGET_DIR 'x86_64-pc-windows-msvc/release/examples/gpu_benchmark.exe'
    $gpu = Join-Path $artifactsRoot 'gpu_benchmark.exe'
    Copy-Item -LiteralPath $builtGpu -Destination $gpu
    $gpuHash = (Get-FileHash -LiteralPath $gpu).Hash.ToLowerInvariant()
    if ($gpuHash -cne (Get-FileHash -LiteralPath $builtGpu).Hash.ToLowerInvariant()) {
        throw 'Retained gpu_benchmark hash differs from the built executable'
    }
    $env:MODULE_ENGINE_RESOURCE_ROOT = (Get-Location).Path
    $env:MODULE_ENGINE_GUI_VSYNC = 'off'
    $env:MODULE_ENGINE_BENCHMARK_PROFILING = 'on'
    $routes = [ordered]@{
        'S4' = 's4/scene.json'
        'R52-lighting' = 'r52/lighting-report.json'
        'R53-shadows' = 'r53/shadows-report.json'
    }
    $adapters = foreach ($repeat in 1..3) {
        $round = Join-Path $artifactsRoot "run-$repeat"
        New-Item -ItemType Directory -Path $round | Out-Null
        foreach ($scene in $routes.Keys) {
            $relative = $routes[$scene]
            & $editor --bench-scene $scene (Join-Path $round (Split-Path -Parent $relative)) | Out-Host
            if ($LASTEXITCODE -ne 0) { throw "Run $repeat $scene exited with $LASTEXITCODE" }
            $report = Get-Content -Raw -LiteralPath (Join-Path $round $relative) | ConvertFrom-Json
            if ($scene -eq 'S4') {
                if ($report.status -ne 'complete' -or $report.measured_completed -ne 240 -or
                    $report.gpu_completed_frames -ne 270 -or $report.cpu_pixel_readback_bytes -ne 0 -or
                    $null -eq $report.renderer_performance.after_warmup_submissions) {
                    throw "Run $repeat did not complete the native S4 workload"
                }
            }
            $report.adapter
        }
        $gpuReport = Join-Path $round 'gpu-benchmark.json'
        & $gpu $gpuReport | Out-Null
        if ($LASTEXITCODE -ne 0) { throw "Run $repeat gpu_benchmark exited with $LASTEXITCODE" }
        $report = Get-Content -Raw -LiteralPath $gpuReport | ConvertFrom-Json
        if ($report.samples_ms.Count -ne 120 -or
            $report.renderer_performance.after_measurement.render_calls -
                $report.renderer_performance.after_warmup.render_calls -ne 120) {
            throw "Run $repeat did not complete the standalone workload"
        }
        $report.adapter
    }
    $distinct = @($adapters | Sort-Object -Unique)
    if (@($adapters).Count -ne 12 -or $distinct.Count -ne 1 -or -not $distinct[0]) {
        throw "Expected all 12 workloads to identify the same Vulkan adapter: $($adapters -join ', ')"
    }
    [pscustomobject]@{
        adapter = $distinct[0]
        editor_sha256 = $sha
        gpu_benchmark_sha256 = $gpuHash
        sponza_manifest_sha256 = (Get-FileHash -LiteralPath 'examples/bench/sponza/manifest.json').Hash.ToLowerInvariant()
        crystal_sha256 = (Get-FileHash -LiteralPath 'assets/models/demo_crystal.glb').Hash.ToLowerInvariant()
        gui_vsync = $env:MODULE_ENGINE_GUI_VSYNC
        profiling = $env:MODULE_ENGINE_BENCHMARK_PROFILING
        rustc = @(rustc -vV)
        cpu = @(Get-CimInstance -ClassName Win32_Processor | Select-Object Name, NumberOfCores, NumberOfLogicalProcessors)
        power_plan = (powercfg /getactivescheme)
    } | ConvertTo-Json -Depth 4 | Set-Content -Encoding utf8 (Join-Path $artifactsRoot 'renderer-baseline.json')
    return
}
$folder = switch ($Benchmark) {
    'R52-lighting' { 'r52' }
    'R53-shadows' { 'r53' }
    'R55-temporal' { 'r55' }
}
& $editor --bench-scene $Benchmark (Join-Path $artifactsRoot $folder)
if ($LASTEXITCODE -ne 0) { throw "The S4 $Benchmark check exited with $LASTEXITCODE" }
