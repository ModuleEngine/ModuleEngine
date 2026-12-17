# The shared Windows stand keeps build scratch and the emergency reserve on E.
$QueueReserveBytes = 2GB

function Assert-QueueStoragePath([string]$Path) {
    if ($Path -notmatch '^E:[\\/]') { throw "Queue builds require an absolute path on E: $Path" }
    $dir = [IO.DirectoryInfo]::new($Path)
    while ($dir) {
        if ($dir.Exists -and ($dir.Attributes -band [IO.FileAttributes]::ReparsePoint)) {
            throw "A queue build path crosses a reparse point: $($dir.FullName)"
        }
        $dir = $dir.Parent
    }
}

function Assert-QueueSpace([long]$Available, [long]$Reserve = $QueueReserveBytes) {
    if ($Available -le $Reserve) {
        throw [IO.IOException]::new("Insufficient space on E: available=$Available bytes, reserve=$Reserve bytes. Free space and resubmit. No fallback to C:.")
    }
}

function Initialize-QueueStorage([string]$Root, [string]$Snapshot, [uint64]$Id) {
    $work = Join-Path $Root "work/$Id"
    $temp = Join-Path $work 'tmp'
    $target = Join-Path $Snapshot 'target'
    foreach ($path in @($work, $target, (Join-Path $Root "results/$Id"))) {
        Assert-QueueStoragePath $path
    }
    $available = [IO.DriveInfo]::new('E').AvailableFreeSpace
    Assert-QueueSpace $available
    if (Test-Path -LiteralPath $work) { throw "Do not reuse an existing job directory: $work" }
    [IO.Directory]::CreateDirectory($temp) | Out-Null
    $env:MODULE_ENGINE_QUEUE_WORK = $work
    $env:CARGO_TARGET_DIR = $target
    $env:TEMP = $env:TMP = $env:TMPDIR = $temp
    return [ordered]@{ work = $work; target = $target; temp = $temp; free_before = $available; reserve_bytes = $QueueReserveBytes }
}

function Find-QueueBuildDirectory([string[]]$Roots) {
    # Read-only. A Full export may contain .work/player-native-target at any depth.
    $pending = [Collections.Generic.Stack[IO.DirectoryInfo]]::new()
    foreach ($path in $Roots) {
        Assert-QueueStoragePath $path
        if (Test-Path -LiteralPath $path -PathType Container) { $pending.Push([IO.DirectoryInfo]::new($path)) }
    }
    while ($pending.Count) {
        $dir = $pending.Pop()
        if ($dir.Attributes -band [IO.FileAttributes]::ReparsePoint) {
            throw "Cannot certify a build inventory through a link: $($dir.FullName)"
        }
        if ($dir.Name -in @('target', 'player-native-target', 'custom-workers') -or
            $dir.Name -like '*-target' -or [IO.File]::Exists((Join-Path $dir.FullName '.rustc_info.json'))) {
            $dir.FullName
        }
        foreach ($child in $dir.EnumerateDirectories()) {
            if ($child.Name -ne '.git') { $pending.Push($child) }
        }
    }
}

function Get-QueueExtraRoot([string]$Work) {
    $record = Join-Path $Work 'build-roots.json'
    if (!(Test-Path -LiteralPath $record -PathType Leaf)) { return }
    foreach ($path in (Read-QueueJson $record)) {
        Assert-QueueStoragePath $path
        $base = [IO.Directory]::GetParent($Work).FullName + '\'
        if (![IO.Path]::GetFullPath($path).StartsWith($base, [StringComparison]::OrdinalIgnoreCase)) {
            throw "Invalid external job root: $path"
        }
        $path
    }
}
