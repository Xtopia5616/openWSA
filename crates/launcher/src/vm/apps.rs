//! `openwsa apps | launch | kill | install | status | focus | shortcuts`：经宿主命令管道
//! 操作运行中的实例（命令管道由 `openwsa run` 在 [`super::commands`] 里监听）。
//!
//! 命令只是被排进队列；客机代理用 `CMD_POLL` 取走执行，再用 `CMD_RESULT` 回报。这里默认等待
//! 回报出现在 `STATUS` 里，超时则只提示命令已入队。
//!
//! `launch` 默认把应用起在 `Display 0` 主窗口；`--display` 指定其它屏，`--window` 在多窗口
//! 模式下要求宿主先建一个应用窗口（[ADR-0022](../../../docs/adr/0022-per-app-window-frame-transport.md)）。

use std::path::Path;
use std::path::PathBuf;
use std::process::ExitCode;
use std::thread;
use std::time::Duration;
use std::time::Instant;

use super::bridge;
use super::commands;
use super::read_state_value;
use super::shortcuts;

/// 等待客机回报命令结果的默认时长。
const DEFAULT_WAIT: Duration = Duration::from_secs(20);
const POLL_INTERVAL: Duration = Duration::from_millis(300);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AppAction {
    Apps,
    Launch {
        package: String,
        activity: String,
        display_id: Option<u32>,
        /// 多窗口模式：为应用建一个宿主窗口与可信虚拟显示。
        window: bool,
    },
    Kill {
        package: String,
    },
    Install {
        apk: PathBuf,
    },
    Status,
    Focus,
    Ime {
        text: String,
    },
    Shortcuts {
        directory: Option<PathBuf>,
    },
}

#[derive(Clone, Debug)]
pub struct AppConfig {
    pub command_pipe: Option<String>,
    pub log_dir: Option<PathBuf>,
    /// 为 `true` 时不等待客机回报。
    pub no_wait: bool,
    pub action: AppAction,
}

pub fn run(cfg: AppConfig) -> ExitCode {
    let Some(pipe) = cfg
        .command_pipe
        .clone()
        .or_else(|| read_state_value(cfg.log_dir.as_deref(), "command_pipe"))
    else {
        eprintln!(
            "openwsa 失败：未指定 --command-pipe 且未找到运行状态文件（实例是否已用 `openwsa run` 启动？）"
        );
        return ExitCode::from(2);
    };
    match execute(&cfg, &pipe) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("openwsa 失败：{err}");
            ExitCode::from(1)
        }
    }
}

