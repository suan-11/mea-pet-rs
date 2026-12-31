// Win32-only checks, never global input or a desktop screenshot. The parent
// probe binds a temporary desktop and process pair before invoking these tests.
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
    public void CloseDraftPreview(){
        IntPtr h=ByKey("chat.preview.close");
        Check(ClassOf(h).ToLowerInvariant()=="button","Expected the private photo preview");
        Post(Require(h,panel),0x100,0x1b,IntPtr.Zero);
    }
    // Caller: exercise on the active test page, only after Tree() bound the panel.
    // track: overflow history. editor: >=20 short lines. combo: memory view at index 0.
    // focus: click the synthetic composer and select [2,7). selection: read only.
    public object Exercise(string action) {
        return new ControlExercise(this).Run(action);
    }
    public sealed class ExerciseTrack {
        public int home,limit,track,drag,wheelUp,wheelDown;
    }
    public sealed class ExerciseSelection {
        public bool focused;
        public int start,end,first,lines;
    }
    public sealed class ExerciseEditor {
        public int lines,track,drag,wheelUp,wheelDown,keyFirst;
        public ExerciseSelection selection;
    }
    public sealed class ExerciseCombo {
        public int initial,listCount,tentative,afterEsc,selected,itemHeight;
        public bool keyboardOpen,programmaticOpen,listBox;
    }
    sealed class ControlExercise {
        readonly NativePanelProbe p;
        readonly IntPtr root,flow;
        readonly uint thread,pid;
        readonly int dpi;
        const int Timeout=1200;
        const uint Drop=0x14f,Dropped=0x157,Selected=0x147;
        [StructLayout(LayoutKind.Sequential)] struct Gui {
            public int size;
            public uint flags;
            public IntPtr active,focus,capture,menu,moving,caret;
            public Rect caretRect;
        }
        [StructLayout(LayoutKind.Sequential)] struct Combo {
            public int size;
            public Rect item,button;
            public uint state;
            public IntPtr host,edit,list;
        }
        [DllImport("kernel32.dll")] static extern uint GetCurrentThreadId();
        [DllImport("user32.dll")] static extern IntPtr GetThreadDesktop(uint tid);
        [DllImport("user32.dll",CharSet=CharSet.Unicode)]
        static extern bool GetUserObjectInformation(IntPtr h,int index,StringBuilder s,uint length,out uint used);
        [DllImport("user32.dll",CharSet=CharSet.Unicode)]
        static extern IntPtr FindWindowEx(IntPtr parent,IntPtr after,string cls,string title);
        [DllImport("user32.dll")] static extern bool GetGUIThreadInfo(uint tid,ref Gui info);
        [DllImport("user32.dll")] static extern IntPtr GetWindow(IntPtr h,uint relation);
        [DllImport("user32.dll",EntryPoint="SendMessageTimeoutW",ExactSpelling=true)]
        static extern IntPtr SendCombo(IntPtr h,uint msg,IntPtr wp,ref Combo data,uint flags,uint ms,out IntPtr result);
        [DllImport("user32.dll",EntryPoint="SendMessageTimeoutW",ExactSpelling=true)]
        static extern IntPtr SendItem(IntPtr h,uint msg,IntPtr wp,ref Rect data,uint flags,uint ms,out IntPtr result);
        static bool Private() {
            uint used;
            var name=new StringBuilder(128);
            return GetUserObjectInformation(GetThreadDesktop(GetCurrentThreadId()),2,name,256,out used) &&
                   Regex.IsMatch(name.ToString(),@"^MeaSuite[0-9a-fA-F]{32}$");
        }
        static string Lab(string path,string file) {
            string exe=Path.GetFullPath(path);
            Check(String.Equals(Path.GetFileName(exe),file,StringComparison.OrdinalIgnoreCase),"Unexpected test executable");
            string dir=Path.GetDirectoryName(exe);
            if(String.Equals(Path.GetFileName(dir),"bin",StringComparison.OrdinalIgnoreCase)) dir=Path.GetDirectoryName(dir);
            Check(Regex.IsMatch(dir,@"(?i)\\\.dev\\mea-native-[a-z0-9_-]{6}$"),"Expected isolated native test profile");
            return dir;
        }
        public ControlExercise(NativePanelProbe probe) {
            p=probe;
            Check(Private() && p.panel!=null && !p.panel.HasExited && !p.desktop.HasExited,"Bind isolated panel first");
            string dir=Lab(p.desktop.MainModule.FileName,"meapet-desktop.exe");
            Check(String.Equals(dir,Lab(p.panel.MainModule.FileName,"meapet-native-panel.exe"),StringComparison.OrdinalIgnoreCase) &&
                  String.Equals(p.panel.MainModule.FileName,p.panelPath,StringComparison.OrdinalIgnoreCase),"Unexpected panel binding");
            root=p.Main();
            flow=p.Require(FindWindowEx(root,IntPtr.Zero,"MeaPetNativeFlow",null),p.panel);
            uint owner;
            thread=GetWindowThreadProcessId(root,out owner);
            pid=(uint)p.PanelPid;
            Check(thread!=0 && pid!=0 && owner==pid,"Not the bound private panel");
            dpi=Math.Max(96,(int)GetDpiForWindow(root));
            Safe(flow);
        }
        bool Own(IntPtr h) {
            uint owner;
            return h!=IntPtr.Zero && GetWindowThreadProcessId(h,out owner)==thread && owner==pid;
        }
        IntPtr Safe(IntPtr h) {
            Check(Private() && !p.desktop.HasExited && !p.panel.HasExited && Own(root) && Own(flow) &&
                  IsWindowVisible(root) && IsWindowEnabled(root) && GetParent(flow)==root &&
                  Own(h) && IsWindowVisible(h) && IsWindowEnabled(h),"Private control hidden, modal or replaced");
            return h;
        }
        Gui ThreadState() {
            Safe(root);
            var g=new Gui();g.size=Marshal.SizeOf(typeof(Gui));
            Check(GetGUIThreadInfo(thread,ref g),"Cannot verify private thread state");
            return g;
        }
        Rect Client(IntPtr h) {
            Rect r;
            Check(GetClientRect(Safe(h),out r) && r.right>D(24) && r.bottom>D(8),"Invalid private control bounds");
            return r;
        }
        int D(int dp) {return (dp*dpi+48)/96;}
        static IntPtr At(int x,int y) {return (IntPtr)((x&65535)|(y<<16));}
        int Ask(IntPtr h,uint msg,int wp=0,int lp=0) {
            IntPtr result;
            Check(Send(Safe(h),msg,(IntPtr)wp,(IntPtr)lp,2,450,out result)!=IntPtr.Zero,
                  "Control query timed out: 0x"+msg.ToString("x"));
            return unchecked((int)result.ToInt64());
        }
        static void Wait(string label,Func<bool> predicate) {
            var sw=Stopwatch.StartNew();
            do {
                if(predicate()) return;
                System.Threading.Thread.Sleep(12);
            } while(sw.ElapsedMilliseconds<Timeout);
            throw new TimeoutException("Control state not reached: "+label);
        }
        static int ReadUntil(string label,Func<int> read,Func<int,bool> test) {
            int value=-1;
            try {Wait(label,()=>test(value=read()));}
            catch(TimeoutException){throw new TimeoutException(label+" last="+value);}
            return value;
        }
        void KeyDown(IntPtr h,int key) {
            Post(Safe(h),0x100,key,(IntPtr)1);
        }
        void Wheel(IntPtr h,int direction) {
            Post(Safe(h),0x20a,(120*direction)<<16,IntPtr.Zero);
        }
        void ClickAt(IntPtr h,int x,int y) {
            var r=Client(h);
            Check(x>=0 && x<r.right && y>=0 && y<r.bottom,"Click outside private control");
            Post(Safe(h),0x201,1,At(x,y));
            Post(Safe(h),0x202,0,At(x,y));
        }
        int Drag(IntPtr h,int x,int from,int to,Func<int> read) {
            var r=Client(h);
            Check(x>=0 && x<r.right && from>0 && to>from && to<r.bottom,"Invalid thumb coordinates");
            Check(read()==0,"Drag must start at the top");
            Post(Safe(h),0x201,1,At(x,from));
            int result;
            try {
                Wait("thumb captured by the target",()=>ThreadState().capture==h);
                Check(read()==0,"Initial thumb press unexpectedly paged");
                Post(Safe(h),0x200,1,At(x,(from+to)/2));
                ReadUntil("thumb moved while captured",read,v=>v>0);
                Post(Safe(h),0x200,1,At(x,to));
                System.Threading.Thread.Sleep(38);
                result=read();
            } finally {
                if(Own(h) && IsWindowVisible(h)) Post(Safe(h),0x202,0,At(x,to));
            }
            Wait("thumb release",()=>ThreadState().capture!=h);
            Check(result>0,"Dragged thumb returned to top");
            return read();
        }
        int Offset() {
            long value=GetProp(Safe(flow),"MeaPet.ScrollPosPlusOne").ToInt64();
            Check(value>0 && value<=Int32.MaxValue,"Missing MeaPet.ScrollPosPlusOne on the page area");
            return (int)value-1;
        }
        int Home() {
            KeyDown(flow,0x24);
            return ReadUntil("page Home",Offset,v=>v==0);
        }
        ExerciseTrack Track() {
            var r=Client(flow);
            int x=r.right-D(8),bottom=r.bottom-D(7);
            var result=new ExerciseTrack();
            result.home=Home();
            KeyDown(flow,0x23);
            result.limit=ReadUntil("page End (needs long history)",Offset,v=>v>0);
            Home();
            ClickAt(flow,x,bottom);
            result.track=ReadUntil("page track click",Offset,v=>v>0 && v<=result.limit);
            Home();
            result.drag=Drag(flow,x,D(12),bottom,Offset);
            Check(result.drag==result.limit,"Thumb did not reach the page bottom");
            Wheel(flow,1);
            result.wheelUp=ReadUntil("page wheel up",Offset,v=>v<result.drag);
            Wheel(flow,-1);
            result.wheelDown=ReadUntil("page wheel down",Offset,v=>v==result.limit);
            return result;
        }
        IntPtr Composer() {
            var h=Safe(p.ByKey("composer"));
            Check(String.Equals(ClassOf(h),"Edit",StringComparison.OrdinalIgnoreCase) &&
                (GetWindowLong(h,-16)&0x24)==4,"Expected plain multiline synthetic composer");
            return h;
        }
        ExerciseSelection Selection(IntPtr h) {
            int sel=Ask(h,0xb0); // EM_GETSEL packed endpoints, no text or cross-process pointers
            Check(sel!=-1,"Use a synthetic selection shorter than 65535 UTF-16 units");
            return new ExerciseSelection {
                focused=ThreadState().focus==h,start=sel&65535,end=(sel>>16)&65535,
                first=Ask(h,0xce),lines=Ask(h,0xba)
            };
        }
        void AssertSelection(IntPtr h) {
            var s=Selection(h);
            Check(s.start==2 && s.end==7,"Synthetic [2,7) selection was changed");
        }
        ExerciseSelection Focus(IntPtr h) {
            // A queued mouse-up could otherwise arrive after EM_SETSEL and reset
            // the selection when the editor already had focus on entry.
            if(ThreadState().focus!=h) {
                Client(h);
                int point=At(D(14),D(7)).ToInt32();
                Ask(h,0x201,1,point);
                Ask(h,0x202,0,point);
            }
            Wait("composer focused and click complete",()=>{
                var gui=ThreadState();
                return gui.focus==h && gui.capture!=h;
            });
            Ask(h,0xb1,2,7);
            AssertSelection(h);
            return Selection(h);
        }
        void Top(IntPtr h,int lines) {
            Ask(h,0xb6,0,-lines); // EM_LINESCROLL
            ReadUntil("composer top",()=>Ask(h,0xce),v=>v==0);
        }
        ExerciseEditor Editor() {
            var h=Composer();
            var s=Focus(h);
            Check(s.lines>=20,"Pre-fill the synthetic composer with at least 20 short lines");
            var output=new ExerciseEditor {lines=s.lines};
            Func<int> first=()=>Ask(h,0xce);
            Top(h,s.lines);
            var r=Client(h);
            int x=r.right-D(6),bottom=r.bottom-D(3);
            ClickAt(h,x,bottom);
            output.track=ReadUntil("editor track",first,v=>v>0);
            AssertSelection(h);
            Top(h,s.lines);
            output.drag=Drag(h,x,D(5),bottom,first);
            AssertSelection(h);
            Wheel(h,1);
            output.wheelUp=ReadUntil("editor wheel up",first,v=>v>=0 && v<output.drag);
            Wheel(h,-1);
            output.wheelDown=ReadUntil("editor wheel down",first,v=>v>output.wheelUp);
            AssertSelection(h);
            Top(h,s.lines);
            Ask(h,0xb1,0,0);
            KeyDown(h,0x22); // VK_NEXT, targeted at EDIT, never Enter or a clipboard command
            output.keyFirst=ReadUntil("editor PageDown",first,v=>v>0);
            var page=Selection(h);
            Check(page.end>0 && page.start==page.end,"PageDown did not advance the caret");
            Top(h,s.lines);
            Ask(h,0xb1,2,7);
            AssertSelection(h);
            output.selection=Selection(h);
            Check(output.selection.lines==s.lines,"Line count unexpectedly changed");
            return output;
        }
        IntPtr View() {
            var h=Safe(p.ByKey("view"));
            Check(String.Equals(ClassOf(h),"ComboBox",StringComparison.OrdinalIgnoreCase),"Expected memory view selector");
            // Do not operate on a same-key selector on another page.
            Safe(p.ByKey("reload"));
            Safe(p.ByKey("settings"));
            return h;
        }
        IntPtr ListOf(IntPtr host) {
            Wait("memory drop-down is open",()=>Ask(host,Dropped)!=0);
            var info=new Combo();info.size=Marshal.SizeOf(typeof(Combo));
            IntPtr result;
            Check(SendCombo(Safe(host),0x164,IntPtr.Zero,ref info,2,500,out result)!=IntPtr.Zero &&
                  result!=IntPtr.Zero && info.host==host,"CB_GETCOMBOBOXINFO failed");
            var h=Safe(info.list);
            Check(String.Equals(ClassOf(h),"ListBox",StringComparison.OrdinalIgnoreCase) &&
                  GetWindow(h,4)==root,"Expected a private memory LISTBOX owned by this panel");
            return h;
        }
        Rect SecondItem(IntPtr list) {
            Rect rect=new Rect();
            IntPtr result;
            Check(SendItem(Safe(list),0x198,(IntPtr)1,ref rect,2,500,out result)!=IntPtr.Zero &&
                  result.ToInt64()>0,"LB_GETITEMRECT failed");
            var bounds=Client(list);
            Check(rect.x>=0 && rect.y>=0 && rect.right<=bounds.right && rect.bottom<=bounds.bottom &&
                  rect.right>rect.x && rect.bottom>rect.y,"Second memory option is outside the popup");
            return rect;
        }
        ExerciseCombo ComboTest() {
            var host=View();
            var result=new ExerciseCombo {initial=Ask(host,Selected),listCount=Ask(host,0x146)};
            Check(result.initial==0 && result.listCount>=2 && Ask(host,Dropped)==0,
                "Begin with the memory selector closed at index zero");
            try {
                KeyDown(host,0x73); // VK_F4 via the real panel message loop
                var list=ListOf(host);
                result.keyboardOpen=true;
                result.listBox=true;
                Check(Ask(list,0x18b)==result.listCount,"List and selector counts differ");
                var rect=SecondItem(list);
                result.itemHeight=rect.bottom-rect.y;
                KeyDown(list,0x28);
                result.tentative=ReadUntil("tentative memory cursor",()=>Ask(list,0x188),v=>v==1);
                Check(Ask(host,Selected)==0 && Ask(host,Dropped)!=0,"Keyboard preview committed too early");
                // Only the verified, owned list for this fixture's memory view.
                // Draw its client area, never query the visible desktop.
                var file=Path.Combine(Path.GetDirectoryName(p.panelPath),"flow-choices.png");
                var box=Client(list);
                Check(!File.Exists(file) && box.right>=80 && box.bottom>=48 &&
                      box.right<=3000 && box.bottom<=1800,"Unexpected selector capture");
                using(var image=new Bitmap(box.right,box.bottom,PixelFormat.Format24bppRgb)){
                    Wait("memory selector printed a painted surface",()=>{
                        using(var canvas=Graphics.FromImage(image)){
                            canvas.Clear(Color.Magenta);
                            var dc=canvas.GetHdc();
                            try { Check(PrintWindow(Safe(list),dc,0),"Selector preview failed"); }
                            finally { canvas.ReleaseHdc(dc); }
                        }
                        var colors=new HashSet<int>();
                        for(int py=4;py<box.bottom-4;py+=3) for(int px=5;px<box.right-5;px+=4)
                            colors.Add(image.GetPixel(px,py).ToArgb());
                        return colors.Count>6;
                    });
                    image.Save(file,ImageFormat.Png);
                }
                // Esc only goes to the bound, still-open list. Never to the panel.
                KeyDown(list,0x1b);
                Wait("Esc closed the memory list",()=>Ask(host,Dropped)==0);
                result.afterEsc=Ask(host,Selected);
                Check(result.afterEsc==result.initial,"Esc changed the committed memory view");
                Check(Ask(host,Drop,1)!=0,"CB_SHOWDROPDOWN rejected");
                list=ListOf(host);
                result.programmaticOpen=true;
                rect=SecondItem(list);
                int x=(rect.x+rect.right)/2,y=(rect.y+rect.bottom)/2;
                Check(Ask(list,0x1a9,0,At(x,y).ToInt32())==1,"The requested point is not memory option 1");
                ClickAt(list,x,y);
                Wait("memory list closed after selecting index 1",()=>!Own(list) || !IsWindowVisible(list));
                System.Threading.Thread.Sleep(100);
                host=View();
                result.selected=Ask(host,Selected);
                Check(result.selected==1 && Ask(host,Dropped)==0,"Selection did not persist in the memory selector");
                return result;
            } finally {
                if(Own(host) && IsWindowVisible(host) && IsWindowEnabled(host) &&
                   GetProp(host,KeyPrefix+"view")!=IntPtr.Zero && Ask(host,Dropped)!=0) Ask(host,Drop,0);
            }
        }
        // Exercise a real mouse selection on the most recent *synthetic*
        // response. No WM_COPY or access to the system clipboard.
        ExerciseSelection Bubble(bool dismiss) {
            const string Echo="\u6536\u5230\uff0c\u5408\u6210\u56de\u58f0";
            var visible=Bounds(flow);
            var target=IntPtr.Zero;
            var lowest=visible.y-1;
            EnumChildWindows(flow,delegate(IntPtr h,IntPtr param) {
                if(Own(h) && IsWindowVisible(h) && GetParent(h)==flow &&
                    ClassOf(h).ToLowerInvariant()=="static" && p.Text(h,p.panel)==Echo) {
                    var b=Bounds(h);
                    if(b.y>lowest && b.bottom<=visible.bottom) {target=h;lowest=b.y;}
                }
                return true;
            },IntPtr.Zero);
            var host=Safe(target);
            if(!dismiss) Post(host,0x201,1,At(D(14),D(17)));
            IntPtr child=IntPtr.Zero;
            Wait("read-only selection in the reply",()=>{
                child=FindWindowEx(host,IntPtr.Zero,"Edit",null);
                return Own(child) && ThreadState().focus==child && IsWindowVisible(child);
            });
            Check((GetWindowLong(Safe(child),-16)&0x820)==0x800 && p.Text(child,p.panel)==Echo,"Expected read-only fixture text");
            if(dismiss) {
                KeyDown(child,0x1b);
                Wait("Escape returned to composer",()=>!Own(child) && ThreadState().focus==Composer());
                return Selection(Composer());
            }
            var r=Client(child);
            Post(child,0x200,1,At(r.right-D(3),D(10)));
            Post(child,0x202,0,At(r.right-D(3),D(10)));
            Wait("drag selected response",()=>ThreadState().capture!=child && Selection(child).end>Selection(child).start);
            return Selection(child);
        }
        object Reading(string command) {
            var h=Composer();
            if(command=="send-once") {
                const string Line="\u5468\u672b\u60f3\u6cbf\u6cb3\u6563\u6b65";
                Check(p.Text(h,p.panel).StartsWith(Line) && ThreadState().focus==h,"Expected the focused synthetic walking request");
                Safe(p.ByKey("send"));
                KeyDown(h,0x0d);
                Post(h,0x100,0x0d,(IntPtr)0x40000001); // held-key repeat
                return true;
            }
            if(command=="page-up"){
                int y=Offset();
                Check(Selection(h).lines==1 && ThreadState().focus==h,"Expected the single-line test draft");
                KeyDown(h,0x21);
                return ReadUntil("page up while writing",Offset,v=>v<y);
            }
            IntPtr msg=IntPtr.Zero;
            EnumChildWindows(flow,delegate(IntPtr target,IntPtr param) {
                if(Own(target) && IsWindowVisible(target) && GetParent(target)==flow &&
                   ClassOf(target).ToLowerInvariant()=="static" &&
                   p.Text(target,p.panel).Contains("\u5468\u516d\u7684\u6cb3\u8fb9\u6563\u6b65")) msg=target;
                return true;
            },IntPtr.Zero);
            var box=Client(Safe(msg));
            if(command=="hover"){
                // Hold the icon for the isolated capture. WM_CANCELMODE only,
                // never deliver button-up and never touch a clipboard.
                var spot=At(box.right-D(15),D(17));
                Post(msg,0x200,0,spot);
                Post(msg,0x201,1,spot);
                Wait("copy glyph pressed",()=>ThreadState().capture==msg);
                return true;
            }
            if(command=="cancel-copy"){
                Post(msg,0x1f,0,IntPtr.Zero);
                Wait("copy press cancelled",()=>ThreadState().capture!=msg);
                return true;
            }
            Post(msg,0x2a3,0,IntPtr.Zero);
            if(command=="rich")Post(msg,0x201,1,At(D(16),D(16)));
            IntPtr child=IntPtr.Zero;
            Wait("reading selected text",()=>{
                child=FindWindowEx(msg,IntPtr.Zero,"Edit",null);
                return Own(child) && IsWindowVisible(child) && ThreadState().focus==child;
            });
            Check((GetWindowLong(Safe(child),-16)&0x820)==0x800 &&
                p.Text(child,p.panel).Replace("\r\n","\n")==p.Text(msg,p.panel).Replace("\r\n","\n"),"Expected the original source under selection");
            if(command=="rich-escape"){
                KeyDown(child,0x1b);
                Wait("return to input",()=>!Own(child)&&ThreadState().focus==h);
                return Selection(h);
            }
            var r=Client(child);
            Post(child,0x200,1,At(Math.Min(r.right-D(3),D(220)),D(53)));
            Post(child,0x202,0,At(Math.Min(r.right-D(3),D(220)),D(53)));
            Wait("select multiple lines",()=>ThreadState().capture!=child && Selection(child).end-Selection(child).start>10);
            return Selection(child);
        }
        public object Run(string action) {
            switch(action) {
                case "send-once":case "page-up":case "hover":case "cancel-copy":case "rich":case "rich-escape":return Reading(action);
                case "bubble":return Bubble(false);
                case "bubble-escape":return Bubble(true);
                case "track":return Track();
                case "editor":return Editor();
                case "combo":return ComboTest();
                case "focus":return Focus(Composer());
                case "selection":return Selection(Composer());
                default:throw new ArgumentException("Unknown private control exercise");
            }
        }
    }

    public int ReadPosition(string action) {
        var main=Main();
        var flow=Require(NativeChild(main,"MeaPetNativeFlow"),panel);
        Check(Path.GetFileName(panelPath)=="meapet-native-panel.exe","This exercise requires the built native panel");
        if(action=="up") Post(flow,0x020a,120<<16,IntPtr.Zero);
        else if(action=="down") Post(flow,0x020a,-120<<16,IntPtr.Zero);
        else if(action=="begin") Post(flow,0x100,0x24,IntPtr.Zero);
        else if(action=="end") Post(flow,0x100,0x23,IntPtr.Zero);
        else Check(action=="read","bad read operation");
        return (int)GetProp(flow,"MeaPet.ScrollPosPlusOne").ToInt64()-1;
    }
    IntPtr NativeChild(IntPtr parent,string cls) {
       IntPtr root=IntPtr.Zero;
       EnumChildWindows(parent,delegate(IntPtr child,IntPtr unused){
           if(!Mine(child,panel)||!IsWindowVisible(child)||ClassOf(child)!=cls)return true;
           root=child;return false;
       },IntPtr.Zero);
       return root;
    }
    public object LoopSizes(){
        var win=Main();
        var edit=ByKey("composer");var nav=ByKey("nav.chat");
        int dpi=(int)GetDpiForWindow(win);
        var r=Bounds(win); Rect c; Check(GetClientRect(win,out c),"client");
        int h=r.bottom-r.y;
        int w=r.right-r.x;
        int extra=w-c.right;
        var sizes=new HashSet<int>();
        int steps=60, req=0;
        var clock=Stopwatch.StartNew();
        try{
             Post(win,0x231,0,IntPtr.Zero);
             System.Threading.Thread.Sleep(30);
             for(int i=0;i<steps;i++){
                 int target=w-Math.Min((int)(435*dpi/96),c.right-370*dpi/96)*(i<30?i:59-i)/29;
                 Check(SetWindowPos(Require(win,panel),IntPtr.Zero,0,0,target,h,0x4016),"set size");
                 req++;
                 System.Threading.Thread.Sleep(16);
                 var er=Bounds(Require(edit,panel));sizes.Add(er.right-er.x);
                 Require(nav,panel);
             }
        }finally{
            Post(win,0x232,0,IntPtr.Zero);
        }
        long elapsed=clock.ElapsedMilliseconds;
        System.Threading.Thread.Sleep(350);
        Rect now; Check(GetClientRect(win,out now) && now.right+extra==w,"not restored");
        return new {posted=req,distinctEditorWidths=sizes.Count,sampledOverMs=elapsed,
                    sameComposer=ByKey("composer")==edit,sameNav=ByKey("nav.chat")==nav};
    }
    public object ModalShotAndCancel(string path) {
       var main=Main();
       var modal=Require(Top(panel,"#32770"),panel);
       Check(!IsWindowEnabled(main) && IsWindowEnabled(modal) && Child(modal,6) && Child(modal,7) &&
         Child(modal,101) && !Child(modal,1) && !Child(modal,0x47c) &&
         ClassOf(GetDlgItem(modal,101)).ToLowerInvariant()=="edit" &&
         Path.GetDirectoryName(path)==Path.GetDirectoryName(panelPath) && !File.Exists(path) &&
         Regex.IsMatch(Path.GetFileName(path),"^prompt-(light|dark)\\.png$"),"Unsafe prompt kind or path");
       var b=Bounds(modal);
       int w=b.right-b.x,h=b.bottom-b.y;
       Check(w>=160&&h>=90&&w<=2200&&h<=1600,"prompt is the wrong size");
       using(var img=new Bitmap(w,h,PixelFormat.Format24bppRgb)){
          using(var gr=Graphics.FromImage(img)){
            var dc=gr.GetHdc();
            try{ Check(PrintWindow(Require(modal,panel),dc,2),"no modal snapshot"); }
            finally{gr.ReleaseHdc(dc);}
          }
          img.Save(path,ImageFormat.Png);
       }
       Post(Require(modal,panel),0x10,0,IntPtr.Zero);
       return new {width=w,height=h};
    }

}
