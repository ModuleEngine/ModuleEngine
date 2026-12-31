#Requires -Version 7.5
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Target,
    [string]$Python = "python"
)

$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
$root = (Resolve-Path -LiteralPath "$PSScriptRoot/..").Path
$tag = [guid]::NewGuid().ToString('N').Substring(0, 8)
$output = [IO.Path]::Combine($root, "outputs/verification/export-reproducibility-$tag")
$work = [IO.Path]::Combine($root, ".work/x/$tag")
$sourceTar = "$work/source.tar"
# Two Arenas keeps its physics provider when the sample removes audio and saves menu choices.
$playerFeatures = 'arpg,persistence,rapier-physics,ui,vulkan'
$playerKey = $playerFeatures.Replace(',', '-')
$editorName = 'ModuleEngine.exe'
$oldTarget = $env:CARGO_TARGET_DIR
$oldTemp = $env:TEMP
$oldTmp = $env:TMP
$oldTmpDir = $env:TMPDIR

function Get-Sha256([string]$File) {
    (Get-FileHash -LiteralPath $File -Algorithm SHA256).Hash.ToLowerInvariant()
}

function Confirm-SameBytes([string]$First, [string]$Second) {
    if (-not [Linq.Enumerable]::SequenceEqual[byte]([IO.File]::ReadAllBytes($First), [IO.File]::ReadAllBytes($Second))) {
        throw "Byte mismatch: $First and $Second"
    }
}

function Copy-PackageTool([string]$Source, [string]$Destination) {
    $null = New-Item -ItemType Directory -Force -Path (Split-Path -Parent $Destination)
    Copy-Item -LiteralPath $Source -Destination $Destination
    if ((Get-Sha256 $Source) -cne (Get-Sha256 $Destination)) {
        throw "Packaged tool bytes differ: $Destination"
    }
}

