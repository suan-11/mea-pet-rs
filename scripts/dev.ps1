# Run with pwsh -File scripts/dev.ps1 [-Action test|test-gsv|build|build-gsv|run|doctor|plugins] [-Profile debug|release].
param(
    [ValidateSet('test','test-gsv','build','build-gsv','run','doctor','plugins')]
    [string]$Action = 'run',
    [Parameter(ValueFromRemainingArguments=$true)][string[]]$PluginArgs,
    [ValidateSet('debug','release')][string]$Profile = 'debug'
)
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$workspace = Split-Path -Parent $root
$tools = Join-Path $workspace '.dev'
if (Test-Path "$tools\cargo\bin\cargo.exe") {
    $env:CARGO_HOME = "$tools\cargo"
    $env:RUSTUP_HOME = "$tools\rustup"
    $env:Path = "$tools\cargo\bin;$tools\mingw64\bin;$tools\buildtools\cmake\data\bin;$tools\buildtools\bin;$env:Path"
    $env:CMAKE_GENERATOR = 'Ninja'
    $env:CMAKE_POLICY_VERSION_MINIMUM = '3.5'
    $env:CARGO_PROFILE_DEV_DEBUG = '0'
    $env:CARGO_PROFILE_TEST_DEBUG = '0'
}
$features = @('--features','meapet-desktop/vits-japanese')
$fixture = Join-Path $workspace 'mea-pet-public\config.example.json'
if (Test-Path $fixture) { $env:MEAPET_LEGACY_CONFIG_PATH = $fixture }
$data = Join-Path $root '.dev-data'
$bin = Join-Path $root "target\$Profile"
$buildFlags = @()
if ($Profile -eq 'release') { $buildFlags += '--release' }
Push-Location $root
try {
    if ($Action -in 'build-gsv','test-gsv') {
        # The local worker uses MinGW's headers for bindgen and loads the same
        # ONNX Runtime DLL as the staged speech engines. No Python export here.
        Set-Location -LiteralPath "$tools\gsv-rs"
        $env:LIBCLANG_PATH = "$tools\libclang\clang\native"
        $target = (gcc -dumpmachine)
        $include = "$tools\mingw64\$target\include"
        $gccInclude = (gcc -print-file-name=include)
        $headers = foreach ($path in $include, $gccInclude) {
            $path = (Resolve-Path -LiteralPath $path).Path.Replace('\','/')
            if ($path -match '\s') { '-I"' + $path + '"' } else { "-I$path" }
        }
        $env:BINDGEN_EXTRA_CLANG_ARGS = "--target=$target " + ($headers -join ' ')
        $env:ORT_SKIP_DOWNLOAD = '1'
        $command = if ($Action -eq 'test-gsv') { 'test' } else { 'build' }
        cargo $command --offline --locked @buildFlags --manifest-path "$root\tools\meapet-gsv\Cargo.toml" --target-dir "$tools\gsv-rs\target"
        exit $LASTEXITCODE
    }
    if ($Action -eq 'test') {
        cargo test --workspace --locked --no-fail-fast @features @buildFlags
        exit $LASTEXITCODE
    }
    if ($Action -eq 'build' -or !(Test-Path "$bin\meapet-desktop.exe") -or
        !(Test-Path "$bin\meapet-panel.exe") -or !(Test-Path "$bin\meapet-addons.exe")) {
        cargo build --locked -p meapet-desktop -p meapet-panel -p meapet-addons -p meapet-skills @features @buildFlags
        if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
        & "$PSScriptRoot\stage-native.ps1" -Profile $Profile
        if ($Action -eq 'build') { exit 0 }
    }
    New-Item -ItemType Directory -Path $data -Force | Out-Null
    if ($Action -eq 'plugins') {
        & "$bin\meapet-addons.exe" --data-dir $data @PluginArgs
    } else {
        $flags = @('--config',"$data\config.json",'--db',"$data\mea_memory.db")
        if ($Action -eq 'doctor') { $flags += '--doctor' }
        & "$bin\meapet-desktop.exe" @flags
    }
    exit $LASTEXITCODE
} finally { Pop-Location }
