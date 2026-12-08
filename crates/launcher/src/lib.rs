//! OpenWSA 启动器库：命令行与图形化启动器共用同一套实现。
//!
//! 发布时只产出一个 `openwsa.exe`：不带子命令直接双击时打开图形化启动器，
//! 带子命令时按命令行工具运行。`openwsa-gui.exe` 是同一实现的
//! windows 子系统入口，供需要零控制台窗口的快捷方式使用。

#![forbid(unsafe_op_in_unsafe_fn)]

#[cfg(not(windows))]
compile_error!("openwsa-launcher 只支持 Windows 宿主");

pub mod cli;
pub mod components;
pub mod console;
pub mod doctor;
pub mod gui;
pub mod setup;
pub mod vm;

use std::path::PathBuf;
use std::process::ExitCode;

pub fn init_dpi_awareness() {
    // 声明 per-monitor DPI 感知：保证图形化启动器与多窗口应用画面在高缩放下 1:1 清晰显示。
    unsafe {
        windows_sys::Win32::UI::HiDpi::SetProcessDpiAwarenessContext(
            windows_sys::Win32::UI::HiDpi::DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
        );
    }
}

/// 入口分流结果。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Entry {
    Gui,
    Cli,
}

/// 没有参数时是双击启动，打开图形界面；其余情况都按命令行解析。
fn entry(args: &[String]) -> Entry {
    if args.is_empty() {
        Entry::Gui
    } else {
        Entry::Cli
    }
}

/// `openwsa.exe` 的统一入口。
pub fn run() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    run_with_args(args)
}

fn run_with_args(args: Vec<String>) -> ExitCode {
    if entry(&args) == Entry::Gui {
        return run_gui(gui::GuiConfig::default());
    }

    console::enable_utf8();
    init_dpi_awareness();
    match cli::parse(args) {
        Ok(cli::Command::Doctor { strict }) => doctor::run(strict),
        Ok(cli::Command::Setup(cfg)) => setup::run(cfg),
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
        Ok(cli::Command::Gui(cfg)) => run_gui(cfg),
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

/// 图形化启动器入口：双击启动时 Windows 会先给控制台子系统程序分配一个控制台窗口，
/// 这里把它隐藏掉；从已有终端启动时控制台属于父进程，保持原样。
fn run_gui(cfg: gui::GuiConfig) -> ExitCode {
    console::hide_owned_console();
    init_dpi_awareness();
    gui::run(cfg)
}

/// `openwsa-gui.exe` 的入口：windows 子系统，本来就没有控制台，只接受图形界面参数。
pub fn run_gui_standalone() -> ExitCode {
    let mut args = std::env::args().skip(1);
    let mut log_dir: Option<PathBuf> = None;
    let mut initial_page: Option<gui::Page> = None;
    while let Some(arg) = args.next() {
        if arg == "--log-dir"
            && let Some(val) = args.next()
        {
            log_dir = Some(PathBuf::from(val));
        } else if arg == "--page"
            && let Some(val) = args.next()
        {
            initial_page = gui::Page::parse(&val);
        }
    }
    run_gui(gui::GuiConfig {
        log_dir,
        initial_page,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_args_opens_gui() {
        assert_eq!(entry(&[]), Entry::Gui);
    }

    #[test]
    fn subcommands_stay_on_the_cli() {
        for args in [
            vec!["doctor".to_string()],
            vec!["gui".to_string()],
            vec!["help".to_string()],
            vec!["--version".to_string()],
        ] {
            assert_eq!(entry(&args), Entry::Cli, "args: {args:?}");
        }
    }
}
