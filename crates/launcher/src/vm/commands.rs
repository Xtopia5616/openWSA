//! 宿主命令管道与虚拟显示分配。
//!
//! `openwsa run` 在桥接线程里监听 `\\.\pipe\openwsa-cmd-<run_id>`：`openwsa launch` /
//! `openwsa install` / `openwsa status` 这类短命令通过它把操作排进 `BridgeState` 的命令队列，
//! 客机代理用 `CMD_POLL` 取走执行并 `CMD_RESULT` 回报。
//!
//! 应用窗口的虚拟显示也在这里分配：`APP_LAUNCH` 没有显式 `display_id` 时，选一个未被占用的
//! 非 0 显示（上限 `MAX_APP_WINDOWS`），必要时通过 crosvm 控制管道热插一路新显示
//! （[ADR-0015](../../docs/adr/0015-multi-window-scanout.md)）。

use std::fs;
use std::io::BufRead;
use std::io::BufReader;
use std::io::Write;
use std::os::windows::io::RawHandle;
use std::path::Path;
use std::path::PathBuf;
use std::process::Command;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering;
use std::thread;
use std::thread::JoinHandle;
use std::time::Duration;

use super::bridge;
use super::bridge::BridgeEnv;
use super::bridge::BridgeState;
use super::bridge::GuestApp;
use super::bridge::HostCommand;
use super::pipe::open_client_pipe;

/// 命令管道的读请求超时。
const COMMAND_TIMEOUT: Duration = Duration::from_secs(10);

#[link(name = "kernel32")]
unsafe extern "system" {
    fn DisconnectNamedPipe(handle: isize) -> i32;
}

fn disconnect(handle: RawHandle) {
    // SAFETY: 调用方传入的是刚由 `create_pipe_server` 创建的服务端句柄。
    unsafe {
        DisconnectNamedPipe(handle as isize);
    }
}

/// 启动命令管道服务端线程。
pub fn spawn_command_server(
    pipe_name: String,
    state: Arc<Mutex<BridgeState>>,
    env: Arc<BridgeEnv>,
    stop: Arc<AtomicBool>,
) -> JoinHandle<()> {
    thread::Builder::new()
        .name("openwsa-command".into())
        .spawn(move || {
            while !stop.load(Ordering::Relaxed) {
                let pipe = match bridge::create_pipe_server(&pipe_name, false) {
                    Ok(pipe) => pipe,
                    Err(_) => {
                        thread::sleep(Duration::from_millis(50));
                        continue;
                    }
                };
                use std::os::windows::io::AsRawHandle;
                if bridge::accept_pipe_client(pipe.as_raw_handle()).is_err()
                    || stop.load(Ordering::Relaxed)
                {
                    disconnect(pipe.as_raw_handle());
                    continue;
                }
                let state_conn = Arc::clone(&state);
                let env_conn = Arc::clone(&env);
                let stop_conn = Arc::clone(&stop);
                thread::spawn(move || {
                    let Ok(clone_rd) = pipe.try_clone() else {
                        return;
                    };
                    let mut reader = BufReader::new(clone_rd);
                    let mut writer = pipe;
                    let mut line = String::new();
                    while !stop_conn.load(Ordering::Relaxed) {
                        line.clear();
                        match reader.read_line(&mut line) {
                            Ok(0) | Err(_) => break,
                            Ok(_) => {
                                let response =
                                    handle_command_request(&line, &state_conn, &env_conn);
                                if writer.write_all(response.as_bytes()).is_err()
                                    || writer.flush().is_err()
                                {
                                    break;
                                }
                            }
                        }
                    }
                });
            }
        })
        .expect("无法创建命令管道线程")
}

