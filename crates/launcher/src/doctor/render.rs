//! 探测结果的排版。

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Level {
    Ok,
    Warn,
    Fail,
    Info,
}

impl Level {
    pub fn tag(self) -> &'static str {
        match self {
            Self::Ok => "[ok]",
            Self::Warn => "[warn]",
            Self::Fail => "[fail]",
            Self::Info => "[info]",
        }
    }
}

pub struct Check {
    pub level: Level,
    pub text: String,
}

impl Check {
    pub fn ok(text: impl Into<String>) -> Self {
        Self {
            level: Level::Ok,
            text: text.into(),
        }
    }

    pub fn warn(text: impl Into<String>) -> Self {
        Self {
            level: Level::Warn,
            text: text.into(),
        }
    }

    pub fn fail(text: impl Into<String>) -> Self {
        Self {
            level: Level::Fail,
            text: text.into(),
        }
    }

    pub fn info(text: impl Into<String>) -> Self {
        Self {
            level: Level::Info,
            text: text.into(),
        }
    }
}

pub struct Report {
    pub facts: Vec<(String, String)>,
    pub checks: Vec<Check>,
    pub summary: String,
}

impl Report {
    pub fn has_failure(&self) -> bool {
        self.checks.iter().any(|check| check.level == Level::Fail)
    }
}

pub fn format_report(report: &Report) -> String {
    let mut out = String::new();
    out.push_str(&format!(
        "openwsa {} doctor\r\n\r\n",
        env!("CARGO_PKG_VERSION")
    ));
    for (key, value) in &report.facts {
        out.push_str(&format!(
            "{key:<12} {}\r\n",
            value.replace('\n', "\r\n             ")
        ));
    }
    if !report.checks.is_empty() {
        out.push_str("\r\n检查\r\n");
        for check in &report.checks {
            out.push_str(&format!("{:<6} {}\r\n", check.level.tag(), check.text));
        }
    }
    out.push_str(&format!("\r\n{}\r\n", report.summary));
    out
}

pub fn print(report: &Report) {
    println!("openwsa {} doctor", env!("CARGO_PKG_VERSION"));
    println!();

    for (key, value) in &report.facts {
        println!("{key:<12} {}", value.replace('\n', "\n             "));
    }

    if !report.checks.is_empty() {
        println!();
        println!("检查");
        for check in &report.checks {
            println!("{:<6} {}", check.level.tag(), check.text);
        }
    }

    println!();
    println!("{}", report.summary);
}

/// 按 1024 进制显示容量，保留一位小数。
pub fn format_bytes(bytes: u64) -> String {
    const KIB: u64 = 1024;
    const MIB: u64 = KIB * 1024;
    const GIB: u64 = MIB * 1024;

    let value = bytes as f64;
    if bytes >= GIB {
        format!("{:.1} GiB", value / GIB as f64)
    } else if bytes >= MIB {
        format!("{:.1} MiB", value / MIB as f64)
    } else if bytes >= KIB {
        format!("{:.1} KiB", value / KIB as f64)
    } else {
        format!("{bytes} B")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bytes_below_one_kib_are_plain() {
        assert_eq!(format_bytes(0), "0 B");
        assert_eq!(format_bytes(512), "512 B");
    }

    #[test]
    fn bytes_use_binary_units() {
        assert_eq!(format_bytes(1536), "1.5 KiB");
        assert_eq!(format_bytes(5 * 1024 * 1024), "5.0 MiB");
        assert_eq!(format_bytes(2 * 1024 * 1024 * 1024), "2.0 GiB");
    }

    #[test]
    fn failure_is_detected() {
        let report = Report {
            facts: Vec::new(),
            checks: vec![Check::warn("w")],
            summary: String::new(),
        };
        assert!(!report.has_failure());

        let report = Report {
            facts: Vec::new(),
            checks: vec![Check::fail("f")],
            summary: String::new(),
        };
        assert!(report.has_failure());
    }
}
