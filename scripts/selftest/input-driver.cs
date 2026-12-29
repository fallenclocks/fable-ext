using System;
using System.Runtime.InteropServices;

/// Presses keys and moves the mouse for the overlay check, the way a keyboard and a mouse do:
/// Windows hands it to whatever window is in front, so check that it is the game first.
/// C# 5 only: Windows PowerShell 5.1 compiles this.
public static class FablexInput
{
    [StructLayout(LayoutKind.Sequential)]
    struct Rect { public int Left, Top, Right, Bottom; }
    [StructLayout(LayoutKind.Sequential)]
    struct Point { public int X, Y; }
    [StructLayout(LayoutKind.Sequential)]
    struct MouseInput { public int X, Y; public int Data; public uint Flags, Time; public IntPtr Extra; }
    [StructLayout(LayoutKind.Sequential)]
    struct KeyInput { public ushort Vk, Scan; public uint Flags, Time; public IntPtr Extra; }
    [StructLayout(LayoutKind.Explicit)]
    struct Either
    {
        [FieldOffset(0)] public MouseInput Mouse;
        [FieldOffset(0)] public KeyInput Key;
    }
    [StructLayout(LayoutKind.Sequential)]
    struct Input { public uint Type; public Either Data; }

    [DllImport("user32.dll")] static extern uint SendInput(uint count, Input[] inputs, int size);
    [DllImport("user32.dll")] static extern uint MapVirtualKey(uint code, uint kind);
    [DllImport("user32.dll")] static extern int GetSystemMetrics(int index);
    [DllImport("user32.dll")] static extern bool GetWindowRect(IntPtr window, out Rect rect);
    [DllImport("user32.dll")] static extern bool GetClientRect(IntPtr window, out Rect rect);
    [DllImport("user32.dll")] static extern bool ClientToScreen(IntPtr window, ref Point point);
    [DllImport("user32.dll")] static extern bool SetWindowPos(IntPtr window, IntPtr after, int x, int y, int width, int height, uint flags);
    [DllImport("user32.dll")] static extern IntPtr GetForegroundWindow();
    [DllImport("user32.dll")] static extern bool SetForegroundWindow(IntPtr window);
    [DllImport("user32.dll")] static extern IntPtr MonitorFromPoint(Point point, uint flags);
    [DllImport("user32.dll")] static extern IntPtr SetThreadDpiAwarenessContext(IntPtr context);

    /// Real pixels on scaled displays, for the thread that asks. Older Windows versions lack it.
    static void RealPixels()
    {
        try { SetThreadDpiAwarenessContext(new IntPtr(-4)); } catch (EntryPointNotFoundException) { }
    }

    [DllImport("kernel32.dll")] static extern uint SetThreadExecutionState(uint state);

    /// Keeps Windows from turning the screen off while the script runs, and turns it on now.
    /// PowerShell calls this from its own thread, which lives as long as the script.
    public static void KeepScreenOn(bool on)
    {
        // ES_CONTINUOUS, with ES_SYSTEM_REQUIRED and ES_DISPLAY_REQUIRED.
        SetThreadExecutionState(on ? 0x80000003u : 0x80000000u);
        if (on) { MoveBy(1, 0); MoveBy(-1, 0); }
    }

    public static bool InFront(IntPtr window) { return GetForegroundWindow() == window; }

    /// Asks Windows to put the window in front. Windows can refuse a program that nobody used
    /// just now; a tap of Alt counts as use.
    public static bool BringToFront(IntPtr window)
    {
        for (int i = 0; i < 10 && !InFront(window); i++)
        {
            if (!SetForegroundWindow(window)) { Key(0x12, true); Key(0x12, false); SetForegroundWindow(window); }
            System.Threading.Thread.Sleep(200);
        }
        return InFront(window);
    }

    static bool Send(Input input)
    {
        return SendInput(1, new[] { input }, Marshal.SizeOf(typeof(Input))) == 1;
    }

    static bool Key(ushort vk, bool down) { return Key(vk, (ushort)MapVirtualKey(vk, 0), down); }

