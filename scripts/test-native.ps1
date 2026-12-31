# Integration check on Windows using only Win32 named pipes and the staged executables.
param([ValidateSet('vits_onnx','gpt_sovits','sherpa_onnx')][string]$Engine='vits_onnx',
      [string]$ModelDir, [string]$Language='zh-CN', [switch]$Window, [switch]$Panel, [string]$OllamaModel,
      [string]$BinDir="$PSScriptRoot\..\target\debug", [ValidateRange(0.5,2.0)][double]$GsvSpeed=1.0, [switch]$LegacyDefaults)
$ErrorActionPreference='Stop'
$bin=(Resolve-Path -LiteralPath $BinDir).Path
$ep='native-'+[Guid]::NewGuid().ToString('N')
$dir=Join-Path ([IO.Path]::GetTempPath()) $ep
New-Item -ItemType Directory -Path $dir | Out-Null
$tts=@{
    enabled=$true
    engine=$Engine
    voice_lang=$Language
    translation=@{prefer_model_target_lang=$false;translate_when_unsupported=$false}
    gsv_timeout_seconds=180
    gsv_speed=$GsvSpeed
}
if ($ModelDir) {
    $key=@{gpt_sovits='gsv_root'; vits_onnx='vits_model_dir'; sherpa_onnx='onnx_model_dir'}[$Engine]
    $tts[$key]=(Resolve-Path -LiteralPath $ModelDir).Path
}
$config=@{schema_version=2;tts=$tts;click_feedback=@{cooldown_ms=0}}
if ($LegacyDefaults) {
    if ($Engine -ne 'gpt_sovits') { throw 'LegacyDefaults is for GPT-SoVITS only.' }
    $source=(Resolve-Path -LiteralPath "$PSScriptRoot\..\..\mea-pet-public").Path
    $sample=(Get-Content -LiteralPath "$source\config.example.json" -Raw -Encoding utf8 | ConvertFrom-Json).tts
    $config.schema_version=1
    $tts.top_k=$sample.top_k
    $tts.top_p=$sample.top_p
    $tts.temperature=$sample.temperature
    $tts.ref_dir='./GPT-Sovits'
    $tts.gsv_ref_lang=$sample.gsv_ref_lang
    $tts.speed=$GsvSpeed
    $tts.Remove('gsv_speed')
    foreach ($tone in 'normal','soft','clam') {
        New-Item -ItemType Directory -Path "$dir\GPT-Sovits\$tone" | Out-Null
        foreach ($lang in 'zh','jp') {
            foreach ($ext in 'wav','txt') {
                $file="$($lang)_$tone.$ext"
                Copy-Item -LiteralPath "$source\GPT-Sovits\$tone\$file" -Destination "$dir\GPT-Sovits\$tone"
            }
        }
    }
}
# Legacy preferences must never re-enable uninstalled artwork.
if ($Window) { $config.live2d=@{enabled=$true;scale=1.0} }
if ($OllamaModel) {
    $config.llm=@{mode='direct';direct=@{protocol='ollama_chat';api_base='http://127.0.0.1:11434';model=$OllamaModel;timeout_seconds=120}}
}
$utf8=[Text.UTF8Encoding]::new($false)
[IO.File]::WriteAllText("$dir\config.json",($config | ConvertTo-Json -Depth 10),$utf8)
$oldPath=$env:Path
$oldWebViewData=$env:WEBVIEW2_USER_DATA_FOLDER
$pipe=[IO.Pipes.NamedPipeClientStream]::new('.',"meapet-ipc-$ep",[IO.Pipes.PipeDirection]::InOut)
try {
    $env:Path="$env:SystemRoot\System32;$env:SystemRoot"
    $env:WEBVIEW2_USER_DATA_FOLDER="$dir\WebView"
    $flags=@('--no-audio','--config','config.json','--db','mea_memory.db','--ipc-endpoint',$ep,'--exit-after-ms','210000')
    if (!$Window) { $flags += '--headless' }
    $hostProcess=Start-Process -FilePath "$bin\meapet-desktop.exe" -WorkingDirectory $dir -WindowStyle Hidden -ArgumentList $flags -PassThru -RedirectStandardError "$dir\stderr.log"
    $pipe.Connect(60000)
    $writer=[IO.StreamWriter]::new($pipe,$utf8)
    $writer.AutoFlush=$true
    $reader=[IO.StreamReader]::new($pipe,$utf8)
    if ($LegacyDefaults) {
        $writer.WriteLine('{"cmd":"get_config","id":8,"sent_unix_nanos":1}')
        do {
            $line=$reader.ReadLine()
            if (!$line) { throw "IPC closed while reading migrated config. See $dir" }
            $response=$line | ConvertFrom-Json
        } until ($response.id -eq 8)
        $migrated=$response.payload.tts
        # These three fields are f32 in Rust. JSON through serde_json::Value
        # may carry the full f64 expansion of the same single-precision value.
        if (!$response.ok -or $migrated.gsv_ref_dir -cne './GPT-Sovits' -or
            $migrated.gsv_top_k -ne $tts.top_k -or
            [single]$migrated.gsv_top_p -ne [single]$tts.top_p -or
            [single]$migrated.gsv_temperature -ne [single]$tts.temperature -or
            [single]$migrated.gsv_speed -ne [single]$GsvSpeed -or
            $migrated.sentence_streaming -ne $true) {
            $fields=$migrated | Select-Object gsv_ref_dir,gsv_top_k,gsv_top_p,gsv_temperature,gsv_speed,sentence_streaming
            throw "Unexpected migrated settings: $($fields | ConvertTo-Json -Compress). See $dir"
        }
        'Legacy reference directory and sampling parameters OK'
    }
    if ($Panel) {
        $panelProcess=Start-Process -FilePath "$bin\meapet-panel.exe" -WorkingDirectory $dir -WindowStyle Hidden -PassThru `
            -ArgumentList @('--ipc-endpoint',$ep,'--exit-after-ms',5000) -RedirectStandardError "$dir\panel.log"
        if (!$panelProcess.WaitForExit(30000)) {
            $panelProcess.Kill()
            throw "Panel did not close. See $dir\panel.log"
        }
        if ($panelProcess.ExitCode -ne 0 -or !(Select-String -LiteralPath "$dir\panel.log" -SimpleMatch 'GUI started')) {
            throw "Panel startup failed (exit $($panelProcess.ExitCode)). See $dir\panel.log"
        }
        "Panel GUI OK"
    }
     if ($Window) {
        $id=14
        foreach ($name in 'curious','happy','neutral') {
            $expressionClock=[Diagnostics.Stopwatch]::StartNew()
            ++$id
            $writer.WriteLine((@{cmd='set_expression'; id=$id; sent_unix_nanos=1; name=$name} | ConvertTo-Json -Compress))
            do {
                $line=$reader.ReadLine()
                if (!$line) { throw "IPC closed. See $dir\stderr.log" }
                $response=$line | ConvertFrom-Json
            } until ($response.id -eq $id)
            "$($response.detail) in $($expressionClock.ElapsedMilliseconds) ms"
            if (!$response.ok -or $response.state.render_mode -ne 'sprite' -or $response.detail -notlike "recorded expression *") {
                throw "Placeholder failed. See $dir"
            }
        }
        Start-Sleep -Seconds 5
    }
        $id=20
    foreach ($zone in 'upper','lower_left','lower_right') {
        ++$id
        $writer.WriteLine((@{cmd='trigger_pet_interaction'; id=$id; sent_unix_nanos=1; zone=$zone} | ConvertTo-Json -Compress))
        do {
            $line=$reader.ReadLine()
            if (!$line) { throw "IPC closed. See $dir\stderr.log" }
            $response=$line | ConvertFrom-Json
        } until ($response.id -eq $id)
        if (!$response.ok -or !$response.payload.has_audio) { throw "Missing interaction audio in $zone. See $dir" }
        "$zone WAV OK"
    }
    $writer.WriteLine('{"cmd":"test_connectivity","id":1,"sent_unix_nanos":1,"target":"tts_audition"}')
    do {
        $line=$reader.ReadLine()
        if (!$line) { throw "IPC closed. See $dir\stderr.log" }
        $response=$line | ConvertFrom-Json
    } until ($response.id -eq 1)
    $response | ConvertTo-Json -Depth 5
    if (!$response.ok -or !$response.payload.ok) {throw "Synthesis failed. See $dir"}
    if ($response.payload.duration_ms -le 0 -or $response.payload.played -ne $false -or
        $response.payload.message -notlike "TTS ($Engine)*") {
        throw "Expected nonempty $Engine preview with playback disabled. See $dir"
    }
    if ($OllamaModel) {
        $writer.WriteLine('{"cmd":"submit_chat","id":41,"sent_unix_nanos":1,"text":"\u4f60\u597d\uff0c\u8bf7\u7528\u4e00\u53e5\u4e2d\u6587\u6253\u62db\u547c\u3002"}')
        $bubble=$false
        do {
            $line=$reader.ReadLine()
            if (!$line) { throw "Chat IPC closed. See $dir\stderr.log" }
            $response=$line | ConvertFrom-Json
            if ($response.id -eq 41 -and !$response.ok) {throw $response.detail}
            if ($response.event_kind -eq 'turn_failed') { throw $response.payload.safe_message }
            if ($response.event_kind -eq 'bubble_finalize' -and $response.payload.turn_id -like 'turn-*') {
                $response.payload | ConvertTo-Json -Compress -Depth 5
                if ($Engine -eq 'vits_onnx' -and !$response.payload.has_audio) { throw "Missing synthesized chat audio" }
                $bubble=$true
            }
        } until ($response.event_kind -eq 'turn_finished')
        if (!$bubble) {throw 'No final bubble'}
        "Chat OK ($OllamaModel)"
        $writer.WriteLine('{"cmd":"get_growth","id":42,"sent_unix_nanos":1}')
        do {
            $line=$reader.ReadLine()
            if (!$line) {throw "Growth IPC closed. See $dir\stderr.log"}
            $response=$line | ConvertFrom-Json
        } until ($response.id -eq 42)
        $growth=$response.payload
        if (!$response.ok -or ($growth.PSObject.Properties.Name -join ',') -ne 'affection' -or $growth.affection -ne 7) {
            throw "Expected one direct chat and one credited pat from three zones. See $dir"
        }
        'Owner chat and three-zone interaction rewards OK'
    }
} finally {
    $env:Path=$oldPath
    $env:WEBVIEW2_USER_DATA_FOLDER=$oldWebViewData
    if ($pipe.IsConnected -and $writer) {
        $writer.WriteLine('{"cmd":"shutdown","id":2,"sent_unix_nanos":1}')
    }
    $pipe.Dispose()
    if ($hostProcess -and !$hostProcess.WaitForExit(12000)) {
        $hostProcess.Kill()
        throw "Desktop did not exit cleanly. See $dir\stderr.log"
    }
    if ($hostProcess -and $hostProcess.ExitCode -ne 0) { throw "Desktop exit $($hostProcess.ExitCode). See $dir\stderr.log" }
}
