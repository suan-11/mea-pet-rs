// Private Win32 test desktop only. Never move the real cursor, send global
// input, read a frame buffer, or dispatch a raw WM_COMMAND to the application.
using System;
using System.Diagnostics;
using System.Collections.Generic;
using System.Runtime.InteropServices;
using System.Text;
using System.Threading;

public sealed class AppearanceMenuProbe {
    readonly Process pet;
    IntPtr chosen;
    readonly IntPtr zero=IntPtr.Zero;
    [StructLayout(LayoutKind.Sequential)] struct Rect { public int x,y,right,bottom; }
    [StructLayout(LayoutKind.Sequential)] struct MonitorInfo {
        public int size;
        public Rect monitor,work;
        public uint flags;
    }
    [StructLayout(LayoutKind.Sequential)] struct GuiInfo {
        public int size;
        public uint flags;
        public IntPtr active,focus,capture,menu,moving,caret;
        public Rect caretRect;
    }
    [StructLayout(LayoutKind.Sequential)] struct Bar {
        public int cbSize;
        public Rect rect;
        public IntPtr menu,window;
        public uint flags;
    }
    delegate bool EnumProc(IntPtr h,IntPtr data);
    [DllImport("user32.dll")] static extern bool EnumWindows(EnumProc proc,IntPtr data);
    [DllImport("user32.dll",CharSet=CharSet.Unicode)] static extern int GetClassName(IntPtr h,StringBuilder value,int size);
    [DllImport("user32.dll",CharSet=CharSet.Unicode)] static extern int GetWindowText(IntPtr h,StringBuilder value,int size);
    [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr h,out int owner);
    [DllImport("user32.dll")] static extern bool GetGUIThreadInfo(uint thread,ref GuiInfo info);
    [DllImport("user32.dll")] static extern bool IsWindowVisible(IntPtr h);
    [DllImport("user32.dll")] static extern bool IsWindowEnabled(IntPtr h);
    [DllImport("user32.dll")] static extern bool GetWindowRect(IntPtr h,out Rect r);
    [DllImport("user32.dll")] static extern IntPtr MonitorFromWindow(IntPtr h,uint flags);
    [DllImport("user32.dll",CharSet=CharSet.Unicode)] static extern bool GetMonitorInfo(IntPtr monitor,ref MonitorInfo info);
    [DllImport("user32.dll")] static extern IntPtr GetDlgItem(IntPtr h,int id);
    [DllImport("user32.dll")] static extern int GetMenuItemCount(IntPtr m);
    [DllImport("user32.dll")] static extern uint GetMenuItemID(IntPtr m,int pos);
    [DllImport("user32.dll")] static extern IntPtr GetSubMenu(IntPtr m,int pos);
    [DllImport("user32.dll")] static extern uint GetMenuState(IntPtr m,uint pos,uint flag);
    [DllImport("user32.dll")] static extern bool GetMenuBarInfo(IntPtr h,int obj,int id,ref Bar info);
    [DllImport("user32.dll",CharSet=CharSet.Unicode)] static extern bool PostMessage(IntPtr h,uint msg,IntPtr w,IntPtr l);
    [DllImport("user32.dll",EntryPoint="SendMessageTimeoutW",ExactSpelling=true)]
    static extern IntPtr Send(IntPtr h,uint msg,IntPtr w,IntPtr l,uint flags,uint ms,out IntPtr result);

