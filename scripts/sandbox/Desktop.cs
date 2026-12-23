// Loaded by Guest.ps1 in the isolated desktop only.
using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.Runtime.InteropServices;
using System.Threading;

public static class Desktop {
    [StructLayout(LayoutKind.Sequential, CharSet=CharSet.Unicode)]
    struct Entry {
        public uint size, usage, pid;
        public UIntPtr heap;
        public uint module, threads, parent;
        public int priority;
        public uint flags;
        [MarshalAs(UnmanagedType.ByValTStr, SizeConst=260)] public string name;
    }
    [DllImport("kernel32.dll")] static extern IntPtr CreateToolhelp32Snapshot(uint flags, uint pid);
    [DllImport("kernel32.dll", CharSet=CharSet.Unicode)] static extern bool Process32First(IntPtr h, ref Entry e);
    [DllImport("kernel32.dll", CharSet=CharSet.Unicode)] static extern bool Process32Next(IntPtr h, ref Entry e);
    [DllImport("kernel32.dll")] static extern bool CloseHandle(IntPtr h);
    [DllImport("kernel32.dll")] public static extern uint SetErrorMode(uint flags);

    public static int[] Tree(int root) {
        var ids = new HashSet<int> {root};
        var parents = new Dictionary<int, int>();
        var h = CreateToolhelp32Snapshot(2,0);
        if (h == new IntPtr(-1)) throw new InvalidOperationException("Process snapshot failed");
        try {
            var e = new Entry {size=(uint)Marshal.SizeOf(typeof(Entry))};
            if (!Process32First(h,ref e)) throw new InvalidOperationException("Process list unavailable");
            do { parents[(int)e.pid] = (int)e.parent; } while (Process32Next(h,ref e));
        } finally { CloseHandle(h); }
        int previous;
        do {
            previous = ids.Count;
            foreach (var p in parents) if (ids.Contains(p.Value)) ids.Add(p.Key);
        } while (previous != ids.Count);
        return new List<int>(ids).ToArray();
    }

    delegate bool Callback(IntPtr hwnd, IntPtr value);
    [DllImport("user32.dll")] static extern bool EnumWindows(Callback f, IntPtr value);
    [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr h, out int owner);
    [DllImport("user32.dll")] static extern bool IsWindowVisible(IntPtr h);
    [DllImport("user32.dll")] static extern bool GetWindowRect(IntPtr h, out Rect r);
    [DllImport("user32.dll")] static extern IntPtr GetForegroundWindow();
    [DllImport("user32.dll")] static extern void keybd_event(byte key, byte scan, uint flags, UIntPtr extra);
    [DllImport("dwmapi.dll")] static extern int DwmGetWindowAttribute(IntPtr h, int attr, out int val, int size);
    struct Rect { public int left, top, right, bottom; }

    [DllImport("user32.dll")] static extern IntPtr MonitorFromRect(ref Rect r, uint flags);

    static IntPtr Panel(int pid) {
        var panel = IntPtr.Zero;
        EnumWindows(delegate(IntPtr h, IntPtr v) {
            int owner, cloaked;
            GetWindowThreadProcessId(h,out owner);
            if (owner != pid || !IsWindowVisible(h)) return true;
            Rect r;
            if (!GetWindowRect(h,out r) || r.right-r.left < 100 || r.bottom-r.top < 60) return true;
            if (DwmGetWindowAttribute(h,14,out cloaked,4) == 0 && cloaked != 0) return true;
            if (MonitorFromRect(ref r, 0) == IntPtr.Zero) return true;
            panel = h;
            return false;
        }, IntPtr.Zero);
        return panel;
    }

    public static bool Visible(int pid) { return Panel(pid) != IntPtr.Zero; }
    [DllImport("user32.dll")] static extern bool SetForegroundWindow(IntPtr h);
    public static void Focus(int pid) {
        var panel = Panel(pid);
        if (panel != IntPtr.Zero) SetForegroundWindow(panel);
    }

    public static bool Active(int pid) {
        int owner;
        GetWindowThreadProcessId(GetForegroundWindow(),out owner);
        return owner == pid;
    }

    // Start at the trigger key, without the normal 20 ms test typing delay.
    // The endpoint is a visible, uncloaked panel on a monitor, not DWM presentation.
    public static double OpenHistory(int pid) {
        if (Visible(pid)) throw new InvalidOperationException("History already visible");
        keybd_event(17,0,0,UIntPtr.Zero);
        var timer = Stopwatch.StartNew();
        keybd_event(192,0,0,UIntPtr.Zero);
        keybd_event(192,0,2,UIntPtr.Zero);
        keybd_event(17,0,2,UIntPtr.Zero);
        while (!Visible(pid)) {
            if (timer.ElapsedMilliseconds > 2500) return -1;
            if (timer.ElapsedMilliseconds < 50) Thread.Yield();
            else Thread.Sleep(5);
        }
        return Math.Round(timer.Elapsed.TotalMilliseconds, 3);
    }

    public static void Press(byte key, byte modifier) {
        if (modifier != 0) keybd_event(modifier,0,0,UIntPtr.Zero);
        keybd_event(key,0,0,UIntPtr.Zero);
        Thread.Sleep(20);
        keybd_event(key,0,2,UIntPtr.Zero);
        if (modifier != 0) keybd_event(modifier,0,2,UIntPtr.Zero);
    }
}
