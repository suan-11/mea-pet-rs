# Only test-native-panel.mjs may bind this helper to a synthetic profile.
param([int]$DesktopPid=0,[int]$NodePid=0,[string]$DesktopName='',
    [ValidateSet('smoke','full','extended','strata','mcp','tasks','appearance','flow')][string]$Mode='full')
$ErrorActionPreference='Stop'
[Console]::InputEncoding=[Text.UTF8Encoding]::new($false)
[Console]::OutputEncoding=[Text.UTF8Encoding]::new($false)
$lab=(Resolve-Path -LiteralPath (Join-Path $PSScriptRoot '..\..\.dev')).Path
if ($env:TEMP -ne $lab -or $env:TMP -ne $lab) { throw 'Only the project lab is permitted' }
Add-Type -Path (Join-Path $PSScriptRoot 'test-pet-input.cs')
$desk=[PetInputProbe]::Desktop()
if ($desk -cnotmatch '^MeaSuite[0-9a-fA-F]{32}$' -or ($DesktopName -and $DesktopName -cne $desk)) {
    throw 'Private Windows desktop required'
}
if (!$DesktopPid -and !$DesktopName -and !$NodePid) {
    [Console]::WriteLine($desk)
    exit 0
}
$cwd=(Get-Location).Path
if (!$DesktopName -or $DesktopPid -le 0 -or $NodePid -le 0 -or (Split-Path -Parent $cwd) -ne $lab -or
    (Split-Path -Leaf $cwd) -cnotmatch '^mea-native-[A-Za-z0-9_-]{6}$') { throw 'Invalid isolated profile' }