    public AppearanceMenuProbe(Process process) { pet=process; }
    bool Mine(IntPtr h) {
        int id;
        return h!=zero && GetWindowThreadProcessId(h,out id)!=0 && id==pet.Id;
    }
    static void Check(bool ok,string error) { if(!ok) throw new InvalidOperationException(error); }
    IntPtr Require(IntPtr h) {
        Check(!pet.HasExited && Mine(h),"Not a private test window");
        return h;
    }
    static string Kind(IntPtr h) {
        var cls=new StringBuilder(90);
        GetClassName(h,cls,cls.Capacity);
        return cls.ToString();
    }
    List<IntPtr> Windows(string kind,bool visible) {
        var list=new List<IntPtr>();
        EnumWindows(delegate(IntPtr h,IntPtr data) {
            if(!Mine(h) || (visible && !IsWindowVisible(h))) return true;
            if(kind=="pet") {
                var value=new StringBuilder(64);
                GetWindowText(h,value,value.Capacity);
                if(value.ToString()=="MeaPet") list.Add(h);
            } else if(Kind(h)==kind) list.Add(h);
            return true;
        },zero);
        return list;
    }
    IntPtr Pet() {
        var pets=Windows("pet",true);
        Check(pets.Count==1,"Expected one isolated pet");
        return Require(pets[0]);
    }
    Rect Bounds(IntPtr h) {
        Rect r;
        Check(GetWindowRect(Require(h),out r),"Pet bounds missing");
        return r;
    }
    Rect Work(IntPtr h) {
        var info=new MonitorInfo();
        info.size=Marshal.SizeOf(typeof(MonitorInfo));
        Check(GetMonitorInfo(MonitorFromWindow(Require(h),2),ref info),"Missing pet monitor work area");
        return info.work;
    }
    static IntPtr Point(int x,int y) { return (IntPtr)((x&65535)|(y<<16)); }
    void Post(IntPtr h,uint msg,int w,IntPtr l) {
        Check(PostMessage(Require(h),msg,(IntPtr)w,l),"Private window did not accept test input");
    }
    int Hit(IntPtr h,Rect r,int x,int y) {
        IntPtr result;
        Check(Send(Require(h),0x84,zero,Point(r.x+x,r.y+y),2,1200,out result)!=zero,"Pet hit test failed");
        return unchecked((int)result.ToInt64());
    }
    // Only the generated geometry and gray placeholder use this check. No
    // per-pixel data or image is read for a user-specified Live2D model.
    public object Shape() {
        var h=Pet(); var r=Bounds(h);
        int w=r.right-r.x, ht=r.bottom-r.y;
        return new {center=Hit(h,r,w/2,ht/2),corner=Hit(h,r,3,3)};
    }
    public bool FloatingVisible() {
        return Windows("MeaPetFloatingChat",true).Count!=0;
    }
    public sealed class FloatStatus {
        public bool visible,ready,focus,blank;
        public int[] box,work;
    }
    public FloatStatus FloatingState() {
        var windows=Windows("MeaPetFloatingChat",true);
        Check(windows.Count<=1,"Multiple private quick-chat windows");
        if(windows.Count==0) return new FloatStatus();
        var chat=Require(windows[0]);
        var edit=GetDlgItem(chat,1001);
        var gui=new GuiInfo();
        gui.size=Marshal.SizeOf(typeof(GuiInfo));
        int owner;
        IntPtr length;
        // During show/hide the editor can exist before its message loop is
        // ready. Poll again rather than requesting or returning any text.
        var thread=GetWindowThreadProcessId(edit,out owner);
        if(thread==0 || owner!=pet.Id || !IsWindowVisible(edit) || !IsWindowEnabled(edit) ||
           !String.Equals(Kind(edit),"Edit",StringComparison.OrdinalIgnoreCase) ||
           !GetGUIThreadInfo(thread,ref gui) || gui.focus!=edit ||
           Send(Require(edit),14,zero,zero,2,300,out length)==zero)
            return new FloatStatus {visible=true};
        var b=Bounds(chat);
        var w=Work(chat);
        return new FloatStatus {visible=true,ready=true,focus=true,blank=length==zero,
            box=new[]{b.x,b.y,b.right,b.bottom},work=new[]{w.x,w.y,w.right,w.bottom}};
    }
    void InteractivePoint(IntPtr h,Rect r,out int x,out int y) {
        // Stop at the first hit, as the center of a model may be transparent.
        for(int i=0;i<81;i++) {
            x=(r.right-r.x)*(1+2*((i%9+4)%9))/18;
            y=(r.bottom-r.y)*(1+2*((i/9+4)%9))/18;
            if(Hit(h,r,x,y)==1) return;
        }
        throw new InvalidOperationException("No interactive point on the test pet");
    }
    public void Drag() {
        IntPtr h=Pet(); var r=Bounds(h);
        int x,y;
        InteractivePoint(h,r,out x,out y);
        var work=Work(h);
        int dx=work.right-r.right>=34?34:-34, dy=work.bottom-r.bottom>=19?19:-19;
        Post(h,0x200,0,Point(x,y));
        Thread.Sleep(80);
        Post(h,0x201,1,Point(x,y));
        try {
            Thread.Sleep(80);
            Post(h,0x200,1,Point(x+dx,y+dy));
            Thread.Sleep(180);
        } finally {
            var final=Bounds(h);
            Post(h,0x202,0,Point(x+dx+r.x-final.x,y+dy+r.y-final.y));
        }
    }