function Get-Tree([string]$Folder) {
    $files = [Collections.Generic.SortedDictionary[string,string]]::new([StringComparer]::Ordinal)
    foreach ($entry in Get-ChildItem -LiteralPath $Folder -Recurse -Force -File) {
        if ($entry.Attributes -band [IO.FileAttributes]::ReparsePoint) { throw "Linked fixture item: $entry" }
        $path = [IO.Path]::GetRelativePath($Folder, $entry.FullName).Replace('\','/')
        $files.Add($path, (Get-Sha256 $entry.FullName))
    }
    return ,$files
}

Push-Location -LiteralPath $root
try {
    if (git status --porcelain) { throw 'Commit the verification inputs before running this check' }
    $head = (git rev-parse HEAD).Trim()
    $version = (rustc -vV | Out-String).Trim()
    $null = New-Item -ItemType Directory -Path $work, $output
    Write-Output "Reproducibility evidence: $output"
    git archive --format=tar "--output=$sourceTar" $head
    $dxc = Split-Path -Parent (Resolve-Path -LiteralPath $env:MODULE_ENGINE_DXC).Path

    $runs = @()
    foreach ($slot in 1, 2) {
        $nativeTarget = Join-Path $work "e$slot"
        $temp = Join-Path $work "t$slot"
        $backend = Join-Path $work "s$slot"
        $evidence = Join-Path $output "run-$slot"
        $null = New-Item -ItemType Directory -Path $backend, $temp, $evidence
        if (Test-Path -LiteralPath $nativeTarget) {
            throw 'Each run requires an empty native Cargo target'
        }
        $env:TEMP = $env:TMP = $env:TMPDIR = $temp
        $env:CARGO_TARGET_DIR = $nativeTarget
        Write-Output "Run $slot independent Editor build in $nativeTarget"
        cargo build --offline --locked --release --target $Target -p module-engine-editor --features verification
        $builtEditor = Join-Path $nativeTarget "$Target/release/module-engine-editor.exe"
        $editor = Join-Path $backend $editorName
        tar.exe -xf $sourceTar -C $backend
        Copy-PackageTool $builtEditor $editor
        foreach ($name in 'dxc.exe', 'dxcompiler.dll', 'dxil.dll') {
            Copy-PackageTool "$dxc/$name" "$backend/tools/dxc/$name"
        }

        # Build each packaged native variant in both clean Cargo targets.
        $builtPlayer = Join-Path $nativeTarget "$Target/release/module-engine-player.exe"
        foreach ($features in $playerFeatures, "animation-gltf,$playerFeatures") {
            cargo build --offline --locked --release --target $Target -p module-engine-player --no-default-features --features $features
            $key = $features.Replace(',', '-')
            Copy-PackageTool $builtPlayer "$backend/players/$key/Player.exe"
        }

        $fixture = Join-Path $work 'seed'
        $player = Join-Path $evidence 'player'
        $team = Join-Path $evidence 'team'
        Push-Location -LiteralPath $backend
        try {
            & $editor --seal-source-project $backend
            if ($slot -eq 1) {
                & $Python -X utf8 -B "$PSScriptRoot/queue/native_settings_fixture.py" $backend $fixture --prepare
            } else {
                & $Python -X utf8 -B "$PSScriptRoot/queue/native_settings_fixture.py" $backend $fixture
            }
            Write-Output "Run $slot with build $nativeTarget and project copy $backend/native-settings.json"
            & $editor --export-game "$backend/native-settings.json" $player
            & $editor --export-team "$backend/native-settings.json" $team
        } finally {
            Pop-Location
        }

        $manifest = Get-Content -Raw -LiteralPath "$player/player.json" | ConvertFrom-Json -AsHashtable
        $teamSeal = Get-Content -Raw -LiteralPath "$team/.module-engine-package.json" | ConvertFrom-Json -AsHashtable
        $editorSha = Get-Sha256 $editor
        $playerSha = Get-Sha256 "$player/Player.exe"
        if (($manifest.native_features -join ',') -cne $playerFeatures -or
            $manifest.files['Player.exe'] -cne $playerSha -or
            $playerSha -cne (Get-Sha256 "$backend/players/$playerKey/Player.exe")) {
            throw "Player export did not use the checked native build: $player"
        }
        if (@(Get-ChildItem -LiteralPath $player -File -Recurse | Where-Object {
            $_.Extension -eq '.rs' -or $_.Name -in @('Cargo.toml', 'Cargo.lock', 'script.json', 'worker.exe')
        }).Count) { throw 'Unexpected authoring or build files in Player' }
        if ($teamSeal.backend_files[$editorName] -cne $editorSha) { throw "Team editor seal mismatch: $team" }
        $expectedSupport = @(
            'scripts/bootstrap.ps1', 'scripts/env.ps1', 'scripts/python-runtime.ps1',
            'scripts/python_runtime.py', 'scripts/linux-toolchain.json', 'scripts/linux_prerequisites.py'
        )
        $support = Get-Tree "$team/scripts"
        if ($support.Count -ne $expectedSupport.Count) { throw "Unexpected Team support tree: $team" }
        foreach ($name in $expectedSupport) {
            $local = $name.Substring('scripts/'.Length)
            $digest = Get-Sha256 "$backend/$name"
            if (-not $support.ContainsKey($local) -or $support[$local] -cne $digest -or
                $teamSeal.backend_files[$name] -cne $digest) {
                throw "Missing, changed or unpinned Team support file: $name"
            }
        }
        Confirm-SameBytes $builtEditor "$team/$editorName"
        $runs += [ordered]@{
            backend = $backend; project_inputs = (Get-Tree $fixture)
            editor_target = $nativeTarget; editor_sha256 = $editorSha
            team_editor = "$team/$editorName"; team_editor_manifest_sha256 = $teamSeal.backend_files[$editorName]
            player = $player; player_sha256 = $playerSha
            player_manifest = "$player/player.json"; player_manifest_exe_sha256 = $manifest.files['Player.exe']
            player_tree = (Get-Tree $player)
        }
    }

    [ordered]@{
        head = $head; rustc = $version; target = $Target
        source_archive_sha256 = (Get-Sha256 $sourceTar); player_features = $playerFeatures; runs = $runs
    } | ConvertTo-Json -Depth 15 | Set-Content -Encoding utf8NoBOM -LiteralPath "$output/pair.json"

    Confirm-SameBytes "$($runs[0].player)/Player.exe" "$($runs[1].player)/Player.exe"
    Confirm-SameBytes $runs[0].player_manifest $runs[1].player_manifest
    Confirm-SameBytes $runs[0].team_editor $runs[1].team_editor
    foreach ($field in 'project_inputs', 'player_tree') {
        if (($runs[0][$field] | ConvertTo-Json -Compress) -cne ($runs[1][$field] | ConvertTo-Json -Compress)) {
            throw "Relative path or byte mismatch: $field"
        }
    }
    $choice = Get-Content -LiteralPath "$fixture/sample-report.json" -Raw | ConvertFrom-Json
    $option = $choice.options | Where-Object id -ne $choice.authored_selection | Select-Object -First 1 -ExpandProperty id
    if (-not $option) { throw 'Settings fixture needs a different option' }
    foreach ($run in $runs) {
        $runtime = Join-Path (Split-Path -Parent $run.player) 'player-runtime'
        $state = Join-Path (Split-Path -Parent $run.player) 'state'
        & "$($run.player)/Player.exe" --settings-check $runtime --state-root $state --choose $choice.setting $option
        $played = Get-Content -Raw -LiteralPath "$runtime/settings-report.json" | ConvertFrom-Json -AsHashtable
        if ($played.kind -cne 'standalone-player-native-menu' -or
            $played.source_compilation -ne $false -or -not $played.package_files_unchanged -or
            $played.before[$choice.setting].selected -ne $choice.authored_selection -or
            $played.after[$choice.setting].selected -ne $option -or
            -not $played.after[$choice.setting].persistence.saved -or
            (Get-Sha256 "$($run.player)/Player.exe") -cne $run.player_sha256) {
            throw "Sealed native Player did not persist its menu selection: $($run.player)"
        }
        Write-Output "Verified native Player SHA-256 $($run.player_sha256) and Team Editor SHA-256 $($run.editor_sha256)"
    }
} finally {
    $env:CARGO_TARGET_DIR = $oldTarget
    $env:TEMP = $oldTemp
    $env:TMP = $oldTmp
    $env:TMPDIR = $oldTmpDir
    Pop-Location
}