$exe=Join-Path $cwd 'meapet-desktop.exe'
$panel=Join-Path $cwd 'meapet-native-panel.exe'
$photo=Join-Path $cwd 'synthetic.png'
foreach ($path in @($cwd,$exe,$panel,$photo,(Join-Path $cwd 'config.json'))) {
    if ((Get-Item -LiteralPath $path).Attributes -band [IO.FileAttributes]::ReparsePoint) {
        throw 'Refusing a redirected path'
    }
}
$pet=Get-Process -Id $DesktopPid -ErrorAction Stop
if ($pet.MainModule.FileName -ne $exe -or $pet.HasExited) { throw 'Unexpected test process' }
$keep=$pet.Handle
$files=@((Join-Path $PSScriptRoot 'test-native-panel.cs'))
if ($Mode -eq 'flow') {$files+=(Join-Path $PSScriptRoot 'test-native-flow.cs')}
Add-Type -Path $files -ReferencedAssemblies 'System.dll','System.Core.dll','System.Drawing.dll'
[PetInputProbe]::Dpi()
$probe=[NativePanelProbe]::new($pet,$NodePid,$panel)
$float=[PetInputProbe]::new($DesktopPid)
if ($Mode -ceq 'appearance') {
    . (Join-Path $PSScriptRoot 'test-native-appearance.ps1')
    exit 0
}
$buttons='^(nav\.(chat|growth|memory|tools|tasks|plugins|settings|doctor|theme|back)|chat\.(models|tasks)|route\.manage|send|attach|basic|model\.(pick\.fixture|up\.(fixture|spare)))$'
$extra=switch($Mode) {
    'flow' {'^(group_(models|tools|pet|audio|privacy|messages|checks)|advanced|models|providers|permissions|mcp|appearance|connectors|all|new|manage|skills|expand|add|reload|cancel|save|delete\.0|nav\.jump_latest|detach\.0|view\.detach\.0|chat\.preview\.close)$'}
    'mcp' {'^(mcp|mcp:(add|approve|cancel|(tools|refresh|on):[a-f0-9]{32}))$'}
    'tasks' {'^(tasks|skills|skill_file|skill_validate|decide_install|decide_once|skill_git-module-checklist|example|run|execute|discard|fold|connectors|inspect_claude-code|open_claude-code|template_claude-code|approve_claude-code|params_claude-code|permissions(_claude-code)?|switch_claude-code|chat)$'}
    'extended' {'^(model\.(save|providers|use\.fixture|cap\.(chat|vision|hearing|tools|video))|group_models|providers|add|new|save|cancel|auto|keep|locked|edit\.[0-9]{1,2}|reload|export)$'}
    'strata' {'^consolidate$'}
    default {'(?!)'}
}
[Console]::WriteLine('{"ready":true}')
while ($null -ne ($line=[Console]::ReadLine())) {
    $cmd=ConvertFrom-Json -InputObject $line
    if ([PetInputProbe]::Desktop() -cne $desk) {throw 'Lost private desktop'}
    if ($cmd.op -ceq 'stopped') {
        [Console]::WriteLine(($probe.Stopped() | ConvertTo-Json -Compress))
        break
    }
    if ($cmd.op -ceq 'orphan') {
        if (!$pet.HasExited -or $probe.PanelPid -ne [int]$cmd.value -or $probe.PanelPid -le 0 -or
            (Get-Location).Path -ne $cwd -or (Split-Path -Parent $cwd) -ne $lab -or
            (Split-Path -Leaf $cwd) -cnotmatch '^mea-native-[a-zA-Z0-9_-]{6}$' -or
            ((Get-Item -LiteralPath $cwd).Attributes -band [IO.FileAttributes]::ReparsePoint) -or
            ((Get-Item -LiteralPath $panel).Attributes -band [IO.FileAttributes]::ReparsePoint)) {throw 'Wrong test origin'}
        [Console]::WriteLine(($probe.CleanModal([int]$cmd.value) | ConvertTo-Json -Compress))
        break
    }
    if ($pet.HasExited) { throw 'Lost private test process' }
    $tree=$probe.Tree($cmd.op -in @('capture','tree'))
    $value=[string]$cmd.value
    $result=$true
    switch -CaseSensitive ($cmd.op) {
        'pet' { $result=$probe.PetVisible() }
        'double' { $probe.OpenPet() }
        'float' { $result=$float.State().ready }
        'hold-next' {
            if ($Mode -ne 'flow') { throw 'Only in the isolated chat test' }
            $float.Action('set','NEXT_WINDOW_441')
            $float.Action('enter','')
        }
        'held' {
            if ($Mode -ne 'flow') { throw 'Only in the isolated chat test' }
            $state=$float.State()
            $result=$state.ready -and $state.text -ceq 'NEXT_WINDOW_441' -and $float.WaitingForReply()
        }
        'hide-held' {
            if ($Mode -ne 'flow' -or !$float.WaitingForReply()) {throw 'Only the rejected draft'}
            $float.Action('escape','')
        }
        'handoff' {
            if ($Mode -ne 'smoke' -or $value -ne '/compact') { throw 'No floating input outside synthetic smoke test' }
            $float.Action('set',$value)
            $float.Action('enter','')
        }
        'waiting' { $result=$float.WaitingForPanel() }
        'panel' { $float.Action('panel','') }
        'state' { $result=$probe.State() }
        'preview-escape' {
            if ($Mode -ne 'flow') {throw 'Not in the private photo exercise'}
            $probe.CloseDraftPreview()
        }
        'exercise' {
            if ($Mode -ne 'flow') {throw 'Not in the native controls exercise'}
            $result=$probe.Exercise($value)
        }
        'position' {
            if ($Mode -ne 'flow') {throw 'Not in the scroll exercise'}
            $result=$probe.ReadPosition($value)
        }
        'size-loop' {
            if ($Mode -ne 'flow') {throw 'Not in the layout exercise'}
            $result=$probe.LoopSizes()
        }
        'prompt' {
            if ($Mode -ne 'flow' -or $value -cnotin 'light','dark') {throw 'Wrong test prompt'}
            $result=$probe.ModalShotAndCancel((Join-Path $cwd ('prompt-'+$value+'.png')))
        }
        'modal' { $result=$probe.Modal() }
        'tree' { $result=@{pid=$probe.PanelPid;children=$tree} }
        'click' {
            if ($value -cnotmatch $buttons -and $value -cnotmatch $extra) {
                throw 'Control outside the test allowlist'
            }
            $probe.Click($value)
        }
        'draft' { $probe.Type('composer',$value) }
        'category' { $probe.Select('model.kind',[int]$value) }
        'edit' {
            $key=[string]$cmd.key
            if (!(($Mode -eq 'mcp' -and $key -cmatch '^mcp:(name|url)$') -or
                ($Mode -eq 'tasks' -and $key -cmatch '^(input_git-module-checklist|skill_material)$') -or
                ($Mode -eq 'flow' -and $key -cmatch '^(name|content)$') -or
                ($Mode -eq 'extended' -and $key -cmatch '^(name|content|provider_name|provider_base)$'))) {
                throw 'Unexpected edit'
            }
            if ($key -in @('mcp:url','provider_base')) {
                if ($value -cnotmatch '^http://127\.0\.0\.1:([1-9][0-9]{3,4})(/mcp|/v1)?$' -or
                    [int]$Matches[1] -in @(11434,8085) -or [int]$Matches[1] -gt 65535) {throw 'Unexpected test service address'}
            }
            $probe.Type($key,$value)
        }
        'select' {
            $key=[string]$cmd.key
            if (!(($Mode -eq 'mcp' -and $key -ceq 'mcp:target') -or
                ($Mode -eq 'extended' -and $key -cmatch '^(model\.kind|provider_protocol|view)$'))) {throw 'Unexpected selector'}
            $probe.Select($key,[int]$value)
        }
        'export-synthetic' {
            $dest=Join-Path $cwd 'test-memory.md'
            if ($Mode -cne 'extended' -or $probe.PanelPid -le 0 -or
                (Test-Path -LiteralPath $dest)) {throw 'Expected a new synthetic export file'}
            $probe.SaveNotebook($dest)
        }
        'choose-skill' {
            $file=Join-Path $cwd 'synthetic-skill.json'
            if ($Mode -ne 'tasks' -or $probe.PanelPid -le 0 -or
                ((Get-Item -LiteralPath $file).Attributes -band [IO.FileAttributes]::ReparsePoint)) {throw 'Invalid synthetic skill'}
            $probe.BeginSelection()
            [PetInputProbe]::new($probe.PanelPid).SelectPhoto($file)
        }
        'narrow' { $probe.Resize($true) }
        'wide' { $probe.Resize($false) }
        'choose' {
            if ($probe.PanelPid -le 0 -or ((Get-Item -LiteralPath $photo).Attributes -band [IO.FileAttributes]::ReparsePoint)) {
                throw 'No synthetic image or panel'
            }
            $probe.BeginSelection()
            [PetInputProbe]::new($probe.PanelPid).SelectPhoto($photo)
        }
        'capture' {
            if ($value -cnotmatch '^[a-z0-9-]{1,55}$') { throw 'Invalid capture name' }
            $dest=Join-Path $cwd ($value+'.png')
            if (Test-Path -LiteralPath $dest) { throw 'Snapshot path already exists' }
            $result=$probe.Screenshot($dest)
        }
        default { throw 'Unsupported test action' }
    }
    [Console]::WriteLine(($result | ConvertTo-Json -Depth 6 -Compress))
}
