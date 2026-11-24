//! OpenWSA 启动器入口。
//!
//! 当前只提供 `doctor` 环境探测，用于在 M0 之前确认机器能否运行 WHP 虚拟机。
//! 后续的实例管理、窗口宿主与 VMM 进程编排都从这里接入。

#![forbid(unsafe_op_in_unsafe_fn)]

#[cfg(not(windows))]
compile_error!("openwsa-launcher 只支持 Windows 宿主");

mod cli;
mod console;
mod doctor;

use std::process::ExitCode;

fn main() -> ExitCode {
    console::enable_utf8();
    match cli::parse(std::env::args().skip(1)) {
        Ok(cli::Command::Doctor { strict }) => doctor::run(strict),
        Ok(cli::Command::Version) => {
            println!("openwsa {}", env!("CARGO_PKG_VERSION"));
            ExitCode::SUCCESS
        }
        Ok(cli::Command::Help) | Err(cli::ParseError::Help) => {
            cli::print_help();
            ExitCode::SUCCESS
        }
        Err(cli::ParseError::Unknown(arg)) => {
            eprintln!("未知参数：{arg}\n");
            cli::print_help();
            ExitCode::from(2)
        }
    }
}
