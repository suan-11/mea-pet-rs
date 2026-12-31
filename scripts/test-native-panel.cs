// Windows PowerShell 5.1 Add-Type. Called only by test-native-panel.ps1.
// No global input, screen DC, clipboard, focus changes or user-supplied HWNDs.
using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.Drawing;
using System.Drawing.Imaging;
using System.IO;
using System.Runtime.InteropServices;
using System.Text;
using System.Text.RegularExpressions;

public sealed partial class NativePanelProbe {
    const string Root = "MeaPetNativePanel";
    const string KeyPrefix = "MeaPet.Key.";
    readonly Process desktop;
    readonly string panelPath;
    Process panel;
    IntPtr submittedPicker;
    [StructLayout(LayoutKind.Sequential, CharSet=CharSet.Unicode)] struct Entry {
        public uint size, uses, id;
        public UIntPtr heap;
        public uint moduleId, threads, parent;
        public int priority;
        public uint flags;
        [MarshalAs(UnmanagedType.ByValTStr,SizeConst=260)] public string exe;
    }
    [StructLayout(LayoutKind.Sequential)] struct Rect { public int x, y, right, bottom; }
    delegate bool Find(IntPtr hwnd,IntPtr param);
    delegate int Attr(IntPtr hwnd,IntPtr name,IntPtr val,IntPtr param);
    [DllImport("kernel32.dll")] static extern IntPtr CreateToolhelp32Snapshot(uint flags,uint pid);
    [DllImport("kernel32.dll",CharSet=CharSet.Unicode)] static extern bool Process32First(IntPtr sn,ref Entry item);
    [DllImport("kernel32.dll",CharSet=CharSet.Unicode)] static extern bool Process32Next(IntPtr sn,ref Entry item);
    [DllImport("kernel32.dll")] static extern bool CloseHandle(IntPtr handle);
    [DllImport("kernel32.dll",CharSet=CharSet.Unicode)] static extern bool QueryFullProcessImageName(IntPtr p,uint flags,StringBuilder file,ref int size);
    [DllImport("user32.dll")] static extern bool EnumWindows(Find find,IntPtr p);
    [DllImport("user32.dll")] static extern bool EnumChildWindows(IntPtr h,Find find,IntPtr p);
    [DllImport("user32.dll",CharSet=CharSet.Unicode)] static extern int EnumPropsEx(IntPtr h,Attr callback,IntPtr p);
    [DllImport("user32.dll",CharSet=CharSet.Unicode)] static extern IntPtr GetProp(IntPtr h,string key);
    [DllImport("user32.dll",CharSet=CharSet.Unicode)] static extern int GetClassName(IntPtr h,StringBuilder s,int length);
    [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr h,out uint id);
    [DllImport("user32.dll")] static extern bool GetWindowRect(IntPtr h,out Rect bounds);
    [DllImport("user32.dll")] static extern bool GetClientRect(IntPtr h,out Rect bounds);
    [DllImport("user32.dll")] static extern uint GetDpiForWindow(IntPtr h);
    [DllImport("user32.dll")] static extern bool IsWindowVisible(IntPtr h);
    [DllImport("user32.dll")] static extern bool IsWindowEnabled(IntPtr h);
    [DllImport("user32.dll")] static extern int GetDlgCtrlID(IntPtr h);
    [DllImport("user32.dll")] static extern IntPtr GetParent(IntPtr h);
    [DllImport("user32.dll")] static extern IntPtr GetDlgItem(IntPtr h,int id);
    [DllImport("user32.dll",CharSet=CharSet.Unicode)] static extern int GetWindowText(IntPtr h,StringBuilder text,int size);
    [DllImport("user32.dll")] static extern int GetWindowLong(IntPtr h,int index);
    [DllImport("user32.dll")] static extern bool SetWindowPos(IntPtr h,IntPtr next,int x,int y,int w,int height,uint flags);
    [DllImport("user32.dll")] static extern bool PrintWindow(IntPtr h,IntPtr dc,uint flags);
    [DllImport("user32.dll",CharSet=CharSet.Unicode)] static extern bool PostMessage(IntPtr h,uint msg,IntPtr w,IntPtr l);
    [DllImport("user32.dll",EntryPoint="SendMessageTimeoutW",CharSet=CharSet.Unicode,ExactSpelling=true)]
    static extern IntPtr ReadText(IntPtr h,uint msg,IntPtr w,[Out] StringBuilder value,uint flags,uint timeout,out IntPtr result);
    [DllImport("user32.dll",EntryPoint="SendMessageTimeoutW",CharSet=CharSet.Unicode,ExactSpelling=true)]
    static extern IntPtr WriteText(IntPtr h,uint msg,IntPtr w,string value,uint flags,uint timeout,out IntPtr result);
    [DllImport("user32.dll",EntryPoint="SendMessageTimeoutW",ExactSpelling=true)]
    static extern IntPtr Send(IntPtr h,uint msg,IntPtr w,IntPtr l,uint flags,uint timeout,out IntPtr result);

