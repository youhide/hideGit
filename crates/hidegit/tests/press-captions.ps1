# Presses the buttons of hideGit's windows with the pointer, as a person does, and fails
# where one does not do what it is for. For windows.rs, which starts hideGit.
param([int]$Id)
$ErrorActionPreference = 'Stop'

Add-Type @'
using System;
using System.Collections.Generic;
using System.Runtime.InteropServices;
public static class Win {
    public struct Rect { public int Left, Top, Right, Bottom; }
    public struct Point { public int X, Y; }
    delegate bool Each(IntPtr window, IntPtr data);
    [DllImport("user32.dll")] static extern bool EnumWindows(Each each, IntPtr data);
    [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr window, out int id);
    [DllImport("user32.dll")] static extern bool GetClientRect(IntPtr window, out Rect rect);
    [DllImport("user32.dll")] static extern bool ClientToScreen(IntPtr window, ref Point point);
    [DllImport("user32.dll")] public static extern bool SetProcessDPIAware();
    [DllImport("user32.dll")] public static extern int GetDpiForWindow(IntPtr window);
    [DllImport("user32.dll")] public static extern bool IsWindow(IntPtr window);
    [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr window);
    [DllImport("user32.dll")] public static extern bool IsIconic(IntPtr window);
    [DllImport("user32.dll")] public static extern bool IsZoomed(IntPtr window);
    [DllImport("user32.dll")] public static extern bool ShowWindow(IntPtr window, int how);
    [DllImport("user32.dll")] public static extern bool SetWindowPos(
        IntPtr window, IntPtr after, int x, int y, int width, int height, uint flags);
    [DllImport("user32.dll")] public static extern bool SetCursorPos(int x, int y);
    [DllImport("user32.dll")] public static extern void mouse_event(
        uint flags, int x, int y, uint data, UIntPtr extra);
    [DllImport("user32.dll")] public static extern IntPtr SendMessage(
        IntPtr window, uint message, IntPtr w, IntPtr l);
    public static IntPtr[] Of(int process) {
        var found = new List<IntPtr>();
        EnumWindows((window, data) => {
            int id;
            GetWindowThreadProcessId(window, out id);
            Rect rect;
            GetClientRect(window, out rect);
            if (id == process && IsWindowVisible(window) && rect.Right > 100) found.Add(window);
            return true;
        }, IntPtr.Zero);
        return found.ToArray();
    }
    // What is seen of a window, on the screen.
    public static Rect Inside(IntPtr window) {
        Rect rect;
        GetClientRect(window, out rect);
        var at = new Point();
        ClientToScreen(window, ref at);
        return new Rect {
            Left = at.X, Top = at.Y, Right = at.X + rect.Right, Bottom = at.Y + rect.Bottom
        };
    }
}
'@
[void][Win]::SetProcessDPIAware()

function Wait-Until([string]$What, [scriptblock]$Is, [int]$Seconds = 15) {
    $end = (Get-Date).AddSeconds($Seconds)
    while (-not (& $Is)) {
        if ((Get-Date) -gt $end) {
            throw "not so after $Seconds seconds: $What (Windows was last told $script:said)"
        }
        Start-Sleep -Milliseconds 100
    }
    Write-Output "ok: $What"
}

function Press([int]$X, [int]$Y) {
    [void][Win]::SetCursorPos($X, $Y)
    Start-Sleep -Milliseconds 100
    [Win]::mouse_event(2, 0, 0, 0, [UIntPtr]::Zero)
    Start-Sleep -Milliseconds 50
    [Win]::mouse_event(4, 0, 0, 0, [UIntPtr]::Zero)
}

# Presses the button that is so many from the right, once Windows is told that it is one.
function Press-Caption([IntPtr]$Window, [string]$Name, [int]$FromRight, [int]$Down, [int]$Code) {
    $scale = [Win]::GetDpiForWindow($Window) / 96
    $inside = [Win]::Inside($Window)
    $x = [int]($inside.Right - (46 * $FromRight + 23) * $scale)
    $y = [int]($inside.Top + $Down * $scale)
    $place = [IntPtr](($y -shl 16) -bor ($x -band 0xffff))
    $script:turn = 0
    Wait-Until "Windows is told that $Name is at $x, $y" {
        # It answers for where the pointer last moved to.
        $script:turn = 1 - $script:turn
        [void][Win]::SetCursorPos($x + $script:turn, $y)
        Start-Sleep -Milliseconds 100
        $script:said = [int][Win]::SendMessage($Window, 0x84, [IntPtr]::Zero, $place)
        $script:said -eq $Code
    }
    Press $x $y
}

$process = Get-Process -Id $Id
$minimize, $maximize, $close = 8, 9, 20
$keep = 3 # Neither moved nor resized.
$topmost = [IntPtr](-1)

Wait-Until 'the window is open' { [Win]::Of($Id).Count -eq 1 } 60
$main = [Win]::Of($Id)[0]
[void][Win]::SetWindowPos($main, $topmost, 0, 0, 0, 0, $keep)

Press-Caption $main 'minimize' 2 26 $minimize
Wait-Until 'it is minimized' { [Win]::IsIconic($main) }
[void][Win]::ShowWindow($main, 9)
Wait-Until 'it is back' { -not [Win]::IsIconic($main) }

Press-Caption $main 'maximize' 1 26 $maximize
Wait-Until 'it is maximized' { [Win]::IsZoomed($main) }
Press-Caption $main 'restore' 1 26 $maximize
Wait-Until 'it is as it was' { -not [Win]::IsZoomed($main) }

# About is the first entry of the first menu.
$inside = [Win]::Inside($main)
$scale = [Win]::GetDpiForWindow($main) / 96
Press ([int]($inside.Left + 22 * $scale)) ([int]($inside.Top + 26 * $scale))
Start-Sleep -Milliseconds 500
Add-Type -AssemblyName System.Windows.Forms
foreach ($key in '{DOWN}', '{RIGHT}', '{ENTER}') {
    [System.Windows.Forms.SendKeys]::SendWait($key)
    Start-Sleep -Milliseconds 300
}
Wait-Until 'About is open' { [Win]::Of($Id).Count -eq 2 }
$about = [Win]::Of($Id) | Where-Object { $_ -ne $main }
[void][Win]::SetWindowPos($about, $topmost, 0, 0, 0, 0, $keep)
Press-Caption $about 'close in About' 0 16 $close
Wait-Until 'About is closed' { -not [Win]::IsWindow($about) }
if (-not [Win]::IsWindow($main)) { throw 'the main window closed with it' }

Press-Caption $main 'close' 0 26 $close
Wait-Until 'hideGit has ended' { $process.HasExited }
