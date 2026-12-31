# Verify the original local checkpoints and the exact outputs from the recorded export.
param(
    [string]$BinDir = "$PSScriptRoot\..\..\MeaPet-Lite",
    [string]$OriginalDir = "$PSScriptRoot\..\..\mea-pet-public"
)
$ErrorActionPreference = 'Stop'
$bin = (Resolve-Path -LiteralPath $BinDir).Path
& "$PSScriptRoot\verify-panel.ps1" -Path "$bin\meapet-panel.exe"
& "$PSScriptRoot\stage-cli.ps1" -OutputDir $bin -VerifyOnly
& "$PSScriptRoot\stage-examples.ps1" -OutputDir $bin -VerifyOnly
$vitsManifest = Get-Content -LiteralPath "$PSScriptRoot\..\docs\mea-vits.json" -Raw | ConvertFrom-Json
foreach ($entry in $vitsManifest.PSObject.Properties) {
    $path = Join-Path "$bin\models" $entry.Name
    if (!(Test-Path -LiteralPath $path -PathType Leaf) -or
        (Get-FileHash -LiteralPath $path -Algorithm SHA256).Hash -ne $entry.Value) {
        throw "Missing or altered VITS asset $($entry.Name)"
    }
}
Write-Output 'SHA256 OK Mea VITS, IPA lexicon, CMUdict and NAIST-JDic'
$models = Join-Path $bin 'models\gpt-sovits'
$expected = Get-Content -LiteralPath "$PSScriptRoot\..\docs\mea-v2pro.json" -Raw | ConvertFrom-Json
$actual = Get-Content -LiteralPath "$models\mea-weights.json" -Raw | ConvertFrom-Json
if ($actual.version -ne $expected.version) { throw 'Unexpected GPT-SoVITS version' }

function Assert-MeaWeight([string]$Path, [string]$ExpectedHash, [string]$DeclaredHash) {
    if (!$ExpectedHash -or $DeclaredHash -ne $ExpectedHash -or
        (Get-FileHash -LiteralPath $Path -Algorithm SHA256).Hash -ne $ExpectedHash) {
        throw "Weight or manifest mismatch: $Path"
    }
    Write-Output "SHA256 OK $(Split-Path -Leaf $Path)"
}
foreach ($p in $expected.sources.PSObject.Properties) {
    $name = $p.Name
    $folder = if ($name.EndsWith('.ckpt')) { 'GPT_weights' } else { 'SoVITS_weights' }
    Assert-MeaWeight "$OriginalDir\models\$folder\$name" $p.Value.sha256 $actual.sources.$name.sha256
    if ($actual.sources.$name.tensors -ne $p.Value.tensors) { throw "Invalid tensor count for $name" }
}
foreach ($p in $expected.graphs.PSObject.Properties) {
    $name = $p.Name
    Assert-MeaWeight "$models\$name" $p.Value $actual.graphs.$name
}
foreach ($file in 'vits_condition.onnx','vits_non_streaming.onnx','vits_ref.onnx','vits_shared.data') {
    if (Test-Path -LiteralPath "$models\$file") { throw "Stale mobile graph: $file" }
}
$checks = Get-Content -Raw -LiteralPath "$PSScriptRoot\..\docs\gsv-zh.json" | ConvertFrom-Json
foreach ($entry in $checks.PSObject.Properties) {
    $path = Join-Path "$bin\models\gsv-zh" $entry.Name
    if (!(Test-Path -LiteralPath $path -PathType Leaf) -or
        (Get-FileHash -LiteralPath $path).Hash -ne $entry.Value) {
        throw "Missing or altered GPT-SoVITS Mandarin asset: $($entry.Name)"
    }
}
Write-Output 'SHA256 OK Mandarin reference and offline speech verifier'
foreach ($file in 'meapet-skill-worker.exe','meapet-desktop.exe','meapet-addons.exe','WebView2Loader.dll','gpt-sovits\meapet-gsv.exe','gpt-sovits\onnxruntime.dll','sherpa-onnx\sherpa-onnx-c-api.dll') {
    if (!(Test-Path -LiteralPath "$bin\$file" -PathType Leaf)) { throw "Missing $file" }
}
function Assert-OriginalAssets([string]$Source, [string]$Packaged, [string[]]$Extensions) {
    $folder = (Resolve-Path -LiteralPath "$OriginalDir\$Source").Path
    $assets = @(Get-ChildItem -LiteralPath $folder -Recurse -File | Where-Object Extension -in $Extensions)
    if (!$assets.Count) { throw "No source assets in $Source" }
    foreach ($src in $assets) {
        $name = $src.FullName.Substring($folder.Length + 1)
        if ((Get-FileHash -LiteralPath $src.FullName).Hash -ne (Get-FileHash -LiteralPath "$bin\$Packaged\$name").Hash) {
            throw "Asset mismatch: $Packaged\$name"
        }
    }
    "$Source OK ($($assets.Count) files)"
}
foreach ($name in 'live2d','sprites','Live2DCubismCore.dll','addons\appearances','licenses\Cubism-LICENSE.md','licenses\Cubism-NOTICE.md') {
    if (Test-Path -LiteralPath "$bin\$name") { throw "Unexpected character asset or renderer: $name" }
}
$art = Get-ChildItem -LiteralPath $bin -File -Recurse | Where-Object Name -Match '\.(moc3|model3\.json|webp|png|jpe?g)$|cubism'
if ($art) { throw "Unexpected image or renderer: $($art.Name)" }
'Appearance OK (gray placeholder, no bundled character art or Cubism)'
foreach ($zone in 'upper','lower_left','lower_right') {
    Assert-OriginalAssets "meapet\assets\interaction_voices\$zone" "interaction_voices\$zone" @('.wav')
}
foreach ($tone in 'normal','soft','clam') {
    foreach ($lang in 'zh','jp') {
        foreach ($extension in 'wav','txt') {
            $name = "$($lang)_$tone.$extension"
            if ((Get-FileHash -LiteralPath "$OriginalDir\GPT-Sovits\$tone\$name").Hash -ne
                (Get-FileHash -LiteralPath "$bin\models\references\$name").Hash) {
                throw "GPT-SoVITS reference mismatch: $name"
            }
        }
    }
}
'GPT-SoVITS references OK (6 WAV + transcript pairs)'
$files = Get-ChildItem -LiteralPath $bin -Recurse -File
$unexpected = $files | Where-Object Name -Match '(^python.*\.(dll|exe)$|^(node(\.exe|\.dll)?|harness\.local\.json|rabiroute.*)$|\.(py|pyc|pyd|pyw|pth|ckpt|mjs|cjs)$)'
if ($unexpected) { throw "Unexpected private binding, runtime or training files: $($unexpected.FullName)" }
"No bundled Node, RabiRoute, Python, private binding or training files. $($files.Count) files, $(($files | Measure-Object Length -Sum).Sum) bytes."
