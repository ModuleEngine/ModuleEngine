#Requires -Version 7.5
param([Parameter(Mandatory)][string]$Artifacts)
# Reuse the reviewed E-only setup, material checks, exact test discovery and
# existing native regressions. Dot-sourcing preserves this operation's target.
. "$PSScriptRoot/stabilize-hiz.ps1" -Artifacts $Artifacts
foreach ($test in @('static_gate_requires_all_four_corners_and_a_closer_eligible_donor', 'invalid_projection_never_proves_that_the_depth_pass_is_useless', 'static_seed_gate_skips_depth_only_after_acceptance_and_rechecks_changes')) {
    $pattern = '(?m)^(?<name>[A-Za-z0-9_:]+::' + [regex]::Escape($test) + '): test\r?$'
    $found = [regex]::Matches($listed, $pattern)
    if ($found.Count -ne 1) { throw "Static gate test discovery was not unique: $test" }
    $qualified = $found[0].Groups['name'].Value
    $text = Invoke-LoggedCargo (@('test') + $common + @('--lib', $qualified, '--', '--exact', '--nocapture', '--test-threads=1')) "$test.log"
    if ($text -match 'MODULEENGINE_TEST_SKIP' -or $text -notmatch '(?m)^running 1 test\r?$' -or $text -notmatch '(?m)^test result: ok\. 1 passed; 0 failed; 0 ignored;') {
        throw "Static gate regression failed, skipped or did not execute: $qualified"
    }
    $receipt = $null
    if ($test -eq 'static_seed_gate_skips_depth_only_after_acceptance_and_rechecks_changes') {
        $receipt = 'MODULEENGINE_NATIVE_BODY_OK static_seed_gate_acceptance_and_changes'
        if ([regex]::Matches($text, '(?m)^' + [regex]::Escape($receipt) + '\r?$').Count -ne 1) { throw 'Static gate GPU assertions did not complete.' }
    }
    $protocol.tests += @{name=$qualified; passed=1; failed=0; ignored=0; body_receipt=$receipt; log="$test.log"}
    Save-Protocol
}
Assert-StageSpace
$protocol.free_after = (Get-PSDrive E).Free
$protocol.stage_bytes = (Get-ChildItem -LiteralPath $own -File -Recurse | Measure-Object -Property Length -Sum).Sum
Save-Protocol
