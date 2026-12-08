//! OpenWSA 独立图形化启动器入口（Windows GUI 子系统，双击启动无黑色控制台窗口）。

#![windows_subsystem = "windows"]

fn main() -> std::process::ExitCode {
    openwsa_launcher::run_gui_standalone()
}