/// 处理一条命令管道请求。
fn handle_command_request(line: &str, state: &Mutex<BridgeState>, env: &BridgeEnv) -> String {
    let op = bridge::extract_json_string(line, "op").unwrap_or_default();
    match op.as_str() {
        "PING" => "{\"ok\":true,\"protocol\":\"openwsa-cmd-v1\"}\n".to_string(),
        "APP_LAUNCH" => {
            let package = bridge::extract_json_string(line, "package").unwrap_or_default();
            if package.is_empty() {
                return error_response("missing_package");
            }
            let activity = bridge::extract_json_string(line, "activity").unwrap_or_default();
            let explicit_display = bridge::extract_json_u64(line, "display_id").map(|v| v as u32);
            let mut guard = state.lock().unwrap_or_else(|e| e.into_inner());
            let display_id = match resolve_display(&mut guard, env, &package, explicit_display) {
                Ok(display) => display,
                Err(err) => return error_response(&err),
            };
            guard.app_display.insert(package.clone(), display_id);
            let id = guard.enqueue(HostCommand::AppLaunch {
                package,
                activity,
                display_id,
            });
            env.log_line(
                "commands.log",
                &format!("queue {id} APP_LAUNCH display={display_id}"),
            );
            format!("{{\"ok\":true,\"command_id\":{id},\"display_id\":{display_id}}}\n")
        }
        "APP_STOP" => {
            let package = bridge::extract_json_string(line, "package").unwrap_or_default();
            if package.is_empty() {
                return error_response("missing_package");
            }
            let mut guard = state.lock().unwrap_or_else(|e| e.into_inner());
            guard.app_display.remove(&package);
            let id = guard.enqueue(HostCommand::AppStop {
                package: package.clone(),
            });
            env.log_line("commands.log", &format!("queue {id} APP_STOP {package}"));
            format!("{{\"ok\":true,\"command_id\":{id}}}\n")
        }
        "INSTALL_APK" => {
            let raw = bridge::extract_json_string(line, "path").unwrap_or_default();
            let path = match canonical_apk_path(&raw) {
                Ok(path) => path,
                Err(err) => return error_response(&err),
            };
            let size = match fs::metadata(&path) {
                Ok(meta) => meta.len(),
                Err(err) => return error_response(&format!("apk_stat:{err}")),
            };
            let name = path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("package.apk")
                .to_string();
            {
                let mut staged = env.staged_apk.lock().unwrap_or_else(|e| e.into_inner());
                *staged = Some(path);
            }
            let mut guard = state.lock().unwrap_or_else(|e| e.into_inner());
            let id = guard.enqueue(HostCommand::ApkInstall {
                name: name.clone(),
                size,
            });
            env.log_line(
                "commands.log",
                &format!("queue {id} APK_INSTALL {name} {size} bytes"),
            );
            format!(
                "{{\"ok\":true,\"command_id\":{id},\"name\":{},\"size\":{size}}}\n",
                bridge::json_escape(&name)
            )
        }
        "LIST_APPS" => {
            let include_icons = bridge::extract_json_bool(line, "icons").unwrap_or(false);
            let guard = state.lock().unwrap_or_else(|e| e.into_inner());
            let apps: Vec<String> = guard
                .apps
                .values()
                .map(|app| app_to_json(app, include_icons))
                .collect();
            format!("{{\"ok\":true,\"apps\":[{}]}}\n", apps.join(","))
        }
        "STATUS" => {
            let guard = state.lock().unwrap_or_else(|e| e.into_inner());
            let commands: Vec<String> = guard
                .command_results
                .iter()
                .map(|result| {
                    format!(
                        "{{\"id\":{},\"ok\":{},\"error\":{},\"timestamp_ms\":{}}}",
                        result.id,
                        result.ok,
                        bridge::json_escape(&result.error),
                        result.timestamp_ms
                    )
                })
                .collect();
            let status = &guard.status;
            format!(
                "{{\"ok\":true,\"status\":{{\"boot_completed\":{},\"ime_ready\":{},\"accessibility\":{},\"notification\":{},\"display_count\":{},\"native_bridge\":{},\"updated_ms\":{}}},\"commands\":[{}],\"apps\":{},\"notifications\":{}}}\n",
                status.boot_completed,
                status.ime_ready,
                status.accessibility,
                status.notification,
                status.display_count,
                bridge::json_escape(&status.native_bridge),
                status.updated_ms,
                commands.join(","),
                guard.apps.len(),
                guard.notifications.len()
            )
        }
        "IME_COMMIT" => {
            let text = bridge::extract_json_string(line, "text").unwrap_or_default();
            if text.is_empty() {
                return error_response("missing_text");
            }
            let chars = text.chars().count();
            let mut guard = state.lock().unwrap_or_else(|e| e.into_inner());
            let scanout = guard.focused_scanout;
            guard.push_ime_commit(scanout, text);
            env.log_line(
                "commands.log",
                &format!("ime_commit scanout={scanout} chars={chars}"),
            );
            "{\"ok\":true}\n".to_string()
        }
        "DISPLAY0_FOCUS" => {
            let mut guard = state.lock().unwrap_or_else(|e| e.into_inner());
            let id = guard.enqueue(HostCommand::Display0Focus);
            env.log_line("commands.log", &format!("queue {id} DISPLAY0_FOCUS"));
            format!("{{\"ok\":true,\"command_id\":{id}}}\n")
        }
        "LOCATION_SET" => {
            let Some(lat) = bridge::extract_json_f64(line, "lat") else {
                return error_response("missing_lat");
            };
            let Some(lon) = bridge::extract_json_f64(line, "lon") else {
                return error_response("missing_lon");
            };
            let alt = bridge::extract_json_f64(line, "alt").unwrap_or(0.0);
            let accuracy = bridge::extract_json_f64(line, "accuracy").unwrap_or(5.0) as f32;
            let speed = bridge::extract_json_f64(line, "speed").unwrap_or(0.0) as f32;
            let bearing = bridge::extract_json_f64(line, "bearing").unwrap_or(0.0) as f32;
            let fix = super::location::LocationFix {
                lat,
                lon,
                alt,
                accuracy,
                speed,
                bearing,
            };
            let mut guard = state.lock().unwrap_or_else(|e| e.into_inner());
            let id = guard.enqueue(HostCommand::LocationSet { fix });
            env.log_line(
                "commands.log",
                &format!("queue {id} LOCATION_SET {lat:.6},{lon:.6}"),
            );
            format!("{{\"ok\":true,\"command_id\":{id}}}\n")
        }
        "LOCATION_CLEAR" => {
            let mut guard = state.lock().unwrap_or_else(|e| e.into_inner());
            let id = guard.enqueue(HostCommand::LocationClear);
            env.log_line("commands.log", &format!("queue {id} LOCATION_CLEAR"));
            format!("{{\"ok\":true,\"command_id\":{id}}}\n")
        }
        "CAMERA_PUSH" => {
            let raw_path = bridge::extract_json_string(line, "path").unwrap_or_default();
            let path = PathBuf::from(&raw_path);
            let Ok(canonical) = std::fs::canonicalize(&path) else {
                return error_response("camera_file_not_found");
            };
            let Ok(meta) = std::fs::metadata(&canonical) else {
                return error_response("camera_file_stat_failed");
            };
            let name = canonical
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("camera_frame.bmp")
                .to_string();
            let size = meta.len();
            let width = bridge::extract_json_u64(line, "width").unwrap_or(1280) as u32;
            let height = bridge::extract_json_u64(line, "height").unwrap_or(720) as u32;
            let drop_id = env.stage_drop(canonical, name.clone(), size);
            let mut guard = state.lock().unwrap_or_else(|e| e.into_inner());
            let id = guard.enqueue(HostCommand::CameraFrame {
                drop_id,
                name: name.clone(),
                width,
                height,
                size,
            });
            env.log_line(
                "commands.log",
                &format!("queue {id} CAMERA_FRAME {name} ({width}x{height}, {size} bytes)"),
            );
            format!("{{\"ok\":true,\"command_id\":{id},\"drop_id\":{drop_id}}}\n")
        }
        _ => error_response(&format!("unknown_command:{op}")),
    }
}