    static void Check(bool ok,string error) { if (!ok) throw new InvalidOperationException(error); }

    // Toolhelp returns PID ancestry without looking up window titles, arguments
    // or profiles. Retain only descendants of the temporary desktop executable.
    static List<Entry> Processes() {
        IntPtr sn=CreateToolhelp32Snapshot(2,0);
        Check(sn.ToInt64()!=-1,"Cannot check test process ancestry");
        try {
            var list=new List<Entry>();
            var item=new Entry(); item.size=(uint)Marshal.SizeOf(typeof(Entry));
            Check(Process32First(sn,ref item),"No process snapshot");
            do { list.Add(item); } while(Process32Next(sn,ref item));
            return list;
        } finally { CloseHandle(sn); }
    }
    public NativePanelProbe(Process pet,int parent,string expectedPanel) {
        desktop=pet;
        panelPath=expectedPanel;
        Check(!pet.HasExited && Processes().Exists(x=>x.id==pet.Id && x.parent==parent),"Wrong test launcher");
    }
    static bool Browser(string name) {
        return Regex.IsMatch(name,@"WebView|msedge|libcef|chrome|chromium|electron",RegexOptions.IgnoreCase);
    }
    public int PanelPid { get { return panel==null?0:panel.Id; } }
    bool HasExpectedImage(Process p) {
        // Toolhelp can list a new process before the .NET Framework
        // Process.MainModule getter can enumerate its modules. Check the image
        // on the retained handle, independent of that loader state.
        int length=32768;
        var path=new StringBuilder(length);
        return !p.HasExited && QueryFullProcessImageName(p.Handle,0,path,ref length)
            && String.Equals(path.ToString(),panelPath,StringComparison.OrdinalIgnoreCase);
    }
    public bool Stopped() {
        return desktop.WaitForExit(8500) && panel!=null && panel.WaitForExit(5500);
    }
    // Only on a failed run, after the actual launcher exited. The retained
    // handle, direct process ancestry, full lab path and a still-modal panel
    // on this private desktop are all necessary. Never target a PID alone.
    public bool CleanModal(int id) {
        if(!desktop.HasExited || panel==null || panel.Id!=id || panel.WaitForExit(2500)) return false;
        var all=Processes();
        if(all.Exists(p=>p.id==desktop.Id) || !all.Exists(p=>p.id==id && p.parent==desktop.Id) ||
           all.Exists(p=>p.parent==id) || !HasExpectedImage(panel))
            return false;
        var main=Top(panel,Root);
        var dialog=Top(panel,"#32770");
        if(!Mine(main,panel) || !Mine(dialog,panel) || IsWindowEnabled(main) || panel.HasExited) return false;
        panel.Kill();
        return panel.WaitForExit(4000);
    }
    public string[] Tree(bool modules) {
        Check(!desktop.HasExited,"Test desktop exited");
        var tree=new List<string>();
        var all=Processes();
        var seen=new HashSet<uint>{ (uint)desktop.Id };
        var pending=new Queue<uint>();
        pending.Enqueue((uint)desktop.Id);
        int found=0;
        while(pending.Count>0) {
            uint pid=pending.Dequeue();
            foreach(var e in all) if(e.parent==pid && seen.Add(e.id)) {
                Check(!Browser(e.exe),"A browser process was started by the test application");
                tree.Add(e.exe);
                pending.Enqueue(e.id);
                if(pid!=desktop.Id || !String.Equals(e.exe,"meapet-native-panel.exe",StringComparison.OrdinalIgnoreCase)) continue;
                found++;
                if(panel==null) {
                    var p=Process.GetProcessById((int)e.id);
                    Check(HasExpectedImage(p),"Wrong panel path");
                    panel=p;
                }
                Check(panel.Id==e.id && !panel.HasExited,"Unexpected panel replacement");
            }
        }
        Check(found==(panel==null?0:1),"Panel process disappeared or duplicated");
        if(modules && panel!=null) {
            foreach(Process p in new[]{desktop,panel}) {
                p.Refresh();
                foreach(ProcessModule m in p.Modules)
                    Check(!Browser(m.ModuleName),"Browser runtime module loaded in " + p.ProcessName);
            }
        }
        return tree.ToArray();
    }
    bool Mine(IntPtr h,Process owner) {
        uint id;
        return h!=IntPtr.Zero && owner!=null && GetWindowThreadProcessId(h,out id)!=0 && id==owner.Id;
    }
    IntPtr Require(IntPtr h,Process owner) {
        Check(Mine(h,owner) && !owner.HasExited && IsWindowVisible(h),"Not a visible control of the bound test PID");
        return h;
    }
    static string ClassOf(IntPtr h) {
        var s=new StringBuilder(160);
        GetClassName(h,s,s.Capacity);
        return s.ToString();
    }
    static string Key(IntPtr h) {
        string key="";
        EnumPropsEx(h,delegate(IntPtr hwnd,IntPtr name,IntPtr val,IntPtr data) {
            if (name.ToInt64()>65535) {
                string s=Marshal.PtrToStringUni(name);
                if(s!=null && s.StartsWith(KeyPrefix,StringComparison.Ordinal)) {
                    key=s.Substring(KeyPrefix.Length);
                    return 0;
                }
            }
            return 1;
        },IntPtr.Zero);
        return key;
    }
    string Text(IntPtr h,Process owner) {
        var s=new StringBuilder(4096);
        IntPtr result;
        Check(ReadText(Require(h,owner),13,(IntPtr)s.Capacity,s,2,1500,out result)!=IntPtr.Zero,"Control text timed out");
        return s.ToString();
    }
    IntPtr Top(Process owner,string cls) {
        IntPtr target=IntPtr.Zero;
        if(owner!=null && !owner.HasExited) EnumWindows(delegate(IntPtr h,IntPtr unused) {
            if(!Mine(h,owner) || !IsWindowVisible(h)) return true;
            if(cls=="pet" ? Text(h,owner)!="MeaPet" : ClassOf(h)!=cls) return true;
            target=h;
            return false;
        },IntPtr.Zero);
        return target;
    }
    IntPtr Main() { return Require(Top(panel,Root),panel); }
    IntPtr ByKey(string key) {
        var main=Main();
        var controls=new List<IntPtr>();
        EnumChildWindows(main,delegate(IntPtr h,IntPtr unused) {
            if(Mine(h,panel) && IsWindowVisible(h) && GetProp(h,KeyPrefix+key)!=IntPtr.Zero) controls.Add(h);
            return true;
        },IntPtr.Zero);
        Check(controls.Count==1,"Missing or duplicate control " + key);
        IntPtr result=Require(controls[0],panel);
        Check(IsWindowEnabled(result),"Control disabled " + key);
        return result;
    }
    static Rect Bounds(IntPtr h) {
        Rect r;
        Check(GetWindowRect(h,out r),"Invalid test window");
        return r;
    }
    static void Post(IntPtr h,uint msg,int w,IntPtr l) {
        Check(PostMessage(h,msg,(IntPtr)w,l),"Test window rejected a message");
    }
    public void OpenPet() {
        var pet=Require(Top(desktop,"pet"),desktop);
        var rect=Bounds(pet);
        Func<int,int,IntPtr> pack=(x,y)=>(IntPtr)((x&65535)|(y<<16));
        for(int i=0;i<81;i++) {
            int x=(rect.right-rect.x)*(1+2*((i%9+4)%9))/18;
            int y=(rect.bottom-rect.y)*(1+2*((i/9+4)%9))/18;
            IntPtr hit;
            Check(Send(Require(pet,desktop),0x84,IntPtr.Zero,pack(rect.x+x,rect.y+y),2,1500,out hit)!=IntPtr.Zero,"Pet hit test timeout");
            if(hit.ToInt64()!=1) continue;
            for(int n=0;n<2;n++) {
                Post(Require(pet,desktop),0x201,1,pack(x,y));
                Post(Require(pet,desktop),0x202,0,pack(x,y));
            }
            return;
        }
        throw new InvalidOperationException("Could not hit test the isolated pet");
    }
    public bool PetVisible() { return Top(desktop,"pet")!=IntPtr.Zero; }
    public void Click(string key) {
        IntPtr h=ByKey(key);
        Check(ClassOf(h).ToLowerInvariant()=="button","Expected a native button " + key);
        Post(Require(h,panel),0xF5,0,IntPtr.Zero);
    }
    public void Type(string key,string value) {
        IntPtr h=ByKey(key);
        Check(ClassOf(h).ToLowerInvariant()=="edit" && (GetWindowLong(h,-16)&32)==0 && value.Length<=1000,"Invalid draft");
        value=value.Replace("\r\n","\n").Replace("\n","\r\n");
        // Multiline EDIT does not emit EN_CHANGE for WM_SETTEXT. Replace the
        // selection like user input, without touching the system clipboard.
        IntPtr result;
        Check(Send(Require(h,panel),0xb1,IntPtr.Zero,(IntPtr)(-1),2,2000,out result)!=IntPtr.Zero,"Draft unavailable");
        Check(WriteText(Require(h,panel),0xc2,(IntPtr)1,value,2,2000,out result)!=IntPtr.Zero &&
            Text(h,panel)==value,"Draft not accepted");
    }
    public void Resize(bool narrow) {
        var h=Main();
        int dpi=Math.Max((int)GetDpiForWindow(h),96);
        Check(SetWindowPos(h,IntPtr.Zero,0,0,(narrow?394:1000)*dpi/96,(narrow?560:720)*dpi/96,0x16),"Cannot resize test panel");
    }
    public void Select(string key,int index) {
        var h=ByKey(key);
        Check(index>=0 && index<32 && ClassOf(h).ToLowerInvariant()=="combobox","Expected a list selector");
        IntPtr count,value;
        Check(Send(Require(h,panel),0x146,IntPtr.Zero,IntPtr.Zero,2,2000,out count)!=IntPtr.Zero &&
            count.ToInt64()>index && (key!="model.kind" || count.ToInt64()==5),"Invalid option count");
        Check(Send(Require(h,panel),0x14e,(IntPtr)index,IntPtr.Zero,2,2000,out value)!=IntPtr.Zero &&
            value.ToInt64()==index,"Selection failed");
        // CB_SETCURSEL by itself does not raise CBN_SELCHANGE.
        Post(Require(GetParent(h),panel),0x111,(1<<16)|(GetDlgCtrlID(h)&65535),h);
    }

