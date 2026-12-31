// Windows PowerShell Add-Type, C# 5. The only mutable target is the harness's
// own meapet-desktop.exe. No coordinate clicks, cross-process memory or global input.
using System;
using System.Text;
using System.Runtime.InteropServices;

public sealed class PetInputProbe {
    readonly uint pid;
    const string Floating = "MeaPetFloatingChat";
    [StructLayout(LayoutKind.Sequential)] struct Rect { public int left, top, right, bottom; }
    [StructLayout(LayoutKind.Sequential)] struct Monitor { public int size; public Rect monitor, work; public uint flags; }
    [StructLayout(LayoutKind.Sequential)] struct Gui {
        public int size;
        public uint flags;
        public IntPtr active, focus, capture, menu, moving, caret;
        public Rect caretRect;
    }
    delegate bool EnumProc(IntPtr h, IntPtr unused);
    [DllImport("kernel32.dll")] static extern uint GetCurrentThreadId();
    [DllImport("user32.dll")] static extern IntPtr GetThreadDesktop(uint id);
    [DllImport("user32.dll", CharSet=CharSet.Unicode)] static extern bool GetUserObjectInformation(IntPtr desk,int index,StringBuilder text,uint bytes,out uint used);
    [DllImport("user32.dll")] static extern IntPtr SetThreadDpiAwarenessContext(IntPtr context);
    [DllImport("user32.dll")] static extern bool EnumWindows(EnumProc f,IntPtr unused);
    [DllImport("user32.dll")] static extern bool EnumChildWindows(IntPtr parent,EnumProc f,IntPtr unused);
    [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr h,out uint id);
    [DllImport("user32.dll", CharSet=CharSet.Unicode)] static extern int GetClassName(IntPtr h,StringBuilder s,int cap);
    [DllImport("user32.dll", CharSet=CharSet.Unicode)] static extern int GetWindowText(IntPtr h,StringBuilder s,int cap);
    [DllImport("user32.dll")] static extern bool GetWindowRect(IntPtr h,out Rect rect);
    [DllImport("user32.dll")] static extern bool GetGUIThreadInfo(uint tid,ref Gui info);
    [DllImport("user32.dll")] static extern bool IsWindowVisible(IntPtr h);
    [DllImport("user32.dll")] static extern bool IsWindowEnabled(IntPtr h);
    [DllImport("user32.dll")] static extern IntPtr GetDlgItem(IntPtr h,int id);
    [DllImport("user32.dll")] static extern IntPtr MonitorFromWindow(IntPtr h,int flags);
    [DllImport("user32.dll", CharSet=CharSet.Unicode)] static extern bool GetMonitorInfo(IntPtr mon,ref Monitor info);
    [DllImport("user32.dll", CharSet=CharSet.Unicode)] static extern bool PostMessage(IntPtr h,uint msg,IntPtr w,IntPtr l);
    [DllImport("user32.dll", EntryPoint="SendMessageTimeoutW", CharSet=CharSet.Unicode, ExactSpelling=true)]
    static extern IntPtr WriteText(IntPtr h,uint msg,IntPtr w,string s,uint flags,uint ms,out IntPtr result);
    [DllImport("user32.dll", EntryPoint="SendMessageTimeoutW", CharSet=CharSet.Unicode, ExactSpelling=true)]
    static extern IntPtr ReadText(IntPtr h,uint msg,IntPtr w,[Out] StringBuilder s,uint flags,uint ms,out IntPtr result);

