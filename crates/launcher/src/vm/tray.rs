//! M4 宿主常驻系统托盘与本地配置持久化（`%LOCALAPPDATA%\OpenWSA\settings.toml`）。

use std::path::{Path, PathBuf};

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Shell::{
    NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW, Shell_NotifyIconW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, DestroyWindow,
    DispatchMessageW, GetCursorPos, GetMessageW, IDI_APPLICATION, LoadIconW, MF_SEPARATOR,
    MF_STRING, MSG, PostQuitMessage, RegisterClassExW, SetForegroundWindow, TPM_BOTTOMALIGN,
    TPM_LEFTALIGN, TrackPopupMenu, WM_APP, WM_COMMAND, WM_DESTROY, WM_RBUTTONUP, WNDCLASSEXW,
    WS_OVERLAPPEDWINDOW,
};

const WM_TRAY_CALLBACK: u32 = WM_APP + 101;
const CMD_OPEN_GUI: usize = 1000;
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
    pub dpi: String,
    pub gpu: String,
    pub window_mode: String,
    pub fps: u32,
    pub media_dir: String,
    pub crosvm_path: String,
    pub log_dir: String,
    pub keymap_path: String,
    pub restore_snapshot: String,
    pub share_dirs: String,
    pub release_repo: String,
    pub release_mirror: String,
    pub host_ime: bool,
    pub clipboard_enabled: bool,
    pub mic_capture: bool,
    /// 启动完成后自动打开宿主摄像头视频流（默认关闭，会让物理摄像头指示灯常亮）。
    pub camera_auto: bool,
    /// 自动开启时的推流分辨率（`WxH`，默认 1280x720）。外接摄像头 HAL 只报生产者
    /// S_FMT 成的那一档，所以这个值就是客机相机应用能看到的唯一尺寸。
    pub camera_auto_size: String,
    pub host_proxy: bool,
    pub enable_sensors: bool,
    pub enable_sandbox: bool,
    pub balloon_page_reporting: bool,
    pub fixed_memory: bool,
    pub game_mode: bool,
    pub fair_mode: bool,
    pub keep_running: bool,
    pub minimize_to_tray: bool,
}

impl Default for LauncherSettings {
    fn default() -> Self {
        Self {
            cpus: 4,
            mem_mib: 4096,
            display: "phone".to_string(),
            dpi: "auto".to_string(),
            gpu: "gfxstream-guest-angle".to_string(),
            window_mode: "single".to_string(),
            fps: 60,
            media_dir: String::new(),
            crosvm_path: String::new(),
            log_dir: String::new(),
            keymap_path: String::new(),
            restore_snapshot: String::new(),
            share_dirs: String::new(),
            release_repo: crate::components::DEFAULT_RELEASE_REPO.to_string(),
            release_mirror: String::new(),
            host_ime: true,
            clipboard_enabled: true,
            mic_capture: true,
            camera_auto: false,
            camera_auto_size: "1280x720".to_string(),
            host_proxy: false,
            enable_sensors: true,
            enable_sandbox: false,
            balloon_page_reporting: false,
            fixed_memory: false,
            game_mode: false,
            fair_mode: false,
            keep_running: true,
            minimize_to_tray: true,
        }
    }
}

fn escape_toml_str(s: &str) -> String {
    s.replace('\\', "\\\\").replace('"', "\\\"")
}