    bool Child(IntPtr container,int id) {
        IntPtr h=GetDlgItem(container,id);
        return Mine(h,panel) && IsWindowVisible(h);
    }
    // The Windows Save As dialog can use DirectUI instead of edt1/cmb13.
    // Identify only our timestamped notebook filename; never choose a folder,
    // search box or any edit belonging to another application.
    IntPtr ExportField(IntPtr dialog) {
        var matches=new List<IntPtr>();
        EnumChildWindows(dialog,delegate(IntPtr h,IntPtr unused) {
            if(!Mine(h,panel) || !IsWindowVisible(h) || !IsWindowEnabled(h) ||
               !ClassOf(h).Equals("edit",StringComparison.OrdinalIgnoreCase)) return true;
            var value=new StringBuilder(128); IntPtr result;
            if(ReadText(h,13,(IntPtr)value.Capacity,value,2,100,out result)!=IntPtr.Zero &&
               Regex.IsMatch(value.ToString(),@"^MeaPet-记忆本-\d{8}-\d{6}(\.md)?$")) matches.Add(h);
            return true;
        },IntPtr.Zero);
        return matches.Count==1?matches[0]:IntPtr.Zero;
    }
    public void SaveNotebook(string path) {
        var h=Require(Top(panel,"#32770"),panel);
        Check(submittedPicker==IntPtr.Zero && IsWindowEnabled(h) && Child(h,1) && Child(h,2) &&
              path==System.IO.Path.Combine(System.IO.Path.GetDirectoryName(panelPath),"test-memory.md") &&
              !System.IO.File.Exists(path),"Expected a new test notebook");
        var edit=Require(ExportField(h),panel);
        IntPtr result;
        Check(WriteText(edit,12,IntPtr.Zero,path,2,2000,out result)!=IntPtr.Zero &&
              Text(edit,panel)==path,"Save As filename was not accepted");
        submittedPicker=h;
        Post(Require(GetDlgItem(h,1),panel),0xf5,0,IntPtr.Zero);
    }
    static string Caption(string s) {
        if(Regex.IsMatch(s,@"^(Open|打开)$",RegexOptions.IgnoreCase)) return "open";
        if(Regex.IsMatch(s,@"找不到|不存在|not found|cannot find",RegexOptions.IgnoreCase)) return "not-found";
        if(Regex.IsMatch(s,@"无法访问|拒绝|权限|denied|permission|access",RegexOptions.IgnoreCase)) return "access";
        if(Regex.IsMatch(s,@"无效|不正确|invalid|not valid",RegexOptions.IgnoreCase)) return "invalid";
        if(Regex.IsMatch(s,@"错误|error|failed|失败",RegexOptions.IgnoreCase)) return "error";
        if(Regex.IsMatch(s,@"保存|save|替换|overwrite",RegexOptions.IgnoreCase)) return "save";
        if(Regex.IsMatch(s,@"设置|登录|sign in|setup",RegexOptions.IgnoreCase)) return "setup";
        if(Regex.IsMatch(s,@"文件夹|文件名|folder|directory|document",RegexOptions.IgnoreCase)) return "location";
        if(Regex.IsMatch(s,@"安全|security|warning|警告",RegexOptions.IgnoreCase)) return "warning";
        return s.Length==0?"empty":"other";
    }
    // A title can contain a file path. Return only fixed classifications,
    // never the title itself, filter text, paths, handles or any edit value.
    public object Modal() {
        var dialogs=new List<object>();
        if(panel!=null && !panel.HasExited) EnumWindows(delegate(IntPtr h,IntPtr p) {
            if(!Mine(h,panel) || !IsWindowVisible(h) || ClassOf(h)!="#32770") return true;
            var title=new StringBuilder(256);
            GetWindowText(h,title,title.Capacity);
            bool picker=Child(h,0x47c)||Child(h,0x480)||ExportField(h)!=IntPtr.Zero;
            var controls=new HashSet<string>();
            var hints=new HashSet<string>();
            EnumChildWindows(h,delegate(IntPtr c,IntPtr param) {
                if(!Mine(c,panel) || !IsWindowVisible(c)) return true;
                string cls=ClassOf(c).ToLowerInvariant();
                controls.Add(Regex.IsMatch(cls,@"^(button|static|edit|combobox(ex32)?|directuihwnd|dui(view|list)view|systreeview32|syslistview32|toolbarwindow32|syslink|shelldll_defview|richedit[0-9]+w|progress32|msctls_progress32|#32770)$")?cls:"other");
                if(!picker && (cls=="static" || cls=="button")) {
                    var buf=new StringBuilder(512); IntPtr result;
                    if(ReadText(c,13,(IntPtr)buf.Capacity,buf,2,80,out result)!=IntPtr.Zero) hints.Add(Caption(buf.ToString()));
                }
                return true;
            },IntPtr.Zero);
            dialogs.Add(new {kind=picker?"file":Child(h,6)?"question":"other",
                caption=Caption(title.ToString()),classes=new List<string>(controls).ToArray(),hints=new List<string>(hints).ToArray(),
                submitted=h==submittedPicker,enabled=IsWindowEnabled(h),ok=Child(h,1),
                cancel=Child(h,2),yes=Child(h,6),no=Child(h,7),combo=Child(h,0x47c),edit=Child(h,0x480)});
            return true;
        },IntPtr.Zero);
        return new {dialogs=dialogs.ToArray(),count=dialogs.Count};
    }
    public void BeginSelection() {
        IntPtr h=Require(Top(panel,"#32770"),panel);
        Check(submittedPicker==IntPtr.Zero && IsWindowEnabled(h) && (Child(h,0x47c)||Child(h,0x480)) &&
            Child(h,1) && Child(h,2),"Expected a new native file selection dialog");
        submittedPicker=h;
    }
    public object State() {
        IntPtr main=Top(panel,Root);
        if(main==IntPtr.Zero) return new {ready=false,panelPid=PanelPid};
        if(Top(panel,"#32770")!=IntPtr.Zero) return new {ready=true,panelPid=PanelPid,dialog=true};
        submittedPicker=IntPtr.Zero;
        Rect root=Bounds(main);
        var handles=new List<IntPtr>();
        EnumChildWindows(main,delegate(IntPtr h,IntPtr p) {
            if(Mine(h,panel) && IsWindowVisible(h)) handles.Add(h);
            return true;
        },IntPtr.Zero);
        var controls=new List<object>();
        try {
            foreach(IntPtr h in handles) {
                Require(h,panel);
                string type=ClassOf(h).ToLowerInvariant();
                Check(!Browser(type),"Browser view in the test panel");
                string key=Key(h);
                // Only read public captions and the synthetic chat draft. Never
                // read provider credentials, other edits, file pickers or HWNDs
                // of sibling applications.
                bool readable=type=="static" || type=="button" || type=="combobox" ||
                    (type=="edit" && (GetWindowLong(h,-16)&32)==0 && Regex.IsMatch(key,
                    @"^(composer|name|content|provider_name|provider_base|mcp:(name|url|arg:[01]:0)|input_git-module-checklist|skill_material)$"));
                string label=readable?Text(h,panel):"";
                bool? tick=null;
                if(type=="button" && (GetWindowLong(h,-16)&15)==3) {
                    IntPtr result;
                    Check(Send(Require(h,panel),0xf0,IntPtr.Zero,IntPtr.Zero,2,1500,out result)!=IntPtr.Zero,"Cannot read checkbox");
                    tick=result.ToInt64()==1;
                }
                Rect r=Bounds(h);
                controls.Add(new {key=key,kind=type,label=label,@checked=tick,enabled=IsWindowEnabled(h),
                    x=r.x-root.x,y=r.y-root.y,w=r.right-r.x,h=r.bottom-r.y});
            }
        } catch(InvalidOperationException) {
            // An IPC reply may have replaced the entire layout mid-enumeration.
            foreach(IntPtr h in handles) if(!Mine(h,panel) || !IsWindowVisible(h))
                return new {ready=false,redrawing=true,panelPid=PanelPid};
            throw;
        }
        return new {ready=true,panelPid=PanelPid,dialog=false,dpi=Math.Max((int)GetDpiForWindow(main),96),width=root.right-root.x,
            height=root.bottom-root.y,controls=controls.ToArray()};
    }

