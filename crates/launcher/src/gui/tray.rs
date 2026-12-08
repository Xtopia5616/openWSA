//! 图形化启动器系统托盘常驻图标与右键菜单，以及原生资源管理器打开辅助。
//!
//! 托盘图标运行在独立的轻量 Win32 消息线程上，与 `eframe` 主渲染线程解耦：
//! 点击托盘或选择菜单项时，通过 `EventBus` 推入 `TrayAction` 并调用
//! `egui::Context::request_repaint()`，即使主窗口已最小化隐藏也能立刻响应。

use std::path::Path;
use std::ptr::{null, null_mut};
use std::sync::mpsc;
use std::thread::{self, JoinHandle};

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Shell::{
    NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY, NOTIFYICONDATAW,
    Shell_NotifyIconW, ShellExecuteW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, DestroyWindow,
    DispatchMessageW, GWLP_USERDATA, GetCursorPos, GetMessageW, GetWindowLongPtrW, IDI_APPLICATION,
    LoadIconW, MF_SEPARATOR, MF_STRING, MSG, PostMessageW, PostQuitMessage, RegisterClassExW,
    SW_SHOW, SetForegroundWindow, SetWindowLongPtrW, TPM_BOTTOMALIGN, TPM_LEFTALIGN,
    TrackPopupMenu, TranslateMessage, WM_APP, WM_CLOSE, WM_COMMAND, WM_DESTROY, WM_LBUTTONDBLCLK,
    WM_LBUTTONDOWN, WM_RBUTTONUP, WNDCLASSEXW, WS_OVERLAPPEDWINDOW,
};

use super::backend::{EventBus, TrayAction, UiEvent};

const WM_TRAY_ICON: u32 = WM_APP + 202;
const WM_TRAY_UPDATE_TIP: u32 = WM_APP + 203;
const TRAY_ICON_ID: u32 = 1;

const TRAY_CMD_SHOW: usize = 3001;
const TRAY_CMD_START: usize = 3002;
const TRAY_CMD_STOP: usize = 3003;
const TRAY_CMD_SHORTCUTS: usize = 3004;
const TRAY_CMD_EXIT: usize = 3005;

fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// 在 Windows 资源管理器中打开指定目录或文件。
pub fn open_in_explorer(path: &Path) {
    let op = to_wide("open");
    let target = to_wide(&path.to_string_lossy());
    unsafe {
        ShellExecuteW(
            null_mut(),
            op.as_ptr(),
            target.as_ptr(),
            null(),
            null(),
            SW_SHOW,
        );
    }
}

/// 系统托盘句柄；在 `Drop` 时自动注销托盘图标并结束后台消息线程。
pub struct TrayHandle {
    hwnd: usize,
    active: bool,
    thread: Option<JoinHandle<()>>,
}

impl TrayHandle {
    pub fn spawn(bus: EventBus) -> Self {
        let (tx, rx) = mpsc::sync_channel::<(usize, bool)>(1);
        let thread = thread::Builder::new()
            .name("openwsa-gui-tray".into())
            .spawn(move || run_tray_thread(bus, tx))
            .ok();
        let (hwnd, active) = rx.recv().unwrap_or((0, false));
        Self {
            hwnd,
            active,
            thread,
        }
    }

    pub fn is_active(&self) -> bool {
        self.active
    }

    pub fn set_tooltip(&self, tip: &str) {
        if !self.active || self.hwnd == 0 {
            return;
        }
        let boxed = Box::new(tip.to_string());
        let ptr = Box::into_raw(boxed) as LPARAM;
        let ok = unsafe { PostMessageW(self.hwnd as HWND, WM_TRAY_UPDATE_TIP, 0, ptr) };
        if ok == 0 {
            unsafe {
                drop(Box::from_raw(ptr as *mut String));
            }
        }
    }
}

