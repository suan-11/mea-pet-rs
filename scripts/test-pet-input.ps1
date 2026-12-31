# This helper is only ever started by test-pet-input.mjs on a private desktop.
# Never use SendKeys, a foreground window, the system clipboard or screen capture.
param([int]$DesktopPid = 0, [string]$DesktopName = '')
$ErrorActionPreference = 'Stop'
[Console]::InputEncoding = [Text.UTF8Encoding]::new($false)
[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)
$lab = (Resolve-Path -LiteralPath (Join-Path $PSScriptRoot '..\..\.dev')).Path
if ($env:TEMP -ne $lab -or $env:TMP -ne $lab) { throw 'Only the dedicated .dev temporary directory is permitted' }
Add-Type -Path (Join-Path $PSScriptRoot 'test-pet-input.cs')
$desk = [PetInputProbe]::Desktop()
if ($desk -cnotmatch '^MeaSuite[0-9a-fA-F]{32}$' -or ($DesktopName -and $desk -cne $DesktopName)) {
    throw 'Refusing to operate outside the private desktop'
}
[PetInputProbe]::Dpi()
if (!$DesktopPid -and !$DesktopName) {
    [Console]::WriteLine((@{ desktop=$desk; work=[PetInputProbe]::PrimaryWork() } | ConvertTo-Json -Compress))
    exit 0
}
$cwd = (Get-Location).Path
if (!$DesktopName -or $DesktopPid -le 0 -or (Split-Path -Parent $cwd) -ne $lab -or
    (Split-Path -Leaf $cwd) -cnotmatch '^mea-actions-[a-zA-Z0-9_-]{6}$' -or
    ((Get-Item -LiteralPath $cwd).Attributes -band [IO.FileAttributes]::ReparsePoint)) {
    throw 'Not a disposable test profile'
}
$exe = Join-Path $cwd 'meapet-desktop.exe'
$petProcess = Get-Process -Id $DesktopPid -ErrorAction Stop
if ($petProcess.MainModule.FileName -ne $exe -or
    ((Get-Item -LiteralPath $exe).Attributes -band [IO.FileAttributes]::ReparsePoint)) {
    throw 'Invalid pet executable'
}
# Retain the process handle and stop accepting messages as soon as it exits.
$handle = $petProcess.Handle
$probe = [PetInputProbe]::new($DesktopPid)
[Console]::WriteLine('{"ready":true}')
while ($null -ne ($line = [Console]::ReadLine())) {
    if ($petProcess.HasExited -or [PetInputProbe]::Desktop() -cne $desk) { throw 'The private desktop or the test process is gone' }
    $cmd = ConvertFrom-Json -InputObject $line
    if ($cmd.op -eq 'state') {
        $result = $probe.State()
    } elseif ($cmd.op -eq 'choose-photo') {
        $photo = Join-Path $cwd 'pet-fixture.png'
        if ((Get-Item -LiteralPath $photo).Attributes -band [IO.FileAttributes]::ReparsePoint) { throw 'Unexpected image path' }
        $probe.SelectPhoto($photo)
        $result = $true
    } else {
        $probe.Action($cmd.op, [string]$cmd.value)
        $result = $true
    }
    [Console]::WriteLine(($result | ConvertTo-Json -Compress -Depth 4))
}