fn unescape_toml_str(v: &str) -> String {
    let inner = v.trim();
    let inner = inner
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .unwrap_or(inner);
    let mut out = String::with_capacity(inner.len());
    let mut chars = inner.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next() {
                Some('\\') => out.push('\\'),
                Some('"') => out.push('"'),
                Some('n') => out.push('\n'),
                Some('t') => out.push('\t'),
                Some(other) => {
                    out.push('\\');
                    out.push(other);
                }
                None => out.push('\\'),
            }
        } else {
            out.push(c);
        }
    }
    out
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
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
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
                "display" => s.display = unescape_toml_str(v),
                "dpi" => s.dpi = unescape_toml_str(v),
                "gpu" => s.gpu = unescape_toml_str(v),
                "window_mode" => s.window_mode = unescape_toml_str(v),
                "fps" => {
                    if let Ok(n) = v.parse::<u32>() {
                        s.fps = n.clamp(30, 240);
                    }
                }
                "media_dir" => s.media_dir = unescape_toml_str(v),
                "crosvm_path" => s.crosvm_path = unescape_toml_str(v),
                "log_dir" => s.log_dir = unescape_toml_str(v),
                "keymap_path" => s.keymap_path = unescape_toml_str(v),
                "restore_snapshot" => s.restore_snapshot = unescape_toml_str(v),
                "share_dirs" => s.share_dirs = unescape_toml_str(v),
                "release_repo" => s.release_repo = unescape_toml_str(v),
                "release_mirror" => s.release_mirror = unescape_toml_str(v),
                "host_ime" => s.host_ime = v == "true",
                "clipboard_enabled" => s.clipboard_enabled = v == "true",
                "mic_capture" => s.mic_capture = v == "true",
                "camera_auto" => s.camera_auto = v == "true",
                "camera_auto_size" => s.camera_auto_size = unescape_toml_str(v),
                "host_proxy" => s.host_proxy = v == "true",
                "enable_sensors" => s.enable_sensors = v == "true",
                "enable_sandbox" => s.enable_sandbox = v == "true",
                "balloon_page_reporting" => s.balloon_page_reporting = v == "true",
                "fixed_memory" => s.fixed_memory = v == "true",
                "game_mode" => s.game_mode = v == "true",
                "fair_mode" => s.fair_mode = v == "true",
                "keep_running" => s.keep_running = v == "true",
                "minimize_to_tray" => s.minimize_to_tray = v == "true",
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
            "# OpenWSA Launcher Settings\n\
cpus = {}\n\
mem_mib = {}\n\
display = \"{}\"\n\
dpi = \"{}\"\n\
gpu = \"{}\"\n\
window_mode = \"{}\"\n\
fps = {}\n\
media_dir = \"{}\"\n\
crosvm_path = \"{}\"\n\
log_dir = \"{}\"\n\
keymap_path = \"{}\"\n\
restore_snapshot = \"{}\"\n\
share_dirs = \"{}\"\n\
release_repo = \"{}\"\n\
release_mirror = \"{}\"\n\
host_ime = {}\n\
clipboard_enabled = {}\n\
mic_capture = {}\n\
camera_auto = {}\n\
camera_auto_size = \"{}\"\n\
host_proxy = {}\n\
enable_sensors = {}\n\
enable_sandbox = {}\n\
balloon_page_reporting = {}\n\
fixed_memory = {}\n\
game_mode = {}\n\
fair_mode = {}\n\
keep_running = {}\n\
minimize_to_tray = {}\n",
            self.cpus,
            self.mem_mib,
            escape_toml_str(&self.display),
            escape_toml_str(&self.dpi),
            escape_toml_str(&self.gpu),
            escape_toml_str(&self.window_mode),
            self.fps,
            escape_toml_str(&self.media_dir),
            escape_toml_str(&self.crosvm_path),
            escape_toml_str(&self.log_dir),
            escape_toml_str(&self.keymap_path),
            escape_toml_str(&self.restore_snapshot),
            escape_toml_str(&self.share_dirs),
            escape_toml_str(&self.release_repo),
            escape_toml_str(&self.release_mirror),
            self.host_ime,
            self.clipboard_enabled,
            self.mic_capture,
            self.camera_auto,
            escape_toml_str(&self.camera_auto_size),
            self.host_proxy,
            self.enable_sensors,
            self.enable_sandbox,
            self.balloon_page_reporting,
            self.fixed_memory,
            self.game_mode,
            self.fair_mode,
            self.keep_running,
            self.minimize_to_tray,
        );
        std::fs::write(path, body).map_err(|e| format!("写入设置 {} 失败: {e}", path.display()))
    }

    /// 将当前图形化启动器配置转换为 `openwsa run` 命令行参数。
    pub fn to_run_args(&self) -> Vec<String> {
        let mut args = vec!["run".to_string()];
        args.push("--cpus".into());
        args.push(self.cpus.clamp(1, 32).to_string());
        args.push("--mem".into());
        args.push(self.mem_mib.clamp(1024, 65536).to_string());

        let display = match self.display.as_str() {
            "phone" | "compact" | "highres" | "legacy" => self.display.as_str(),
            _ => "phone",
        };
        args.push("--display".into());
        args.push(display.into());

        let dpi = self.dpi.trim();
        if !dpi.is_empty() {
            args.push("--dpi".into());
            args.push(dpi.into());
        }

        let gpu = match self.gpu.as_str() {
            "2d" | "gfxstream-guest-angle" => self.gpu.as_str(),
            _ => "gfxstream-guest-angle",
        };
        args.push("--gpu".into());
        args.push(gpu.into());

        let window_mode = match self.window_mode.as_str() {
            "multi" => "multi",
            _ => "single",
        };
        args.push("--window-mode".into());
        args.push(window_mode.into());

        args.push("--fps".into());
        args.push(self.fps.clamp(30, 240).to_string());

        if !self.media_dir.trim().is_empty() {
            args.push("--media".into());
            args.push(self.media_dir.trim().into());
        }
        if !self.crosvm_path.trim().is_empty() {
            args.push("--crosvm".into());
            args.push(self.crosvm_path.trim().into());
        }
        if !self.log_dir.trim().is_empty() {
            args.push("--log-dir".into());
            args.push(self.log_dir.trim().into());
        }
        if !self.keymap_path.trim().is_empty() {
            args.push("--keymap".into());
            args.push(self.keymap_path.trim().into());
        }
        if !self.restore_snapshot.trim().is_empty() {
            args.push("--restore".into());
            args.push(self.restore_snapshot.trim().into());
        }
        for entry in self.share_dirs.split(';') {
            let entry = entry.trim();
            if !entry.is_empty() {
                args.push("--share".into());
                args.push(entry.into());
            }
        }

        if !self.host_ime {
            args.push("--guest-ime".into());
        }
        if !self.clipboard_enabled {
            args.push("--no-clipboard".into());
        }
        if !self.mic_capture {
            args.push("--no-mic".into());
        }
        if self.camera_auto {
            args.push("--camera-auto".into());
            let size = self.camera_auto_size.trim();
            if !size.is_empty() {
                args.push("--camera-auto-size".into());
                args.push(size.to_string());
            }
        }
        if self.host_proxy {
            args.push("--host-proxy".into());
        }
        if !self.enable_sensors {
            args.push("--no-sensors".into());
        }
        if self.enable_sandbox {
            args.push("--sandbox".into());
        }
        if self.balloon_page_reporting {
            args.push("--balloon-page-reporting".into());
        }
        if self.fixed_memory {
            args.push("--fixed-memory".into());
        }
        if self.game_mode {
            args.push("--game-mode".into());
        }
        if self.fair_mode {
            args.push("--fair-mode".into());
        }
        if self.keep_running {
            args.push("--keep-running".into());
        }
        args
    }
}

fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// 打开原生图形化启动器的「启动设置」页面（替代旧版 HTA 面板，避免丢失字段）。
pub fn open_settings_panel(_settings_path: &Path) -> Result<(), String> {
    let exe = crate::gui::backend::resolve_cli_exe();
    std::process::Command::new(&exe)
        .args(["gui", "--page", "settings"])
        .spawn()
        .map(|_| ())
        .map_err(|e| format!("启动设置窗口失败：{e}"))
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
                    CMD_OPEN_GUI,
                    to_wide("打开图形化启动器").as_ptr(),
                );
                AppendMenuW(menu, MF_SEPARATOR, 0, std::ptr::null());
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
                    CMD_OPEN_GUI => {
                        let _ = std::process::Command::new(&exe)
                            .args(["gui", "--log-dir", &log_dir])
                            .spawn();
                    }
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
            display: "highres".to_string(),
            dpi: "320".to_string(),
            gpu: "2d".to_string(),
            window_mode: "multi".to_string(),
            fps: 120,
            media_dir: r"D:\OpenWSA\media".to_string(),
            crosvm_path: r"D:\OpenWSA\crosvm.exe".to_string(),
            log_dir: r"D:\OpenWSA\logs".to_string(),
            keymap_path: r"D:\OpenWSA\fps.toml".to_string(),
            restore_snapshot: r"D:\OpenWSA\snap".to_string(),
            share_dirs: r"work=D:\Share;docs=C:\Docs".to_string(),
            release_repo: "myorg/openwsa".to_string(),
            release_mirror: "https://gh-proxy.com/".to_string(),
            host_ime: false,
            clipboard_enabled: false,
            mic_capture: false,
            camera_auto: true,
            camera_auto_size: "1920x1080".to_string(),
            host_proxy: true,
            enable_sensors: false,
            enable_sandbox: true,
            balloon_page_reporting: true,
            fixed_memory: true,
            game_mode: true,
            fair_mode: true,
            keep_running: true,
            minimize_to_tray: false,
        };
        orig.save(&path).unwrap();
        let loaded = LauncherSettings::load(&path);
        assert_eq!(orig, loaded);

        let args = loaded.to_run_args();
        assert_eq!(args[0], "run");
        assert!(args.windows(2).any(|w| w == ["--cpus", "6"]));
        assert!(args.windows(2).any(|w| w == ["--mem", "6144"]));
        assert!(args.windows(2).any(|w| w == ["--window-mode", "multi"]));
        assert!(args.windows(2).any(|w| w == ["--fps", "120"]));
        assert!(args.windows(2).any(|w| w == ["--share", r"work=D:\Share"]));
        assert!(args.windows(2).any(|w| w == ["--share", r"docs=C:\Docs"]));
        assert!(args.contains(&"--sandbox".to_string()));
        assert!(args.contains(&"--game-mode".to_string()));
        assert!(args.contains(&"--keep-running".to_string()));
        // 确认生成的参数能被 cli::parse 完整解析无误。
        assert!(matches!(
            crate::cli::parse(args),
            Ok(crate::cli::Command::Run(_))
        ));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
