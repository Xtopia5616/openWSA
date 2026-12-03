//! Windows 原生通知：用托盘图标的气泡提示（`Shell_NotifyIconW` + `NIF_INFO`）把客机通知
//! 转成宿主 Windows 通知。Windows 10/11 会把气泡提示并入操作中心，因此不需要引入 WinRT
//! 绑定（离线 vendor 目录里只有 `windows-sys`，没有 `windows` crate）。
//!
//! 托盘图标与消息窗口在独立线程里创建，并由该线程跑消息循环；`notify()` 从任意线程调用。

use std::sync::Mutex;
use std::sync::mpsc;
use std::thread;
use std::thread::JoinHandle;

use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::Foundation::LPARAM;
use windows_sys::Win32::Foundation::LRESULT;
use windows_sys::Win32::Foundation::WPARAM;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Shell::NIF_ICON;
use windows_sys::Win32::UI::Shell::NIF_INFO;
use windows_sys::Win32::UI::Shell::NIF_MESSAGE;
use windows_sys::Win32::UI::Shell::NIF_TIP;
use windows_sys::Win32::UI::Shell::NIIF_INFO;
use windows_sys::Win32::UI::Shell::NIM_ADD;
use windows_sys::Win32::UI::Shell::NIM_DELETE;
use windows_sys::Win32::UI::Shell::NIM_MODIFY;
use windows_sys::Win32::UI::Shell::NOTIFYICONDATAW;
use windows_sys::Win32::UI::Shell::Shell_NotifyIconW;
use windows_sys::Win32::UI::WindowsAndMessaging::CreateWindowExW;
use windows_sys::Win32::UI::WindowsAndMessaging::DefWindowProcW;
use windows_sys::Win32::UI::WindowsAndMessaging::DestroyWindow;
use windows_sys::Win32::UI::WindowsAndMessaging::DispatchMessageW;
use windows_sys::Win32::UI::WindowsAndMessaging::GetMessageW;
use windows_sys::Win32::UI::WindowsAndMessaging::HWND_MESSAGE;
use windows_sys::Win32::UI::WindowsAndMessaging::IDI_APPLICATION;
use windows_sys::Win32::UI::WindowsAndMessaging::LoadIconW;
use windows_sys::Win32::UI::WindowsAndMessaging::MSG;
use windows_sys::Win32::UI::WindowsAndMessaging::PostMessageW;
use windows_sys::Win32::UI::WindowsAndMessaging::RegisterClassW;
use windows_sys::Win32::UI::WindowsAndMessaging::TranslateMessage;
use windows_sys::Win32::UI::WindowsAndMessaging::WM_QUIT;
use windows_sys::Win32::UI::WindowsAndMessaging::WNDCLASSW;

const APP_NAME: &str = "OpenWSA";
const TRAY_ICON_ID: u32 = 1;
const WM_TRAY_CALLBACK: u32 = 0x8000 + 1;

fn wide_fixed<const N: usize>(text: &str) -> [u16; N] {
    let mut out = [0u16; N];
    // 末尾至少留一个 0 作 NUL 结尾。
    for (slot, unit) in out
        .iter_mut()
        .take(N.saturating_sub(1))
        .zip(text.encode_utf16())
    {
        *slot = unit;
    }
    out
}

unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // SAFETY: 消息窗口不处理任何自定义消息，全部交回默认窗口过程。
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

struct TrayState {
    hwnd: HWND,
    data: NOTIFYICONDATAW,
}

// SAFETY: 消息窗口句柄只用于 `Shell_NotifyIconW` / `PostMessageW`，两者都允许跨线程调用；
// 对该结构的访问全部经 `Mutex` 串行化。
unsafe impl Send for TrayState {}

/// 托盘通知器。构造失败（例如无桌面会话）时返回 `None`，调用方降级为只写日志。
pub struct Notifier {
    state: Mutex<Option<TrayState>>,
    thread: Mutex<Option<JoinHandle<()>>>,
}

impl Notifier {
    pub fn new() -> Option<Self> {
        let (ready_tx, ready_rx) = mpsc::channel::<Option<isize>>();
        let handle = thread::Builder::new()
            .name("openwsa-notify".into())
            .spawn(move || run_message_loop(ready_tx));
        let handle = match handle {
            Ok(handle) => handle,
            Err(_) => return None,
        };
        let hwnd = ready_rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .ok()?? as HWND;
        Some(Self {
            state: Mutex::new(Some(TrayState {
                hwnd,
                data: zeroed_notify_data(hwnd),
            })),
            thread: Mutex::new(Some(handle)),
        })
    }

