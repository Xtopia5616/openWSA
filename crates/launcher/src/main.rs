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
