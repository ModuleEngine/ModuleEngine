#Requires -Version 7.5
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Artifacts,
    [Parameter(Mandatory)][string]$QueueRoot
)

$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
$head = git rev-parse HEAD
$common = git rev-parse --path-format=absolute --git-common-dir
$bundle = Join-Path (Split-Path -Parent $common) "outputs/mf-animation-solvers/$($head.Substring(0, 8))"
$inputs = Get-Content -LiteralPath "$bundle/performance-inputs.json" -Raw | ConvertFrom-Json
$python = (Get-Content -LiteralPath "$QueueRoot/runtime.json" -Raw | ConvertFrom-Json).python
$columns = 'timestamp,utilization.gpu,utilization.memory,clocks.current.graphics,clocks.current.sm,clocks.current.memory,pstate,power.draw,temperature.gpu'
$maximumIdleGpu = 15
$maximumIdleCpu = 15
$idleSamples = 5
$sampleIntervalMs = 1000
$idleTimeoutSeconds = 180
$baselineHead = 'e863737f78fedda9b0c65bf2c6a7f2abb2387fb2'
$baselineEditorSha256 = '773ac7195677f81d6a656aa2d6aa144166dda559594f97179b18ca9313dd417d'

Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;

public static class AnimationCpuClocks {
    [DllImport("kernel32.dll")]
    private static extern uint GetActiveProcessorCount(ushort group);

    [DllImport("kernel32.dll")]
    private static extern bool GetSystemTimes(out long idle, out long kernel, out long user);

    public static long[] Times() {
        if (!GetSystemTimes(out long idle, out long kernel, out long user))
            throw new InvalidOperationException("GetSystemTimes failed");
        return new[] { idle, kernel, user };
    }

    [DllImport("powrprof.dll")]
    private static extern uint CallNtPowerInformation(
        int level, IntPtr input, uint inputLength, IntPtr output, uint outputLength);

    public static int[] Current() {
        const int ProcessorInformation = 11;
        const int size = 24;
        int count = checked((int)GetActiveProcessorCount(0xffff));
        uint length = checked((uint)(size * count));
        IntPtr data = Marshal.AllocHGlobal((int)length);
        try {
            if (CallNtPowerInformation(ProcessorInformation, IntPtr.Zero, 0, data, length) != 0)
                return Array.Empty<int>();
            var clocks = new int[count];
            for (int i = 0; i < count; i++)
                clocks[i] = Marshal.ReadInt32(data, i * size + 8);
            return clocks;
        } finally {
            Marshal.FreeHGlobal(data);
        }
    }
}
'@

function Assert-Case($Case, [string]$ExpectedHead) {
    $root = (Resolve-Path -LiteralPath $Case.full).Path
    $editor = Join-Path $root 'ModuleEngine.exe'
    $binary = Get-Content -LiteralPath (Join-Path (Split-Path -Parent $root) 'binaries.json') -Raw | ConvertFrom-Json
    if ($binary.head -cne $ExpectedHead -or $Case.head -cne $binary.head -or
        $Case.editor_sha256 -ine $binary.editor_sha256 -or
        (Get-FileHash -LiteralPath $editor).Hash -ine $binary.editor_sha256) {
        throw "The measured EXE does not match its retained verification record: $root"
    }
    return @{ root=$root; editor=$editor; head=$binary.head; sha256=$binary.editor_sha256 }
}

function Observe-Load {
    $now = [DateTimeOffset]::Now
    $gpu = @(& nvidia-smi "--query-gpu=$columns" '--format=csv,noheader,nounits')
    if ($gpu.Count -ne 1) { throw 'This pair requires one NVIDIA adapter' }
    $gpuLoad = [int]($gpu[0].Split(',')[1].Trim())
    return [pscustomobject]@{
        at=$now; gpu=$gpu[0]; gpu_load=$gpuLoad; cpu_times=[AnimationCpuClocks]::Times()
        cpu_current_mhz=[AnimationCpuClocks]::Current()
    }
}

function Wait-Quiet([string]$Log) {
    $started = [DateTimeOffset]::Now
    $previous = Observe-Load
    $stable = 0
    while (([DateTimeOffset]::Now - $started).TotalSeconds -lt $idleTimeoutSeconds) {
        Start-Sleep -Milliseconds $sampleIntervalMs
        $sample = Observe-Load
        $idle = $sample.cpu_times[0] - $previous.cpu_times[0]
        $total = ($sample.cpu_times[1] - $previous.cpu_times[1]) + ($sample.cpu_times[2] - $previous.cpu_times[2])
        if ($total -le 0 -or $idle -lt 0 -or $idle -gt $total) { throw 'Invalid aggregate CPU counter delta' }
        $cpuLoad = 100 * ($total - $idle) / $total
        [ordered]@{ timestamp=$sample.at; gpu=$sample.gpu; system_cpu_percent=$cpuLoad; cpu_current_mhz=$sample.cpu_current_mhz } |
            ConvertTo-Json -Compress | Add-Content -LiteralPath $Log -Encoding utf8
        $previous = $sample
        if ($sample.gpu_load -le $maximumIdleGpu -and $cpuLoad -le $maximumIdleCpu) { $stable++ }
        else { $stable = 0 }
        if ($stable -ge $idleSamples) { return }
    }
    throw 'The stand did not sustain the scheduled background-load limits. No apps or power settings were changed.'
}

