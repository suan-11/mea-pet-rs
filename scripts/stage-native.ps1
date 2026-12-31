# Copy already converted local assets into the portable runtime. No model downloads on launch.
param(
    [string]$OutputDir,
    [ValidateSet('debug','release')][string]$Profile = 'debug'
)
$ErrorActionPreference = 'Stop'
if (!$OutputDir) { $OutputDir = Join-Path $PSScriptRoot "..\target\$Profile" }
$workspace = Split-Path -Parent (Split-Path -Parent $PSScriptRoot)
$cache = Join-Path $workspace '.dev'
& "$PSScriptRoot\stage-cli.ps1" -OutputDir $OutputDir
& "$PSScriptRoot\stage-examples.ps1" -OutputDir $OutputDir
$legacy = Join-Path $workspace 'mea-pet-public'
function Copy-LocalAsset([string]$Source, [string]$Relative) {
    if (!(Test-Path -LiteralPath $Source -PathType Leaf)) { return }
    $dest = Join-Path $OutputDir $Relative
    if (Test-Path -LiteralPath $dest) {
        $existing = Get-Item -LiteralPath $dest
        $inputFile = Get-Item -LiteralPath $Source
        if ($existing.Length -eq $inputFile.Length -and $existing.LastWriteTimeUtc -ge $inputFile.LastWriteTimeUtc) { return }
    }
    New-Item -ItemType Directory -Path (Split-Path -Parent $dest) -Force | Out-Null
    Copy-Item -LiteralPath $Source -Destination $dest
}
$sherpa = Join-Path $cache 'sherpa-onnx-v2.0.1-win-x64-shared-MD-Release\lib'
# No character art, external renderer or SDK is included in a standard build.
foreach ($file in 'onnxruntime.dll','onnxruntime_providers_shared.dll','sherpa-onnx-c-api.dll') {
    Copy-LocalAsset "$sherpa\$file" "sherpa-onnx\$file"
}
foreach ($file in 'model.onnx','tokens.txt','lexicon.txt','speakers.txt') {
    Copy-LocalAsset "$cache\mea-onnx\$file" "models\mea-vits\$file"
}
# Sherpa's Chinese VITS adapter takes a lexicon, even when the model also
# knows Japanese and English phones. Give each non-blank symbol a private
# codepoint in a separate lexicon. Preserve the original files byte for byte.
$mea = Join-Path $OutputDir 'models\mea-vits'
if ((Test-Path "$mea\tokens.txt") -and (Test-Path "$mea\lexicon.txt")) {
    $utf8 = [Text.UTF8Encoding]::new($false)
    $rows = foreach ($line in [IO.File]::ReadAllLines("$mea\tokens.txt")) {
        if ($line -match '^(\S) ([0-9]+)$') {
            $symbol = $Matches[1]
            $id = [int]$Matches[2]
            if ($id -ge 1 -and $id -le 66) { "$([char](0xe000 + $id)) $symbol" }
        }
    }
    if ($rows.Count -ne 66) { throw 'Unexpected Mea VITS token alphabet' }
    $lexicon = [IO.File]::ReadAllText("$mea\lexicon.txt").TrimEnd()
    [IO.File]::WriteAllText("$mea\lexicon-ipa.txt", $lexicon + [char]10 + ($rows -join [char]10) + [char]10, $utf8)
    Copy-LocalAsset "$cache\gsv-upstream\GPT_SoVITS\text\cmudict.rep" 'models\mea-vits\cmudict.rep'
}
if (Test-Path "$cache\naist-jdic") {
    Get-ChildItem "$cache\naist-jdic" -File | ForEach-Object {
        Copy-LocalAsset $_.FullName "models\gpt-sovits\g2p_ja\$($_.Name)"
    }
}
foreach ($zone in 'upper','lower_left','lower_right') {
    $clips = "$legacy\meapet\assets\interaction_voices\$zone"
    if (Test-Path -LiteralPath $clips) {
        Get-ChildItem $clips -File -Filter '*.wav' | ForEach-Object {
            Copy-LocalAsset $_.FullName "interaction_voices\$zone\$($_.Name)"
        }
    }
}
Copy-LocalAsset "$cache\silero_vad.onnx" 'models\voice_vad\silero_vad.onnx'
$kws = "$cache\sherpa-onnx-kws-zipformer-wenetspeech-3.3M-2024-01-01-mobile"
if (Test-Path "$kws\tokens.txt") {
    Get-ChildItem $kws -File | Where-Object Name -Match '^(tokens\.txt|decoder-.*\.onnx|(encoder|joiner)-.*\.int8\.onnx)$' | ForEach-Object {
        Copy-LocalAsset $_.FullName "models\voice_kws\$($_.Name)"
    }
    $keywords = Join-Path $OutputDir 'models\voice_kws\keywords.txt'
    if (!(Test-Path $keywords)) {
        [IO.File]::WriteAllText($keywords, "m $([char]0xe9)i $([char]0x11b)r @$([char]0x6885)$([char]0x5c14)`n", [Text.UTF8Encoding]::new($false))
    }
}
if (Test-Path "$cache\zipformer-zh-en\tokens.txt") {
    Get-ChildItem "$cache\zipformer-zh-en" -File | Where-Object { $_.Length -gt 0 -and $_.Name -match '^(tokens\.txt|(encoder|decoder|joiner)-.*\.int8\.onnx)$' } | ForEach-Object {
        Copy-LocalAsset $_.FullName "models\voice_asr\$($_.Name)"
    }
}
$worker = "$cache\gsv-rs\target\$Profile\meapet-gsv.exe"
if (Test-Path -LiteralPath $worker) {
    Copy-LocalAsset $worker 'gpt-sovits\meapet-gsv.exe'
    Copy-LocalAsset "$cache\gsv-rs\LICENSE" 'gpt-sovits\LICENSE'
    Copy-LocalAsset "$sherpa\onnxruntime.dll" 'gpt-sovits\onnxruntime.dll'
    foreach ($dll in 'libstdc++-6.dll','libgcc_s_seh-1.dll','libwinpthread-1.dll') {
        Copy-LocalAsset "$cache\mingw64\bin\$dll" "gpt-sovits\$dll"
    }
    foreach ($locale in 'zh','jp') {
        foreach ($tone in 'normal','soft','clam') {
            foreach ($ext in 'wav','txt') {
                Copy-LocalAsset "$legacy\GPT-Sovits\$tone\$($locale)_$tone.$ext" "models\references\$($locale)_$tone.$ext"
            }
        }
    }
    $frontend = "$cache\V2Pro-mobile"
    $checks = Get-Content -Raw -LiteralPath "$PSScriptRoot\..\docs\gsv-zh.json" | ConvertFrom-Json
    foreach ($entry in $checks.PSObject.Properties) {
        $file = $entry.Name
        $source = "$cache\gsv-zh\$file"
        if (!(Test-Path -LiteralPath $source -PathType Leaf) -or
            (Get-FileHash -LiteralPath $source).Hash -ne $entry.Value) {
            throw "Missing or invalid Mandarin GPT-SoVITS asset: $file"
        }
        Copy-LocalAsset $source "models\gsv-zh\$file"
        if ((Get-FileHash -LiteralPath "$OutputDir\models\gsv-zh\$file").Hash -ne $entry.Value) {
            throw "Staged Mandarin asset mismatch: $file"
        }
    }
    $graphs = "$cache\onnx\mea-v2pro"
    if (Test-Path "$graphs\mea-weights.json") {
        $manifest = Get-Content -Raw "$graphs\mea-weights.json" | ConvertFrom-Json
        foreach ($file in 't2s_encoder.onnx','t2s_fs_decoder.onnx','t2s_s_decoder.onnx','vits.onnx') {
            if ((Get-FileHash "$graphs\$file" -Algorithm SHA256).Hash -ne $manifest.graphs.$file) {
                throw "Mea SoVITS graph checksum mismatch: $file"
            }
        }
        foreach ($file in 'bert.onnx','g2pW.onnx','ssl.onnx','sv.onnx','g2p_en\encoder_model.onnx','g2p_en\decoder_model.onnx') {
            Copy-LocalAsset "$frontend\$file" "models\gpt-sovits\$file"
        }
        foreach ($file in 't2s_encoder.onnx','t2s_fs_decoder.onnx','t2s_s_decoder.onnx','vits.onnx','mea-weights.json') {
            Copy-LocalAsset "$graphs\$file" "models\gpt-sovits\$file"
            if ($file -like '*.onnx' -and (Get-FileHash "$OutputDir\models\gpt-sovits\$file").Hash -ne $manifest.graphs.$file) {
                throw "Staged graph checksum mismatch: $file"
            }
        }
    }
}