fn execute(cfg: &AppConfig, pipe: &str) -> Result<(), String> {
    match &cfg.action {
        AppAction::Apps => {
            let apps = fetch_apps(pipe)?;
            if apps.is_empty() {
                println!("客机尚未上报应用清单（代理未启动，或还在启动中）。");
            }
            for (label, package) in apps {
                println!("{package}\t{label}");
            }
            Ok(())
        }
        AppAction::Launch {
            package,
            activity,
            display_id,
            window,
        } => {
            let mut request = format!(
                "{{\"op\":\"APP_LAUNCH\",\"package\":{},\"activity\":{}",
                bridge::json_escape(package),
                bridge::json_escape(activity)
            );
            if let Some(display) = display_id {
                request.push_str(&format!(",\"display_id\":{display}"));
            }
            if *window {
                request.push_str(",\"window\":true");
            }
            request.push('}');
            let reply = checked(commands::send_request(pipe, &request)?)?;
            let id = command_id(&reply)?;
            let display = bridge::extract_json_u64(&reply, "display_id").unwrap_or(0);
            if *window {
                let window_id = bridge::extract_json_u64(&reply, "window_id").unwrap_or(0);
                println!("已排队启动 {package}（命令 {id}，宿主窗口 {window_id}）");
            } else {
                println!("已排队启动 {package}（命令 {id}，显示 {display}）");
            }
            match wait_result(cfg, pipe, id) {
                Ok(()) => Ok(()),
                Err(err)
                    if display_id.is_none()
                        && display != 0
                        && is_secondary_display_launch_denied(&err) =>
                {
                    eprintln!(
                        "openwsa：显示 {display} 暂不支持托管任务（canHostTasks=false），回退至主显示 0 启动 {package}。"
                    );
                    let fallback_req = format!(
                        "{{\"op\":\"APP_LAUNCH\",\"package\":{},\"activity\":{},\"display_id\":0}}",
                        bridge::json_escape(package),
                        bridge::json_escape(activity)
                    );
                    let fb_reply = checked(commands::send_request(pipe, &fallback_req)?)?;
                    let fb_id = command_id(&fb_reply)?;
                    println!("已排队启动 {package}（命令 {fb_id}，显示 0）");
                    wait_result(cfg, pipe, fb_id)
                }
                Err(err) => Err(err),
            }
        }
        AppAction::Kill { package } => {
            let request = format!(
                "{{\"op\":\"APP_STOP\",\"package\":{}}}",
                bridge::json_escape(package)
            );
            let reply = checked(commands::send_request(pipe, &request)?)?;
            let id = command_id(&reply)?;
            println!("已排队停止 {package}（命令 {id}）");
            wait_result(cfg, pipe, id)
        }
        AppAction::Install { apk } => {
            let absolute = std::path::absolute(apk)
                .map_err(|e| format!("无法解析 APK 路径 {}：{e}", apk.display()))?;
            let request = format!(
                "{{\"op\":\"INSTALL_APK\",\"path\":{}}}",
                bridge::json_escape(&absolute.to_string_lossy())
            );
            let reply = checked(commands::send_request(pipe, &request)?)?;
            let id = command_id(&reply)?;
            println!("已排队安装 {}（命令 {id}）", absolute.display());
            wait_result(cfg, pipe, id)
        }
        AppAction::Status => {
            let reply = checked(commands::send_request(pipe, "{\"op\":\"STATUS\"}")?)?;
            print!("{reply}");
            Ok(())
        }
        AppAction::Focus => {
            let reply = checked(commands::send_request(pipe, "{\"op\":\"DISPLAY0_FOCUS\"}")?)?;
            let id = command_id(&reply)?;
            println!("已排队前置 Display 0（命令 {id}）");
            wait_result(cfg, pipe, id)
        }
        AppAction::Ime { text } => {
            let request = format!(
                "{{\"op\":\"IME_COMMIT\",\"text\":{}}}",
                bridge::json_escape(text)
            );
            let reply = checked(commands::send_request(pipe, &request)?)?;
            let _ = reply;
            println!(
                "已把 {} 个字符交给客机辅助输入法上屏。",
                text.chars().count()
            );
            Ok(())
        }
        AppAction::Shortcuts { directory } => {
            let apps = fetch_apps_with_icons(pipe)?;
            let exe =
                std::env::current_exe().map_err(|e| format!("无法取得 openwsa.exe 路径：{e}"))?;
            let directory = directory
                .clone()
                .or_else(default_shortcut_dir)
                .ok_or_else(|| "无法确定开始菜单目录，请用 --dir 指定".to_string())?;
            let report = shortcuts::sync_shortcuts_with_icons(&apps, &exe, &directory)
                .map_err(|e| format!("写入快捷方式失败：{e}"))?;
            println!(
                "已在 {} 写入 {} 个快捷方式（{} 个应用图标），清理 {} 个已卸载应用的旧快捷方式。",
                report.directory.display(),
                report.written,
                report.icons_written,
                report.removed
            );
            Ok(())
        }
    }
}

fn default_shortcut_dir() -> Option<PathBuf> {
    let appdata = std::env::var_os("APPDATA")?;
    Some(
        Path::new(&appdata)
            .join("Microsoft")
            .join("Windows")
            .join("Start Menu")
            .join("Programs")
            .join("OpenWSA"),
    )
}