fn app_to_json(app: &GuestApp, include_icons: bool) -> String {
    if include_icons {
        format!(
            "{{\"package\":{},\"label\":{},\"activity\":{},\"icon_png_b64\":{},\"updated_ms\":{}}}",
            bridge::json_escape(&app.package),
            bridge::json_escape(&app.label),
            bridge::json_escape(&app.activity),
            bridge::json_escape(&app.icon_png_b64),
            app.updated_ms
        )
    } else {
        format!(
            "{{\"package\":{},\"label\":{},\"activity\":{},\"updated_ms\":{}}}",
            bridge::json_escape(&app.package),
            bridge::json_escape(&app.label),
            bridge::json_escape(&app.activity),
            app.updated_ms
        )
    }
}

fn error_response(message: &str) -> String {
    format!(
        "{{\"ok\":false,\"error\":{}}}\n",
        bridge::json_escape(message)
    )
}

fn canonical_apk_path(raw: &str) -> Result<PathBuf, String> {
    if raw.trim().is_empty() {
        return Err("missing_path".to_string());
    }
    let path = fs::canonicalize(raw).map_err(|e| format!("apk_not_found:{e}"))?;
    if !path.is_file() {
        return Err("apk_not_a_file".to_string());
    }
    if path
        .extension()
        .and_then(|ext| ext.to_str())
        .is_none_or(|ext| !ext.eq_ignore_ascii_case("apk"))
    {
        return Err("apk_extension".to_string());
    }
    Ok(path)
}

