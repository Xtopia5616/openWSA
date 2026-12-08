//! OpenWSA 启动器入口：无参数时打开图形化启动器，带参数时按命令行工具运行。

fn main() -> std::process::ExitCode {
    openwsa_launcher::run()
}