impl Drop for TrayHandle {
    fn drop(&mut self) {
        if self.hwnd != 0 {
            unsafe {
                PostMessageW(self.hwnd as HWND, WM_CLOSE, 0, 0);
            }
        }
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

struct TrayState {
    bus: EventBus,
    added: bool,
}

fn make_tray_nid(hwnd: HWND, tip: &str) -> NOTIFYICONDATAW {
    let mut nid: NOTIFYICONDATAW = unsafe { std::mem::zeroed() };
    nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
    nid.hWnd = hwnd;
    nid.uID = TRAY_ICON_ID;
    nid.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
    nid.uCallbackMessage = WM_TRAY_ICON;
    nid.hIcon = unsafe { LoadIconW(null_mut(), IDI_APPLICATION) };
    for (i, ch) in tip.encode_utf16().take(127).enumerate() {
        nid.szTip[i] = ch;
    }
    nid
}

fn show_tray_menu(hwnd: HWND) {
    unsafe {
        let menu = CreatePopupMenu();
        if menu.is_null() {
            return;
        }
        AppendMenuW(
            menu,
            MF_STRING,
            TRAY_CMD_SHOW,
            to_wide("显示 OpenWSA 主窗口").as_ptr(),
        );
        AppendMenuW(menu, MF_SEPARATOR, 0, null());
        AppendMenuW(
            menu,
            MF_STRING,
            TRAY_CMD_START,
            to_wide("启动 OpenWSA").as_ptr(),
        );
        AppendMenuW(menu, MF_STRING, TRAY_CMD_STOP, to_wide("停止实例").as_ptr());
        AppendMenuW(
            menu,
            MF_STRING,
            TRAY_CMD_SHORTCUTS,
            to_wide("同步开始菜单快捷方式").as_ptr(),
        );
        AppendMenuW(menu, MF_SEPARATOR, 0, null());
        AppendMenuW(
            menu,
            MF_STRING,
            TRAY_CMD_EXIT,
            to_wide("退出启动器").as_ptr(),
        );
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
            null(),
        );
        DestroyMenu(menu);
    }
}

unsafe extern "system" fn tray_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let state_ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut TrayState };
    match msg {
        WM_TRAY_ICON => {
            let ev = lparam as u32;
            if ev == WM_RBUTTONUP {
                show_tray_menu(hwnd);
                return 0;
            }
            if (ev == WM_LBUTTONDBLCLK || ev == WM_LBUTTONDOWN) && !state_ptr.is_null() {
                let st = unsafe { &*state_ptr };
                st.bus.push(UiEvent::TrayAction(TrayAction::ShowWindow));
                return 0;
            }
        }
        WM_TRAY_UPDATE_TIP => {
            if lparam != 0 {
                let tip = unsafe { Box::from_raw(lparam as *mut String) };
                if !state_ptr.is_null() {
                    let st = unsafe { &*state_ptr };
                    if st.added {
                        let nid = make_tray_nid(hwnd, &tip);
                        unsafe {
                            Shell_NotifyIconW(NIM_MODIFY, &nid);
                        }
                    }
                }
            }
            return 0;
        }
        WM_COMMAND => {
            if !state_ptr.is_null() {
                let st = unsafe { &*state_ptr };
                let cmd = wparam & 0xffff;
                let action = match cmd {
                    TRAY_CMD_SHOW => Some(TrayAction::ShowWindow),
                    TRAY_CMD_START => Some(TrayAction::StartVm),
                    TRAY_CMD_STOP => Some(TrayAction::StopVm),
                    TRAY_CMD_SHORTCUTS => Some(TrayAction::SyncShortcuts),
                    TRAY_CMD_EXIT => Some(TrayAction::Exit),
                    _ => None,
                };
                if let Some(a) = action {
                    st.bus.push(UiEvent::TrayAction(a));
                }
            }
            return 0;
        }
        WM_CLOSE => {
            unsafe {
                DestroyWindow(hwnd);
            }
            return 0;
        }
        WM_DESTROY => {
            if !state_ptr.is_null() {
                let st = unsafe { Box::from_raw(state_ptr) };
                unsafe {
                    SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                }
                if st.added {
                    let nid = make_tray_nid(hwnd, "");
                    unsafe {
                        Shell_NotifyIconW(NIM_DELETE, &nid);
                    }
                }
                drop(st);
            }
            unsafe {
                PostQuitMessage(0);
            }
            return 0;
        }
        _ => {}
    }
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

fn run_tray_thread(bus: EventBus, ready_tx: mpsc::SyncSender<(usize, bool)>) {
    let hinst = unsafe { GetModuleHandleW(null()) };
    let class_name = to_wide("OpenWSAGuiTrayHelperClass");
    let wc = WNDCLASSEXW {
        cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
        style: 0,
        lpfnWndProc: Some(tray_wndproc),
        cbClsExtra: 0,
        cbWndExtra: 0,
        hInstance: hinst,
        hIcon: null_mut(),
        hCursor: null_mut(),
        hbrBackground: null_mut(),
        lpszMenuName: null(),
        lpszClassName: class_name.as_ptr(),
        hIconSm: null_mut(),
    };
    unsafe {
        RegisterClassExW(&wc);
    }

    let hwnd = unsafe {
        CreateWindowExW(
            0,
            class_name.as_ptr(),
            to_wide("OpenWSA Tray").as_ptr(),
            WS_OVERLAPPEDWINDOW,
            0,
            0,
            0,
            0,
            null_mut(),
            null_mut(),
            hinst,
            null(),
        )
    };
    if hwnd.is_null() {
        let _ = ready_tx.send((0, false));
        return;
    }

    let nid = make_tray_nid(hwnd, "OpenWSA 启动器 - 未运行");
    let added = unsafe { Shell_NotifyIconW(NIM_ADD, &nid) != 0 };
    let state = Box::new(TrayState { bus, added });
    unsafe {
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, Box::into_raw(state) as isize);
    }
    let _ = ready_tx.send((hwnd as usize, added));

    let mut msg: MSG = unsafe { std::mem::zeroed() };
    unsafe {
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}