fn is_secondary_display_launch_denied(err: &str) -> bool {
    err.contains("launchDisplayId=") || err.contains("cannot host tasks")
}

/// 应答顶层带 `"ok":false` 时转成错误，否则原样返回（避免被 `STATUS.commands` 内嵌失败误触发）。
fn checked(reply: String) -> Result<String, String> {
    if bridge::extract_json_bool(&reply, "ok") == Some(false) {
        let error = bridge::extract_json_string(&reply, "error")
            .unwrap_or_else(|| reply.trim().to_string());
        return Err(error);
    }
    Ok(reply)
}

fn command_id(reply: &str) -> Result<u64, String> {
    bridge::extract_json_u64(reply, "command_id")
        .ok_or_else(|| format!("应答缺少 command_id：{}", reply.trim()))
}

fn fetch_apps(pipe: &str) -> Result<Vec<(String, String)>, String> {
    let reply = checked(commands::send_request(pipe, "{\"op\":\"LIST_APPS\"}")?)?;
    Ok(parse_apps(&reply))
}

fn fetch_apps_with_icons(pipe: &str) -> Result<Vec<(String, String, String)>, String> {
    let reply = checked(commands::send_request(
        pipe,
        "{\"op\":\"LIST_APPS\",\"icons\":true}",
    )?)?;
    Ok(parse_apps_with_icons(&reply))
}

fn wait_result(cfg: &AppConfig, pipe: &str, id: u64) -> Result<(), String> {
    if cfg.no_wait {
        return Ok(());
    }
    let deadline = Instant::now() + DEFAULT_WAIT;
    while Instant::now() < deadline {
        let reply = checked(commands::send_request(pipe, "{\"op\":\"STATUS\"}")?)?;
        if let Some((ok, error)) = find_result(&reply, id) {
            return if ok {
                println!("客机已完成命令 {id}。");
                Ok(())
            } else {
                Err(format!("客机执行命令 {id} 失败：{error}"))
            };
        }
        thread::sleep(POLL_INTERVAL);
    }
    println!(
        "命令 {id} 已入队，{} 秒内客机还没有回报（代理未运行？）。",
        DEFAULT_WAIT.as_secs()
    );
    Ok(())
}

/// 把 JSON 数组文本拆成顶层对象切片；识别字符串与转义，避免被标签里的括号干扰。
pub(super) fn split_objects(text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut depth = 0usize;
    let mut start = 0usize;
    let mut in_string = false;
    let mut escaped = false;
    for (idx, ch) in text.char_indices() {
        if in_string {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_string = false;
            }
            continue;
        }
        match ch {
            '"' => in_string = true,
            '{' => {
                if depth == 0 {
                    start = idx;
                }
                depth += 1;
            }
            '}' if depth > 0 => {
                depth -= 1;
                if depth == 0 {
                    out.push(&text[start..=idx]);
                }
            }
            _ => {}
        }
    }
    out
}

/// 取出 `"key":[ … ]` 数组的内部文本。
fn array_body<'a>(text: &'a str, key: &str) -> Option<&'a str> {
    let pat = format!("\"{key}\":[");
    let begin = text.find(&pat)? + pat.len();
    let mut depth = 1usize;
    let mut in_string = false;
    let mut escaped = false;
    for (idx, ch) in text[begin..].char_indices() {
        if in_string {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_string = false;
            }
            continue;
        }
        match ch {
            '"' => in_string = true,
            '[' => depth += 1,
            ']' => {
                depth -= 1;
                if depth == 0 {
                    return Some(&text[begin..begin + idx]);
                }
            }
            _ => {}
        }
    }
    None
}

/// 解析 `LIST_APPS` 应答为 `(label, package)`，按标签排序。
pub(crate) fn parse_apps(reply: &str) -> Vec<(String, String)> {
    parse_apps_with_icons(reply)
        .into_iter()
        .map(|(label, package, _)| (label, package))
        .collect()
}

