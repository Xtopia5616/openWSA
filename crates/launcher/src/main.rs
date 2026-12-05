//! OpenWSA 启动器入口。
//!
//! 子命令：`doctor` 环境探测；`run` / `stop` / `balloon` / `display` 管理 WHP 实例；
//! `apps` / `launch` / `kill` / `install` / `status` / `focus` / `shortcuts` 经宿主命令管道操作运行中的客机。

#![forbid(unsafe_op_in_unsafe_fn)]

#[cfg(not(windows))]
compile_error!("openwsa-launcher 只支持 Windows 宿主");

mod cli;
mod console;
mod doctor;
mod vm;

use std::process::ExitCode;

fn main() -> ExitCode {
    console::enable_utf8();
    // 声明 per-monitor DPI 感知：不声明时 Windows 会把窗口按系统缩放虚拟化（150% 下
    // 480×800 的客户区被放大成 720×1200 物理像素再由合成器拉伸），多窗口的应用画面
    // 因此既变大又发糊。声明后客户区尺寸就是物理像素，虚拟显示按同一尺寸创建即可 1:1 贴图。
    unsafe {
        windows_sys::Win32::UI::HiDpi::SetProcessDpiAwarenessContext(
            windows_sys::Win32::UI::HiDpi::DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
        );
    }
    match cli::parse(std::env::args().skip(1)) {
        Ok(cli::Command::Doctor { strict }) => doctor::run(strict),
        Ok(cli::Command::Run(cfg)) => vm::run(*cfg),
        Ok(cli::Command::Stop(cfg)) => vm::stop(cfg),
        Ok(cli::Command::Balloon(cfg)) => vm::balloon(cfg),
        Ok(cli::Command::Display(cfg)) => vm::display(cfg),
        Ok(cli::Command::Snapshot(cfg)) => vm::snapshot(cfg),
        Ok(cli::Command::Location(cfg)) => vm::location(cfg),
        Ok(cli::Command::Camera(cfg)) => vm::camera(cfg),
        Ok(cli::Command::Video(cfg)) => vm::video(cfg),
        Ok(cli::Command::KeymapValidate(cfg)) => vm::keymap_validate(cfg),
        Ok(cli::Command::Tray(cfg)) => vm::run_tray(cfg),
        Ok(cli::Command::Settings(cfg)) => vm::run_settings(cfg),
        Ok(cli::Command::App(cfg)) => vm::apps(cfg),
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
        Err(cli::ParseError::InvalidValue { flag, reason }) => {
            eprintln!("参数错误 {flag}：{reason}\n");
            cli::print_help();
            ExitCode::from(2)
        }
    }
}
