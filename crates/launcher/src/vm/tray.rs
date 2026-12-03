//! M4 宿主常驻系统托盘与本地配置持久化（`%LOCALAPPDATA%\OpenWSA\settings.toml`）。

use std::path::{Path, PathBuf};

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Shell::{
    NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW, Shell_NotifyIconW,
    ShellExecuteW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, DestroyWindow,
    DispatchMessageW, GetCursorPos, GetMessageW, IDI_APPLICATION, LoadIconW, MF_SEPARATOR,
    MF_STRING, MSG, PostQuitMessage, RegisterClassExW, SetForegroundWindow, TPM_BOTTOMALIGN,
    TPM_LEFTALIGN, TrackPopupMenu, WM_APP, WM_COMMAND, WM_DESTROY, WM_RBUTTONUP, WNDCLASSEXW,
    WS_OVERLAPPEDWINDOW,
};

const WM_TRAY_CALLBACK: u32 = WM_APP + 101;
const CMD_STATUS: usize = 1001;
const CMD_SHORTCUTS: usize = 1002;
const CMD_TRIM_MEM: usize = 1003;
const CMD_SETTINGS: usize = 1004;
const CMD_STOP: usize = 1005;
const CMD_QUIT_TRAY: usize = 1006;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LauncherSettings {
    pub cpus: u32,
    pub mem_mib: u32,
    pub display: String,
    pub mic_capture: bool,
    pub game_mode: bool,
}

impl Default for LauncherSettings {
    fn default() -> Self {
        Self {
            cpus: 4,
            mem_mib: 4096,
            display: "phone".to_string(),
            mic_capture: true,
            game_mode: false,
        }
    }
}

impl LauncherSettings {
    pub fn default_path() -> PathBuf {
        let base = std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir);
        base.join("OpenWSA").join("settings.toml")
    }

    pub fn load(path: &Path) -> Self {
        let Ok(raw) = std::fs::read_to_string(path) else {
            return Self::default();
        };
        let mut s = Self::default();
        for line in raw.lines() {
            let line = line.trim();
            let Some((k, v)) = line.split_once('=') else {
                continue;
            };
            let k = k.trim();
            let v = v.trim();
            match k {
                "cpus" => {
                    if let Ok(n) = v.parse::<u32>() {
                        s.cpus = n.clamp(1, 32);
                    }
                }
                "mem_mib" => {
                    if let Ok(n) = v.parse::<u32>() {
                        s.mem_mib = n.clamp(1024, 65536);
                    }
                }
                "display" => {
                    s.display = v.trim_matches('"').to_string();
                }
                "mic_capture" => s.mic_capture = v == "true",
                "game_mode" => s.game_mode = v == "true",
                _ => {}
            }
        }
        s
    }

    pub fn save(&self, path: &Path) -> Result<(), String> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("创建设置目录 {} 失败: {e}", parent.display()))?;
        }
        let body = format!(
            "# OpenWSA Launcher Settings\ncpus = {}\nmem_mib = {}\ndisplay = \"{}\"\nmic_capture = {}\ngame_mode = {}\n",
            self.cpus, self.mem_mib, self.display, self.mic_capture, self.game_mode
        );
        std::fs::write(path, body).map_err(|e| format!("写入设置 {} 失败: {e}", path.display()))
    }
}

fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// 生成并打开简洁的 HTML/HTA 宿主设置面板，不依赖 WebView2 运行时。
pub fn open_settings_panel(settings_path: &Path) -> Result<(), String> {
    let cur = LauncherSettings::load(settings_path);
    let _ = cur.save(settings_path);
    let hta_path = settings_path
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join("openwsa-settings.hta");
    let escaped_path = settings_path.display().to_string().replace('\\', "\\\\");
    let html = format!(
        r##"<!DOCTYPE html>
<html>
<head>
<meta charset="utf-8">
<title>OpenWSA 设置</title>
<HTA:APPLICATION ID="OpenWSASettings" APPLICATIONNAME="OpenWSA Settings" BORDER="dialog" MAXIMIZEBUTTON="no" SCROLL="no" />
<style>
body {{ font-family: "Segoe UI", sans-serif; margin: 18px; background: #181a1f; color: #f0f2f5; }}
label {{ display: block; margin-top: 10px; font-size: 13px; color: #c7ccd6; }}
input, select {{ width: 100%; padding: 6px; margin-top: 4px; background: #23262e; color: #fff; border: 1px solid #3c4252; }}
button {{ margin-top: 16px; padding: 8px 16px; background: #2b7cff; color: #fff; border: none; cursor: pointer; }}
</style>
</head>
<body>
<h3>OpenWSA 默认运行参数</h3>
<label>CPU 核数 <input id="cpus" type="number" min="1" max="32" value="{cpus}"></label>
<label>内存 (MiB) <input id="mem" type="number" min="1024" max="65536" value="{mem}"></label>
<label>显示预设 <select id="display"><option value="phone">phone (720x1600)</option><option value="tablet">tablet (1920x1200)</option><option value="legacy">legacy (720x1080)</option></select></label>
<label><input id="mic" type="checkbox" style="width:auto" {mic}> 启用麦克风采集 (virtio-snd)</label>
<label><input id="game" type="checkbox" style="width:auto" {game}> 默认启用游戏模式</label>
<button onclick="saveSettings()">保存配置</button>
<p id="msg" style="font-size:12px;color:#7ee787"></p>
<script>
document.getElementById('display').value = "{display}";
window.resizeTo(400, 440);
function saveSettings() {{
  var fso = new ActiveXObject("Scripting.FileSystemObject");
  var f = fso.CreateTextFile("{path}", true, false);
  f.WriteLine("# OpenWSA Launcher Settings");
  f.WriteLine("cpus = " + document.getElementById("cpus").value);
  f.WriteLine("mem_mib = " + document.getElementById("mem").value);
  f.WriteLine('display = "' + document.getElementById("display").value + '"');
  f.WriteLine("mic_capture = " + (document.getElementById("mic").checked ? "true" : "false"));
  f.WriteLine("game_mode = " + (document.getElementById("game").checked ? "true" : "false"));
  f.Close();
  document.getElementById("msg").innerText = "已保存到 " + "{path}";
}}
</script>
</body>
</html>"##,
        cpus = cur.cpus,
        mem = cur.mem_mib,
        display = cur.display,
        mic = if cur.mic_capture { "checked" } else { "" },
        game = if cur.game_mode { "checked" } else { "" },
        path = escaped_path
    );
    std::fs::write(&hta_path, html)
        .map_err(|e| format!("写出设置面板 {} 失败: {e}", hta_path.display()))?;

    let verb = to_wide("open");
    let file = to_wide(&hta_path.display().to_string());
    // SAFETY: 传递有效以 NUL 结尾的宽字符串触发本地 HTA 设置窗口。
    unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            verb.as_ptr(),
            file.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            1,
        );
    }
    Ok(())
}

/// 启动持久系统托盘图标并处理菜单动作；收到退出命令时干净清理并退出。
pub fn run_tray_loop(log_dir: PathBuf) -> Result<(), String> {
    let state = Box::new(TrayState { log_dir });
    let state_ptr = Box::into_raw(state);

    // SAFETY: 标准 Win32 消息窗口与 NOTIFYICONDATAW 注册，并在退出循环时销毁图标与状态内存。
    unsafe {
        let hinst = GetModuleHandleW(std::ptr::null());
        let cls = to_wide("OpenWSATrayHost");
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(tray_wndproc),
            hInstance: hinst,
            lpszClassName: cls.as_ptr(),
            ..std::mem::zeroed()
        };
        RegisterClassExW(&wc);
        let title = to_wide("OpenWSA Tray");
        let hwnd = CreateWindowExW(
            0,
            cls.as_ptr(),
            title.as_ptr(),
            WS_OVERLAPPEDWINDOW,
            0,
            0,
            0,
            0,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            hinst,
            state_ptr.cast(),
        );
        if hwnd.is_null() {
            drop(Box::from_raw(state_ptr));
            return Err("创建 OpenWSA 托盘窗口失败".to_string());
        }

        let mut nid: NOTIFYICONDATAW = std::mem::zeroed();
        nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
        nid.hWnd = hwnd;
        nid.uID = 1;
        nid.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
        nid.uCallbackMessage = WM_TRAY_CALLBACK;
        nid.hIcon = LoadIconW(std::ptr::null_mut(), IDI_APPLICATION);
        let tip = to_wide("OpenWSA 后台常驻");
        let n = tip.len().min(nid.szTip.len());
        nid.szTip[..n].copy_from_slice(&tip[..n]);
        Shell_NotifyIconW(NIM_ADD, &nid);

        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
            DispatchMessageW(&msg);
        }

        Shell_NotifyIconW(NIM_DELETE, &nid);
        drop(Box::from_raw(state_ptr));
    }
    Ok(())
}

struct TrayState {
    log_dir: PathBuf,
}

unsafe extern "system" fn tray_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CREATESTRUCTW, GWLP_USERDATA, GetWindowLongPtrW, SetWindowLongPtrW, WM_CREATE,
    };
    unsafe {
        if msg == WM_CREATE {
            let cs = &*(lparam as *const CREATESTRUCTW);
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, cs.lpCreateParams as isize);
            return 0;
        }
        if msg == WM_TRAY_CALLBACK && (lparam as u32) == WM_RBUTTONUP {
            let menu = CreatePopupMenu();
            if !menu.is_null() {
                AppendMenuW(
                    menu,
                    MF_STRING,
                    CMD_STATUS,
                    to_wide("查看运行状态").as_ptr(),
                );
                AppendMenuW(
                    menu,
                    MF_STRING,
                    CMD_SHORTCUTS,
                    to_wide("同步开始菜单快捷方式").as_ptr(),
                );
                AppendMenuW(
                    menu,
                    MF_STRING,
                    CMD_TRIM_MEM,
                    to_wide("查询内存气球统计").as_ptr(),
                );
                AppendMenuW(
                    menu,
                    MF_STRING,
                    CMD_SETTINGS,
                    to_wide("打开设置...").as_ptr(),
                );
                AppendMenuW(menu, MF_SEPARATOR, 0, std::ptr::null());
                AppendMenuW(menu, MF_STRING, CMD_STOP, to_wide("停止虚拟机").as_ptr());
                AppendMenuW(menu, MF_STRING, CMD_QUIT_TRAY, to_wide("退出托盘").as_ptr());
                let mut pt = POINT { x: 0, y: 0 };
                GetCursorPos(&mut pt);
                SetForegroundWindow(hwnd);
                TrackPopupMenu(
                    menu,
                    TPM_LEFTALIGN | TPM_BOTTOMALIGN,
                    pt.x,
                    pt.y,
                    0,
                    hwnd,
                    std::ptr::null(),
                );
                DestroyMenu(menu);
            }
            return 0;
        }
        if msg == WM_COMMAND {
            let state_ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const TrayState;
            let cmd = wparam & 0xffff;
            if let Some(state) = state_ptr.as_ref() {
                let exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("openwsa.exe"));
                let log_dir = state.log_dir.to_string_lossy().to_string();
                match cmd {
                    CMD_STATUS => {
                        let _ = std::process::Command::new(&exe)
                            .args(["status", "--log-dir", &log_dir])
                            .spawn();
                    }
                    CMD_SHORTCUTS => {
                        let _ = std::process::Command::new(&exe)
                            .args(["shortcuts", "--log-dir", &log_dir])
                            .spawn();
                    }
                    CMD_TRIM_MEM => {
                        let _ = std::process::Command::new(&exe)
                            .args(["balloon", "stats", "--log-dir", &log_dir])
                            .spawn();
                    }
                    CMD_SETTINGS => {
                        let _ = open_settings_panel(&LauncherSettings::default_path());
                    }
                    CMD_STOP => {
                        let _ = std::process::Command::new(&exe)
                            .args(["stop", "--log-dir", &log_dir])
                            .spawn();
                    }
                    CMD_QUIT_TRAY => {
                        DestroyWindow(hwnd);
                    }
                    _ => {}
                }
            }
            return 0;
        }
        if msg == WM_DESTROY {
            PostQuitMessage(0);
            return 0;
        }
        DefWindowProcW(hwnd, msg, wparam, lparam)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_roundtrip_persists_values() {
        let dir = std::env::temp_dir().join(format!("openwsa-settings-{}", std::process::id()));
        let path = dir.join("settings.toml");
        let orig = LauncherSettings {
            cpus: 6,
            mem_mib: 6144,
            display: "tablet".to_string(),
            mic_capture: false,
            game_mode: true,
        };
        orig.save(&path).unwrap();
        let loaded = LauncherSettings::load(&path);
        assert_eq!(orig, loaded);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
