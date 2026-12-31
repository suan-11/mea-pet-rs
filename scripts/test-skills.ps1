# Explicit integration probes. Tests use temporary catalogs and synthetic input.
param([string]$LocalModel = "", [string]$StrataModel = "", [switch]$SkipBuild)
$ErrorActionPreference = 'Stop'
Push-Location (Join-Path $PSScriptRoot '..')
$oldWorker = $env:MEAPET_TEST_SKILL_WORKER
$oldModel = $env:MEAPET_TEST_LOCAL_MODEL
$oldStrataModel = $env:MEAPET_TEST_STRATA_MODEL
$oldCli = $env:MEAPET_TEST_CLI
try {
    if (-not $SkipBuild) {
        cargo build --locked -p meapet-skills
        if ($LASTEXITCODE -ne 0) { throw 'Worker build failed' }
    }
    $suffix = if ($IsWindows -or $env:OS -eq 'Windows_NT') { '.exe' } else { '' }
    $env:MEAPET_TEST_SKILL_WORKER = (Resolve-Path "target/debug/meapet-skill-worker$suffix").Path
    if ($suffix) {
        rustc --edition=2021 crates/meapet-agent/tests/fixtures/cli_stub.rs -o target/debug/measkillprobe.exe
        if ($LASTEXITCODE -ne 0) { throw 'Fixture build failed' }
        $env:MEAPET_TEST_CLI = (Resolve-Path 'target/debug/measkillprobe.exe').Path
        cargo test --locked -p meapet-agent --lib -- --ignored native_print_fixture_checks_eof_exit_timeout_and_cancellation
        if ($LASTEXITCODE -ne 0) { throw 'Native CLI supervision checks failed' }
    }
    $extra = @()
    if ($LocalModel) { $env:MEAPET_TEST_LOCAL_MODEL = $LocalModel }
    else { $extra = @('--skip', 'opt_in_local_generation') }
    if ($StrataModel) { $env:MEAPET_TEST_STRATA_MODEL = $StrataModel }
    else { $extra += @('--skip', 'opt_in_strata_generation') }
    cargo test --locked -p meapet-agent --test skill_routes -- --include-ignored --nocapture --test-threads=1 @extra
    if ($LASTEXITCODE -ne 0) { throw 'Skill route regression failed' }
} finally {
    $env:MEAPET_TEST_SKILL_WORKER = $oldWorker
    $env:MEAPET_TEST_LOCAL_MODEL = $oldModel
    $env:MEAPET_TEST_STRATA_MODEL = $oldStrataModel
    $env:MEAPET_TEST_CLI = $oldCli
    Pop-Location
}
