#Requires -Version 7.5
[CmdletBinding()]
param([Parameter(Mandatory)][string]$Artifacts)

$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
$target = 'x86_64-pc-windows-msvc'
$features = 'mf-hot-path-probe'
$env:MODULE_ENGINE_GUI_VSYNC = 'off'
$env:MODULE_ENGINE_BENCHMARK_PROFILING = 'on'
$env:MODULE_ENGINE_BENCHMARK_FRAMES = '240'
$env:MODULE_ENGINE_BENCHMARK_ARM = 'automatic'
$toolchain = @(rustc -vV)
cargo build --offline --locked --release --target $target -p module-engine-editor --features $features
$editor = Join-Path $env:CARGO_TARGET_DIR "$target/release/module-engine-editor.exe"
$saved = Join-Path $Artifacts 'ModuleEngine.exe'
Copy-Item -LiteralPath $editor -Destination $saved
$hash = (Get-FileHash -LiteralPath $editor).Hash.ToLowerInvariant()
if ((Get-FileHash -LiteralPath $saved).Hash -ine $hash) { throw 'Retained Editor does not match the measured build' }
[ordered]@{
    head = git rev-parse HEAD
    editor_sha256 = $hash
    target = $target
    features = "default + $features"
    rustc = $toolchain
    gui_vsync = $env:MODULE_ENGINE_GUI_VSYNC
    profiling = $env:MODULE_ENGINE_BENCHMARK_PROFILING
    frames = $env:MODULE_ENGINE_BENCHMARK_FRAMES
} | ConvertTo-Json -Depth 5 | Set-Content -LiteralPath "$Artifacts/build.json" -Encoding utf8

foreach ($count in @(20, 50)) {
    & $editor --animation-load "$Artifacts/offscreen-$count" $count offscreen
}
foreach ($round in 1..3) {
    $counts = if ($round % 2) { @(20, 50) } else { @(50, 20) }
    foreach ($count in $counts) {
        $output = "$Artifacts/window-$count-$round"
        & $editor --animation-load $output $count window
        $report = Get-Content -Raw -LiteralPath "$output/native-frame-report.json" | ConvertFrom-Json
        if (-not $report.complete -or -not $report.physical_resolution_met -or
            -not $report.preset_output_valid -or -not $report.timing_data_valid -or
            $report.effective_present_mode -cne 'Immediate' -or $report.native_vsync_requested -ne $false -or
            $report.presentation_pacing -cne 'uncapped' -or $report.error_frames -ne 0 -or
            $report.enemy_count_min -ne $count -or $report.enemy_count_max -ne $count -or
            $report.user_input_frames -ne 0 -or
            @($report.game_status_samples | Where-Object { $_ -cne 'Playing' }).Count -gt 0 -or
            $report.render_success_samples -contains $false -or $report.window_visible_samples -contains $false -or
            $report.simulation_progress.ticks -lt 1 -or
            @($report.window_swapchain.samples | Where-Object new_game_frame).Count -lt 2 -or
            @($report.presentation_samples | Where-Object { $_.timings.gpu.status -ceq 'available' }).Count -eq 0) {
            throw "Incomplete or capped animation window evidence for $count enemies (round $round)"
        }
    }
}
foreach ($count in @(20, 50)) {
    & $editor --animation-load "$Artifacts/micro-$count" $count micro
}
