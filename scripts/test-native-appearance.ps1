# Dot-sourced only after test-native-panel.ps1 has verified parent, PID,
# temporary executable paths, lab, private desktop and retained process handle.
if ($Mode -cne 'appearance' -or !$pet -or !$probe -or !$float -or
    $desk -cnotmatch '^MeaSuite[0-9a-fA-F]{32}$' -or [PetInputProbe]::Desktop() -cne $desk -or
    $cwd -ne (Get-Location).Path -or (Split-Path -Parent $cwd) -ne $lab -or
    (Split-Path -Leaf $cwd) -cnotmatch '^mea-native-[A-Za-z0-9_-]{6}$' -or
    $pet.MainModule.FileName -ne (Join-Path $cwd 'meapet-desktop.exe')) {throw 'No private appearance fixture'}
Add-Type -Path (Join-Path $PSScriptRoot 'test-native-appearance.cs') -ReferencedAssemblies 'System.dll','System.Core.dll'
$appearance=[AppearanceMenuProbe]::new($pet)
$pending=0
$expectPanel=$false
[Console]::WriteLine('{"ready":true}')
while ($null -ne ($line=[Console]::ReadLine())) {
    $cmd=ConvertFrom-Json -InputObject $line
    if ([PetInputProbe]::Desktop() -cne $desk) {throw 'Lost test desktop'}
    if ($cmd.op -ceq 'stopped') {
        $stopped=if ($expectPanel) {$probe.Stopped()} else {$pet.WaitForExit(8500) -and !$probe.PanelPid}
        [Console]::WriteLine(($stopped | ConvertTo-Json -Compress))
        break
    }
    if ($pet.HasExited -or $pet.Id -ne $DesktopPid) {throw 'Private test pet exited'}
    $tree=$probe.Tree($false)
    if ($probe.PanelPid -and !$expectPanel) {throw 'Unexpected control panel while exercising the appearance menu'}
    $result=$true
    switch -CaseSensitive ($cmd.op) {
        'pet' { $result=$probe.PetVisible() }
        'appearance-state' { $result=$appearance.State() }
        'appearance-shape' { $result=$appearance.Shape() }
        'appearance-drag' { $appearance.Drag() }
        'appearance-double' {
            if ($appearance.FloatingVisible()) { throw 'Floating input was already visible before double-click' }
            $probe.OpenPet()
        }
        'appearance-float' { $result=$appearance.FloatingState() }
        'appearance-escape' { $float.Action('escape','') }
        'appearance-menu' {
            $command=[int]$cmd.value
            if ($expectPanel) {throw 'No more menu actions after panel launch'}
            $expectPanel=($command -eq 2001)
            if ($command -in @(2041,2043) -and !$env:MEAPET_TEST_LIVE2D_MODEL) { throw 'Missing explicit Live2D test model' }
            $result=$appearance.Choose($command)
            $pending=$command
        }
        'appearance-panel' {
            if (!$expectPanel) {throw 'Unexpected panel query'}
            $state=$probe.State()
            $result=$false
            if ($state.ready -and !$state.dialog) {
                # A real panel window must exist before inspecting DLLs. An
                # early Toolhelp snapshot may see an uninitialized loader.
                $tree=$probe.Tree($true)
                $keys=@($state.controls | ForEach-Object {$_.key})
                $result=($keys -ccontains 'composer' -and $keys -ccontains 'send' -and
                    $keys -ccontains 'nav.plugins' -and $keys -ccontains 'nav.tools')
            }
        }
        'appearance-pick' {
            if ($pending -eq 2040 -and $cmd.value -ceq 'png') { $candidate=Join-Path $cwd 'synthetic.png' }
            elseif ($pending -eq 2040 -and $cmd.value -ceq 'webp') {
                $candidate=Join-Path $cwd (([string][char]0x7acb)+([char]0x7ed8)+' fixture.webp')
            }
            elseif ($pending -eq 2040 -and $cmd.value -ceq 'broken') { $candidate=Join-Path $cwd 'broken-appearance.png' }
            elseif ($pending -eq 2041 -and $cmd.value -ceq 'model') {
                $candidate=$env:MEAPET_TEST_LIVE2D_MODEL
                if ($candidate -notmatch '^[A-Za-z]:\\[^:]+\.model3\.json$' -or $candidate.Length -gt 500) {
                    throw 'Expected explicitly provided local SDK model'
                }
            } else {throw 'Unexpected file request'}
            $pending=0
            try {
                $file=Get-Item -LiteralPath $candidate -ErrorAction Stop
                if ($file.PSIsContainer -or ($file.Attributes -band [IO.FileAttributes]::ReparsePoint) -or
                    $file.FullName -ne $candidate) {throw 'Unverified selection'}
            } catch {throw 'Selection must be a normal local test file'}
            $appearance.MarkPicker($cmd.value -ceq 'model')
            $float.SelectPhoto($candidate)
        }
        default { throw 'Unsupported appearance operation' }
    }
    [Console]::WriteLine(($result | ConvertTo-Json -Depth 5 -Compress))
}