/// 解析应用应该落在哪一路显示：显式指定优先，其次复用应用已有窗口，再按空闲显示分配。
fn resolve_display(
    state: &mut BridgeState,
    env: &BridgeEnv,
    package: &str,
    explicit: Option<u32>,
) -> Result<u32, String> {
    let (Some(crosvm), Some(control_pipe)) = (env.crosvm.as_ref(), env.control_pipe.as_ref())
    else {
        return Err("no_vm_control".to_string());
    };
    if let Some(display) = explicit {
        return Ok(display);
    }
    let used = list_display_ids(crosvm, control_pipe)?;
    if let Some(display) = state.app_display.get(package).copied()
        && display != 0
        && used.contains(&display)
    {
        return Ok(display);
    }
    let display = (1..=bridge::MAX_APP_WINDOWS)
        .find(|candidate| !used.contains(candidate))
        .ok_or_else(|| "no_free_display".to_string())?;
    add_display(
        crosvm,
        control_pipe,
        env.window_width,
        env.window_height,
        env.window_dpi,
    )?;
    let after = list_display_ids(crosvm, control_pipe)?;
    if !after.contains(&display) {
        return Err(format!("display_add_failed:{display}"));
    }
    Ok(display)
}

fn crosvm_control(crosvm: &Path, args: &[String]) -> Result<String, String> {
    let mut command = Command::new(crosvm);
    command.args(args);
    // crosvm.exe 依赖同目录下的 DLL 与 gfxstream 后端；不加 PATH 时
    // 控制子命令会以 STATUS_DLL_NOT_FOUND 退出且 stderr 为空。
    if let Some(new_path) = super::build_child_path(crosvm) {
        command.env("PATH", new_path);
    }
    let output = command.output().map_err(|e| format!("crosvm_spawn:{e}"))?;
    if output.status.success() {
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    } else {
        Err(format!(
            "crosvm_control_failed({}):{}",
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        ))
    }
}

fn list_display_ids(crosvm: &Path, control_pipe: &str) -> Result<Vec<u32>, String> {
    let output = crosvm_control(
        crosvm,
        &[
            "gpu".to_string(),
            "list-displays".to_string(),
            control_pipe.to_string(),
        ],
    )?;
    Ok(parse_display_ids(&output))
}

