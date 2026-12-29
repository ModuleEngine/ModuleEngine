#Requires -Version 7.5
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Target
)

$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
$root = (Resolve-Path -LiteralPath "$PSScriptRoot/..").Path
$tag = [guid]::NewGuid().ToString('N').Substring(0, 8)
$output = [IO.Path]::Combine($root, "outputs/verification/export-reproducibility-$tag")
$work = [IO.Path]::Combine($root, ".work/x/$tag")
$sourceTar = "$work/source.tar"
$playerFeatures = 'persistence,ui,vulkan'
$workerName = 'scripts/settings-menu/worker.exe'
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
        $workerTarget = Join-Path $work "w$slot"
        $temp = Join-Path $work "t$slot"
        $backend = Join-Path $work "s$slot"
        $evidence = Join-Path $output "run-$slot"
        $null = New-Item -ItemType Directory -Path $backend, $temp, $evidence
        if ((Test-Path -LiteralPath $nativeTarget) -or (Test-Path -LiteralPath $workerTarget)) {
            throw 'Each run requires new native and Custom Cargo targets'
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

        if ($slot -eq 1) {
            # The native Player binaries are fixed inputs. Custom workers are compiled by each export.
            cargo build --offline --locked --release --target $Target -p module-engine-player --no-default-features --features $playerFeatures
            $builtPlayer = Join-Path $nativeTarget "$Target/release/module-engine-player.exe"
            Copy-PackageTool $builtPlayer "$work/players/persistence-ui-vulkan/Player.exe"
            cargo build --offline --locked --release --target $Target -p module-engine-player --no-default-features --features "animation-gltf,$playerFeatures"
            Copy-PackageTool $builtPlayer "$work/players/animation-gltf-persistence-ui-vulkan/Player.exe"
        }
        foreach ($variant in 'persistence-ui-vulkan', 'animation-gltf-persistence-ui-vulkan') {
            $name = "players/$variant/Player.exe"
            Copy-PackageTool "$work/$name" "$backend/$name"
        }

        $fixture = Join-Path $work "f$slot"
        $player = Join-Path $evidence 'player'
        $team = Join-Path $evidence 'team'
        $env:CARGO_TARGET_DIR = $workerTarget
        Push-Location -LiteralPath $backend
        try {
            & $editor --seal-source-project $backend
            if ($slot -eq 1) {
                & $editor --new-settings-sample "$work/seed"
                $project = Get-Content -Raw -LiteralPath "$work/seed/project.json" | ConvertFrom-Json -AsHashtable
                $scenePath = Join-Path "$work/seed" $project.game.scene_assets[$project.game.entry_scene].path
                $scene = Get-Content -Raw -LiteralPath $scenePath | ConvertFrom-Json -AsHashtable
                Copy-PackageTool "$backend/examples/bench/khronos/Avocado.glb" "$work/seed/assets/models/avocado.glb"
                $scene.scene.objects[0].components.mesh = @{ path = 'assets/models/avocado.glb' }
                $scene | ConvertTo-Json -Depth 100 | Set-Content -Encoding utf8 -LiteralPath $scenePath
            }
            Copy-Item -LiteralPath "$work/seed" -Destination $fixture -Recurse
            if (Test-Path -LiteralPath $workerTarget) { throw "Custom build target already exists: $workerTarget" }
            Write-Output "Run $slot --export-game $fixture/project.json $player with Cargo target $workerTarget"
            & $editor --export-game "$fixture/project.json" $player
            & $editor --export-team "$fixture/project.json" $team
        } finally {
            Pop-Location
        }

        $manifest = Get-Content -Raw -LiteralPath "$player/player.json" | ConvertFrom-Json -AsHashtable
        $teamSeal = Get-Content -Raw -LiteralPath "$team/.module-engine-package.json" | ConvertFrom-Json -AsHashtable
        $workerSha = Get-Sha256 "$player/$workerName"
        $editorSha = Get-Sha256 $editor
        if ($manifest.files[$workerName] -cne $workerSha) { throw "Player seal mismatch: $player/$workerName" }
        if ($manifest.files['Player.exe'] -cne (Get-Sha256 "$work/players/persistence-ui-vulkan/Player.exe")) {
            throw "Player export did not use the fixed native input: $player"
        }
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
            backend = $backend; project_inputs = (Get-Tree $fixture); worker_target = $workerTarget
            editor_target = $nativeTarget; editor_sha256 = $editorSha
            team_editor = "$team/$editorName"; team_editor_manifest_sha256 = $teamSeal.backend_files[$editorName]
            player = $player; worker = "$player/$workerName"; worker_sha256 = $workerSha
            player_manifest = "$player/player.json"; player_manifest_worker_sha256 = $manifest.files[$workerName]
            player_tree = (Get-Tree $player)
        }
    }

    [ordered]@{
        head = $head; rustc = $version; target = $Target
        source_archive_sha256 = (Get-Sha256 $sourceTar); player_features = $playerFeatures; runs = $runs
    } | ConvertTo-Json -Depth 15 | Set-Content -Encoding utf8NoBOM -LiteralPath "$output/pair.json"

    Confirm-SameBytes $runs[0].worker $runs[1].worker
    Confirm-SameBytes $runs[0].player_manifest $runs[1].player_manifest
    Confirm-SameBytes $runs[0].team_editor $runs[1].team_editor
    foreach ($field in 'project_inputs', 'player_tree') {
        if (($runs[0][$field] | ConvertTo-Json -Compress) -cne ($runs[1][$field] | ConvertTo-Json -Compress)) {
            throw "Relative path or byte mismatch: $field"
        }
    }
    foreach ($run in $runs) {
        # This sample has no audio provider. Verify the menu produced by the shipped worker.
        $runtime = Join-Path (Split-Path -Parent $run.player) 'player-runtime'
        $state = Join-Path (Split-Path -Parent $run.player) 'state'
        & "$($run.player)/Player.exe" --settings-check $runtime --state-root $state
        $played = Get-Content -Raw -LiteralPath "$runtime/settings-report.json" | ConvertFrom-Json -AsHashtable
        if ($played.source_compilation -ne $false -or
            @($played.menu_after['settings-menu'] | Where-Object { $_.id -ceq 'display' }).Count -ne 1 -or
            (Get-Sha256 $run.worker) -cne $run.worker_sha256) {
            throw "Player did not execute the sealed menu worker: $($run.worker)"
        }
        Write-Output "Verified worker SHA-256 $($run.worker_sha256) and Team Editor SHA-256 $($run.editor_sha256)"
    }

    # A separate authored fixture detects lost Cargo config flags without altering the byte pair.
    $configured = Join-Path $work 'configured'
    Copy-Item -LiteralPath "$work/seed" -Destination $configured -Recurse
    $projectPath = Join-Path $configured 'project.json'
    $document = Get-Content -Raw -LiteralPath $projectPath | ConvertFrom-Json -AsHashtable
    $document.custom_sources['settings-menu'] += "`n#[cfg(not(mf23_export_cfg))] compile_error!(`"Cargo config flags missing`");`n"
    $document | ConvertTo-Json -Depth 100 | Set-Content -Encoding utf8 -LiteralPath $projectPath
    $backend = $runs[1].backend
    $config = Join-Path $backend '.work/game-export-scripts/.cargo'
    $null = New-Item -ItemType Directory -Path $config
    @'
[target.'cfg(windows)']
rustflags = ["--cfg", "mf23_export_cfg", "--check-cfg", "cfg(mf23_export_cfg)"]
'@ | Set-Content -Encoding utf8NoBOM -LiteralPath "$config/config.toml"
    $env:CARGO_TARGET_DIR = Join-Path $work 'w3'
    $savedFlags = $env:RUSTFLAGS
    $savedEncodedFlags = $env:CARGO_ENCODED_RUSTFLAGS
    Push-Location -LiteralPath $backend
    try {
        $env:RUSTFLAGS = $null
        $env:CARGO_ENCODED_RUSTFLAGS = $null
        & "$backend/$editorName" --export-game $projectPath "$output/configured-player"
    } finally {
        $env:RUSTFLAGS = $savedFlags
        $env:CARGO_ENCODED_RUSTFLAGS = $savedEncodedFlags
        Pop-Location
    }
    Write-Output 'Target rustflags from Cargo configuration reached the exported Custom worker.'
} finally {
    $env:CARGO_TARGET_DIR = $oldTarget
    $env:TEMP = $oldTemp
    $env:TMP = $oldTmp
    $env:TMPDIR = $oldTmpDir
    Pop-Location
}