/// 解析 `LIST_APPS` 应答为 `(label, package, icon_png_b64)`，按标签排序。
pub(super) fn parse_apps_with_icons(reply: &str) -> Vec<(String, String, String)> {
    let Some(body) = array_body(reply, "apps") else {
        return Vec::new();
    };
    let mut apps: Vec<(String, String, String)> = split_objects(body)
        .into_iter()
        .filter_map(|object| {
            let package = bridge::extract_json_string(object, "package")?;
            let label = bridge::extract_json_string(object, "label")
                .filter(|label| !label.is_empty())
                .unwrap_or_else(|| package.clone());
            let icon = bridge::extract_json_string(object, "icon_png_b64").unwrap_or_default();
            Some((label, package, icon))
        })
        .collect();
    apps.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    apps
}

/// 在 `STATUS` 应答的 `commands` 数组里找指定命令的回报，返回 `(ok, error)`。
pub(super) fn find_result(reply: &str, id: u64) -> Option<(bool, String)> {
    let body = array_body(reply, "commands")?;
    split_objects(body).into_iter().find_map(|object| {
        (bridge::extract_json_u64(object, "id")? == id).then(|| {
            (
                object.contains("\"ok\":true"),
                bridge::extract_json_string(object, "error").unwrap_or_default(),
            )
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn apps_reply_is_parsed_and_sorted_by_label() {
        let reply = r#"{"ok":true,"apps":[{"package":"com.b","label":"Zeta {x}","activity":"A","updated_ms":1},{"package":"com.a","label":"设置","activity":"B","updated_ms":2},{"package":"com.c","label":"","activity":"C","updated_ms":3}]}"#;
        let apps = parse_apps(reply);
        assert_eq!(apps.len(), 3);
        assert!(apps.contains(&("Zeta {x}".to_string(), "com.b".to_string())));
        assert!(apps.contains(&("设置".to_string(), "com.a".to_string())));
        // 空标签回退为包名。
        assert!(apps.contains(&("com.c".to_string(), "com.c".to_string())));
    }

    #[test]
    fn empty_or_missing_apps_array_gives_no_apps() {
        assert!(parse_apps("{\"ok\":true,\"apps\":[]}").is_empty());
        assert!(parse_apps("{\"ok\":true}").is_empty());
    }

    #[test]
    fn command_result_lookup_matches_id_and_reports_error() {
        let reply = r#"{"ok":true,"status":{"boot_completed":true},"commands":[{"id":3,"ok":true,"error":"","timestamp_ms":9},{"id":4,"ok":false,"error":"not_installed","timestamp_ms":10}],"apps":2,"notifications":0}"#;
        assert_eq!(find_result(reply, 3), Some((true, String::new())));
        assert_eq!(
            find_result(reply, 4),
            Some((false, "not_installed".to_string()))
        );
        assert_eq!(find_result(reply, 5), None);
    }

    #[test]
    fn checked_turns_error_replies_into_errors() {
        assert!(checked("{\"ok\":true}\n".to_string()).is_ok());
        assert!(
            checked(
                "{\"ok\":true,\"commands\":[{\"id\":1,\"ok\":false,\"error\":\"old\"}]}\n"
                    .to_string()
            )
            .is_ok()
        );
        let err =
            checked("{\"ok\":false,\"error\":\"missing_package\"}\n".to_string()).unwrap_err();
        assert_eq!(err, "missing_package");
        assert!(is_secondary_display_launch_denied(
            "Permission Denial: starting Intent with launchDisplayId=1"
        ));
        assert!(!is_secondary_display_launch_denied("no_launch_intent"));
    }

    #[test]
    fn detects_bundled_agent_from_version_file_and_manifest() {
        let dir =
            std::env::temp_dir().join(format!("openwsa-bundled-agent-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let exe_dir = dir.join("bin");
        std::fs::create_dir_all(&exe_dir).unwrap();
        std::fs::write(exe_dir.join("openwsa-agent.apk"), b"PK\x03\x04").unwrap();
        std::fs::write(exe_dir.join("openwsa-agent.version"), "2\n").unwrap();
        let found = detect_bundled_agent_from(Some(&exe_dir), None).unwrap();
        assert_eq!(found.version_code, 2);
        assert!(found.apk_path.ends_with("openwsa-agent.apk"));

        // Falls back to guest/agent/AndroidManifest.xml in workspace cwd
        let repo = dir.join("repo");
        std::fs::create_dir_all(repo.join("guest/agent/build")).unwrap();
        std::fs::write(
            repo.join("guest/agent/build/openwsa-agent.apk"),
            b"PK\x03\x04",
        )
        .unwrap();
        std::fs::write(
            repo.join("guest/agent/AndroidManifest.xml"),
            r#"<manifest android:versionCode="5" android:versionName="0.5.0"/>"#,
        )
        .unwrap();
        let ws_found = detect_bundled_agent_from(None, Some(&repo)).unwrap();
        assert_eq!(ws_found.version_code, 5);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// 随附在发布包或构建目录中的新版 `openwsa-agent.apk` 信息。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BundledAgentInfo {
    pub apk_path: PathBuf,
    pub version_code: u64,
}

/// 查找宿主随附的 `openwsa-agent.apk` 及其 `versionCode`。
pub fn detect_bundled_agent() -> Option<BundledAgentInfo> {
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf));
    let cwd = std::env::current_dir().ok();
    detect_bundled_agent_from(exe_dir.as_deref(), cwd.as_deref())
}

pub fn detect_bundled_agent_from(
    exe_dir: Option<&Path>,
    cwd: Option<&Path>,
) -> Option<BundledAgentInfo> {
    let mut roots: Vec<PathBuf> = Vec::new();
    if let Some(dir) = exe_dir {
        roots.push(dir.to_path_buf());
        if let Some(parent) = dir.parent() {
            roots.push(parent.to_path_buf());
        }
    }
    if let Some(dir) = cwd {
        roots.push(dir.to_path_buf());
    }

    for root in &roots {
        let apk = root.join("openwsa-agent.apk");
        let ver_file = root.join("openwsa-agent.version");
        if apk.is_file()
            && ver_file.is_file()
            && let Ok(raw) = std::fs::read_to_string(&ver_file)
            && let Ok(version_code) = raw.trim().parse::<u64>()
        {
            return Some(BundledAgentInfo {
                apk_path: apk,
                version_code,
            });
        }
        let manifest = root.join("AndroidManifest.xml");
        if apk.is_file()
            && manifest.is_file()
            && let Some(version_code) = parse_manifest_version_code(&manifest)
        {
            return Some(BundledAgentInfo {
                apk_path: apk,
                version_code,
            });
        }
    }

    // 开发仓库布局：`guest/agent/build/openwsa-agent.apk` + `guest/agent/AndroidManifest.xml`
    for root in &roots {
        let mut cursor = Some(root.as_path());
        while let Some(dir) = cursor {
            let apk = dir.join("guest/agent/build/openwsa-agent.apk");
            let manifest = dir.join("guest/agent/AndroidManifest.xml");
            if apk.is_file()
                && manifest.is_file()
                && let Some(version_code) = parse_manifest_version_code(&manifest)
            {
                return Some(BundledAgentInfo {
                    apk_path: apk,
                    version_code,
                });
            }
            cursor = dir.parent();
        }
    }
    None
}

fn parse_manifest_version_code(manifest_path: &Path) -> Option<u64> {
    let text = std::fs::read_to_string(manifest_path).ok()?;
    let idx = text.find("android:versionCode=")?;
    let rest = &text[idx + "android:versionCode=".len()..];
    let quote = rest.chars().next().filter(|c| *c == '"' || *c == '\'')?;
    let val = rest[1..].split(quote).next()?;
    val.trim().parse::<u64>().ok()
}
