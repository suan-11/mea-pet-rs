# Real desktop TTS path followed by a second, file-based ASR pass. No playback.
# Run from a development shell with cargo and the cached native dependencies.
param(
    [string]$BinDir = "$PSScriptRoot\..\target\release",
    [switch]$LegacyDefaults,
    [string]$OutputDir = (Join-Path ([IO.Path]::GetTempPath()) ("mea-zh-"+[Guid]::NewGuid().ToString('N')))
)
$ErrorActionPreference = 'Stop'
$bin = (Resolve-Path -LiteralPath $BinDir).Path
$root = Split-Path -Parent $PSScriptRoot
if (Test-Path -LiteralPath $OutputDir) { throw "Choose a new output directory: $OutputDir" }
$out = (New-Item -ItemType Directory -Path $OutputDir).FullName
Write-Output "Mandarin results in $out"
$lines = @(
    @('neutral','你好呀，这是语音试听测试。'),
    @('neutral','现在已经很晚了，早点休息吧。'),
    @('neutral','早上好，今天想做点什么？'),
    @('neutral','你好，欢迎回来。'),
    @('neutral','快看，快看，窗外下雪了！'),
    @('neutral','我知道，我知道，你说过两次了。'),
    @('neutral','慢慢来，别着急。'),
    @('neutral','把音量调到50%，然后等10分钟。'),
    @('neutral','已经九点半啦。你还在写代码吗？先把文件保存好，站起来喝口水，伸个懒腰。忙完就早点休息，明天再继续吧。'),
    @('neutral','早安！'),
    @('neutral','晚安。'),
    @('neutral','嗯嗯。'),
    @('neutral','好好好。'),
    @('neutral','小心，小心，脚下有一块石头。'),
    @('shy','我才没有生气呢。'),
    @('shy','对不起，我刚才没有听清楚。'),
    @('angry','别碰我的耳朵！'),
    @('angry','我已经说过了，不许摸尾巴。')
)
$utf8 = [Text.UTF8Encoding]::new($false)
[IO.File]::WriteAllText("$out\sentences.json", (ConvertTo-Json -InputObject $lines -Depth 4), $utf8)
if ($LegacyDefaults) {
    $source = (Resolve-Path -LiteralPath "$root\..\mea-pet-public").Path
    $tts = (Get-Content -Raw -LiteralPath "$source\config.example.json" -Encoding utf8 | ConvertFrom-Json).tts
    # The fixture contains only the four fields relevant to this regression.
    $legacy = @{
        top_k = $tts.top_k
        top_p = $tts.top_p
        temperature = $tts.temperature
        reference_dir = (Resolve-Path -LiteralPath (Join-Path $source $tts.ref_dir)).Path
    }
    [IO.File]::WriteAllText("$out\legacy.json", ($legacy | ConvertTo-Json), $utf8)
    Write-Output "Original reference directory, k=$($tts.top_k), p=$($tts.top_p), temperature=$($tts.temperature)"
}
$oldBin, $oldOut, $oldOrt, $oldPath = $env:MEAPET_GSV_TEST_BIN,$env:MEAPET_GSV_TEST_OUT,$env:ORT_DYLIB_PATH,$env:Path
$oldEncoding = [Console]::OutputEncoding
try {
    $env:MEAPET_GSV_TEST_BIN = $bin
    $env:MEAPET_GSV_TEST_OUT = $out
    [Console]::OutputEncoding = $utf8
    cargo build --manifest-path "$root\Cargo.toml" --locked --offline -p meapet-voice --example transcribe_wav
    if ($LASTEXITCODE) { throw 'ASR sample reader build failed' }
    cargo test --manifest-path "$root\Cargo.toml" --locked --offline -p meapet-tts --lib gsv::tests::packaged_mandarin_readback -- --exact --nocapture
    $synthesisExit = $LASTEXITCODE
    # Still transcribe the other outputs when a single utterance is rejected.
    # Never silently drop its index or turn a failing run into a pass.
    $errors = @()
    $indices = @(for ($i = 0; $i -lt $lines.Count; ++$i) {
        if (Test-Path -LiteralPath "$out\$i.wav" -PathType Leaf) { $i }
        else { $errors += "$i $($lines[$i][1]) -> missing WAV" }
    })
    if (!$indices.Count) { throw "No Mandarin recordings in $out (cargo exit $synthesisExit)" }
    $wavs = @($indices | ForEach-Object { "$out\$_.wav" })
    $env:Path = "$bin\sherpa-onnx;$env:SystemRoot\system32;$env:SystemRoot"
    $env:ORT_DYLIB_PATH = "$bin\sherpa-onnx\onnxruntime.dll"
    $target = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { "$root\target" }
    $records = @(& "$target\debug\examples\transcribe_wav.exe" "$bin\sherpa-onnx\sherpa-onnx-c-api.dll" "$bin\models\gsv-zh" zh @wavs)
    if ($LASTEXITCODE -or $records.Count -ne $indices.Count) { throw 'Incomplete offline transcripts' }
    [IO.File]::WriteAllLines("$out\transcripts.jsonl", [string[]]$records, $utf8)

    function Get-SpokenText([string]$Text) {
        # Compare all syllables, including intended repetitions. Tolerate only
        # explicit number readings, homophones and the common final particle.
        $Text.Replace('50%','百分之五十').Replace('10','十').Replace('视听','试听').Replace('啦','了') -replace '[\p{P}\s]', ''
    }
    if ($synthesisExit) { $errors += "Mandarin synthesis failed (cargo exit $synthesisExit)" }
    $stats = @(Get-Content -LiteralPath "$out\worker.jsonl" -Encoding utf8 | ForEach-Object { $_ | ConvertFrom-Json })
    if ($stats.Count -ne $lines.Count) { $errors += "Missing worker receipts ($($stats.Count)/$($lines.Count))" }
    for ($i=0; $i -lt $stats.Count; ++$i) {
        $item = $stats[$i]
        $changed = $i -gt 0 -and $lines[$i][0] -ne $lines[$i-1][0]
        if ($item.index -ne $i -or !$item.complete -or !$item.can_switch -or $item.switched -ne $changed) {
            $errors += "$i expected a complete response in the same process, mood change=$changed"
        }
    }
    for ($j=0; $j -lt $records.Count; ++$j) {
        $i = $indices[$j]
        $row = $records[$j] | ConvertFrom-Json
        $expected = $lines[$i][1]
        $heard = $row.text
        if ($row.path -ne $wavs[$j] -or (Get-SpokenText $expected) -cne (Get-SpokenText $heard)) {
            $errors += "$i $expected -> $heard"
        }
        if ($row.tail_ms -ne 600 -or $null -eq $row.raw_text) {
            $errors += "$i missing comparison with unpadded audio"
        } elseif ($row.raw_text -cne $heard) {
            Write-Output "$i unpadded ASR for review -> $($row.raw_text)"
        }
        Write-Output "$i $($row.duration_ms) ms $expected -> $heard"
    }
    if ($errors.Count) { throw "Listen and review the following differences in $out$([Environment]::NewLine)$($errors -join [Environment]::NewLine)" }
    Write-Output "PASS $($records.Count) Mandarin recordings, full readback"
} finally {
    [Console]::OutputEncoding = $oldEncoding
    $env:MEAPET_GSV_TEST_BIN, $env:MEAPET_GSV_TEST_OUT, $env:ORT_DYLIB_PATH, $env:Path = $oldBin,$oldOut,$oldOrt,$oldPath
}
