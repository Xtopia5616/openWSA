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
use std::time::Instant;

use super::apps;
use super::bridge;
use super::bridge::BridgeEnv;
use super::bridge::BridgeState;
use super::bridge::GuestApp;
use super::bridge::HostCommand;
use super::pipe::open_client_pipe;

/// 命令管道的读请求超时。
const COMMAND_TIMEOUT: Duration = Duration::from_secs(10);
/// 等客机应答的上限。`read_line` 本身没有超时：客机代理还没连上命令管道时它会永久阻塞，
/// 2026-12-10 实测把启动探测之后的 DPI 与相机下发整段卡死（`commands.log` 里一条都没有）。
const COMMAND_REPLY_TIMEOUT: Duration = Duration::from_secs(10);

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
            // 镜像身份（ADR-0025）：`user`/`userdebug` 两个变体在 `openwsa status` 里要能分辨，
            // 解码组件是否进镜像也由这里核对；agent.log 由 bridge 落盘同一份字段。
            let decoders: Vec<String> = status
                .decoders
                .iter()
                .map(|name| bridge::json_escape(name))
                .collect();
            format!(
                "{{\"ok\":true,\"status\":{{\"boot_completed\":{},\"ime_ready\":{},\"accessibility\":{},\"notification\":{},\"display_count\":{},\"native_bridge\":{},\"image_version\":{},\"agent_version\":{},\"build_type\":{},\"decoders\":[{}],\"updated_ms\":{}}},\"commands\":[{}],\"apps\":{},\"notifications\":{}}}\n",
                status.boot_completed,
                status.ime_ready,
                status.accessibility,
                status.notification,
                status.display_count,
                bridge::json_escape(&status.native_bridge),
                bridge::json_escape(&status.image_version),
                status.agent_version,
                bridge::json_escape(&status.build_type),
                decoders.join(","),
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
        "DISPLAY_DENSITY" => {
            // 动态 DPI：`user` 镜像没有串口 shell 也没有 su，所以由代理写
            // Settings.Secure.DISPLAY_DENSITY_FORCED（与 `wm density` 同一条设置）。
            let raw = bridge::extract_json_u64(line, "density").unwrap_or(0);
            if !(72..=1000).contains(&raw) {
                return error_response("invalid_density");
            }
            let density = raw as u32;
            let mut guard = state.lock().unwrap_or_else(|e| e.into_inner());
            let id = guard.enqueue(HostCommand::DisplayDensity { density });
            env.log_line(
                "commands.log",
                &format!("queue {id} DISPLAY_DENSITY {density}"),
            );
            format!("{{\"ok\":true,\"command_id\":{id}}}\n")
        }
        "DISPLAY_SIZE" => {
            // 动态分辨率：代理调 IWindowManager.setForcedDisplaySize（与 `wm size` 等价），
            // 由窗口尺寸跟随线程在拖动结束后下发。
            let width = bridge::extract_json_u64(line, "width").unwrap_or(0);
            let height = bridge::extract_json_u64(line, "height").unwrap_or(0);
            if !(200..=8192).contains(&width) || !(200..=8192).contains(&height) {
                return error_response("invalid_display_size");
            }
            let (width, height) = (width as u32, height as u32);
            let mut guard = state.lock().unwrap_or_else(|e| e.into_inner());
            let id = guard.enqueue(HostCommand::DisplaySize { width, height });
            env.log_line(
                "commands.log",
                &format!("queue {id} DISPLAY_SIZE {width}x{height}"),
            );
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
        "CAMERA_STREAM_START" => {
            let width = bridge::extract_json_u64(line, "width").unwrap_or(1280) as u32;
            let height = bridge::extract_json_u64(line, "height").unwrap_or(720) as u32;
            let fps = bridge::extract_json_u64(line, "fps")
                .unwrap_or(30)
                .clamp(1, 60) as u32;
            let format = bridge::extract_json_string(line, "format")
                .unwrap_or_else(|| "yuyv".to_string())
                .to_ascii_lowercase();
            let source = bridge::extract_json_string(line, "source")
                .unwrap_or_else(|| "host".to_string())
                .to_ascii_lowercase();
            if source != "host" && source != "test" {
                return error_response(&format!("bad_source:{source}"));
            }
            // 客机 V4l2Sink 只认 yuyv/mjpg；镜像里的 V4L2 外接摄像头 HAL 只接受
            // MJPEG（YUYV 会被 ExternalCameraDevice 过滤掉），所以 host 源两种都产出。
            let payload = match super::camera::CameraFormat::parse(&format) {
                Some(payload) => payload,
                None => return error_response(&format!("bad_format:{format}")),
            };
            let device = bridge::extract_json_string(line, "device").filter(|d| !d.is_empty());
            // 先停掉旧流（客机语义是"已在运行则按新参数重启"）。
            if let Some(mut old) = env
                .camera_stream
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take()
            {
                old.stop();
            }
            if source == "host" {
                let cfg = super::camera::CameraStreamConfig {
                    device,
                    width,
                    height,
                    fps,
                    format: payload,
                };
                let mut stream = match super::camera::start_camera_stream(&cfg) {
                    Ok(stream) => stream,
                    Err(err) => return error_response(&format!("camera_start:{err}")),
                };
                // 设备名写错/被占用时 ffmpeg 会立刻退出：等第一帧再回报成功，
                // 免得 CLI 说 ok 而客机 50 次拉不到帧才停。
                if let Err(err) = stream.wait_first_frame(std::time::Duration::from_secs(3)) {
                    stream.stop();
                    return error_response(&format!("camera_start:{err}"));
                }
                *env.camera_stream.lock().unwrap_or_else(|e| e.into_inner()) = Some(stream);
            }
            let mut guard = state.lock().unwrap_or_else(|e| e.into_inner());
            let id = guard.enqueue(HostCommand::CameraStreamStart {
                width,
                height,
                format: format.clone(),
                fps,
                source: source.clone(),
            });
            env.log_line(
                "commands.log",
                &format!(
                    "queue {id} CAMERA_STREAM_START {width}x{height}@{fps} {format} source={source}"
                ),
            );
            format!(
                "{{\"ok\":true,\"command_id\":{id},\"width\":{width},\"height\":{height},\"fps\":{fps},\"format\":{},\"source\":{}}}\n",
                bridge::json_escape(&format),
                bridge::json_escape(&source)
            )
        }
        "CAMERA_STREAM_STOP" => {
            if let Some(mut old) = env
                .camera_stream
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .take()
            {
                old.stop();
            }
            let mut guard = state.lock().unwrap_or_else(|e| e.into_inner());
            let id = guard.enqueue(HostCommand::CameraStreamStop);
            env.log_line("commands.log", &format!("queue {id} CAMERA_STREAM_STOP"));
            format!("{{\"ok\":true,\"command_id\":{id}}}\n")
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
///
/// 写完之后用 `PeekNamedPipe` 轮询，最多等 [`COMMAND_REPLY_TIMEOUT`]；超时返回错误而不是
/// 挂住。调用方（启动探测后的 `STATUS`、DPI、相机）都按“失败就跳过”处理。
pub fn send_request(pipe_name: &str, request: &str) -> Result<String, String> {
    let mut pipe = open_client_pipe(pipe_name, true, COMMAND_TIMEOUT, None)
        .map_err(|e| format!("命令管道连接失败：{e}"))?;
    let mut line = request.trim_end().to_string();
    line.push('\n');
    pipe.write_all(line.as_bytes())
        .and_then(|_| pipe.flush())
        .map_err(|e| format!("写入命令失败：{e}"))?;
    wait_for_reply(&pipe, COMMAND_REPLY_TIMEOUT)?;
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

/// 轮询命名管道是否已有可读数据；超时返回错误。Windows 上 `File::read` 是阻塞的，
/// 没有 `set_read_timeout`，所以用 `PeekNamedPipe` 判断。
fn wait_for_reply(pipe: &std::fs::File, timeout: Duration) -> Result<(), String> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::System::Pipes::PeekNamedPipe;
    let handle = pipe.as_raw_handle() as windows_sys::Win32::Foundation::HANDLE;
    let deadline = Instant::now() + timeout;
    loop {
        let mut available: u32 = 0;
        // SAFETY: handle 来自一个仍然存活的 File；其余参数都是可空的可选输出。
        let ok = unsafe {
            PeekNamedPipe(
                handle,
                std::ptr::null_mut(),
                0,
                std::ptr::null_mut(),
                &mut available,
                std::ptr::null_mut(),
            )
        };
        if ok == 0 {
            return Err("命令管道已断开".to_string());
        }
        if available > 0 {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err(format!(
                "等客机应答超时（{} 秒）",
                timeout.as_secs_f32().ceil() as u64
            ));
        }
        thread::sleep(Duration::from_millis(20));
    }
}

/// 客机代理最近一次 `STATUS_REPORT` 里宿主关心的部分（`STATUS` 应答的 `status` 对象）。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GuestStatusView {
    pub updated_ms: u64,
    pub boot_completed: bool,
    pub image_version: String,
    pub agent_version: u64,
    pub build_type: String,
    pub decoders: Vec<String>,
}

/// 解析 `STATUS` 应答里的 `status` 对象；字段缺失按缺省值处理（老代理不报镜像身份）。
pub fn parse_status_response(reply: &str) -> GuestStatusView {
    GuestStatusView {
        updated_ms: bridge::extract_json_u64(reply, "updated_ms").unwrap_or(0),
        boot_completed: bridge::extract_json_bool(reply, "boot_completed").unwrap_or(false),
        image_version: bridge::extract_json_string(reply, "image_version").unwrap_or_default(),
        agent_version: bridge::extract_json_u64(reply, "agent_version").unwrap_or(0),
        build_type: bridge::extract_json_string(reply, "build_type").unwrap_or_default(),
        decoders: bridge::extract_json_string_array(reply, "decoders"),
    }
}

/// 请求一次 `STATUS`（`openwsa status` 与 `openwsa run` 的启动等待共用）。
pub fn query_status(pipe_name: &str) -> Result<GuestStatusView, String> {
    let reply = send_request(pipe_name, "{\"op\":\"STATUS\"}")?;
    Ok(parse_status_response(&reply))
}

/// `DISPLAY_DENSITY` 命令请求；字段见 `docs/design/guest-agent.md` 2.1。
pub fn display_density_request(density: u32) -> String {
    format!("{{\"op\":\"DISPLAY_DENSITY\",\"density\":{density}}}")
}

/// `DISPLAY_SIZE` 命令请求：把客机主屏改成 `width×height`（等价 `wm size`）。
pub fn display_size_request(width: u32, height: u32) -> String {
    format!("{{\"op\":\"DISPLAY_SIZE\",\"width\":{width},\"height\":{height}}}")
}

/// 命令结果轮询间隔（客机 `CMD_POLL` 是 250 ms，所以不必更密）。
const COMMAND_RESULT_POLL: Duration = Duration::from_millis(100);

/// 轮询 `STATUS` 等某条宿主命令的 `CMD_RESULT`；成功返回 `Ok(())`，失败返回客机给的
/// `error`（或超时/停止信息）。
pub fn wait_for_command_result(
    pipe_name: &str,
    command_id: u64,
    timeout: Duration,
    stop: &AtomicBool,
) -> Result<(), String> {
    let deadline = Instant::now() + timeout;
    loop {
        if stop.load(Ordering::Relaxed) {
            return Err("收到停止信号，终止等待命令结果".to_string());
        }
        let reply = send_request(pipe_name, "{\"op\":\"STATUS\"}")?;
        if let Some((ok, error)) = apps::find_result(&reply, command_id) {
            return if ok {
                Ok(())
            } else if error.is_empty() {
                Err(format!("命令 {command_id} 执行失败（客机没有给出 error）"))
            } else {
                Err(error)
            };
        }
        if Instant::now() >= deadline {
            return Err(format!(
                "等待客机代理执行命令 {command_id} 超时（{:.0}s）",
                timeout.as_secs_f64()
            ));
        }
        thread::sleep(COMMAND_RESULT_POLL);
    }
}

/// 通过命令通道让客机代理设置显示密度（写 `Settings.Secure.DISPLAY_DENSITY_FORCED`，
/// 与 `wm density` 等价），并等 `CMD_RESULT` 确认。
///
/// `user` 镜像没有串口 console shell、也没有 `su`，这条代理路径是唯一的 DPI 通道。
pub fn apply_display_density(
    pipe_name: &str,
    density: u32,
    timeout: Duration,
    stop: &AtomicBool,
) -> Result<(), String> {
    let reply = send_request(pipe_name, &display_density_request(density))?;
    if bridge::extract_json_bool(&reply, "ok") == Some(false) {
        return Err(bridge::extract_json_string(&reply, "error")
            .unwrap_or_else(|| reply.trim().to_string()));
    }
    let id = bridge::extract_json_u64(&reply, "command_id")
        .ok_or_else(|| format!("DISPLAY_DENSITY 应答缺少 command_id：{}", reply.trim()))?;
    wait_for_command_result(pipe_name, id, timeout, stop)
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
    fn camera_stream_start_test_source_queues_command_without_host_capture() {
        // source=test 由客机自己生成色条：宿主只转发命令，不启动 ffmpeg 采集。
        let env = BridgeEnv::for_tests(false);
        let state = Mutex::new(BridgeState::default());
        let reply = handle_command_request(
            "{\"op\":\"CAMERA_STREAM_START\",\"width\":640,\"height\":480,\"fps\":15,\"format\":\"yuyv\",\"source\":\"test\"}\n",
            &state,
            &env,
        );
        assert!(reply.contains("\"ok\":true"), "{reply}");
        {
            let guard = state.lock().unwrap();
            let Some((_, command)) = guard.commands.front() else {
                panic!("没有入队 CAMERA_STREAM_START");
            };
            assert_eq!(command.op(), "CAMERA_STREAM_START");
            let json = command.to_json(1);
            assert!(json.contains("\"width\":640"), "{json}");
            assert!(json.contains("\"height\":480"), "{json}");
            assert!(json.contains("\"fps\":15"), "{json}");
            assert!(json.contains("\"format\":\"yuyv\""), "{json}");
            assert!(json.contains("\"source\":\"test\""), "{json}");
        }
        assert!(
            env.camera_stream
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .is_none(),
            "test 源不应启动宿主采集"
        );
    }

    #[test]
    fn camera_stream_rejects_unknown_format_and_source() {
        // 格式只认 yuyv/mjpg（客机 V4l2Sink 的两种），源只认 host/test。
        // 错误要在下发命令前返回，免得客机已开节点、宿主却供不出帧。
        let env = BridgeEnv::for_tests(false);
        let state = Mutex::new(BridgeState::default());
        let bad_format = handle_command_request(
            "{\"op\":\"CAMERA_STREAM_START\",\"format\":\"nv12\",\"source\":\"test\"}\n",
            &state,
            &env,
        );
        assert!(bad_format.contains("bad_format"), "{bad_format}");
        let bad_source = handle_command_request(
            "{\"op\":\"CAMERA_STREAM_START\",\"format\":\"yuyv\",\"source\":\"camera\"}\n",
            &state,
            &env,
        );
        assert!(bad_source.contains("bad_source"), "{bad_source}");
        assert!(state.lock().unwrap().commands.is_empty());
    }

    #[test]
    fn camera_stream_stop_is_idempotent() {
        let env = BridgeEnv::for_tests(false);
        let state = Mutex::new(BridgeState::default());
        for _ in 0..2 {
            let reply = handle_command_request("{\"op\":\"CAMERA_STREAM_STOP\"}\n", &state, &env);
            assert!(reply.contains("\"ok\":true"), "{reply}");
        }
        let guard = state.lock().unwrap();
        assert_eq!(guard.commands.len(), 2);
        assert_eq!(guard.commands.front().unwrap().1.op(), "CAMERA_STREAM_STOP");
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

    #[test]
    fn status_response_parses_image_identity() {
        let reply = r#"{"ok":true,"status":{"boot_completed":true,"ime_ready":true,"accessibility":false,"notification":false,"display_count":1,"native_bridge":"0","image_version":"1.0.0","agent_version":2,"build_type":"userdebug","decoders":["c2.openwsa.avc.decoder","c2.openwsa.hevc.decoder"],"updated_ms":42},"commands":[],"apps":0,"notifications":0}"#;
        let status = parse_status_response(reply);
        assert!(status.boot_completed);
        assert_eq!(status.image_version, "1.0.0");
        assert_eq!(status.agent_version, 2);
        assert_eq!(status.build_type, "userdebug");
        assert_eq!(
            status.decoders,
            vec![
                "c2.openwsa.avc.decoder".to_string(),
                "c2.openwsa.hevc.decoder".to_string()
            ]
        );
        assert_eq!(status.updated_ms, 42);

        // 老代理不上报镜像身份：按缺省值处理，不能让启动等待误判。
        let old = parse_status_response(r#"{"ok":true,"status":{"boot_completed":false}}"#);
        assert!(!old.boot_completed);
        assert!(old.image_version.is_empty());
        assert!(old.build_type.is_empty());
        assert!(old.decoders.is_empty());
        assert_eq!(old.updated_ms, 0);
    }

    #[test]
    fn status_command_renders_image_identity() {
        let env = BridgeEnv::for_tests(false);
        let state = Mutex::new(BridgeState::default());
        {
            let mut guard = state.lock().unwrap();
            guard.status.boot_completed = true;
            guard.status.image_version = "1.0.0".to_string();
            guard.status.agent_version = 2;
            guard.status.build_type = "user".to_string();
            guard.status.decoders = vec!["c2.openwsa.avc.decoder".to_string()];
        }
        let reply = handle_command_request("{\"op\":\"STATUS\"}\n", &state, &env);
        assert!(reply.contains("\"image_version\":\"1.0.0\""), "{reply}");
        assert!(reply.contains("\"agent_version\":2"), "{reply}");
        assert!(reply.contains("\"build_type\":\"user\""), "{reply}");
        assert!(
            reply.contains("\"decoders\":[\"c2.openwsa.avc.decoder\"]"),
            "{reply}"
        );
        let parsed = parse_status_response(&reply);
        assert!(parsed.boot_completed);
        assert_eq!(parsed.build_type, "user");
        assert_eq!(parsed.decoders, vec!["c2.openwsa.avc.decoder".to_string()]);
    }

    #[test]
    fn display_density_command_is_queued_and_validated() {
        let env = BridgeEnv::for_tests(false);
        let state = Mutex::new(BridgeState::default());
        let reply = handle_command_request(
            "{\"op\":\"DISPLAY_DENSITY\",\"density\":320}\n",
            &state,
            &env,
        );
        assert!(reply.contains("\"command_id\":"), "{reply}");
        {
            let guard = state.lock().unwrap();
            assert_eq!(
                guard.commands.front().map(|(_, command)| command),
                Some(&HostCommand::DisplayDensity { density: 320 })
            );
        }
        for bad in [
            "{\"op\":\"DISPLAY_DENSITY\",\"density\":0}\n",
            "{\"op\":\"DISPLAY_DENSITY\",\"density\":5000}\n",
            "{\"op\":\"DISPLAY_DENSITY\"}\n",
        ] {
            let reply = handle_command_request(bad, &state, &env);
            assert!(
                reply.contains("invalid_density"),
                "request={bad} reply={reply}"
            );
        }
        assert_eq!(
            display_density_request(192),
            "{\"op\":\"DISPLAY_DENSITY\",\"density\":192}"
        );
    }

    #[test]
    fn display_density_waits_for_the_guest_command_result() {
        let pipe_name = format!(r"\\.\pipe\openwsa-cmd-dpi-test-{}", std::process::id());
        let name = pipe_name.clone();
        let server = std::thread::spawn(move || {
            use std::os::windows::io::AsRawHandle;
            let replies = [
                "{\"ok\":true,\"command_id\":7}\n",
                "{\"ok\":true,\"status\":{\"boot_completed\":true,\"image_version\":\"\",\"build_type\":\"userdebug\",\"decoders\":[],\"updated_ms\":9},\"commands\":[{\"id\":7,\"ok\":true,\"error\":\"\",\"timestamp_ms\":9}],\"apps\":0,\"notifications\":0}\n",
            ];
            for reply in replies {
                let mut pipe = bridge::create_pipe_server(&name, false).unwrap();
                bridge::accept_pipe_client(pipe.as_raw_handle()).unwrap();
                let mut reader = BufReader::new(pipe.try_clone().unwrap());
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                assert!(
                    line.contains("DISPLAY_DENSITY") || line.contains("STATUS"),
                    "{line}"
                );
                pipe.write_all(reply.as_bytes()).unwrap();
                pipe.flush().unwrap();
            }
        });
        let stop = AtomicBool::new(false);
        apply_display_density(&pipe_name, 320, Duration::from_secs(2), &stop).unwrap();
        server.join().unwrap();
    }
}
