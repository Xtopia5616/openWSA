# 抓 crosvm（gfxstream 窗口）当前画面。不做 TOPMOST、不改焦点：窗口被别的窗口盖住时
# 抓到的是盖住它的内容，所以截图前请让 VM 窗口留在最前。
#   pwsh -NoProfile -File tools\m2\capture-window.ps1 -Out .m2\shots\x.png
param(
    [string]$Out = "",
    [string]$TitleMatch = "crosvm",
    # 由管理员进程调用时置顶抓图（普通权限进程改不动管理员窗口的 Z 序，会抓到盖在上面的窗口）。
    [switch]$Raise
)

Add-Type -AssemblyName System.Drawing

Add-Type @"
using System;
using System.Text;
using System.Runtime.InteropServices;
public class CapWin {
    public delegate bool EnumProc(IntPtr h, IntPtr p);
    [DllImport("user32.dll")] public static extern bool EnumWindows(EnumProc cb, IntPtr p);
    [DllImport("user32.dll", CharSet=CharSet.Unicode)] public static extern int GetWindowTextW(IntPtr h, StringBuilder s, int n);
    [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr h);
    [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr h, out RECT r);
    [DllImport("user32.dll")] public static extern bool SetWindowPos(IntPtr h, IntPtr after, int x, int y, int cx, int cy, uint f);
    [DllImport("user32.dll")] public static extern bool PrintWindow(IntPtr h, IntPtr hdc, uint flags);
    [DllImport("user32.dll")] public static extern bool ShowWindow(IntPtr h, int cmd);
    [DllImport("user32.dll")] public static extern int GetWindowLongW(IntPtr h, int i);
    [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr h);
    public struct RECT { public int L, T, R, B; }
    public static IntPtr Find(string match, out long area) {
        IntPtr best = IntPtr.Zero; long bestArea = 0;
        EnumWindows(delegate(IntPtr h, IntPtr p) {
            if (!IsWindowVisible(h)) return true;
            var sb = new StringBuilder(200); GetWindowTextW(h, sb, 200);
            if (sb.ToString().IndexOf(match, StringComparison.OrdinalIgnoreCase) < 0) return true;
            RECT r; GetWindowRect(h, out r);
            long a = (long)(r.R - r.L) * (r.B - r.T);
            if (a > bestArea) { bestArea = a; best = h; }
            return true;
        }, IntPtr.Zero);
        area = bestArea; return best;
    }
}
"@

$null = 0
$area = 0L
$hwnd = [CapWin]::Find($TitleMatch, [ref]$area)
if ($hwnd -eq [IntPtr]::Zero) { Write-Error "没找到标题含 '$TitleMatch' 的可见窗口"; exit 2 }

if ($Raise) {
    # 先取消最小化，再置顶；NOACTIVATE 避免把焦点从客机应用上抢走
    [void][CapWin]::ShowWindow($hwnd, 9)   # SW_RESTORE
    $raised = [CapWin]::SetWindowPos($hwnd, [IntPtr](-1), 0, 0, 0, 0, 0x13)
    Start-Sleep -Milliseconds 700
    "raise: showwindow+setpos ok=$raised exstyle=0x$([Convert]::ToString([CapWin]::GetWindowLongW($hwnd, -20), 16))"
}

$r = New-Object CapWin+RECT
[void][CapWin]::GetWindowRect($hwnd, [ref]$r)
$w = $r.R - $r.L; $h = $r.B - $r.T
if ($w -le 0 -or $h -le 0) { Write-Error "窗口尺寸异常 ${w}x${h}"; exit 3 }

$bmp = New-Object System.Drawing.Bitmap($w, $h)
$g = [System.Drawing.Graphics]::FromImage($bmp)
# gfxstream 的窗口用 PrintWindow(2) 能拿到客机画面（实测），而且不受遮挡影响；
# CopyFromScreen 只在 PrintWindow 失败时兜底。
$hdc = $g.GetHdc()
$ok = [CapWin]::PrintWindow($hwnd, $hdc, 2)
$g.ReleaseHdc($hdc)
if (-not $ok) { $g.CopyFromScreen($r.L, $r.T, 0, 0, (New-Object System.Drawing.Size($w, $h))) }
$g.Dispose()

if (-not $Out) {
    $Out = Join-Path (Get-Location) (".m2\shots\window-" + (Get-Date -Format 'yyyyMMdd-HHmmss') + ".png")
}
$dir = Split-Path -Parent $Out
if ($dir -and -not (Test-Path $dir)) { New-Item -ItemType Directory -Force $dir | Out-Null }
$bmp.Save($Out, [System.Drawing.Imaging.ImageFormat]::Png)

$sum = 0.0; $n = 0
for ($y = 0; $y -lt $h; $y += 10) { for ($x = 0; $x -lt $w; $x += 10) { $c = $bmp.GetPixel($x, $y); $sum += ($c.R + $c.G + $c.B) / 3.0; $n++ } }
$bmp.Dispose()
if ($Raise) { [void][CapWin]::SetWindowPos($hwnd, [IntPtr](-2), 0, 0, 0, 0, 0x13) }
"窗口 $hwnd rect=$($r.L),$($r.T) ${w}x${h} 亮度=$([math]::Round($sum / [Math]::Max($n, 1), 1)) -> $Out"
