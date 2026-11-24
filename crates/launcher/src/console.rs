//! 控制台输出编码处理。
//!
//! Rust 以 UTF-8 字节写入标准输出，Windows 控制台按当前代码页解释这些字节，
//! 中文在默认代码页下显示为乱码。检测到标准输出连接控制台时，把代码页切换到 65001。

use std::ffi::c_void;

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
