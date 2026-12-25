using System;
using System.Runtime.InteropServices;

/// Looks for FableExt's test panel in a picture of the game window (overlay scenario).
/// The panel has two lines in colours games hardly use next to each other: magenta above
/// green (SELFTEST_MARKS in crates/forzatech-bridge/src/overlay_layout.rs). Both lines hold
/// the same letters, so the second is the first again, a line lower. Pictures stay in memory
/// and only their pixels are counted.
/// C# 5 only: Windows PowerShell 5.1 compiles this.
public static class FablexScreenCheck
{
    [StructLayout(LayoutKind.Sequential)]
    struct Rect { public int Left, Top, Right, Bottom; }
    [StructLayout(LayoutKind.Sequential)]
    struct Point { public int X, Y; }
    [StructLayout(LayoutKind.Sequential)]
    struct BitmapInfo
    {
        public int Size, Width, Height;
        public short Planes, BitCount;
        public int Compression, SizeImage, XPelsPerMeter, YPelsPerMeter, ClrUsed, ClrImportant, Colors;
    }

    [DllImport("user32.dll")] static extern bool GetClientRect(IntPtr window, out Rect rect);
    [DllImport("user32.dll")] static extern bool ClientToScreen(IntPtr window, ref Point point);
    [DllImport("user32.dll")] static extern IntPtr GetDC(IntPtr window);
    [DllImport("user32.dll")] static extern int ReleaseDC(IntPtr window, IntPtr dc);
    [DllImport("user32.dll")] static extern bool PrintWindow(IntPtr window, IntPtr dc, uint flags);
    [DllImport("user32.dll")] static extern bool ShowWindowAsync(IntPtr window, int command);
    [DllImport("user32.dll")] static extern bool SetForegroundWindow(IntPtr window);
    [DllImport("user32.dll")] static extern bool IsIconic(IntPtr window);
    [DllImport("user32.dll")] static extern IntPtr SetThreadDpiAwarenessContext(IntPtr context);
    [DllImport("gdi32.dll")] static extern IntPtr CreateCompatibleDC(IntPtr dc);
    [DllImport("gdi32.dll")] static extern bool DeleteDC(IntPtr dc);
    [DllImport("gdi32.dll")] static extern IntPtr CreateDIBSection(IntPtr dc, ref BitmapInfo info, uint usage, out IntPtr bits, IntPtr section, uint offset);
    [DllImport("gdi32.dll")] static extern IntPtr SelectObject(IntPtr dc, IntPtr item);
    [DllImport("gdi32.dll")] static extern bool DeleteObject(IntPtr item);
    [DllImport("gdi32.dll")] static extern bool BitBlt(IntPtr to, int x, int y, int width, int height, IntPtr from, int fromX, int fromY, uint operation);

    /// "visible", "missing" or "unreadable" (no picture, or one colour everywhere).
    /// fromScreen: what the screen shows where the game is. Otherwise the picture Windows
    /// keeps of the game's window, even when another window covers it.
    public static string Look(IntPtr window, bool fromScreen)
    {
        int width, height;
        int[] pixels = Capture(window, fromScreen, out width, out height);
        return pixels == null ? "unreadable" : Judge(pixels, width, height);
    }

    /// The verdict for a picture: 0xRRGGBB pixels, row by row from the top.
    public static string Judge(int[] pixels, int width, int height)
    {
        bool oneColour = true;
        // The panel starts in the top left corner.
        int right = width / 2, bottom = height / 2;
        var magenta = new System.Collections.Generic.List<int>();
        var green = new bool[pixels.Length];
        for (int y = 0; y < height; y++)
        {
            for (int x = 0; x < width; x++)
            {
                int pixel = pixels[y * width + x] & 0xFFFFFF;
                if (pixel != (pixels[0] & 0xFFFFFF)) { oneColour = false; }
                if (y >= bottom || x >= right) { continue; }
                int r = pixel >> 16, g = (pixel >> 8) & 0xFF, b = pixel & 0xFF;
                // Relative, because HDR and colour filters change how bright they come out.
                if (r > 120 && b > 120 && g * 2 < Math.Min(r, b)) { magenta.Add(y * width + x); }
                if (g > 120 && Math.Max(r, b) * 2 < g) { green[y * width + x] = true; }
            }
        }
        if (oneColour) { return "unreadable"; }
        const int Enough = 40;
        // The game's own signs and lights can have either colour anywhere, so count only
        // magenta with green at one and the same distance below it.
        for (int lower = 1; lower <= height / 8; lower++)
        {
            int pairs = 0;
            foreach (int at in magenta)
            {
                int below = at + lower * width;
                if (below < green.Length && green[below] && ++pairs >= Enough) { return "visible"; }
            }
        }
        return "missing";
    }

    public static void Minimise(IntPtr window) { ShowWindowAsync(window, 6); }
    public static bool IsMinimised(IntPtr window) { return IsIconic(window); }
    public static void Restore(IntPtr window)
    {
        ShowWindowAsync(window, 9);
        SetForegroundWindow(window);
    }

    static int[] Capture(IntPtr window, bool fromScreen, out int width, out int height)
    {
        width = 0;
        height = 0;
        if (window == IntPtr.Zero || IsIconic(window)) { return null; }
        IntPtr oldContext = IntPtr.Zero;
        // Real pixels on scaled displays. Older Windows versions do not have it.
        try { oldContext = SetThreadDpiAwarenessContext(new IntPtr(-4)); } catch (EntryPointNotFoundException) { }
        IntPtr screen = GetDC(IntPtr.Zero);
        IntPtr memory = CreateCompatibleDC(screen);
        IntPtr bitmap = IntPtr.Zero;
        try
        {
            Rect rect;
            if (!GetClientRect(window, out rect) || rect.Right <= 0 || rect.Bottom <= 0) { return null; }
            var info = new BitmapInfo();
            info.Size = 40;
            info.Width = rect.Right;
            info.Height = -rect.Bottom; // top row first
            info.Planes = 1;
            info.BitCount = 32;
            IntPtr bits;
            bitmap = CreateDIBSection(screen, ref info, 0, out bits, IntPtr.Zero, 0);
            if (bitmap == IntPtr.Zero) { return null; }
            IntPtr before = SelectObject(memory, bitmap);
            bool ok;
            if (fromScreen)
            {
                var corner = new Point();
                ok = ClientToScreen(window, ref corner)
                    && BitBlt(memory, 0, 0, rect.Right, rect.Bottom, screen, corner.X, corner.Y, 0x00CC0020);
            }
            else
            {
                ok = PrintWindow(window, memory, 3); // client area only, with DirectX content
            }
            SelectObject(memory, before);
            if (!ok) { return null; }
            width = rect.Right;
            height = rect.Bottom;
            var pixels = new int[width * height];
            Marshal.Copy(bits, pixels, 0, pixels.Length);
            return pixels;
        }
        finally
        {
            if (bitmap != IntPtr.Zero) { DeleteObject(bitmap); }
            DeleteDC(memory);
            ReleaseDC(IntPtr.Zero, screen);
            if (oldContext != IntPtr.Zero) { SetThreadDpiAwarenessContext(oldContext); }
        }
    }
}
