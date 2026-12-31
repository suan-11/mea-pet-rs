# Runs only synthetic profiles on a disposable private Windows desktop.
param([ValidateSet('smoke','full','float','extended','strata','mcp','tasks','appearance','gl','gl-model','flow')][string]$Mode='full')
$ErrorActionPreference='Stop'
$node=(Get-Command node.exe).Source
$root=(Resolve-Path (Join-Path $PSScriptRoot '..')).Path
$lab=Join-Path (Split-Path -Parent $root) '.dev'
[void][IO.Directory]::CreateDirectory($lab)
$env:TEMP=$lab
$env:TMP=$lab
$outFile=Join-Path $lab ("native-lab-"+$Mode+'.log')
Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
using System.Text;
using System.ComponentModel;
public static class PrivateMeaDesktop {
  [StructLayout(LayoutKind.Sequential, CharSet=CharSet.Unicode)]
  struct SI {
    public int cb; public string reserved,desktop,title;
    public int x,y,xs,ys,xc,yc,fill,flags;
    public short show,res2; public IntPtr pRes2, input,output,error;
  }
  [StructLayout(LayoutKind.Sequential)] struct PI {public IntPtr proc,thread; public int pid,tid;}
  [StructLayout(LayoutKind.Sequential)] struct SA {public int size; public IntPtr descriptor; public int inherit;}
  [DllImport("user32.dll",CharSet=CharSet.Unicode,SetLastError=true)] static extern IntPtr CreateDesktop(string name,IntPtr device,IntPtr mode,uint flags,uint access,IntPtr sa);
  [DllImport("user32.dll")] static extern bool CloseDesktop(IntPtr h);
  [DllImport("kernel32.dll",CharSet=CharSet.Unicode,SetLastError=true)] static extern bool CreateProcess(string app,StringBuilder cmd,IntPtr pa,IntPtr ta,bool inherit,uint flags,IntPtr env,string dir,ref SI si,out PI pi);
  [DllImport("kernel32.dll",CharSet=CharSet.Unicode,SetLastError=true)] static extern IntPtr CreateFile(string file,uint access,uint share,ref SA sa,uint how,uint flags,IntPtr template);
  [DllImport("kernel32.dll")] static extern uint WaitForSingleObject(IntPtr h,uint timeout);
  [DllImport("kernel32.dll")] static extern bool GetExitCodeProcess(IntPtr h,out int status);
  [DllImport("kernel32.dll")] static extern bool CloseHandle(IntPtr h);
  public static int Test(string exe,string args,string cwd,string log){
    var name="MeaSuite"+Guid.NewGuid().ToString("N");
    var h=CreateDesktop(name,IntPtr.Zero,IntPtr.Zero,0,0x10000000,IntPtr.Zero);
    if(h==IntPtr.Zero) throw new Win32Exception();
    var sec=new SA{size=Marshal.SizeOf(typeof(SA)),inherit=1};
    var stdout=CreateFile(log,0x40000000,3,ref sec,2,128,IntPtr.Zero);
    var stdin=CreateFile("NUL",0x80000000,3,ref sec,3,128,IntPtr.Zero);
    var pi=new PI();
    try{
      var si=new SI{cb=Marshal.SizeOf(typeof(SI)),desktop=name,flags=0x101,show=0,input=stdin,output=stdout,error=stdout};
      if(!CreateProcess(exe,new StringBuilder("\""+exe+"\" "+args),IntPtr.Zero,IntPtr.Zero,true,0x08000000,IntPtr.Zero,cwd,ref si,out pi)) throw new Win32Exception();
      WaitForSingleObject(pi.proc,0xffffffff);
      int code; if(!GetExitCodeProcess(pi.proc,out code)) throw new Win32Exception();
      return code;
    }finally{
      if(pi.proc!=IntPtr.Zero){CloseHandle(pi.proc);CloseHandle(pi.thread);}
      CloseHandle(stdin);CloseHandle(stdout);CloseDesktop(h);
    }
  }
}
'@
$argv='scripts/test-native-panel.mjs target/release'
if ($Mode -in 'gl','gl-model') {
    if (!$env:MEAPET_CUBISM_SDK_DIR) {throw 'Set MEAPET_CUBISM_SDK_DIR for isolated WGL verification'}
    $dll=(Resolve-Path -LiteralPath (Join-Path $env:MEAPET_CUBISM_SDK_DIR 'Core/dll/windows/x86_64/Live2DCubismCore.dll')).Path
    $env:PATH=(Split-Path -Parent $dll)+';'+$env:PATH
    $build=& cargo test --offline --locked -p meapet-live2d-sys --features cubism --test cubism_offscreen_fbo --no-run --message-format json
    if ($LASTEXITCODE -ne 0) {throw 'Build failed for isolated WGL check'}
    $exe=@($build | ForEach-Object {ConvertFrom-Json -InputObject $_} | Where-Object {
        $_.reason -eq 'compiler-artifact' -and $_.target.name -eq 'cubism_offscreen_fbo' -and $_.executable
    } | ForEach-Object {$_.executable})
    if ($exe.Length -ne 1) {throw 'Could not identify WGL test'}
    $node=$exe[0]
    $argv='--exact offscreen_wgl_initializes_without_model --nocapture'
    $env:MEAPET_LIVE2D_MODEL_PATH=''
    if ($Mode -eq 'gl-model') {
        if (!$env:MEAPET_TEST_LIVE2D_MODEL) {throw 'An explicit licensed local model is required'}
        $env:MEAPET_LIVE2D_MODEL_PATH=$env:MEAPET_TEST_LIVE2D_MODEL
        $argv='--ignored --exact offscreen_fbo_renders_authorized_model --nocapture'
    }
}
if ($Mode -eq 'smoke') { $argv+=' --smoke' }
if ($Mode -eq 'float') { $argv='scripts/test-desktop-actions.mjs target/release --project-task=pet-input --trayless' }
if ($Mode -in 'extended','strata','mcp','tasks','appearance','flow') { $argv+=" --$Mode" }
$code = [PrivateMeaDesktop]::Test($node,$argv,$root,$outFile)
Get-Content -LiteralPath $outFile -Encoding UTF8 -Tail 14
if ($code -ne 0) {throw "Failed $Mode ($code)"}
