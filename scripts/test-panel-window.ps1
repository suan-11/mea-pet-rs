# Exercise Tauri window persistence in an isolated portable directory on Windows.
param([string]$BinDir = "$PSScriptRoot\..\target\debug")
$ErrorActionPreference = 'Stop'
$dir = (New-Item -ItemType Directory -Path (Join-Path ([IO.Path]::GetTempPath()) ("mea-window-" + [guid]::NewGuid().ToString('N')))).FullName
foreach ($file in 'meapet-panel.exe','WebView2Loader.dll') {
    Copy-Item -LiteralPath "$BinDir\$file" -Destination $dir
}
$statePath = "$dir\wizard_window_state.json"
if (!('MeaPanelTest' -as [type])) {
    Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
public static class MeaPanelTest {
    [StructLayout(LayoutKind.Sequential)]
    public struct Rect { public int left, top, right, bottom; }
    [DllImport("user32.dll")] public static extern IntPtr SetThreadDpiAwarenessContext(IntPtr context);
    [DllImport("user32.dll")] public static extern bool GetClientRect(IntPtr hwnd, out Rect rect);
    [DllImport("user32.dll")] public static extern bool SetWindowPos(IntPtr hwnd, IntPtr after, int x, int y, int width, int height, uint flags);
}
'@
}
function Invoke-PanelWindowCheck([switch]$Resize, [switch]$Diagnostic) {
    $flags = @('--ipc-endpoint', "window-test-$PID")
    if ($Diagnostic) { $flags += '--exit-after-ms', '30000' }
    $log = "$dir\$([guid]::NewGuid()).log"
    $p = Start-Process -FilePath "$dir\meapet-panel.exe" -WorkingDirectory $dir -WindowStyle Hidden -ArgumentList $flags -PassThru -RedirectStandardError $log
    try {
        $deadline = [DateTime]::UtcNow.AddSeconds(25)
        do {
            Start-Sleep -Milliseconds 200
            $p.Refresh()
            if ($p.HasExited -or [DateTime]::UtcNow -gt $deadline) { throw "Panel unavailable. See $log" }
        } until ($p.MainWindowHandle -ne 0 -and (Select-String -LiteralPath $log -SimpleMatch 'GUI started'))
        $hwnd = $p.MainWindowHandle
        if ($Resize) {
            # Resize only this test process, without moving, raising or activating its window.
            if (![MeaPanelTest]::SetWindowPos($hwnd, [IntPtr]::Zero, 0, 0, 825, 770, 0x16)) { throw 'Resize failed' }
        }
        Start-Sleep -Milliseconds 850
        $rect = [MeaPanelTest+Rect]::new()
        if (![MeaPanelTest]::GetClientRect($hwnd, [ref]$rect)) { throw 'Cannot measure panel' }
        if (!$p.CloseMainWindow()) { throw "Cannot close test panel. See $log" }
        if (!$p.WaitForExit(12000)) { throw "Timed out closing panel. See $log" }
        if ($p.ExitCode) { throw "Panel exited with $($p.ExitCode). See $log" }
        if (!$Diagnostic) {
            $saved = Get-Content -LiteralPath $statePath -Raw | ConvertFrom-Json
            if ($saved.width -ne $rect.right -or $saved.height -ne $rect.bottom) {
                throw "Saved $($saved.width)x$($saved.height), actual client $($rect.right)x$($rect.bottom)"
            }
        }
        return "$($rect.right)x$($rect.bottom)"
    } finally {
        if (!$p.HasExited) { $p.Kill(); $p.WaitForExit() }
        $p.Dispose()
    }
}
$oldProfile = $env:WEBVIEW2_USER_DATA_FOLDER
$oldDpi = [MeaPanelTest]::SetThreadDpiAwarenessContext([IntPtr](-4))
try {
    $env:WEBVIEW2_USER_DATA_FOLDER = "$dir\profile"
    $first = Invoke-PanelWindowCheck
    $resized = Invoke-PanelWindowCheck -Resize
    $again = Invoke-PanelWindowCheck
    if ($again -ne $resized) { throw "Panel size drifted from $resized to $again" }
    $before = (Get-FileHash $statePath).Hash
    $diagnostic = Invoke-PanelWindowCheck -Diagnostic
    if ($diagnostic -ne $first -or (Get-FileHash $statePath).Hash -ne $before) { throw 'Diagnostic used saved geometry' }
    "Panel state OK. Initial $first, resized $resized, restored $again, diagnostic $diagnostic."
} finally {
    [void][MeaPanelTest]::SetThreadDpiAwarenessContext($oldDpi)
    $env:WEBVIEW2_USER_DATA_FOLDER = $oldProfile
}