    /// 弹出一条气泡通知。`id` 仅用于日志，气泡本身由系统按超时自动消失。
    pub fn notify(&self, title: &str, text: &str) -> bool {
        let Ok(mut guard) = self.state.lock() else {
            return false;
        };
        let Some(state) = guard.as_mut() else {
            return false;
        };
        state.data.szInfoTitle = wide_fixed::<64>(title);
        state.data.szInfo = wide_fixed::<256>(text);
        state.data.dwInfoFlags = NIIF_INFO;
        state.data.uFlags = NIF_INFO;
        // SAFETY: 窗口句柄与数据由本结构持有，`Shell_NotifyIconW` 只读取该结构。
        unsafe { Shell_NotifyIconW(NIM_MODIFY, &state.data) != 0 }
    }

    pub fn shutdown(&self) {
        if let Ok(mut guard) = self.state.lock()
            && let Some(state) = guard.take()
        {
            // SAFETY: 删除托盘图标并结束消息循环线程。
            unsafe {
                Shell_NotifyIconW(NIM_DELETE, &state.data);
                PostMessageW(state.hwnd, WM_QUIT, 0, 0);
            }
        }
        if let Ok(mut guard) = self.thread.lock()
            && let Some(handle) = guard.take()
        {
            let _ = handle.join();
        }
    }
}

impl Drop for Notifier {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn zeroed_notify_data(hwnd: HWND) -> NOTIFYICONDATAW {
    // SAFETY: NOTIFYICONDATAW 是 POD 结构，全零初始化等价于 API 文档要求的清零。
    let mut data: NOTIFYICONDATAW = unsafe { std::mem::zeroed() };
    data.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
    data.hWnd = hwnd;
    data.uID = TRAY_ICON_ID;
    data.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP;
    data.uCallbackMessage = WM_TRAY_CALLBACK;
    // SAFETY: `IDI_APPLICATION` 是系统资源标识，`LoadIconW` 只读取它。
    data.hIcon = unsafe { LoadIconW(std::ptr::null_mut(), IDI_APPLICATION) };
    data.szTip = wide_fixed::<128>(APP_NAME);
    data
}

fn run_message_loop(ready: mpsc::Sender<Option<isize>>) {
    // SAFETY: 注册一个带 NUL 结尾类名的窗口类；窗口过程是静态函数。
    let hwnd = unsafe {
        let class_name: Vec<u16> = "OpenWSA.NotifyWindow\0".encode_utf16().collect();
        let instance = GetModuleHandleW(std::ptr::null());
        let mut wnd_class: WNDCLASSW = std::mem::zeroed();
        wnd_class.lpfnWndProc = Some(wnd_proc);
        wnd_class.hInstance = instance;
        wnd_class.lpszClassName = class_name.as_ptr();
        if RegisterClassW(&wnd_class) == 0 {
            let _ = ready.send(None);
            return;
        }
        CreateWindowExW(
            0,
            class_name.as_ptr(),
            std::ptr::null(),
            0,
            0,
            0,
            0,
            0,
            HWND_MESSAGE,
            std::ptr::null_mut(),
            instance,
            std::ptr::null(),
        )
    };
    if hwnd.is_null() {
        let _ = ready.send(None);
        return;
    }

    let data = zeroed_notify_data(hwnd);
    // SAFETY: 把托盘图标挂到刚创建的消息窗口上。
    if unsafe { Shell_NotifyIconW(NIM_ADD, &data) } == 0 {
        // SAFETY: 托盘注册失败时销毁窗口，避免泄漏。
        unsafe {
            DestroyWindow(hwnd);
        }
        let _ = ready.send(None);
        return;
    }
    if ready.send(Some(hwnd as isize)).is_err() {
        return;
    }

    // SAFETY: 标准窗口消息循环，退出条件是 `WM_QUIT`。
    unsafe {
        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        DestroyWindow(hwnd);
    }
}

/// 从一个固定长度宽字符缓冲里取出 NUL 结尾的字符串（单测用）。
#[cfg(test)]
fn wide_to_string(buf: &[u16]) -> String {
    let len = buf.iter().position(|unit| *unit == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..len])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wide_fixed_truncates_and_terminates() {
        let buf = wide_fixed::<8>("openwsa-通知");
        assert_eq!(buf.len(), 8);
        assert_eq!(buf[7], 0);
        assert!(wide_to_string(&buf).starts_with("openwsa"));
    }

    #[test]
    fn notifier_reports_unavailable_without_crashing() {
        // 无桌面会话时允许返回 None，但有桌面时必须能弹出一条通知并干净关闭。
        if let Some(notifier) = Notifier::new() {
            assert!(notifier.notify("OpenWSA", "notifier smoke test"));
            notifier.shutdown();
        }
    }
}