    static bool Key(ushort vk, ushort scan, bool down)
    {
        var input = new Input();
        input.Type = 1;
        input.Data.Key.Vk = vk;
        input.Data.Key.Scan = scan;
        // Arrow keys carry the "extended" mark; without it they are the number pad.
        input.Data.Key.Flags = (vk >= 0x21 && vk <= 0x28 ? 1u : 0u) | (down ? 0u : 2u);
        return Send(input);
    }

    /// Presses and lets go of a key. False when Windows did not take it.
    public static bool Tap(int vk)
    {
        bool sent = Key((ushort)vk, true);
        System.Threading.Thread.Sleep(60);
        return Key((ushort)vk, false) && sent;
    }

    /// The key at a place on the keyboard, whatever letter it has there (0x29: left of 1).
    public static bool TapPlace(int scan)
    {
        ushort vk = (ushort)MapVirtualKey((uint)scan, 1);
        bool sent = Key(vk, (ushort)scan, true);
        System.Threading.Thread.Sleep(60);
        return Key(vk, (ushort)scan, false) && sent;
    }

    static bool Mouse(uint flags, int x, int y, int data)
    {
        var input = new Input();
        input.Data.Mouse.Flags = flags;
        input.Data.Mouse.X = x;
        input.Data.Mouse.Y = y;
        input.Data.Mouse.Data = data;
        return Send(input);
    }

    /// Moves the mouse by some steps, as a hand does.
    public static bool MoveBy(int x, int y) { return Mouse(0x0001, x, y, 0); }
    public static bool Wheel(int notches) { return Mouse(0x0800, 0, 0, notches * 120); }
    public static bool RightButton(bool down) { return Mouse(down ? 0x0008u : 0x0010u, 0, 0, 0); }

    /// Moves the mouse to a point of the desktop, in small steps.
    static bool MoveTo(Point to)
    {
        int left = GetSystemMetrics(76), top = GetSystemMetrics(77);
        int width = GetSystemMetrics(78), height = GetSystemMetrics(79);
        int x = (int)(((long)(to.X - left) * 65536 + 32768) / width);
        int y = (int)(((long)(to.Y - top) * 65536 + 32768) / height);
        return Mouse(0x0001 | 0x4000 | 0x8000, x, y, 0);
    }

    /// Moves the mouse into the window; x and y are parts of its size (0 to 1).
    public static bool MoveInside(IntPtr window, double x, double y)
    {
        RealPixels();
        Rect area;
        var corner = new Point();
        if (!GetClientRect(window, out area) || !ClientToScreen(window, ref corner)) { return false; }
        corner.X += (int)(area.Right * x);
        corner.Y += (int)(area.Bottom * y);
        return MoveTo(corner);
    }

    /// Moves the mouse out of the window, onto any monitor. False when the window covers them all.
    public static bool MoveOutside(IntPtr window)
    {
        RealPixels();
        Rect at;
        if (!GetWindowRect(window, out at)) { return false; }
        int middleX = (at.Left + at.Right) / 2, middleY = (at.Top + at.Bottom) / 2;
        foreach (int far in new[] { 200, 60, 20 })
        {
            foreach (var p in new[] {
                new Point { X = at.Right + far, Y = middleY }, new Point { X = at.Left - far, Y = middleY },
                new Point { X = middleX, Y = at.Top - far }, new Point { X = middleX, Y = at.Bottom + far } })
            {
                if (MonitorFromPoint(p, 0) != IntPtr.Zero) { return MoveTo(p); }
            }
        }
        return false;
    }

    /// The window's place: left, top, width, height.
    public static int[] Place(IntPtr window)
    {
        RealPixels();
        Rect at;
        return GetWindowRect(window, out at)
            ? new[] { at.Left, at.Top, at.Right - at.Left, at.Bottom - at.Top } : null;
    }

    public static bool SetPlace(IntPtr window, int[] place)
    {
        RealPixels();
        return SetWindowPos(window, IntPtr.Zero, place[0], place[1], place[2], place[3], 0x0014);
    }
}
