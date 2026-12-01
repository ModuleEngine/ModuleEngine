#Requires -Version 7.5
[CmdletBinding()]
param([Parameter(Mandatory)][string]$Artifacts)

$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
$tests = @(
    @{ label = 'core'; options = @('-p', 'module-engine-core', '--lib'); name = 'world::tests::typed_projection_preserves_wire_values_and_follows_the_active_tick' }
    @{ label = 'actor'; options = @('-p', 'module-engine-arpg', '--lib'); name = 'systems::regressions::installed_actor_codec_drives_movement_and_keeps_authored_payload' }
    @{ label = 'examples'; options = @('-p', 'module-engine-editor', '--features', 'verification', '--bin', 'module-engine-editor'); name = 'game_package::tests::component_codec_corpus_roundtrips_through_editor_source_files' }
)
foreach ($test in $tests) {
    $log = Join-Path $Artifacts "$($test.label).log"
    $options = $test.options
    cargo test --offline --locked @options $test.name -- --exact --nocapture 2>&1 | Tee-Object -LiteralPath $log
    if ($LASTEXITCODE -ne 0 -or -not (Select-String -LiteralPath $log -Quiet -SimpleMatch 'test result: ok. 1 passed; 0 failed;')) {
        throw "Expected exactly one passing test: $($test.name)"
    }
}