fn add_display(
    crosvm: &Path,
    control_pipe: &str,
    width: u32,
    height: u32,
    dpi: u32,
) -> Result<(), String> {
    crosvm_control(
        crosvm,
        &[
            "gpu".to_string(),
            "add-displays".to_string(),
            control_pipe.to_string(),
            "--gpu-display".to_string(),
            format!("mode=windowed[{width},{height}],dpi=[{dpi},{dpi}]"),
        ],
    )
    .map(|_| ())
}

/// 从 `crosvm gpu list-displays` 的 JSON 输出里取出显示 id。
pub fn parse_display_ids(json: &str) -> Vec<u32> {
    let Some(pos) = json.find("\"displays\"") else {
        return Vec::new();
    };
    let rest = &json[pos..];
    let Some(open) = rest.find('{') else {
        return Vec::new();
    };
    let body = &rest[open + 1..];
    let mut ids = Vec::new();
    let mut index = 0;
    // `displays` 的值是 "id": {…} 的对象；只在顶层取键，值里的对象键忽略。
    let mut depth = 0usize;
    let bytes = body.as_bytes();
    while index < bytes.len() {
        match bytes[index] {
            b'{' => {
                depth += 1;
                index += 1;
            }
            b'}' => {
                if depth == 0 {
                    break;
                }
                depth -= 1;
                index += 1;
            }
            b'"' => {
                let start = index + 1;
                let Some(end) = body[start..].find('"').map(|offset| start + offset) else {
                    break;
                };
                if depth == 0
                    && let Ok(id) = body[start..end].parse::<u32>()
                {
                    ids.push(id);
                }
                index = end + 1;
            }
            _ => index += 1,
        }
    }
    ids
}

/// 向运行中的实例发送一条命令（每条连接一问一答）。
pub fn send_request(pipe_name: &str, request: &str) -> Result<String, String> {
    let mut pipe = open_client_pipe(pipe_name, true, COMMAND_TIMEOUT, None)
        .map_err(|e| format!("命令管道连接失败：{e}"))?;
    let mut line = request.trim_end().to_string();
    line.push('\n');
    pipe.write_all(line.as_bytes())
        .and_then(|_| pipe.flush())
        .map_err(|e| format!("写入命令失败：{e}"))?;
    let mut reader = BufReader::new(pipe.try_clone().map_err(|e| e.to_string())?);
    let mut response = String::new();
    reader
        .read_line(&mut response)
        .map_err(|e| format!("读取应答失败：{e}"))?;
    if response.trim().is_empty() {
        return Err("命令管道没有应答".to_string());
    }
    Ok(response)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_list_parsing_keeps_numeric_keys() {
        let json = r#"{
  "displays": {
    "0": {
      "mode": { "Windowed": [720, 1080] },
      "hidden": false,
      "refresh-rate": 60,
      "dpi": [280, 280]
    },
    "1": {
      "mode": { "Windowed": [480, 800] },
      "hidden": false,
      "refresh-rate": 60,
      "dpi": [240, 240]
    }
  }
}"#;
        assert_eq!(parse_display_ids(json), vec![0, 1]);
    }

    #[test]
    fn display_list_parsing_handles_missing_section() {
        assert!(parse_display_ids("displays updated").is_empty());
    }

    #[test]
    fn command_response_round_trip() {
        // 起一个最小服务端：读完一行后回一条固定应答。
        let pipe_name = format!(r"\\.\pipe\openwsa-cmd-rt-test-{}", std::process::id());
        let name = pipe_name.clone();
        let server = std::thread::spawn(move || {
            let server = bridge::create_pipe_server(&name, false).unwrap();
            use std::os::windows::io::AsRawHandle;
            bridge::accept_pipe_client(server.as_raw_handle()).unwrap();
            let mut reader = BufReader::new(server.try_clone().unwrap());
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            let mut server = server;
            server
                .write_all(b"{\"ok\":true,\"echo\":\"pong\"}\n")
                .unwrap();
            server.flush().unwrap();
            assert!(line.contains("PING"));
        });
        let response = send_request(&pipe_name, "{\"op\":\"PING\"}").unwrap();
        assert!(response.contains("\"echo\":\"pong\""));
        server.join().unwrap();
    }
}
