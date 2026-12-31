# Exercise the actual desktop process and its SQLite database across a restart.
param([string]$BinDir = "$PSScriptRoot\..\target\debug")
$ErrorActionPreference='Stop'
$bin=(Resolve-Path -LiteralPath $BinDir).Path
$run="growth-$([guid]::NewGuid().ToString('N'))"
$dir=(New-Item -ItemType Directory -Path (Join-Path ([IO.Path]::GetTempPath()) $run)).FullName
[IO.File]::WriteAllText("$dir\config.json",'{"schema_version":2,"voice_input":{"enabled":false},"tts":{"enabled":false}}')
$utf8=[Text.UTF8Encoding]::new($false)
function Invoke-PetTest([string]$Command, [hashtable]$Fields=@{}, [switch]$Reject) {
    $script:seq++
    $Fields.cmd=$Command
    $Fields.id=$script:seq
    $Fields.sent_unix_nanos=1
    $writer.WriteLine(($Fields | ConvertTo-Json -Compress -Depth 6))
    do {
        $read=$reader.ReadLineAsync()
        if (!$read.Wait(10000) -or !$read.Result) {throw "$Command IPC timeout or disconnect. See $dir"}
        $reply=$read.Result | ConvertFrom-Json
    } until ($reply.id -eq $script:seq)
    if ($reply.ok -ne (!$Reject)) {throw "$Command unexpected response $($reply.detail)"}
    return $reply.payload
}
$script:seq=700
foreach($stage in 1,2) {
    $ep="$run-$stage"
    $pipe=[IO.Pipes.NamedPipeClientStream]::new('.',"meapet-ipc-$ep",[IO.Pipes.PipeDirection]::InOut)
    $writer=$null
    $desktop=Start-Process -FilePath "$bin\meapet-desktop.exe" -WorkingDirectory $dir -WindowStyle Hidden -PassThru -RedirectStandardError "$dir\desktop-$stage.log" -ArgumentList @('--headless','--no-audio','--db','test.db','--config','config.json','--ipc-endpoint',$ep,'--exit-after-ms',70000)
    try {
        $pipe.Connect(30000)
        $reader=[IO.StreamReader]::new($pipe,$utf8)
        $writer=[IO.StreamWriter]::new($pipe,$utf8)
        $writer.AutoFlush=$true
        $state=Invoke-PetTest get_growth
        if (($state.PSObject.Properties.Name -join ',') -ne 'affection') { throw 'Unexpected growth fields' }
        if ($stage -eq 1) {
            if ($state.affection -ne 5) {throw 'Initial affection mismatch'}
            foreach ($action in 'feed','play','rest','bonus','') {
                Invoke-PetTest care_pet @{action=$action} -Reject | Out-Null
                if ((Invoke-PetTest get_growth).affection -ne 5) {throw "Retired action credited: $action"}
            }
            $record=Invoke-PetTest create_memory @{content='IPC growth fixture';importance=4;memory_type='fact'}
            $changed=Invoke-PetTest update_memory @{record_id=$record.id;pinned=$true}
            if (!$changed.updated) {throw 'Memory update failed'}
            $timer=[Diagnostics.Stopwatch]::StartNew()
            Invoke-PetTest trigger_pet_interaction @{zone='upper'} | Out-Null
            $pat=Invoke-PetTest get_growth
            if ($pat.affection -ne 6) {throw 'First pat failed'}
            $timeline=Invoke-PetTest get_timeline @{limit=5}
            $memories=Invoke-PetTest list_memories @{page=1;page_size=5}
            $diag=(Invoke-PetTest get_memory_overview @{scope='owner'}).diagnostics
            foreach($projection in @($timeline,$memories,$diag)) {
                if ($projection.affection -ne 6 -or $projection.PSObject.Properties['affection_tier']) {
                    throw 'Timeline, memories and diagnostics must share the same numeric score without a tier'
                }
            }
            'Only affection is visible, retired actions are denied, real pat and memory update OK'
        } else {
            if ($state.affection -ne 6) {throw 'Affection persistence failed'}
            $response=Invoke-PetTest trigger_pet_interaction @{zone='lower_right'}
            if ($timer.Elapsed.TotalSeconds -ge 30) {throw 'Restart was too slow to exercise the pat cooldown'}
            $pat=Invoke-PetTest get_growth
            if ($response.zone -ne 'lower_right' -or $pat.affection -ne 6) {
                throw "Pat cooldown after restart failed after $($timer.ElapsedMilliseconds) ms, affection=$($pat.affection)"
            }
            'Pat feedback and 30-second reward cooldown across restart OK'
            Invoke-PetTest care_pet @{action='feed'} -Reject | Out-Null
            if ((Invoke-PetTest get_growth).affection -ne 6) {throw 'Retired action credited on restart'}
            Invoke-PetTest delete_memory @{record_id=$record.id} | Out-Null
            Invoke-PetTest delete_memory @{record_id=$record.id} -Reject | Out-Null
            'Restart, persistent affection and record deletion OK'
        }
    } finally {
        if ($writer -and $pipe.IsConnected) {$writer.WriteLine('{"cmd":"shutdown","id":9001,"sent_unix_nanos":1}')}
        $pipe.Dispose()
        if (!$desktop.WaitForExit(12000)) { $desktop.Kill(); throw "Unclean exit. See $dir" }
        if ($desktop.ExitCode) {throw "Desktop failed. See $dir"}
    }
}
