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

function Get-QueueStorageInfo([string]$Root, [string]$Snapshot, [uint64]$Id) {
    $work = Join-Path $Root "work/$Id"
    [ordered]@{
        work = $work
        target = Join-Path $Snapshot 'target'
        temp = Join-Path $work 'tmp'
        free_before = [IO.DriveInfo]::new('E').AvailableFreeSpace
        reserve_bytes = $QueueReserveBytes
        inventory_complete = $false
    }
}

function Initialize-QueueStorage($Storage) {
    Assert-QueueStoragePath $Storage.work
    Assert-QueueStoragePath $Storage.target
    Assert-QueueSpace $Storage.free_before $Storage.reserve_bytes
    if (Test-Path -LiteralPath $Storage.work) { throw "Do not reuse job directory $($Storage.work)" }
    [IO.Directory]::CreateDirectory($Storage.temp) | Out-Null
    $env:MODULE_ENGINE_QUEUE_WORK = $Storage.work
    $env:CARGO_TARGET_DIR = $Storage.target
    $env:TEMP = $env:TMP = $env:TMPDIR = $Storage.temp
}

# These routes execute sources from the submitted commit. Earlier versions
# used LOCALAPPDATA directly or accepted an unchecked replay config.
function Assert-QueueStorageRoute([string]$Snapshot, [string[]]$Step) {
    $migrated = @(
        'scripts/queue/docs_navigation.py', 'scripts/queue/material_filtering.py',
        'scripts/queue/player_help.py', 'scripts/queue/visibility_route.py',
        'scripts/queue/v050_practical.py', 'scripts/queue/v050_startup.py',
        'scripts/queue/v050_workflow_followup.py', 'scripts/queue/temporal_replay/queue_entry.py',
        'scripts/queue/temporal_replay/motion_run.py'
    )
    foreach ($argument in $Step) {
        if ($argument -in $migrated -and
            !(Test-Path -LiteralPath (Join-Path $Snapshot 'scripts/queue/storage.ps1') -PathType Leaf)) {
            throw "Legacy build route $argument lacks E: storage controls. Update the submitted source before running."
        }
    }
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
        if ($dir.Name -in @('target', 'player-native-target', 'custom-workers', 'player-build', 'sdk-export') -or
            $dir.Name -like '*-target' -or [IO.File]::Exists((Join-Path $dir.FullName '.rustc_info.json')) -or
            [IO.Directory]::Exists((Join-Path $dir.FullName 'release/.fingerprint')) -or
            [IO.Directory]::Exists((Join-Path $dir.FullName 'debug/.fingerprint'))) {
            $dir.FullName
        }
        foreach ($child in $dir.EnumerateDirectories()) {
            if ($child.Name -ne '.git') { $pending.Push($child) }
        }
    }
}

function Get-QueueExtraRoot([string]$Work) {
    Assert-QueueStoragePath $Work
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
