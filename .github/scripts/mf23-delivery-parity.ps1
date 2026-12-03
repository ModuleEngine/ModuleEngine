#Requires -Version 7.5
[CmdletBinding()]
param([Parameter(Mandatory)][string]$Artifacts)

$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
$baseline = 'b50fd179292f95fd8a15a975d813cd55c9e5e1e8'
$candidate = git rev-parse HEAD
$checkout = (Get-Location).Path
$target = 'x86_64-pc-windows-msvc'
$targetRoot = $env:CARGO_TARGET_DIR
if (-not $targetRoot) { throw 'This route requires a queue-owned Cargo target' }
git merge-base --is-ancestor $baseline $candidate
# Keep the old Full package on a short, queue-owned path for nested MSVC builds.
$resultDirectory = (Get-Item -LiteralPath $Artifacts).Parent.FullName
$work = (New-Item -ItemType Directory -Path (Join-Path $resultDirectory 'work')).FullName
$reference = (New-Item -ItemType Directory -Path "$work/source").FullName
git archive --format=tar "--output=$work/reference.tar" $baseline
tar.exe -xf "$work/reference.tar" -C $reference

$dxcDirectory = Split-Path -Parent (Get-Item -LiteralPath $env:MODULE_ENGINE_DXC).FullName
foreach ($root in @($reference, $checkout)) {
    foreach ($name in @('dxc.exe','dxcompiler.dll','dxil.dll')) {
        $from = Join-Path $dxcDirectory $name
        $to = Join-Path $root "tools/dxc/$name"
        if (Test-Path -LiteralPath $to) {
            if ((Get-FileHash -LiteralPath $to).Hash -cne (Get-FileHash -LiteralPath $from).Hash) {
                throw "Package DXC does not match the pinned queue binary: $to"
            }
        } else {
            Copy-Item -LiteralPath $from -Destination $to
        }
    }
}

function Build-Editor([string]$Root, [string]$TargetDirectory) {
    $previousTarget = $env:CARGO_TARGET_DIR
    Push-Location -LiteralPath $Root
    try {
        $env:CARGO_TARGET_DIR = $TargetDirectory
        cargo build --offline --locked --release --target $target -p module-engine-editor --features verification | Out-Host
        (Get-Item -LiteralPath "$TargetDirectory/$target/release/module-engine-editor.exe").FullName
    } finally {
        $env:CARGO_TARGET_DIR = $previousTarget
        Pop-Location
    }
}

$oldEditor = Build-Editor $reference "$work/target"
$newEditor = Build-Editor $checkout $targetRoot
function Read-NativePaths([string]$Source) {
    $array = [regex]::Match($Source, '(?ms)^const NATIVE_FILES: &\[&str\] = &\[(.*?)^\];')
    if (-not $array.Success) { throw 'Could not identify the native source inventory' }
    foreach ($line in ($array.Groups[1].Value -split '\r?\n')) {
        if ($line -cmatch '^\s+"([^"]+)",$') { $Matches[1] }
    }
}
$oldDistribution = (git show "$($baseline):crates/editor/src/distribution.rs") -join [char]10
$oldNative = @(Read-NativePaths $oldDistribution)
if ($oldNative.Count -ne 341) { throw 'Could not identify the reference native source inventory' }
$newList = @(Get-ChildItem -LiteralPath "$targetRoot/$target/release/build" -Recurse -File -Filter 'native-delivery.rs')
if (-not $newList.Count) { throw 'Editor build did not produce the native inventory' }
$expectedNative = @($oldNative + @('crates/editor/build.rs', 'crates/runtime-script/src/reproducible.rs'))
foreach ($entry in $newList) {
    $newNative = @(Read-NativePaths (Get-Content -Raw -LiteralPath $entry.FullName))
    if ($newNative.Count -ne $expectedNative.Count -or
        (Compare-Object $expectedNative $newNative -CaseSensitive)) {
        throw 'Generated native source list differs from the reference plus the new Editor build source'
    }
}
Copy-Item -LiteralPath $newList[0].FullName -Destination "$Artifacts/native-delivery.rs"

