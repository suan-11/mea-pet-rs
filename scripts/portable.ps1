# Assemble the local Windows build without copying any developer settings, databases or credentials.
param(
    [string]$OllamaModel,
    [string]$Destination = (Join-Path $PSScriptRoot '..\..\MeaPet-Native'),
    [ValidateSet('debug','release')][string]$Profile = 'debug'
)
$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$bin = Join-Path $root "target\$Profile"
if (Test-Path -LiteralPath $Destination) { throw 'Choose a new directory to preserve existing files.' }
$Destination = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($Destination).TrimEnd('\','/')
$programs = 'meapet-desktop.exe','meapet-panel.exe','meapet-addons.exe','meapet-skill-worker.exe','WebView2Loader.dll'
foreach ($exe in $programs) {
    if (!(Test-Path -LiteralPath "$bin\$exe" -PathType Leaf)) { throw "Missing $Profile build of $exe" }
}
$worker = "$root\..\.dev\gsv-rs\target\$Profile\meapet-gsv.exe"
if (!(Test-Path -LiteralPath $worker -PathType Leaf)) { throw "Missing $Profile build of GPT-SoVITS worker" }
& "$PSScriptRoot\verify-panel.ps1" -Path "$bin\meapet-panel.exe"
New-Item -ItemType Directory -Path $Destination | Out-Null
$dest = (Resolve-Path -LiteralPath $Destination).Path
foreach ($exe in $programs) {
    Copy-Item -LiteralPath "$bin\$exe" -Destination $dest
}
& "$PSScriptRoot\stage-native.ps1" -OutputDir $dest -Profile $Profile
foreach ($asset in @(
    'models\gpt-sovits\mea-weights.json',
    'models\mea-vits\model.onnx',
    'models\mea-vits\tokens.txt','models\mea-vits\lexicon.txt','sherpa-onnx\sherpa-onnx-c-api.dll',
    'gpt-sovits\meapet-gsv.exe','gpt-sovits\onnxruntime.dll','models\gpt-sovits\vits.onnx',
    'models\gsv-zh\model.int8.onnx','models\gsv-zh\tokens.txt','models\gsv-zh\zh_clear.wav','models\gsv-zh\zh_clear.txt',
    'models\gsv-zh\t2s_fs_decoder.onnx','models\gsv-zh\t2s_s_decoder.onnx',
    'models\gpt-sovits\g2p_ja\metadata.json','models\references\jp_normal.wav','models\references\zh_normal.wav',
    'models\mea-vits\lexicon-ipa.txt','models\mea-vits\cmudict.rep',
    'models\voice_asr\encoder-epoch-99-avg-1.int8.onnx','models\voice_vad\silero_vad.onnx','models\voice_kws\keywords.txt'
)) {
    if (!(Test-Path -LiteralPath "$dest\$asset" -PathType Leaf)) { throw "Missing native asset $asset" }
}
foreach ($zone in 'upper','lower_left','lower_right') {
    if (!(Get-ChildItem "$dest\interaction_voices\$zone" -Filter '*.wav')) { throw "No clips for $zone" }
}
Copy-Item -LiteralPath "$root\LICENSE" -Destination $dest
Copy-Item -LiteralPath "$root\..\mea-pet-public\LICENSE" -Destination "$dest\LICENSE-original"
Copy-Item -LiteralPath "$root\..\mea-pet-public\THIRD-PARTY-NOTICE.md" -Destination $dest
Copy-Item -LiteralPath "$root\docs\development.zh-CN.md" -Destination $dest
Copy-Item -LiteralPath "$root\docs\native-verification.zh-CN.md" -Destination $dest
foreach ($guide in 'gsv-zh.zh-CN.md','gsv-zh.json','mea-v2pro.json','mea-vits.json') {
    Copy-Item -LiteralPath "$root\docs\$guide" -Destination $dest
}
$config = '{"schema_version":2,"tts":{"enabled":true,"engine":"vits_onnx","voice_lang":"zh-CN"},"voice_input":{"enabled":false},"vision":{"enabled":false},"watcher":{"enabled":false}}' | ConvertFrom-Json
if ($OllamaModel) {
    $config | Add-Member -NotePropertyName llm -NotePropertyValue @{mode='direct';direct=@{protocol='ollama_chat';api_base='http://127.0.0.1:11434';model=$OllamaModel;timeout_seconds=120}}
}
[IO.File]::WriteAllText("$dest\config.json",($config | ConvertTo-Json -Depth 8),[Text.UTF8Encoding]::new($false))
Write-Output "$dest\meapet-desktop.exe"
