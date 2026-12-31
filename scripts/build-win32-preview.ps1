# Build only the native Windows host, panel and local helpers. Run with an
# x64 MinGW Rust toolchain, in a shell that can also build meapet-desktop.
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$OutputDir,
    [Parameter(Mandatory)][string]$ChatProfile,
    [Parameter(Mandatory)][string]$ToolProfile,
    [string]$LocalCubismSdk
)
$ErrorActionPreference='Stop'
if (Test-Path -LiteralPath $OutputDir) { throw 'Choose a new directory. Existing previews are never overwritten.' }
$destination=$ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($OutputDir)
$first=(Resolve-Path -LiteralPath $ChatProfile).Path
$second=(Resolve-Path -LiteralPath $ToolProfile).Path
if ($LocalCubismSdk) { $LocalCubismSdk=(Resolve-Path -LiteralPath $LocalCubismSdk).Path }
$root=(Resolve-Path -LiteralPath (Join-Path $PSScriptRoot '..')).Path
$previous=$env:MEAPET_CUBISM_SDK_DIR
Push-Location -LiteralPath $root
try {
    $version=(& rustc -vV)
    if ($LASTEXITCODE -ne 0 -or $version -notcontains 'host: x86_64-pc-windows-gnu') {
        throw 'This local staging script expects x86_64-pc-windows-gnu.'
    }
    $packages=@('-p','meapet-desktop','-p','meapet-native-panel','-p','meapet-addons','-p','meapet-skills')
    if ($LocalCubismSdk) {
        $env:MEAPET_CUBISM_SDK_DIR=$LocalCubismSdk
        $packages+=@('--features','meapet-desktop/live2d')
    }
    $tree=& cargo tree --offline --locked -e normal @packages --prefix none
    if ($LASTEXITCODE -ne 0 -or $tree -match '^(tauri|wry|webview2|webkit2gtk|cef)(-| )') {
        throw 'Native dependency verification failed'
    }
    & cargo build --release --offline --locked -j 3 @packages --bins
    if ($LASTEXITCODE -ne 0) { throw 'Windows build failed' }
    $meta=& cargo metadata --offline --locked --no-deps --format-version 1 | ConvertFrom-Json
    if ($LASTEXITCODE -ne 0) { throw 'Cannot resolve the Cargo target directory' }
    $bin=(Resolve-Path -LiteralPath (Join-Path $meta.target_directory 'release')).Path
    foreach ($name in 'libgcc_s_seh-1.dll','libstdc++-6.dll','libwinpthread-1.dll') {
        $dll=Join-Path $bin $name
        if (!(Test-Path -LiteralPath $dll -PathType Leaf)) {
            $path=(& g++ "-print-file-name=$name")
            if ($LASTEXITCODE -ne 0 -or ![IO.Path]::IsPathRooted($path) -or
                !(Test-Path -LiteralPath $path -PathType Leaf)) { throw "Missing MinGW runtime $name" }
            Copy-Item -LiteralPath $path -Destination $dll
        }
    }
    if ($LocalCubismSdk) {
        $core=Join-Path $LocalCubismSdk 'Core\dll\windows\x86_64\Live2DCubismCore.dll'
        $target=Join-Path $bin 'Live2DCubismCore.dll'
        if (!(Test-Path -LiteralPath $target)) { Copy-Item -LiteralPath $core -Destination $target }
        if ((Get-FileHash -LiteralPath $core).Hash -ne (Get-FileHash -LiteralPath $target).Hash) {
            throw 'A different Cubism runtime exists in the build folder. Use a fresh Cargo target directory.'
        }
    }
    & "$PSScriptRoot\stage-profile-preview.ps1" -OutputDir $destination -ChatProfile $first -ToolProfile $second -Bin $bin -LocalCubismSdk $LocalCubismSdk
} finally {
    Pop-Location
    $env:MEAPET_CUBISM_SDK_DIR=$previous
}
