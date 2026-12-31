# Win32 helper for test-desktop-actions.mjs. Only addresses the spawned pet
# process and the temporary panel copy. Never moves the pointer or sends keys.
param([Parameter(Mandatory)][int]$DesktopPid, [Parameter(Mandatory)][string]$PanelPath)
$ErrorActionPreference = 'Stop'
Add-Type -TypeDefinition @'
using System;
using System.Text;
using System.Runtime.InteropServices;
public static class MeaTestWindows {
    delegate bool EnumProc(IntPtr h, IntPtr p);
    [DllImport("user32.dll")] static extern bool EnumWindows(EnumProc callback, IntPtr param);
    [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr hwnd, out uint pid);
    [DllImport("user32.dll", CharSet=CharSet.Unicode)] static extern int GetWindowText(IntPtr hwnd, StringBuilder text, int cap);
    [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr hwnd);
    [DllImport("user32.dll")] static extern bool GetWindowRect(IntPtr hwnd, out Rect frame);
    [StructLayout(LayoutKind.Sequential)] struct Rect { public int x, y, right, bottom; }
    public static int[] Bounds(IntPtr hwnd) {
        Rect r;
        return GetWindowRect(hwnd, out r) ? new [] {r.x,r.y,r.right-r.x,r.bottom-r.y} : new int[0];
    }
    [DllImport("user32.dll")] public static extern bool PostMessage(IntPtr hwnd, uint msg, IntPtr w, IntPtr l);
    [DllImport("user32.dll", CharSet=CharSet.Unicode, SetLastError=true)]
    static extern IntPtr SendMessageTimeout(IntPtr h, uint msg, IntPtr w, IntPtr l, uint flags, uint ms, out IntPtr result);
    static IntPtr Pack(int x, int y) {
        return (IntPtr)((x & 0xffff) | (y << 16));
    }
    public static bool Opaque(IntPtr hwnd, bool doubleClick) {
        int[] r = Bounds(hwnd);
        if (r.Length == 0 || r[2] <= 0 || r[3] <= 0) return false;
        // WM_NCHITTEST uses screen coordinates, WM_LBUTTON* uses client coordinates.
        // Probe a coarse grid on the target window without reading any screen pixels.
        for (int i = 0; i < 81; i++) {
            int x = r[2] * (1 + 2 * ((i % 9 + 4) % 9)) / 18;
            int y = r[3] * (1 + 2 * ((i / 9 + 4) % 9)) / 18;
            IntPtr hit;
            if (SendMessageTimeout(hwnd, 0x84, IntPtr.Zero, Pack(r[0]+x,r[1]+y), 2, 1000, out hit) == IntPtr.Zero)
                throw new InvalidOperationException("Pet did not respond to hit test");
            if (hit.ToInt64() != 1) continue;
            if (doubleClick) {
                IntPtr pos = Pack(x,y);
                for (int n = 0; n < 2; n++) {
                    if (!PostMessage(hwnd,0x201,(IntPtr)1,pos) || !PostMessage(hwnd,0x202,IntPtr.Zero,pos))
                        throw new InvalidOperationException("Unable to deliver both clicks");
                }
            }
            return true;
        }
        return false;
    }
    public static IntPtr ControlDialog(int pid) {
        return Find(pid, "MeaPet \u00b7 Agent \u63a7\u5236\u4ee4\u724c", false);
    }
    public static IntPtr Find(int pid, string title, bool prefix) {
        IntPtr found = IntPtr.Zero;
        EnumWindows(delegate (IntPtr h, IntPtr p) {
            uint owner;
            GetWindowThreadProcessId(h, out owner);
            if (owner != pid) return true;
            var text = new StringBuilder(256);
            GetWindowText(h, text, 256);
            if (prefix ? text.ToString().StartsWith(title) : text.ToString() == title) {
                found = h;
                return false;
            }
            return true;
        }, IntPtr.Zero);
        return found;
    }
}
'@
function Send-DesktopTestMessage([IntPtr]$Window, [uint32]$Message, [int]$Value = 0) {
    if ($Window -eq [IntPtr]::Zero -or ![MeaTestWindows]::PostMessage($Window,$Message,[IntPtr]$Value,[IntPtr]::Zero)) {
        throw "Window did not accept test message $Message ($Value)"
    }
}
while ($null -ne ($op = [Console]::ReadLine())) {
    $pet = [MeaTestWindows]::Find($DesktopPid,'MeaPet',$false)
    $tray = [MeaTestWindows]::Find($DesktopPid,'MeaPet Tray',$false)
    $bubble = [MeaTestWindows]::Find($DesktopPid,'MeaPet Bubble',$false)
    $panel = [IntPtr]::Zero
    $panelName = [IO.Path]::GetFileNameWithoutExtension($PanelPath)
    if ($panelName -notin 'meapet-panel','meapet-native-panel') { throw 'Unexpected test panel binary' }
    $proc = @(Get-Process -Name $panelName -ErrorAction SilentlyContinue | Where-Object { $_.Path -eq $PanelPath })
    if ($proc.Count -eq 1) { $panel = [MeaTestWindows]::Find($proc[0].Id,'MeaPet ',$true) }
    if ($op -in 'control-dialog', 'control-no', 'control-yes', 'control-done') {
        # Only a dialog belonging to this temporary desktop process and with
        # the exact caption. This test never approves a clipboard operation.
        $dialog = [MeaTestWindows]::ControlDialog($DesktopPid)
        if ($op -eq 'control-dialog') {
            if (![MeaTestWindows]::IsWindowVisible($dialog)) { $dialog=[IntPtr]::Zero }
        } elseif ($op -eq 'control-done') {
            Send-DesktopTestMessage $dialog 0x10
        } else {
            $id = @{ 'control-no'=7; 'control-yes'=6 }[$op]
            Send-DesktopTestMessage $dialog 0x111 $id
        }
        [Console]::WriteLine([int64]$dialog)
        continue
    }
    if ($op -eq 'voice-pid') {
        $worker = Get-CimInstance Win32_Process -Filter "Name='meapet-gsv.exe' AND ParentProcessId=$DesktopPid" -Property ProcessId
        [Console]::WriteLine([int]$worker.ProcessId)
        continue
    }
    if ($op -eq 'hit-pet' -or $op -eq 'double-pet') {
        [Console]::WriteLine(([MeaTestWindows]::Opaque($pet,($op -eq 'double-pet')) | ConvertTo-Json -Compress))
        continue
    }
    switch ($op) {
        'state' {}
        'hide-pet' { Send-DesktopTestMessage $pet 0x10 }
        'toggle-pet' { Send-DesktopTestMessage $tray 0x111 1008 }
        'toggle-standby' { Send-DesktopTestMessage $tray 0x111 1002 }
        'show-panel' { Send-DesktopTestMessage $tray 0x111 1001 }
        'reply' { Send-DesktopTestMessage $bubble 0x201 }
        'exit' { Send-DesktopTestMessage $tray 0x111 1004 }
        'close-panel' { if ($panel -ne [IntPtr]::Zero) { Send-DesktopTestMessage $panel 0x10 } }
        default { throw 'Unknown test action' }
    }
    [Console]::WriteLine((@{
        pet = [MeaTestWindows]::IsWindowVisible($pet)
        bounds = [MeaTestWindows]::Bounds($pet)
        tray = $tray -ne [IntPtr]::Zero
        bubble = [MeaTestWindows]::IsWindowVisible($bubble)
        bubbleBounds = [MeaTestWindows]::Bounds($bubble)
        panel = [MeaTestWindows]::IsWindowVisible($panel)
        panels = $proc.Count
    } | ConvertTo-Json -Compress))
}
