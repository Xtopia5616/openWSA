//! 宿主命令管道与虚拟显示分配。
//!
//! `openwsa run` 在桥接线程里监听 `\\.\pipe\openwsa-cmd-<run_id>`：`openwsa launch` /
//! `openwsa install` / `openwsa status` 这类短命令通过它把操作排进 `BridgeState` 的命令队列，
//! 客机代理用 `CMD_POLL` 取走执行并 `CMD_RESULT` 回报。
//!
//! `APP_LAUNCH` 不带 `display_id` 时落在 `Display 0` 主窗口；只有显式 `--display` 才用别的屏。
//! 多窗口模式下的 `--window` 走另一条路：建宿主窗口并排 `WINDOW_CREATE`，不再热插 scanout
//! （[ADR-0022](../../docs/adr/0022-per-app-window-frame-transport.md)）。

use std::fs;
use std::io::BufRead;
use std::io::BufReader;
use std::io::Write;
use std::os::windows::io::RawHandle;
use std::path::PathBuf;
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
            let want_window = bridge::extract_json_bool(line, "window").unwrap_or(false);
            if want_window {
                let Some(host) = env.windows.clone() else {
                    return error_response("window_mode_single");
                };
                let window_id = match host.create(&package, &activity) {
                    Ok(id) => id,
                    Err(err) => return error_response(&format!("window_create:{err}")),
                };
                let id = {
                    let mut guard = state.lock().unwrap_or_else(|e| e.into_inner());
                    guard.enqueue(HostCommand::WindowCreate {
                        window_id,
                        package: package.clone(),
                        activity,
                        width: host.width(),
                        height: host.height(),
                        dpi: host.dpi(),
                    })
                };
                env.log_line(
                    "commands.log",
                    &format!("queue {id} WINDOW_CREATE window={window_id} {package}"),
                );
                return format!(
                    "{{\"ok\":true,\"command_id\":{id},\"window_id\":{window_id},\"display_id\":0}}\n"
                );
            }
            // 单窗口模式（以及多窗口模式下没带 --window 的启动）都落在 Display 0 的主窗口。
            // 运行期新增 scanout 不再是应用窗口机制（ADR-0022），只有显式 --display 才用别的屏。
            let display_id = explicit_display.unwrap_or(0);
            let mut guard = state.lock().unwrap_or_else(|e| e.into_inner());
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
    fn app_launch_with_window_queues_window_create() {
        use super::super::window::WindowHost;
        let host = WindowHost::new(480, 800, 240, None, true);
        let env = BridgeEnv::new(None, false, false, Some(host), None);
        let state = Mutex::new(BridgeState::default());
        let reply = handle_command_request(
            "{\"op\":\"APP_LAUNCH\",\"package\":\"com.example\",\"activity\":\"\",\"window\":true}\n",
            &state,
            &env,
        );
        assert!(reply.contains("\"window_id\":"), "{reply}");
        assert!(reply.contains("\"command_id\":"), "{reply}");
        let guard = state.lock().unwrap();
        assert!(matches!(
            guard.commands.front().map(|(_, command)| command),
            Some(HostCommand::WindowCreate { window_id: 1, .. })
        ));
    }

    #[test]
    fn app_launch_with_window_rejects_single_window_mode() {
        let env = BridgeEnv::for_tests(false);
        let state = Mutex::new(BridgeState::default());
        let reply = handle_command_request(
            "{\"op\":\"APP_LAUNCH\",\"package\":\"com.example\",\"window\":true}\n",
            &state,
            &env,
        );
        assert!(reply.contains("window_mode_single"), "{reply}");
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
