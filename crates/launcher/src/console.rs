//! 控制台输出编码与环境处理。
//!
//! Rust 以 UTF-8 字节写入标准输出，Windows 控制台按当前代码页解释这些字节，
//! 中文在默认代码页下显示为乱码。检测到标准输出连接控制台时，把代码页切换到 65001。
//!
//! 启动器是控制台子系统程序：双击 `openwsa.exe` 时 Windows 会先分配一个控制台窗口，
//! 再进入图形化启动器。`hide_owned_console` 在确认控制台由本进程独占后把它隐藏，
//! 避免图形界面上挂着一个黑色控制台；从终端启动时控制台归父进程所有，不能动。

use std::ffi::c_void;

use windows_sys::Win32::System::Console::{GetConsoleProcessList, GetConsoleWindow};
use windows_sys::Win32::UI::WindowsAndMessaging::{SW_HIDE, ShowWindow};

type Handle = *mut c_void;

const STD_OUTPUT_HANDLE: u32 = 0xFFFF_FFF5; // (DWORD)-11
const UTF8_CODE_PAGE: u32 = 65001;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetStdHandle(std_handle: u32) -> Handle;
    fn GetConsoleMode(console: Handle, mode: *mut u32) -> i32;
    fn SetConsoleOutputCP(code_page: u32) -> i32;
    fn SetConsoleCP(code_page: u32) -> i32;
}

/// 标准输出连接控制台时切换到 UTF-8；输出已重定向时不做改动。
pub fn enable_utf8() {
    // SAFETY: 只调用 Win32 控制台接口。GetConsoleMode 失败表示标准输出不是控制台。
    unsafe {
        let stdout = GetStdHandle(STD_OUTPUT_HANDLE);
        let mut mode = 0u32;
        if GetConsoleMode(stdout, &mut mode) == 0 {
            return;
        }
        SetConsoleOutputCP(UTF8_CODE_PAGE);
        SetConsoleCP(UTF8_CODE_PAGE);
    }
}

/// 控制台只被本进程使用时隐藏它的窗口；被其它进程共享（从终端启动）时保持不动。
pub fn hide_owned_console() {
    // SAFETY: 缓冲区长度为 2，接口返回实际需要的进程数；超过 1 说明控制台不是本进程独占。
    unsafe {
        let mut pids = [0u32; 2];
        let count = GetConsoleProcessList(pids.as_mut_ptr(), pids.len() as u32);
        if count != 1 {
            return;
        }
        let hwnd = GetConsoleWindow();
        if hwnd.is_null() {
            return;
        }
        ShowWindow(hwnd, SW_HIDE);
    }
}