    public static string Desktop() {
        StringBuilder name = new StringBuilder(128);
        uint used;
        if (!GetUserObjectInformation(GetThreadDesktop(GetCurrentThreadId()),2,name,256,out used))
            throw new InvalidOperationException("Private desktop unavailable");
        return name.ToString();
    }
    public static void Dpi() { SetThreadDpiAwarenessContext((IntPtr)(-4)); }
    public PetInputProbe(int id) {
        if (id<=0) throw new ArgumentException("No test process");
        pid=(uint)id;
    }
    bool Mine(IntPtr h) {
        uint owner;
        return h!=IntPtr.Zero && GetWindowThreadProcessId(h,out owner)!=0 && owner==pid;
    }
    IntPtr Require(IntPtr h) {
        if (!Mine(h)) throw new InvalidOperationException("Missing control or wrong owner");
        return h;
    }
    bool Live(IntPtr h) { return Mine(h) && IsWindowVisible(h); }
    static string ClassOf(IntPtr h) {
        var s=new StringBuilder(128);
        GetClassName(h,s,s.Capacity);
        return s.ToString();
    }
    IntPtr Window(string cls) {
        IntPtr found=IntPtr.Zero;
        EnumWindows(delegate(IntPtr h,IntPtr p) {
            if (!Mine(h)) return true;
            if (cls=="pet") {
                var title=new StringBuilder(80);
                GetWindowText(h,title,title.Capacity);
                if (title.ToString()!="MeaPet") return true;
            } else if (ClassOf(h)!=cls) return true;
            if (cls=="#32770" && !IsWindowVisible(h)) return true;
            found=h;
            return false;
        },IntPtr.Zero);
        return found;
    }
    static int[] Bounds(Rect r) { return new int[]{ r.left,r.top,r.right,r.bottom }; }
    int[] BoundsOf(IntPtr h) {
        Rect r;
        if (!GetWindowRect(Require(h),out r)) throw new InvalidOperationException("Missing window bounds");
        return Bounds(r);
    }
    static int[] Work(IntPtr h) {
        Monitor info=new Monitor();
        info.size=Marshal.SizeOf(typeof(Monitor));
        if (!GetMonitorInfo(MonitorFromWindow(h,1),ref info)) throw new InvalidOperationException("Missing work area");
        return Bounds(info.work);
    }
    public static int[] PrimaryWork() { return Work(IntPtr.Zero); }
    Gui ThreadInfo(IntPtr h) {
        Gui g=new Gui();
        g.size=Marshal.SizeOf(typeof(Gui));
        uint owner;
        uint id=GetWindowThreadProcessId(Require(h),out owner);
        if (id==0 || owner!=pid || !GetGUIThreadInfo(id,ref g)) throw new InvalidOperationException("Window thread unavailable");
        return g;
    }
    string Text(IntPtr h) {
        var s=new StringBuilder(1024);
        IntPtr result;
        if (ReadText(Require(h),13,(IntPtr)s.Capacity,s,2,2000,out result)==IntPtr.Zero)
            throw new InvalidOperationException("Control text query failed");
        return s.ToString();
    }
    void SetText(IntPtr h,string value) {
        if (!Live(h) || !IsWindowEnabled(h) || ClassOf(h).ToLowerInvariant()!="edit" || value.Length>512)
            throw new InvalidOperationException("Expected a visible test edit control");
        IntPtr result;
        if (WriteText(Require(h),12,IntPtr.Zero,value,2,2000,out result)==IntPtr.Zero || result==IntPtr.Zero || Text(h)!=value)
            throw new InvalidOperationException("Test edit control did not accept the text");
    }
    void Post(IntPtr h,uint msg,int w,int l) {
        if (!PostMessage(Require(h),msg,(IntPtr)w,(IntPtr)l))
            throw new InvalidOperationException("Test message rejected");
    }
    void Click(IntPtr h) {
        if (!Live(h) || !IsWindowEnabled(h) || ClassOf(h).ToLowerInvariant()!="button")
            throw new InvalidOperationException("Missing test button");
        Post(h,0xF5,0,0);
    }
    public object State() {
        IntPtr pet=Require(Window("pet")), chat=Window(Floating), menu=Window("MeaPetContextMenuHost");
        bool show=Live(chat);
        IntPtr editor=show?GetDlgItem(chat,1001):IntPtr.Zero;
        bool ready=Live(editor) && IsWindowEnabled(editor);
        // Don't synchronously read the disabled owner while the native picker is modal.
        bool picker=Live(Window("#32770"));
        return new {
            pet=BoundsOf(pet),work=Work(pet),visible=show,ready=ready,picker=picker,
            menu=Mine(menu) && (ThreadInfo(menu).flags & 4)!=0,
            focus=ready && ThreadInfo(editor).focus==editor,
            box=show?BoundsOf(chat):null,
            text=ready && !picker?Text(editor):null,
            photo=show && Live(GetDlgItem(chat,1002)),
            removable=show && Live(GetDlgItem(chat,1006)) && IsWindowEnabled(GetDlgItem(chat,1006))
        };
    }
    public bool WaitingForPanel() {
        var dialog=Require(Window(Floating));
        if(!Live(dialog)) return false;
        return Text(GetDlgItem(dialog,1005)).Contains("\u4ea4\u4e92\u9762\u677f");
    }
    public bool WaitingForReply() {
        var dialog=Require(Window(Floating));
        return Live(dialog) && Text(GetDlgItem(dialog,1005)).Contains("\u4e0a\u4e00\u6761\u8fd8\u5728\u56de\u590d");
    }
    public void Action(string op,string data) {
        if (op=="menu") {
            IntPtr pet=Require(Window("pet"));
            int[] b=BoundsOf(pet);
            int at=((b[2]-b[0])/2 & 65535) | (((b[3]-b[1])/2) << 16);
            Post(pet,0x204,2,at);
            Post(pet,0x205,0,at);
            return;
        }
        if (op=="dismiss-menu") {
            Post(Window("MeaPetContextMenuHost"),0x1F,0,0);
            return;
        }
        IntPtr chat=Require(Window(Floating));
        if (!Live(chat)) throw new InvalidOperationException("Input window hidden");
        IntPtr editor=Require(GetDlgItem(chat,1001));
        switch (op) {
            case "set": SetText(editor,data); break;
            case "ime-on": Post(editor,0x10D,0,0); break;
            case "ime-off": Post(editor,0x10E,0,0); break;
            case "enter": Post(editor,0x100,13,1); break;
            case "escape": Post(editor,0x100,27,1); break;
            case "photo": Click(GetDlgItem(chat,1002)); break;
            case "send": Click(GetDlgItem(chat,1003)); break;
            case "panel": Click(GetDlgItem(chat,1004)); break;
            case "remove": Click(GetDlgItem(chat,1006)); break;
            default: throw new InvalidOperationException("Unsupported test operation");
        }
    }
    public void SelectPhoto(string path) {
        IntPtr dialog=Require(Window("#32770"));
        IntPtr field=GetDlgItem(dialog,0x480);
        if (!Live(field) || ClassOf(field).ToLowerInvariant()!="edit") {
            IntPtr combo=Require(GetDlgItem(dialog,0x47c));
            field=IntPtr.Zero;
            EnumChildWindows(combo,delegate(IntPtr h,IntPtr unused) {
                if (Live(h) && ClassOf(h).ToLowerInvariant()=="edit") {field=h;return false;}
                return true;
            },IntPtr.Zero);
        }
        SetText(Require(field),path);
        Click(GetDlgItem(dialog,1));
    }
}
