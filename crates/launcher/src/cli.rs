//! 命令行参数解析。命令数量很少，保持无依赖。

pub enum Command {
    Doctor { strict: bool },
    Version,
    Help,
}

pub enum ParseError {
    /// 请求帮助，按成功处理。
    Help,
    Unknown(String),
}

pub fn parse(args: impl IntoIterator<Item = String>) -> Result<Command, ParseError> {
    let mut args = args.into_iter();
    let Some(first) = args.next() else {
        return Ok(Command::Help);
    };

    match first.as_str() {
        "doctor" => {
            let mut strict = false;
            for arg in args {
                match arg.as_str() {
                    "--strict" => strict = true,
                    "-h" | "--help" => return Err(ParseError::Help),
                    other => return Err(ParseError::Unknown(other.to_string())),
                }
            }
            Ok(Command::Doctor { strict })
        }
        "version" | "--version" | "-V" => Ok(Command::Version),
        "help" | "--help" | "-h" => Ok(Command::Help),
        other => Err(ParseError::Unknown(other.to_string())),
    }
}

pub fn print_help() {
    println!(
        "\
openwsa — OpenWSA 启动器

用法:
  openwsa doctor [--strict]   检查本机是否满足 WHP 与图形条件
  openwsa version             输出版本
  openwsa help                显示本帮助

选项:
  --strict   任一检查失败时以退出码 1 结束，供安装脚本与 CI 调用"
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_args(args: &[&str]) -> Result<Command, ParseError> {
        parse(args.iter().map(|arg| arg.to_string()))
    }

    #[test]
    fn empty_args_show_help() {
        assert!(matches!(parse_args(&[]), Ok(Command::Help)));
    }

    #[test]
    fn doctor_defaults_to_non_strict() {
        assert!(matches!(
            parse_args(&["doctor"]),
            Ok(Command::Doctor { strict: false })
        ));
    }

    #[test]
    fn doctor_accepts_strict() {
        assert!(matches!(
            parse_args(&["doctor", "--strict"]),
            Ok(Command::Doctor { strict: true })
        ));
    }

    #[test]
    fn doctor_rejects_unknown_option() {
        assert!(matches!(
            parse_args(&["doctor", "--frobnicate"]),
            Err(ParseError::Unknown(arg)) if arg == "--frobnicate"
        ));
    }

    #[test]
    fn version_flags() {
        assert!(matches!(parse_args(&["--version"]), Ok(Command::Version)));
        assert!(matches!(parse_args(&["-V"]), Ok(Command::Version)));
    }
}