    void RightClick() {
        var h=Pet(); var r=Bounds(h);
        Check(Windows("MeaPetContextMenuHost",false).Count==0 && Windows("#32770",true).Count==0,
              "Another test operation is still open");
        int x,y;
        InteractivePoint(h,r,out x,out y);
        Post(h,0x200,0,Point(x,y));
        Post(h,0x204,2,Point(x,y));
        Post(h,0x205,0,Point(x,y));
    }
    IntPtr Menu(IntPtr popup) {
        IntPtr handle=zero;
        if(!Mine(popup) || Kind(popup)!="#32768") return zero;
        var info=new Bar(); info.cbSize=Marshal.SizeOf(typeof(Bar));
        if(GetMenuBarInfo(popup,-4,0,ref info)) handle=info.menu; // OBJID_CLIENT
        if(handle==zero || GetMenuItemCount(handle)<=0)
            Send(Require(popup),0x1e1,zero,zero,2,500,out handle); // MN_GETHMENU
        return handle;
    }
    static int Find(IntPtr menu,int command) {
        int n=GetMenuItemCount(menu);
        for(int i=0;i<n;i++) if(GetMenuItemID(menu,i)==(uint)command) return i;
        return -1;
    }
    static uint Flags(IntPtr menu,int at) { return GetMenuState(menu,(uint)at,0x400); }
    static bool Enabled(IntPtr menu,int command) {
        int at=Find(menu,command);
        return at>=0 && (Flags(menu,at)&3)==0;
    }
    static int Highlighted(IntPtr menu) {
        int n=GetMenuItemCount(menu);
        for(int i=0;i<n;i++) {
            uint flags=Flags(menu,i);
            if(flags!=uint.MaxValue && (flags&0x80)!=0) return i;
        }
        return -1;
    }
    bool Tracking(IntPtr popup) {
        // TrackPopupMenuEx uses a new owner thread on every invocation. A
        // visible popup may not yet own a menu loop. Do not inject focus or
        // attach to any input queues: inspect only the isolated owner's GUI.
        var owners=Windows("MeaPetContextMenuHost",false);
        if(owners.Count!=1 || !Mine(popup) || !IsWindowVisible(popup)) return false;
        int ownerPid,popupPid;
        var thread=GetWindowThreadProcessId(owners[0],out ownerPid);
        if(thread==0 || ownerPid!=pet.Id || GetWindowThreadProcessId(popup,out popupPid)!=thread ||
            popupPid!=pet.Id) return false;
        var gui=new GuiInfo();
        gui.size=Marshal.SizeOf(typeof(GuiInfo));
        return GetGUIThreadInfo(thread,ref gui) && (gui.flags&0x14)!=0 &&
            (gui.menu==zero || Mine(gui.menu));
    }
    IntPtr WaitPopup(IntPtr target) {
        var stop=Stopwatch.StartNew();
        IntPtr previous=zero;
        int stable=0;
        while(stop.ElapsedMilliseconds<2800) {
            IntPtr found=zero;
            foreach(var hwnd in Windows("#32768",true)) {
                var m=Menu(hwnd);
                if(m==zero || GetMenuItemCount(m)<1) continue;
                if((target==zero ? Find(m,2001)>=0 : m==target) && Tracking(hwnd)) {
                    found=hwnd;
                    break;
                }
            }
            stable=found!=zero && found==previous?stable+1:0;
            if(stable>=3) return Require(found);
            previous=found;
            Thread.Sleep(40);
        }
        throw new TimeoutException(target==zero?"No ready root pet menu":"No ready appearance/size submenu");
    }
    void Key(IntPtr popup,IntPtr menu,int vk) {
        if(Menu(popup)!=menu || !Tracking(popup))
            throw new TimeoutException("Test popup changed before keyboard navigation");
        Post(popup,0x100,vk,(IntPtr)1);
    }
    void Highlight(IntPtr popup,IntPtr menu,int at,bool root) {
        Check(at>=0 && (Flags(menu,at)&3)==0,"Disabled or missing test menu entry");
        var stop=Stopwatch.StartNew();
        int unchanged=0;
        while(stop.ElapsedMilliseconds<2600) {
            int selected=Highlighted(menu);
            if(selected==at) {
                Thread.Sleep(65);
                if(Highlighted(menu)==at && Tracking(popup)) return;
                continue;
            }
            // Windows can expand a hovered sibling during the initial menu
            // animation. Its child would consume keys meant for the root.
            if(root && selected>=0) {
                var child=GetSubMenu(menu,selected);
                if(child!=zero) {
                    bool collapsed=false;
                    foreach(var sibling in Windows("#32768",true)) {
                        if(sibling==popup || Menu(sibling)!=child) continue;
                        Key(sibling,child,0x25); // Left
                        Thread.Sleep(90);
                        collapsed=true;
                        break;
                    }
                    if(collapsed) continue;
                }
            }
            // Follow the current highlight, including an initial selection
            // by the shell. Native navigation skips separators and gray items.
            // Some popup loops ignore Home before entering keyboard mode.
            // The first Down enters that mode even with no selection yet.
            Key(popup,menu,selected<at?0x28:0x26);
            for(int n=0;n<15;n++) {
                Thread.Sleep(20);
                if(Highlighted(menu)!=selected) break;
            }
            unchanged=Highlighted(menu)==selected?unchanged+1:0;
            if(unchanged>=3) break;
        }
        throw new TimeoutException("Keyboard highlight stalled in "+(root?"root":"child")+
            " menu: expected "+at+", found "+Highlighted(menu));
    }
    public object Choose(int command) {
        Check(command==2001 || command==2011 || command==2012 || command==2040 || command==2041 ||
              command==2042 || command==2043 || command==2044,"Not an appearance command");
        try {
            return ChooseOnce(command);
        } catch(TimeoutException) {
            // Only navigation before Enter can throw TimeoutException. Never
            // repeat an actual selection, a picker submission or a failed check.
            var stop=Stopwatch.StartNew();
            while(Windows("MeaPetContextMenuHost",false).Count!=0 || Windows("#32768",true).Count!=0) {
                if(stop.ElapsedMilliseconds>=1250) throw;
                Thread.Sleep(35);
            }
            Check(Windows("#32770",true).Count==0 && !FloatingVisible(),"Unexpected private modal after navigation");
            Thread.Sleep(180);
            return ChooseOnce(command);
        }
    }
    object ChooseOnce(int command) {
        RightClick();
        try {
            var root=WaitPopup(zero);
            var top=Menu(root);
            if(command==2001) {
                Highlight(root,top,Find(top,command),true);
                Check(GetMenuItemID(top,Highlighted(top))==2001,"Wrong command highlighted before opening panel");
                Key(root,top,13);
                return new {id=2001};
            }
            int parent=-1;
            IntPtr submenu=zero,looks=zero;
            for(int i=0;i<GetMenuItemCount(top);i++) {
                var child=GetSubMenu(top,i);
                if(child==zero) continue;
                if(Find(child,2040)>=0) looks=child;
                if(Find(child,command)>=0) {parent=i; submenu=child;}
            }
            Check(looks!=zero && submenu!=zero && parent>=0,"No appearance or size submenu on this build");
            bool sprite=Enabled(looks,2042), live=Enabled(looks,2043);
            Highlight(root,top,parent,true);
            Check(GetSubMenu(top,Highlighted(top))==submenu,"Wrong selected submenu");
            bool expanded=Windows("#32768",true).Exists(h=>h!=root && Menu(h)==submenu);
            if(!expanded) Key(root,top,0x27); // Right
            var popup=WaitPopup(submenu);
            int index=Find(submenu,command);
            Highlight(popup,submenu,index,false);
            Check(Highlighted(top)==parent && GetSubMenu(top,parent)==submenu &&
                Highlighted(submenu)==index && GetMenuItemID(submenu,index)==(uint)command &&
                Enabled(submenu,command),"Refusing to activate a different menu command");
            Key(popup,submenu,13);
            return new {id=command,hasSprite=sprite,hasLive2d=live};
        } catch {
            foreach(var owner in Windows("MeaPetContextMenuHost",false)) Post(owner,0x1f,0,zero);
            throw;
        }
    }
    public object State() {
        var petWindow=Pet();
        var r=Bounds(petWindow);
        var work=Work(petWindow);
        var dialogs=Windows("#32770",true);
        if(dialogs.Count==0) chosen=zero;
        bool picker=false;
        if(dialogs.Count==1 && chosen==zero) {
            var d=dialogs[0];
            picker=IsWindowEnabled(d) && Mine(GetDlgItem(d,1)) && Mine(GetDlgItem(d,2)) &&
                (Mine(GetDlgItem(d,0x47c)) || Mine(GetDlgItem(d,0x480)));
        }
        return new {
            bounds=new[]{r.x,r.y,r.right-r.x,r.bottom-r.y},picker=picker,dialogs=dialogs.Count,
            work=new[]{work.x,work.y,work.right,work.bottom},
            bubble=Windows("MeaPetSpeechBubbleClass",true).Count>0,
            menu=Windows("MeaPetContextMenuHost",false).Count>0
        };
    }
    public void MarkPicker(bool live) {
        var dialogs=Windows("#32770",true);
        Check(dialogs.Count==1 && chosen==zero && Mine(GetDlgItem(dialogs[0],1)) &&
            Mine(GetDlgItem(dialogs[0],2)) && IsWindowEnabled(dialogs[0]),"Wrong or repeated file picker");
        var caption=new StringBuilder(64);
        GetWindowText(Require(dialogs[0]),caption,caption.Capacity);
        Check(caption.ToString()==(live?"\u9009\u62e9 Live2D \u6a21\u578b":"\u9009\u62e9\u7acb\u7ed8"),
            "The dedicated appearance file dialog is not active");
        chosen=dialogs[0];
    }
}