function Invoke-Series($Case, [string]$Name) {
    $result = Join-Path $Artifacts $Name
    Wait-Quiet (Join-Path $Artifacts "$Name-background.jsonl")
    $launch = @{
        FilePath = $Case.editor
        WorkingDirectory = $Case.root
        WindowStyle = 'Hidden'
        ArgumentList = @('--animation-bench', ('"' + $result + '"'))
        RedirectStandardOutput = (Join-Path $Artifacts "$Name.stdout.log")
        RedirectStandardError = (Join-Path $Artifacts "$Name.stderr.log")
        PassThru = $true
    }
    $tracked = Start-Process @launch
    $samples = Join-Path $Artifacts "$Name-telemetry.jsonl"
    try {
        while (-not $tracked.HasExited) {
            $sample = Observe-Load
            [ordered]@{ timestamp=$sample.at; gpu=$sample.gpu; cpu_times_100ns=$sample.cpu_times; cpu_current_mhz=$sample.cpu_current_mhz } |
                ConvertTo-Json -Compress | Add-Content -LiteralPath $samples -Encoding utf8
            Start-Sleep -Milliseconds $sampleIntervalMs
            $tracked.Refresh()
        }
        $tracked.WaitForExit()
        if ($tracked.ExitCode -ne 0 -or -not (Test-Path -LiteralPath "$result/load.json")) {
            throw "Measured Editor exited with code $($tracked.ExitCode): $($launch.RedirectStandardError)"
        }
    } finally {
        if (-not $tracked.HasExited) { $tracked.Kill(); $tracked.WaitForExit() }
        $tracked.Dispose()
    }
    return (Join-Path $result 'load.json')
}

function Compare-Series([string]$Baseline, [string]$Candidate, [string]$Name) {
    $file = Join-Path $Artifacts "$Name-comparison.json"
    $PSNativeCommandUseErrorActionPreference = $false
    & $python scripts/compare_animation_load.py $Baseline $Candidate |
        Set-Content -LiteralPath $file -Encoding utf8
    $status = $LASTEXITCODE
    if ($status -notin 0,1 -or -not (Test-Path -LiteralPath $file)) {
        throw 'The pair comparator failed before producing a verdict'
    }
    return (Get-Content -LiteralPath $file -Raw | ConvertFrom-Json)
}

$base = Assert-Case $inputs.baseline $baselineHead
if ($base.sha256 -ine $baselineEditorSha256) { throw 'The baseline EXE differs from Pueue 132' }
$next = Assert-Case $inputs.candidate $head
@{
    baseline=$base
    candidate=$next
    order=@('base,candidate','candidate,base when the first pair misses the stability gate')
    maximum_idle_gpu_percent=$maximumIdleGpu
    maximum_idle_system_cpu_percent=$maximumIdleCpu
    consecutive_idle_samples=$idleSamples
    sample_interval_ms=$sampleIntervalMs
    gpu_csv_columns=$columns.Split(',')
    cpu_counters=@('idle','kernel_including_idle','user')
    cpu_clock_source='PROCESSOR_POWER_INFORMATION.CurrentMhz'
} | ConvertTo-Json -Depth 8 | Set-Content -LiteralPath "$Artifacts/protocol.json" -Encoding utf8

$first = Invoke-Series $base 'pair1-base'
$second = Invoke-Series $next 'pair1-candidate'
$firstVerdict = Compare-Series $first $second 'pair1'
if ($firstVerdict.passed) { return }
if (-not $firstVerdict.same_inputs -or -not $firstVerdict.same_animation_load) {
    throw 'The first pair used different inputs or workloads'
}
if ($firstVerdict.stable_frame_medians) {
    throw 'The first pair was stable and exceeded the frame-time budget'
}

$second = Invoke-Series $next 'pair2-candidate'
$first = Invoke-Series $base 'pair2-base'
$secondVerdict = Compare-Series $first $second 'pair2'
if (-not $secondVerdict.passed) {
    throw 'Neither matched pair passed the original stability and frame-budget gate'
}
