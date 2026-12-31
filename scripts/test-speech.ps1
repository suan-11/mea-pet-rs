# Create local synthetic speech fixtures, never route audio to speakers or a microphone.
param([string]$BinDir = "$PSScriptRoot\..\target\debug", [switch]$PrepareOnly)
$ErrorActionPreference = 'Stop'
$env:MEAPET_TEST_NATIVE_BIN = (Resolve-Path -LiteralPath $BinDir).Path
$dir = (New-Item -ItemType Directory -Path (Join-Path ([IO.Path]::GetTempPath()) ("mea-voice-"+[guid]::NewGuid().ToString('N')))).FullName
$env:MEAPET_TEST_SPEECH = $dir
$synth = New-Object -ComObject SAPI.SpVoice
$voice = $synth.GetVoices() | Where-Object { $_.GetDescription() -match 'Huihui' } | Select-Object -First 1
if (!$voice) {throw 'This fixture set requires the offline Microsoft Huihui Desktop voice.'}
$synth.Voice = $voice
$index = 0
foreach ($line in '梅尔。','梅尔，早上好。','你好，梅尔。','梅尔，梅尔！','你好，欢迎回来。','今天的天气怎么样？','梅尔，请讲一个故事。') {
    $stream = New-Object -ComObject SAPI.SpFileStream
    $stream.Format.Type = 18
    $stream.Open("$dir\wake-$index.wav",3,$false)
    try {
        $synth.AudioOutputStream = $stream
        [void]$synth.Speak($line)
    } finally { $stream.Close() }
    ffmpeg -v error -i "$dir\wake-$index.wav" -ar 16000 -ac 1 -f s16le "$dir\wake-$index.raw"
    if ($LASTEXITCODE) { throw "Fixture $index conversion failed" }
    $index++
}
if (!$PrepareOnly) {
    cargo test --manifest-path "$PSScriptRoot\..\Cargo.toml" --offline --locked -p meapet-core --features vits-japanese --test native_speech -- --nocapture
    if ($LASTEXITCODE) { throw 'Speech test failed' }
}