$fixture = Join-Path $Artifacts 'fixture'
Push-Location -LiteralPath $reference
try {
    & $oldEditor --new-settings-sample $fixture
} finally {
    Pop-Location
}
$project = Join-Path $fixture 'project.json'
$document = Get-Content -LiteralPath $project -Raw | ConvertFrom-Json -AsHashtable
$scenePath = Join-Path $fixture $document.game.scene_assets[$document.game.entry_scene].path
$scene = Get-Content -LiteralPath $scenePath -Raw | ConvertFrom-Json -AsHashtable
$null = New-Item -ItemType Directory -Path "$fixture/assets/models"
Copy-Item -LiteralPath "$reference/examples/bench/khronos/Avocado.glb" -Destination "$fixture/assets/models/avocado.glb"
$scene.scene.objects[0].components.mesh = @{ path = 'assets/models/avocado.glb' }
$scene | ConvertTo-Json -Depth 100 | Set-Content -Encoding utf8 -LiteralPath $scenePath

function File-Inventory([string]$Root) {
    $files = [Collections.Generic.SortedDictionary[string,string]]::new([StringComparer]::Ordinal)
    foreach ($file in (Get-ChildItem -LiteralPath $Root -Force -Recurse -File)) {
        if ($file.Attributes -band [IO.FileAttributes]::ReparsePoint) { throw "Nonportable evidence file: $file" }
        $relative = [IO.Path]::GetRelativePath($Root, $file.FullName).Replace('\','/')
        if (-not $relative.StartsWith('.work/')) {
            $files.Add($relative, (Get-FileHash -LiteralPath $file.FullName).Hash.ToLowerInvariant())
        }
    }
    return ,$files
}
function Export-Deliveries([string]$Root, [string]$Editor, [string]$Output) {
    $null = New-Item -ItemType Directory -Path $Output
    Push-Location -LiteralPath $Root
    try {
        & $Editor --export-game $project "$Output/player"
        & $Editor --export-team $project "$Output/team"
    } finally {
        Pop-Location
    }
}
function Test-ActiveCustom([string]$Export, [string]$SourceCommit) {
    $root = Join-Path $Export 'player'
    $descriptor = Get-Content -Raw -LiteralPath "$root/project.json" | ConvertFrom-Json -AsHashtable
    $custom = @($descriptor.game.execution.stages.nodes | Where-Object { $_.module -ceq 'custom.rust.update' })
    if ($custom.Count -ne 1) { throw "Expected one active Custom node in $root" }
    $node = $custom[0]
    $source = $node.params.source_id
    $scriptPath = "scripts/$source/script.json"
    $script = Get-Content -Raw -LiteralPath "$root/$scriptPath" | ConvertFrom-Json -AsHashtable
    if ($script.executable -cne 'worker.exe' -or $script.source -cne $document.custom_sources[$source]) {
        throw "Custom manifest does not bind the original authored program in $root"
    }
    $workerPath = "scripts/$source/$($script.executable)"
    $worker = Join-Path $root $workerPath
    $digest = (Get-FileHash -LiteralPath $worker).Hash.ToLowerInvariant()
    $seal = Get-Content -Raw -LiteralPath "$root/player.json" | ConvertFrom-Json -AsHashtable
    if ($seal.files[$workerPath] -cne $digest) { throw "Custom worker seal mismatch: $worker" }
    $runtime = Join-Path $Export 'player-runtime'
    & "$root/Player.exe" --settings-check $runtime --state-root "$Export/state" | Out-Host
    $runtimeReport = Join-Path $runtime 'settings-report.json'
    $played = Get-Content -Raw -LiteralPath $runtimeReport | ConvertFrom-Json -AsHashtable
    $reportedRoot = ([string]$played.package_root).Replace('\\?\UNC\', '\\').Replace('\\?\', '')
    if ($played.source_compilation -ne $false -or $reportedRoot -ine [IO.Path]::GetFullPath($root) -or
        @($played.menu_after[$node.id] | Where-Object { $_.id -ceq 'display' }).Count -ne 1 -or
        (Get-FileHash -LiteralPath $worker).Hash.ToLowerInvariant() -cne $digest) {
        throw "Player did not execute the sealed menu worker from $root"
    }
    return [ordered]@{
        source_commit = $SourceCommit; worker_path = $workerPath
        worker_sha256 = $digest; player_manifest_sha256 = $seal.files[$workerPath]
        script_sha256 = (Get-FileHash -LiteralPath "$root/$scriptPath").Hash.ToLowerInvariant()
        runtime_report = $runtimeReport; player_exe_sha256 = (Get-FileHash -LiteralPath "$root/Player.exe").Hash.ToLowerInvariant()
    }
}

function Check-Seal([string]$Kind, [string]$Root, $Inventory) {
    $name = if ($Kind -eq 'player') { 'player.json' } else { '.module-engine-package.json' }
    $seal = Get-Content -LiteralPath "$Root/$name" -Raw | ConvertFrom-Json -AsHashtable
    $hashFields = if ($Kind -eq 'player') { @('files') } else { @('files','sdk_files','backend_files') }
    foreach ($field in $hashFields) {
        foreach ($file in $seal[$field].GetEnumerator()) {
            if (-not $Inventory.ContainsKey($file.Key) -or $Inventory[$file.Key] -cne $file.Value.ToLowerInvariant()) {
                throw "Sealed $Kind file differs: $($file.Key)"
            }
        }
        [void]$seal.Remove($field)
    }
    return ($seal | ConvertTo-Json -Depth 20 -Compress)
}

# Saving Team's authored files generates a new transaction ID in each process.
function Read-TeamHistory([string]$Root, $Inventory) {
    $paths = @($Inventory.Keys -clike '.asset-history/*')
    $records = @($paths -cmatch '^\.asset-history/[\d]+-[\d]+-[\d]+/record\.json$')
    if ($records.Count -ne 1) { throw 'Expected one fresh Team publication record' }
    $recordPath = $records[0]
    $prefix = $recordPath.Substring(0, $recordPath.LastIndexOf('/') + 1)
    $id = $recordPath.Split('/')[1]
    $record = Get-Content -LiteralPath (Join-Path $Root $recordPath) -Raw | ConvertFrom-Json -AsHashtable
    if ($record.id -cne $id) { throw 'Team publication record does not name its transaction' }

    $listed = [Collections.Generic.HashSet[string]]::new([StringComparer]::Ordinal)
    [void]$listed.Add($recordPath)
    foreach ($file in $record.files) {
        foreach ($image in @($file.before, $file.after)) {
            if ($null -eq $image) { continue }
            $path = $image.snapshot_path
            if (-not $path.StartsWith($prefix, [StringComparison]::Ordinal) -or
                -not $Inventory.ContainsKey($path) -or $Inventory[$path] -cne $image.sha256 -or
                -not $listed.Add($path)) {
                throw "Invalid Team publication snapshot: $path"
            }
            $image.snapshot_path = $path.Substring($prefix.Length)
        }
    }
    if (-not $listed.SetEquals([string[]]$paths)) { throw 'Unlisted files in Team publication history' }

    $record.id = 'transaction'
    $json = $record | ConvertTo-Json -Depth 100 -Compress
    $hash = [Convert]::ToHexString([Security.Cryptography.SHA256]::HashData([Text.Encoding]::UTF8.GetBytes($json)))
    return @{id=$id;paths=$paths;payload_sha256=$hash.ToLowerInvariant()}
}

$fixtureBefore = File-Inventory $fixture
$before = Join-Path $Artifacts 'before'
$after = Join-Path $Artifacts 'after'
Export-Deliveries $reference $oldEditor $before
Export-Deliveries $checkout $newEditor $after
$fixtureAfter = File-Inventory $fixture
if (($fixtureBefore | ConvertTo-Json -Compress) -cne ($fixtureAfter | ConvertTo-Json -Compress)) {
    throw 'Export modified the shared fixture'
}

$sdkEdits = @(git diff --name-only $baseline $candidate -- crates/engine-core/src |
    ForEach-Object { ".sdk/$_" })
$verificationEdits = @('scripts/queue/checks.json', 'scripts/test_verify.py', 'scripts/verification.json',
    'scripts/verify.py', 'scripts/verify-export-reproducibility.ps1')
foreach ($path in $verificationEdits) {
    foreach ($pair in @(@($reference, $before), @($checkout, $after))) {
        $source = Join-Path $pair[0] $path
        $staged = Join-Path $pair[1] "team/$path"
        $exists = Test-Path -LiteralPath $source -PathType Leaf
        if ($exists -ne (Test-Path -LiteralPath $staged -PathType Leaf) -or
            ($exists -and (Get-FileHash -LiteralPath $source).Hash -cne (Get-FileHash -LiteralPath $staged).Hash)) {
            throw "Team verification input differs from its staged payload: $staged"
        }
    }
}
$comparison = [ordered]@{baseline=$baseline;candidate=$candidate;target=$target;
    native_paths=$expectedNative.Count;fixture=$fixtureBefore;deliveries=[ordered]@{}}
$oldWorker = Test-ActiveCustom $before $baseline
$newWorker = Test-ActiveCustom $after $candidate
if ($oldWorker.worker_path -cne $newWorker.worker_path -or $oldWorker.script_sha256 -cne $newWorker.script_sha256) {
    throw 'The worker descriptor changed across exporter versions'
}
$comparison.active_custom = [ordered]@{ before = $oldWorker; after = $newWorker
    raw_worker_equal = ($oldWorker.worker_sha256 -ceq $newWorker.worker_sha256) }
$unexpected = @()
foreach ($kind in @('player','team')) {
    $old = File-Inventory "$before/$kind"
    $new = File-Inventory "$after/$kind"
    $matched = 0
    $changed = @()
    $historyPaths = @()
    if ($kind -eq 'team') {
        $oldHistory = Read-TeamHistory "$before/$kind" $old
        $newHistory = Read-TeamHistory "$after/$kind" $new
        if ($oldHistory.payload_sha256 -ceq $newHistory.payload_sha256) {
            $historyPaths = @($oldHistory.paths) + @($newHistory.paths)
        } else {
            $unexpected += 'team/publication history payload'
        }
        $comparison.team_history = [ordered]@{before=$oldHistory;after=$newHistory}
    }
    foreach ($path in @(@($old.Keys) + @($new.Keys) | Sort-Object -Unique -CaseSensitive)) {
        if ($old.ContainsKey($path) -and $new.ContainsKey($path) -and $old[$path] -ceq $new[$path]) {
            $matched++
            continue
        }
        $known = if ($kind -eq 'player') {
            $path -cin @('Player.exe','player.json')
        } else {
            $path -cin (@('ModuleEngine.exe','.module-engine-package.json') + $sdkEdits) -or
                $path -cmatch '^players/[a-z0-9-]+/Player\.exe$'
        }
        $known = ($known -and $old.ContainsKey($path) -and $new.ContainsKey($path)) -or
            $path -cin $historyPaths -or ($kind -eq 'team' -and $path -cin $verificationEdits)
        # A binary delta is bound to both inspected seals and both actual menu runs.
        $testedCompilerDelta = $kind -eq 'player' -and $path -ceq $oldWorker.worker_path -and
            $old[$path] -ceq $oldWorker.worker_sha256 -and $new[$path] -ceq $newWorker.worker_sha256
        if (-not ($known -or $testedCompilerDelta)) { $unexpected += "$kind/$path" }
        $changed += [pscustomobject]@{path=$path;before=$old[$path];after=$new[$path];expected=$known
            verified_cross_version_worker_delta=$testedCompilerDelta}
    }
    $comparison.deliveries[$kind] = [ordered]@{
        before=$old;after=$new;changed=$changed;matched=$matched
    }
    if ((Check-Seal $kind "$before/$kind" $old) -cne (Check-Seal $kind "$after/$kind" $new)) {
        $unexpected += "$kind/manifest fields"
    }
}
$receipt = Join-Path $Artifacts 'parity.json'
$comparison.unexpected = $unexpected
$comparison | ConvertTo-Json -Depth 12 | Set-Content -Encoding utf8 -LiteralPath $receipt
if ($unexpected.Count) { throw "Delivery parity failed: $($unexpected -join ', ')" }
if (-not ($comparison.deliveries.player.after.Keys -like '.spirv/*') -or
    -not ($comparison.deliveries.player.after.Keys -like '.textures/*')) {
    throw 'Expected the native shader cache and baked textures'
}

cargo build --offline --locked --release --target $target --manifest-path "$after/team/.sdk/Cargo.toml" |
    Out-Host
$sdk = Get-Item -LiteralPath "$targetRoot/$target/release/libmodule_engine_core.rlib"
Copy-Item -LiteralPath $sdk.FullName -Destination "$Artifacts/team-sdk.rlib"
$sdkHash = (Get-FileHash -LiteralPath "$Artifacts/team-sdk.rlib").Hash.ToLowerInvariant()
if ($sdkHash -ne (Get-FileHash -LiteralPath $sdk.FullName).Hash) { throw 'SDK copy differs from Cargo' }
@{head=$candidate;target=$target;sdk_sha256=$sdkHash;manifest="$after/team/.sdk/Cargo.toml"} |
    ConvertTo-Json | Set-Content -Encoding utf8 -LiteralPath "$Artifacts/team-sdk.json"
