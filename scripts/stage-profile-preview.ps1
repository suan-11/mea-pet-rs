# Side-by-side Windows preview. Existing profiles are only linked, never copied.
param(
    [Parameter(Mandatory)][string]$OutputDir,
    [Parameter(Mandatory)][string]$ChatProfile,
    [Parameter(Mandatory)][string]$ToolProfile,
    [string]$Bin = (Join-Path $PSScriptRoot '..\target\release'),
    [switch]$LegacyWebPanel,
    # Private development build only. Never search an installed asset directory.
    [string]$LocalCubismSdk
)
$ErrorActionPreference = 'Stop'
$profiles = @($ChatProfile, $ToolProfile) | ForEach-Object {
    $profileDir = (Resolve-Path -LiteralPath $_).Path
    foreach ($file in 'config.json','mea_memory.db') {
        if (!(Test-Path -LiteralPath (Join-Path $profileDir $file) -PathType Leaf)) {
            throw "Missing existing profile $profileDir\$file"
        }
    }
    $profileDir
}
if ($profiles[0] -eq $profiles[1]) { throw 'Choose two distinct profiles' }
if ($LocalCubismSdk -and $LegacyWebPanel) { throw 'Local Cubism preview requires the native panel' }
$desktop = Join-Path $Bin 'meapet-desktop.exe'
$importsCore = [Text.Encoding]::ASCII.GetString([IO.File]::ReadAllBytes($desktop)).Contains('Live2DCubismCore.dll')
if ($importsCore -ne [bool]$LocalCubismSdk) {
    throw 'The desktop binary and selected Cubism variant do not match. Rebuild the intended version.'
}
if ($LocalCubismSdk) {
    $sdk = (Resolve-Path -LiteralPath $LocalCubismSdk).Path
    $dll = (Resolve-Path -LiteralPath (Join-Path $sdk 'Core\dll\windows\x86_64\Live2DCubismCore.dll')).Path
}
if (Test-Path -LiteralPath $OutputDir) { throw 'Choose a new empty destination' }
$dest = (New-Item -ItemType Directory -Path $OutputDir).FullName
$appDir = (New-Item -ItemType Directory -Path (Join-Path $dest 'app')).FullName
$panelName = if ($LegacyWebPanel) { 'meapet-panel.exe' } else { 'meapet-native-panel.exe' }
$files = 'meapet-desktop.exe',$panelName,'meapet-addons.exe','meapet-skill-worker.exe',
         'libgcc_s_seh-1.dll','libstdc++-6.dll','libwinpthread-1.dll'
if ($LegacyWebPanel) { $files += 'WebView2Loader.dll' }
foreach ($file in $files) {
    $source = Join-Path $Bin $file
    $out = Join-Path $appDir $file
    Copy-Item -LiteralPath $source -Destination $out
    if ((Get-FileHash -LiteralPath $out).Hash -ne (Get-FileHash -LiteralPath $source).Hash) {
        throw "Preview checksum mismatch $file"
    }
}
if ($LocalCubismSdk) {
    $stagedDll = Join-Path $appDir 'Live2DCubismCore.dll'
    Copy-Item -LiteralPath $dll -Destination $stagedDll
    if ((Get-FileHash -LiteralPath $stagedDll).Hash -ne (Get-FileHash -LiteralPath $dll).Hash) {
        throw 'Cubism Core checksum mismatch'
    }
    $legal = (New-Item -ItemType Directory -Path (Join-Path $dest 'licenses')).FullName
    foreach ($meta in 'LICENSE.md', 'NOTICE.md') {
        Copy-Item -LiteralPath (Join-Path $sdk $meta) -Destination (Join-Path $legal ('Cubism-'+$meta))
    }
    Copy-Item -LiteralPath (Join-Path $sdk 'Core\LICENSE.md') -Destination (Join-Path $legal 'Cubism-Core-LICENSE.md')
    if (Get-ChildItem -LiteralPath $dest -Recurse -File | Where-Object Name -Match '\.(png|webp|jpe?g|moc3|mtn|model3\.json|motion3\.json)$|webview|msedge') {
        throw 'Unexpected character data or web renderer'
    }
}
& "$PSScriptRoot\stage-cli.ps1" -OutputDir $appDir
& "$PSScriptRoot\stage-cli.ps1" -OutputDir $appDir -VerifyOnly
$shell = New-Object -ComObject WScript.Shell
$names = '1 启动新版（聊天档）.lnk','2 启动新版（工具档）.lnk'
foreach ($i in 0,1) {
    $link = Join-Path $dest $names[$i]
    $entry = $shell.CreateShortcut($link)
    $entry.TargetPath = Join-Path $appDir 'meapet-desktop.exe'
    $entry.WorkingDirectory = $profiles[$i]
    $entry.Arguments = '--existing-profile "' + $profiles[$i] + '" --panel-bin "' + (Join-Path $appDir $panelName) + '"'
    $entry.Description = 'MeaPet · ' + (Split-Path -Leaf $profiles[$i])
    $entry.Save()
    $saved = $shell.CreateShortcut($link)
    if ($saved.TargetPath -ne $entry.TargetPath -or $saved.Arguments -ne $entry.Arguments -or
        $saved.WorkingDirectory -ne $profiles[$i]) { throw 'Shortcut verification failed' }
    $link
}
