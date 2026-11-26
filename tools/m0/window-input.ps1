# 往 crosvm 的宿主窗口投递鼠标手势，并记录窗口几何与前后画面。
#
# 前提：VMM 用 `vmm/crosvm/run-direct.ps1 -WindowTouch` 启动，客机里才会有
# “Crosvm Virtio Multitouch Touchscreen”这块事件设备；没有它，窗口里的手势没有出口。
# 还需要一个可交互的桌面会话，crosvm 的窗口是前台窗口。
#
# 用法：
#   .\tools\m0\window-input.ps1 -Before .m0\shots\win-before.png -After .m0\shots\win-after.png
#   .\tools\m0\window-input.ps1 -SendInput      # 用 SetCursorPos + mouse_event，而不是 PostMessage
param(
    [string]$Before,
    [string]$After,
    [switch]$SendInput
)
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Drawing
Add-Type @"
using System;
using System.Runtime.InteropServices;
using System.Text;

public class WinProbe
{
    public delegate bool EnumWindowsProc(IntPtr hwnd, IntPtr lParam);
    [DllImport("user32.dll")] public static extern bool EnumWindows(EnumWindowsProc cb, IntPtr lParam);
    [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr hwnd, out uint pid);
    [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr hwnd);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern int GetClassNameW(IntPtr hwnd, StringBuilder s, int max);
    [DllImport("user32.dll")] public static extern bool GetClientRect(IntPtr hwnd, out RECT rect);
    [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr hwnd, out RECT rect);
    [DllImport("user32.dll")] public static extern bool PrintWindow(IntPtr hwnd, IntPtr hdc, uint flags);
    [DllImport("user32.dll")] public static extern bool PostMessageW(IntPtr hwnd, uint msg, IntPtr wParam, IntPtr lParam);
    [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr hwnd);
    [DllImport("user32.dll")] public static extern bool ShowWindow(IntPtr hwnd, int cmd);
    [DllImport("user32.dll")] public static extern IntPtr SetCursorPos(int x, int y);
    [DllImport("user32.dll")] public static extern void mouse_event(uint flags, int dx, int dy, uint data, UIntPtr extra);
    [DllImport("user32.dll")] public static extern bool SystemParametersInfoW(uint a, uint b, out RECT c, uint d);
    [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();

    public struct RECT { public int Left, Top, Right, Bottom; }

    public static IntPtr FindCrosvmWindow()
    {
        IntPtr best = IntPtr.Zero;
        int bestArea = 0;
        EnumWindows(delegate (IntPtr hwnd, IntPtr lparam)
        {
            var sb = new StringBuilder(256);
            GetClassNameW(hwnd, sb, sb.Capacity);
            if (!sb.ToString().StartsWith("CROSVM")) return true;
            if (!IsWindowVisible(hwnd)) return true;
            RECT r; GetWindowRect(hwnd, out r);
            int area = (r.Right - r.Left) * (r.Bottom - r.Top);
            if (area > bestArea) { bestArea = area; best = hwnd; }
            return true;
        }, IntPtr.Zero);
        return best;
    }

    public static int LP(int x, int y) { return (y << 16) | (x & 0xFFFF); }
}
"@

$hwnd = [WinProbe]::FindCrosvmWindow()
if ($hwnd -eq [IntPtr]::Zero) { throw '没有找到可见的 CROSVM 窗口' }

$wr = New-Object WinProbe+RECT
$cr = New-Object WinProbe+RECT
$work = New-Object WinProbe+RECT
[void][WinProbe]::GetWindowRect($hwnd, [ref]$wr)
[void][WinProbe]::GetClientRect($hwnd, [ref]$cr)
[void][WinProbe]::SystemParametersInfoW(0x0030, 0, [ref]$work, 0)
$cw = $cr.Right - $cr.Left
$ch = $cr.Bottom - $cr.Top
Write-Host ("窗口 {0}：rect=({1},{2}) {3}x{4}，client {5}x{6}，工作区 {7}x{8}" -f `
    $hwnd, $wr.Left, $wr.Top, ($wr.Right - $wr.Left), ($wr.Bottom - $wr.Top), $cw, $ch,
    ($work.Right - $work.Left), ($work.Bottom - $work.Top))
Write-Host ("前台窗口：{0}" -f [WinProbe]::GetForegroundWindow())

function Save-Shot([string]$path) {
    if (-not $path) { return }
    $bmp = New-Object System.Drawing.Bitmap($cw, $ch)
    $g = [System.Drawing.Graphics]::FromImage($bmp)
    $hdc = $g.GetHdc()
    $ok = [WinProbe]::PrintWindow($hwnd, $hdc, 2)
    $g.ReleaseHdc($hdc); $g.Dispose()
    $bmp.Save($path, [System.Drawing.Imaging.ImageFormat]::Png)
    $sum = 0.0; $n = 0
    for ($y = 0; $y -lt $ch; $y += 12) {
        for ($x = 0; $x -lt $cw; $x += 12) {
            $c = $bmp.GetPixel($x, $y); $sum += ($c.R + $c.G + $c.B) / 3.0; $n++
        }
    }
    $bmp.Dispose()
    Write-Host ("PrintWindow={0} brightness={1:N1} -> {2}" -f $ok, ($sum / [Math]::Max($n, 1)), $path)
}

Save-Shot $Before

[void][WinProbe]::ShowWindow($hwnd, 5)
[void][WinProbe]::SetForegroundWindow($hwnd)
Start-Sleep -Milliseconds 400

$WM_MOUSEMOVE = 0x0200
$WM_LBUTTONDOWN = 0x0201
$WM_LBUTTONUP = 0x0202
$MK_LBUTTON = 1

# 用客户区尺寸算手势坐标：从下方 78% 划到 25%，水平居中。
$sx = [int]($cw / 2)
$y0 = [int]($ch * 0.78)
$y1 = [int]($ch * 0.25)
Write-Host ("手势：({0},{1}) -> ({2},{3})" -f $sx, $y0, $sx, $y1)

if ($SendInput) {
    $wr2 = New-Object WinProbe+RECT
    [void][WinProbe]::GetWindowRect($hwnd, [ref]$wr2)
    $bx = $wr2.Left + $sx
    $by = $wr2.Top + $y0
    [void][WinProbe]::SetCursorPos($bx, $by)
    Start-Sleep -Milliseconds 150
    [WinProbe]::mouse_event(0x0002, 0, 0, 0, [UIntPtr]::Zero)   # LEFTDOWN
    for ($i = 1; $i -le 12; $i++) {
        $yy = $by + [int](($wr2.Top + $y1 - $by) * $i / 12.0)
        [void][WinProbe]::SetCursorPos($bx, $yy)
        Start-Sleep -Milliseconds 40
    }
    [WinProbe]::mouse_event(0x0004, 0, 0, 0, [UIntPtr]::Zero)   # LEFTUP
    Write-Host '已用 SendInput 投递上滑手势'
} else {
    [void][WinProbe]::PostMessageW($hwnd, $WM_MOUSEMOVE, [IntPtr]0, [IntPtr][WinProbe]::LP($sx, $y0))
    Start-Sleep -Milliseconds 100
    [void][WinProbe]::PostMessageW($hwnd, $WM_LBUTTONDOWN, [IntPtr]$MK_LBUTTON, [IntPtr][WinProbe]::LP($sx, $y0))
    Start-Sleep -Milliseconds 100
    for ($i = 1; $i -le 12; $i++) {
        $yy = [int]($y0 + ($y1 - $y0) * $i / 12.0)
        [void][WinProbe]::PostMessageW($hwnd, $WM_MOUSEMOVE, [IntPtr]$MK_LBUTTON, [IntPtr][WinProbe]::LP($sx, $yy))
        Start-Sleep -Milliseconds 40
    }
    [void][WinProbe]::PostMessageW($hwnd, $WM_LBUTTONUP, [IntPtr]0, [IntPtr][WinProbe]::LP($sx, $y1))
    Write-Host '已用 PostMessage 投递上滑手势'
}

Start-Sleep -Milliseconds 900
Save-Shot $After