    public object Screenshot(string output) {
        var main=Main();
        Check(Top(panel,"#32770")==IntPtr.Zero,"Cannot snapshot a modal dialog");
        Rect bounds;
        Check(GetClientRect(main,out bounds) && bounds.right>100 && bounds.bottom>100 &&
            bounds.right<=4096 && bounds.bottom<=4096,"Unexpected panel size");
        using(var bitmap=new Bitmap(bounds.right,bounds.bottom,PixelFormat.Format24bppRgb)) {
            using(var graphics=Graphics.FromImage(bitmap)) {
                graphics.Clear(Color.Magenta);
                var dc=graphics.GetHdc();
                try {
                    // Capture exactly this verified test application's client area.
                    // Never fall back to BitBlt from the desktop, even on failure.
                    Check(PrintWindow(Require(main,panel),dc,3),"Panel did not print");
                } finally { graphics.ReleaseHdc(dc); }
            }
            int samples=0, ink=0, empty=0, red=0, blue=0;
            long luminance=0;
            var palette=new HashSet<int>();
            for(int y=3;y<bitmap.Height;y+=5) for(int x=3;x<bitmap.Width;x+=5) {
                Color c=bitmap.GetPixel(x,y);
                int value=(c.R*30+c.G*59+c.B*11)/100;
                luminance+=value;
                samples++;
                if(c.R==255 && c.G==0 && c.B==255) empty++;
                if(c.R>245 && c.G<10 && c.B<10) red++;
                if(c.B>245 && c.G<10 && c.R<10) blue++;
                if(value>8 && value<248) ink++;
                palette.Add(c.ToArgb());
            }
            bitmap.Save(output,ImageFormat.Png);
            Check(empty<samples/10 && palette.Count>4 && ink>0,"PrintWindow produced a blank frame");
            return new {width=bitmap.Width,height=bitmap.Height,brightness=(double)luminance/samples,colors=palette.Count,red=red,blue=blue};
        }
    }
}
