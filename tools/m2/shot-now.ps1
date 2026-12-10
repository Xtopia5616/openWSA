# 抓当前 crosvm（gfxstream）窗口的客户区截图。
# 按 AGENTS.md：PrintWindow 对 gfxstream 不可靠，用 CopyFromScreen + 临时 TOPMOST。
# 不激活窗口（不改前台焦点），只在抓图瞬间置顶，随后恢复。
param(
    [string]$Out = "",
    [string]$TitleMatch = "openwsa"
)

Add-Type -AssemblyName System.Windows.Forms, System.Drawing

Add-Type @"
using System;
using System.Text;
using System.Runtime.InteropServices;
public class ShotWin {
    public delegate bool EnumProc(IntPtr h, IntPtr p);
    [DllImport("user32.dll")] public static extern bool EnumWindows(EnumProc cb, IntPtr p);
    [DllImport("user32.dll", CharSet=CharSet.Unicode)] public static extern int GetWindowTextW(IntPtr h, StringBuilder s, int n);
    [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr h);
    [DllImport("user32.dll")] public static extern bool GetClientRect(IntPtr h, out RECT r);
    [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr h, out RECT r);
    [DllImport("user32.dll")] public static extern bool ClientToScreen(IntPtr h, ref POINT p);
    [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
    [DllImport("user32.dll")] public static extern bool SetWindowPos(IntPtr h, IntPtr after, int x, int y, int cx, int cy, uint flags);
    [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
    public struct RECT { public int L, T, R, B; }
    public struct POINT { public int X, Y; }
    public static IntPtr Find(string match, out string info) {
        IntPtr best = IntPtr.Zero; int bestArea = 0; string bestInfo = "no window";
        EnumWindows(delegate(IntPtr h, IntPtr p) {
            if (!IsWindowVisible(h)) return true;
            var sb = new StringBuilder(300); GetWindowTextW(h, sb, 300);
            RECT r; GetClientRect(h, out r);
            int w = r.R - r.L, hh = r.B - r.T;
            string pid = ""; uint id; GetWindowThreadProcessId(h, out id);
            try { pid = System.Diagnostics.Process.GetProcessById((int)id).ProcessName; } catch {}
            string title = sb.ToString();
            bool hit = title.IndexOf(match, StringComparison.OrdinalIgnoreCase) >= 0;
            if (!hit && (pid.Equals("crosvm", StringComparison.OrdinalIgnoreCase) || pid.Equals("openwsa", StringComparison.OrdinalIgnoreCase))) hit = true;
            if (hit && w > 100 && hh > 100 && w * hh > bestArea) {
                best = h; bestArea = w * hh;
                bestInfo = "hwnd=" + h + " pid=" + id + " proc=" + pid + " title='" + title + "' client=" + w + "x" + hh;
            }
            return true;
        }, IntPtr.Zero);
        info = bestInfo; return best;
    }
}
"@

[string]$info = ""
$hwnd = [ShotWin]::Find($TitleMatch, [ref]$info)
Write-Host "窗口：$info"
if ($hwnd -eq [IntPtr]::Zero) { Write-Error "没找到窗口"; exit 2 }

$cr = New-Object ShotWin+RECT
[void][ShotWin]::GetClientRect($hwnd, [ref]$cr)
$w = $cr.R - $cr.L; $h = $cr.B - $cr.T
$pt = New-Object ShotWin+POINT
[void][ShotWin]::ClientToScreen($hwnd, [ref]$pt)

$HWND_TOPMOST = [IntPtr](-1)
$HWND_NOTOPMOST = [IntPtr](-2)
$SWP_NOSIZE = 0x1; $SWP_NOMOVE = 0x2; $SWP_NOACTIVATE = 0x10
$fg = [ShotWin]::GetForegroundWindow()
[void][ShotWin]::SetWindowPos($hwnd, $HWND_TOPMOST, 0, 0, 0, 0, $SWP_NOSIZE -bor $SWP_NOMOVE -bor $SWP_NOACTIVATE)
Start-Sleep -Milliseconds 350

$bmp = New-Object System.Drawing.Bitmap($w, $h)
$g = [System.Drawing.Graphics]::FromImage($bmp)
$g.CopyFromScreen($pt.X, $pt.Y, 0, 0, (New-Object System.Drawing.Size($w, $h)))
$g.Dispose()

[void][ShotWin]::SetWindowPos($hwnd, $HWND_NOTOPMOST, 0, 0, 0, 0, $SWP_NOSIZE -bor $SWP_NOMOVE -bor $SWP_NOACTIVATE)

if (-not $Out) { $Out = Join-Path (Get-Location) (".m2\shots\shot-" + (Get-Date -Format 'yyyyMMdd-HHmmss') + ".png") }
$dir = Split-Path -Parent $Out
if ($dir -and -not (Test-Path $dir)) { New-Item -ItemType Directory -Force $dir | Out-Null }
$bmp.Save($Out, [System.Drawing.Imaging.ImageFormat]::Png)

$sum = 0.0; $n = 0
for ($y = 0; $y -lt $h; $y += 8) { for ($x = 0; $x -lt $w; $x += 8) { $c = $bmp.GetPixel($x, $y); $sum += ($c.R + $c.G + $c.B) / 3.0; $n++ } }
$bmp.Dispose()
Write-Host ("前台未变={0} 亮度={1:N1} 文件={2}" -f ([ShotWin]::GetForegroundWindow() -eq $fg), ($sum / [Math]::Max($n, 1)), $Out)
