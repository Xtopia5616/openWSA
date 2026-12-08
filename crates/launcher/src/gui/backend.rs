//! 图形化启动器的后台控制器：管理 VM 进程、命令管道状态轮询与异步子命令执行。
//!
//! 所有耗时操作均在后台线程执行，通过事件队列 + `egui::Context::request_repaint()`
//! 唤醒 UI 线程（即使窗口最小化隐藏在托盘时也会经 `App::logic` 及时响应）。

use std::collections::VecDeque;
use std::io::{BufRead, BufReader};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;

use eframe::egui;
use windows_sys::Win32::Foundation::SYSTEMTIME;
use windows_sys::Win32::System::SystemInformation::GetLocalTime;

use crate::components;
use crate::doctor;
use crate::vm::apps;
use crate::vm::bridge;
use crate::vm::camera;
use crate::vm::commands;
use crate::vm::read_state_value;
use crate::vm::tray::LauncherSettings;

/// 创建隐藏控制台子进程，避免 GUI 中弹出黑色终端窗口。
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// 系统托盘菜单发往主界面的动作。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrayAction {
    ShowWindow,
    StartVm,
    StopVm,
    SyncShortcuts,
    Exit,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VmRunState {
    Stopped,
    Starting,
    Running,
    Stopping,
}

impl VmRunState {
    pub fn label(self) -> &'static str {
        match self {
            Self::Stopped => "未运行",
            Self::Starting => "正在启动...",
            Self::Running => "运行中",
            Self::Stopping => "正在停止...",
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct InstanceSnapshot {
    pub connected: bool,
    pub boot_completed: bool,
    pub ime_ready: bool,
    pub accessibility: bool,
    pub notification: bool,
    pub display_count: u64,
    pub app_count: u64,
    pub notification_count: u64,
    pub native_bridge: String,
    pub image_version: String,
    pub agent_version: u64,
    pub build_type: String,
    pub command_pipe: Option<String>,
    pub raw_error: Option<String>,
}

pub enum UiEvent {
    LogLine(String),
    VmStateChanged(VmRunState),
    StatusUpdated(InstanceSnapshot),
    AppsUpdated(Result<Vec<(String, String)>, String>),
    DoctorUpdated(doctor::Report, doctor::HostSummary),
    CamerasUpdated(Result<Vec<String>, String>),
    ActionOutput {
        title: String,
        ok: bool,
        output: String,
    },
    Toast {
        ok: bool,
        message: String,
    },
    ReleaseFetched(Result<components::ReleaseInfo, String>),
    ComponentProgress(components::InstallProgress),
    ComponentInstallFinished(Result<components::InstallSummary, String>),
    TrayAction(TrayAction),
}

#[derive(Clone)]
pub struct EventBus {
    ctx: Arc<Mutex<Option<egui::Context>>>,
    alive: Arc<AtomicBool>,
    queue: Arc<Mutex<VecDeque<UiEvent>>>,
}

impl EventBus {
    pub fn new(ctx: Option<egui::Context>) -> Self {
        Self {
            ctx: Arc::new(Mutex::new(ctx)),
            alive: Arc::new(AtomicBool::new(true)),
            queue: Arc::new(Mutex::new(VecDeque::new())),
        }
    }

    /// 窗口销毁前关闭事件总线，防止后台线程继续推入事件或唤醒已退出的界面。
    pub fn close(&self) {
        self.alive.store(false, Ordering::Release);
        if let Ok(mut guard) = self.ctx.lock() {
            *guard = None;
        }
        if let Ok(mut q) = self.queue.lock() {
            q.clear();
        }
    }

    pub fn push(&self, ev: UiEvent) {
        if !self.alive.load(Ordering::Acquire) {
            return;
        }
        if let Ok(mut q) = self.queue.lock() {
            q.push_back(ev);
        }
        if self.alive.load(Ordering::Acquire)
            && let Ok(guard) = self.ctx.lock()
            && let Some(ctx) = guard.as_ref()
        {
            ctx.request_repaint();
        }
    }

    pub fn log(&self, msg: impl Into<String>) {
        let ts = current_hms();
        self.push(UiEvent::LogLine(format!("[{ts}] {}", msg.into())));
    }

    pub fn drain(&self) -> Vec<UiEvent> {
        let mut out = Vec::new();
        if let Ok(mut q) = self.queue.lock() {
            while let Some(ev) = q.pop_front() {
                out.push(ev);
            }
        }
        out
    }
}

fn current_hms() -> String {
    let mut st: SYSTEMTIME = unsafe { std::mem::zeroed() };
    unsafe {
        GetLocalTime(&mut st);
    }
    format!("{:02}:{:02}:{:02}", st.wHour, st.wMinute, st.wSecond)
}

/// 定位 `openwsa.exe` 可执行文件路径。
pub fn resolve_cli_exe() -> PathBuf {
    if let Ok(cur) = std::env::current_exe() {
        let file_name = cur
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        if file_name == "openwsa.exe" {
            return cur;
        }
        if let Some(dir) = cur.parent() {
            let sibling = dir.join("openwsa.exe");
            if sibling.is_file() {
                return sibling;
            }
        }
    }
    PathBuf::from("openwsa.exe")
}

struct AtomicFlagReset(Arc<AtomicBool>);

impl Drop for AtomicFlagReset {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

pub struct Backend {
    bus: EventBus,
    vm_child: Arc<Mutex<Option<Child>>>,
    vm_starting: Arc<AtomicBool>,
    vm_stopping: Arc<AtomicBool>,
    poll_in_flight: Arc<AtomicBool>,
    component_busy: Arc<AtomicBool>,
    component_cancel: Arc<AtomicBool>,
}

impl Backend {
    pub fn new(bus: EventBus) -> Self {
        Self {
            bus,
            vm_child: Arc::new(Mutex::new(None)),
            vm_starting: Arc::new(AtomicBool::new(false)),
            vm_stopping: Arc::new(AtomicBool::new(false)),
            poll_in_flight: Arc::new(AtomicBool::new(false)),
            component_busy: Arc::new(AtomicBool::new(false)),
            component_cancel: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn is_component_busy(&self) -> bool {
        self.component_busy.load(Ordering::Acquire)
    }

    pub fn cancel_component_task(&self) {
        if self.component_busy.load(Ordering::Acquire) {
            self.component_cancel.store(true, Ordering::Release);
            self.bus.log("正在取消组件下载/安装任务...");
        }
    }

    /// 异步查询 GitHub 最新 Release 列表。
    pub fn fetch_latest_release(&self, repo: String) {
        let bus = self.bus.clone();
        bus.log(format!(
            "正在查询 GitHub Releases：{}",
            components::effective_repo(&repo)
        ));
        thread::spawn(move || {
            let res = components::fetch_latest_release(&repo);
            bus.push(UiEvent::ReleaseFetched(res));
        });
    }

    /// 异步从直链下载并自动解压部署组件到 `%LOCALAPPDATA%\OpenWSA\`。
    pub fn download_and_install_component(
        &self,
        url: String,
        expected_size: Option<u64>,
        label: String,
    ) {
        if self.component_busy.swap(true, Ordering::AcqRel) {
            self.bus.push(UiEvent::Toast {
                ok: false,
                message: "已有组件下载或导入任务正在进行中".into(),
            });
            return;
        }
        self.component_cancel.store(false, Ordering::Release);
        let bus = self.bus.clone();
        let busy = Arc::clone(&self.component_busy);
        let cancel = Arc::clone(&self.component_cancel);
        bus.log(format!("开始下载并安装 [{label}]：{url}"));
        thread::spawn(move || {
            let _guard = AtomicFlagReset(busy);
            let res = components::download_and_install(&url, expected_size, &label, &cancel, |p| {
                bus.push(UiEvent::ComponentProgress(p));
            });
            bus.push(UiEvent::ComponentInstallFinished(res));
        });
    }

    /// 异步从本地压缩包、单文件或目录导入组件到 `%LOCALAPPDATA%\OpenWSA\`。
    pub fn import_local_component(&self, path: PathBuf, label: String) {
        if self.component_busy.swap(true, Ordering::AcqRel) {
            self.bus.push(UiEvent::Toast {
                ok: false,
                message: "已有组件下载或导入任务正在进行中".into(),
            });
            return;
        }
        self.component_cancel.store(false, Ordering::Release);
        let bus = self.bus.clone();
        let busy = Arc::clone(&self.component_busy);
        let cancel = Arc::clone(&self.component_cancel);
        bus.log(format!("开始导入本地组件 [{label}]：{}", path.display()));
        thread::spawn(move || {
            let _guard = AtomicFlagReset(busy);
            let res = components::install_from_local_path(&path, &label, &cancel, |p| {
                bus.push(UiEvent::ComponentProgress(p));
            });
            bus.push(UiEvent::ComponentInstallFinished(res));
        });
    }

    pub fn has_managed_vm(&self) -> bool {
        self.vm_child
            .lock()
            .ok()
            .map(|mut guard| {
                if let Some(child) = guard.as_mut() {
                    if child.try_wait().ok().flatten().is_some() {
                        *guard = None;
                        return false;
                    }
                    return true;
                }
                false
            })
            .unwrap_or(false)
    }

    /// 按当前配置在后台启动 `openwsa run`，并实时转发输出到日志面板。
    pub fn start_vm(&self, settings: LauncherSettings) {
        if self.has_managed_vm() || self.vm_starting.swap(true, Ordering::AcqRel) {
            self.bus.push(UiEvent::Toast {
                ok: false,
                message: "OpenWSA 实例已在运行或正在启动中".into(),
            });
            return;
        }
        self.vm_stopping.store(false, Ordering::Release);

        let exe = resolve_cli_exe();
        let args = settings.to_run_args();
        self.bus.push(UiEvent::VmStateChanged(VmRunState::Starting));
        self.bus
            .log(format!("启动实例：{} {}", exe.display(), args.join(" ")));

        let bus = self.bus.clone();
        let vm_child = Arc::clone(&self.vm_child);
        let vm_starting = Arc::clone(&self.vm_starting);
        let vm_stopping = Arc::clone(&self.vm_stopping);
        thread::spawn(move || {
            let mut cmd = Command::new(&exe);
            cmd.args(&args)
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .creation_flags(CREATE_NO_WINDOW);

            let mut child = match cmd.spawn() {
                Ok(c) => c,
                Err(err) => {
                    vm_starting.store(false, Ordering::Release);
                    bus.log(format!("启动 openwsa 失败：{err}"));
                    bus.push(UiEvent::VmStateChanged(VmRunState::Stopped));
                    bus.push(UiEvent::Toast {
                        ok: false,
                        message: format!("启动失败：{err}"),
                    });
                    return;
                }
            };

            let stdout = child.stdout.take();
            let stderr = child.stderr.take();
            let pid = child.id();
            bus.log(format!("已创建启动器子进程 (PID {pid})"));

            if let Ok(mut guard) = vm_child.lock() {
                *guard = Some(child);
            }
            vm_starting.store(false, Ordering::Release);

            if let Some(out) = stdout {
                let bus_out = bus.clone();
                thread::spawn(move || {
                    let reader = BufReader::new(out);
                    for line in reader.lines().map_while(Result::ok) {
                        if !line.trim().is_empty() {
                            bus_out.log(line);
                        }
                    }
                });
            }
            if let Some(err) = stderr {
                let bus_err = bus.clone();
                thread::spawn(move || {
                    let reader = BufReader::new(err);
                    for line in reader.lines().map_while(Result::ok) {
                        if !line.trim().is_empty() {
                            bus_err.log(format!("[stderr] {line}"));
                        }
                    }
                });
            }

            // 轮询子进程是否退出（不在锁内长时间阻塞 wait，便于 stop/kill 访问）。
            loop {
                thread::sleep(std::time::Duration::from_millis(400));
                let exited = {
                    let Ok(mut guard) = vm_child.lock() else {
                        break;
                    };
                    match guard.as_mut() {
                        Some(c) => match c.try_wait() {
                            Ok(Some(status)) => {
                                *guard = None;
                                Some(status.code())
                            }
                            Ok(None) => None,
                            Err(_) => {
                                *guard = None;
                                Some(None)
                            }
                        },
                        None => Some(None),
                    }
                };
                if let Some(code) = exited {
                    vm_stopping.store(false, Ordering::Release);
                    bus.log(format!("OpenWSA 实例已退出（退出码 {:?}）", code));
                    bus.push(UiEvent::VmStateChanged(VmRunState::Stopped));
                    bus.push(UiEvent::Toast {
                        ok: code == Some(0),
                        message: match code {
                            Some(0) => "OpenWSA 实例已停止".into(),
                            Some(c) => format!("OpenWSA 实例已退出（退出码 {c}）"),
                            None => "OpenWSA 实例已终止".into(),
                        },
                    });
                    break;
                }
            }
        });
    }

    /// 发送优雅停止请求；若无响应则可调用 `force_kill_vm`。
    pub fn stop_vm(&self, log_dir: Option<PathBuf>) {
        self.vm_stopping.store(true, Ordering::Release);
        self.bus.push(UiEvent::VmStateChanged(VmRunState::Stopping));
        let mut args = vec!["stop".to_string()];
        if let Some(dir) = log_dir.filter(|d| !d.as_os_str().is_empty()) {
            args.push("--log-dir".into());
            args.push(dir.to_string_lossy().into_owned());
        }
        let vm_stopping = Arc::clone(&self.vm_stopping);
        self.run_cli_async_with_hook("停止虚拟机", args, None, move |ok| {
            if !ok {
                vm_stopping.store(false, Ordering::Release);
            }
        });
    }

    /// 强制结束由 GUI 托管的子进程。
    pub fn force_kill_vm(&self) {
        self.vm_stopping.store(false, Ordering::Release);
        if let Ok(mut guard) = self.vm_child.lock()
            && let Some(mut child) = guard.take()
        {
            let _ = child.kill();
            let _ = child.wait();
            self.bus.log("已强制终止 OpenWSA 启动器子进程");
            self.bus.push(UiEvent::VmStateChanged(VmRunState::Stopped));
            self.bus.push(UiEvent::Toast {
                ok: true,
                message: "已强制终止实例".into(),
            });
            return;
        }
        self.bus.push(UiEvent::Toast {
            ok: false,
            message: "当前没有由启动器托管的运行中子进程".into(),
        });
    }

    /// 直接经命令管道查询实例状态，不产生额外子进程；同时确保最多只有一个轮询线程在途。
    pub fn poll_status(&self, log_dir: Option<PathBuf>) {
        if self.poll_in_flight.swap(true, Ordering::AcqRel) {
            return;
        }
        let bus = self.bus.clone();
        let has_child = self.has_managed_vm() || self.vm_starting.load(Ordering::Acquire);
        let vm_stopping = Arc::clone(&self.vm_stopping);
        let poll_in_flight = Arc::clone(&self.poll_in_flight);
        thread::spawn(move || {
            let _guard = AtomicFlagReset(poll_in_flight);
            let snap = query_instance_snapshot(log_dir.as_deref());
            if snap.connected {
                // 正在执行优雅停止期间，不把状态回写为 Running，避免界面状态来回跳动。
                if !vm_stopping.load(Ordering::Acquire) {
                    bus.push(UiEvent::VmStateChanged(if snap.boot_completed {
                        VmRunState::Running
                    } else {
                        VmRunState::Starting
                    }));
                }
            } else {
                vm_stopping.store(false, Ordering::Release);
                if !has_child {
                    bus.push(UiEvent::VmStateChanged(VmRunState::Stopped));
                }
            }
            bus.push(UiEvent::StatusUpdated(snap));
        });
    }

    /// 经命令管道拉取客机已安装应用列表。
    pub fn refresh_apps(&self, log_dir: Option<PathBuf>) {
        let bus = self.bus.clone();
        thread::spawn(move || {
            let result = fetch_apps_direct(log_dir.as_deref());
            bus.push(UiEvent::AppsUpdated(result));
        });
    }

    /// 运行本机环境诊断（内存直接调用 `doctor::probe_with_summary`）。
    pub fn run_doctor(&self) {
        let bus = self.bus.clone();
        thread::spawn(move || {
            let (report, host) = doctor::probe_with_summary();
            bus.push(UiEvent::DoctorUpdated(report, host));
        });
    }

    /// 枚举 Windows 摄像头设备。
    pub fn refresh_cameras(&self) {
        let bus = self.bus.clone();
        thread::spawn(move || {
            let res = camera::enumerate_cameras()
                .map(|list| list.into_iter().map(|d| d.name).collect::<Vec<_>>());
            bus.push(UiEvent::CamerasUpdated(res));
        });
    }

    /// 通用异步 CLI 子命令执行器，输出写入日志并弹出结果通知。
    pub fn run_cli_async(
        &self,
        title: impl Into<String>,
        args: Vec<String>,
        after_refresh_apps: Option<Option<PathBuf>>,
    ) {
        self.run_cli_async_with_hook(title, args, after_refresh_apps, |_| {});
    }

    fn run_cli_async_with_hook(
        &self,
        title: impl Into<String>,
        args: Vec<String>,
        after_refresh_apps: Option<Option<PathBuf>>,
        on_done: impl FnOnce(bool) + Send + 'static,
    ) {
        let title = title.into();
        let exe = resolve_cli_exe();
        let bus = self.bus.clone();
        bus.log(format!("执行 [{title}]：openwsa {}", args.join(" ")));
        thread::spawn(move || {
            let output = Command::new(&exe)
                .args(&args)
                .stdin(Stdio::null())
                .creation_flags(CREATE_NO_WINDOW)
                .output();
            match output {
                Ok(out) => {
                    let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
                    let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
                    let combined = match (stdout.is_empty(), stderr.is_empty()) {
                        (false, false) => format!("{stdout}\r\n{stderr}"),
                        (false, true) => stdout,
                        (true, false) => stderr,
                        (true, true) => {
                            if out.status.success() {
                                "操作完成".to_string()
                            } else {
                                format!("退出码 {:?}", out.status.code())
                            }
                        }
                    };
                    let ok = out.status.success();
                    on_done(ok);
                    for line in combined.lines() {
                        if !line.trim().is_empty() {
                            bus.log(format!("[{title}] {line}"));
                        }
                    }
                    bus.push(UiEvent::ActionOutput {
                        title: title.clone(),
                        ok,
                        output: combined.clone(),
                    });
                    let brief =
                        combined
                            .lines()
                            .next()
                            .unwrap_or(if ok { "完成" } else { "失败" });
                    bus.push(UiEvent::Toast {
                        ok,
                        message: format!("{title}：{}", truncate_chars(brief, 72)),
                    });
                    if ok && let Some(log_dir) = after_refresh_apps {
                        let res = fetch_apps_direct(log_dir.as_deref());
                        bus.push(UiEvent::AppsUpdated(res));
                    }
                }
                Err(err) => {
                    on_done(false);
                    let msg = format!("无法启动 openwsa.exe：{err}");
                    bus.log(format!("[{title}] {msg}"));
                    bus.push(UiEvent::ActionOutput {
                        title: title.clone(),
                        ok: false,
                        output: msg.clone(),
                    });
                    bus.push(UiEvent::Toast {
                        ok: false,
                        message: format!("{title} 失败：{err}"),
                    });
                }
            }
        });
    }
}

fn truncate_chars(s: &str, max_chars: usize) -> String {
    let mut chars = s.chars();
    let collected: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{collected}...")
    } else {
        collected
    }
}

pub fn query_instance_snapshot(log_dir: Option<&Path>) -> InstanceSnapshot {
    let Some(pipe) = read_state_value(log_dir, "command_pipe") else {
        return InstanceSnapshot {
            raw_error: Some("未发现运行中的实例".into()),
            ..InstanceSnapshot::default()
        };
    };
    match commands::send_request(&pipe, "{\"op\":\"STATUS\"}") {
        Ok(reply) if reply.contains("\"ok\":true") => InstanceSnapshot {
            connected: true,
            boot_completed: bridge::extract_json_bool(&reply, "boot_completed").unwrap_or(false),
            ime_ready: bridge::extract_json_bool(&reply, "ime_ready").unwrap_or(false),
            accessibility: bridge::extract_json_bool(&reply, "accessibility").unwrap_or(false),
            notification: bridge::extract_json_bool(&reply, "notification").unwrap_or(false),
            display_count: bridge::extract_json_u64(&reply, "display_count").unwrap_or(0),
            app_count: bridge::extract_json_u64(&reply, "apps").unwrap_or(0),
            notification_count: bridge::extract_json_u64(&reply, "notifications").unwrap_or(0),
            native_bridge: bridge::extract_json_string(&reply, "native_bridge").unwrap_or_default(),
            image_version: bridge::extract_json_string(&reply, "image_version").unwrap_or_default(),
            agent_version: bridge::extract_json_u64(&reply, "agent_version").unwrap_or(0),
            build_type: bridge::extract_json_string(&reply, "build_type").unwrap_or_default(),
            command_pipe: Some(pipe),
            raw_error: None,
        },
        Ok(reply) => InstanceSnapshot {
            command_pipe: Some(pipe),
            raw_error: Some(
                bridge::extract_json_string(&reply, "error")
                    .unwrap_or_else(|| "状态查询失败".into()),
            ),
            ..InstanceSnapshot::default()
        },
        Err(err) => InstanceSnapshot {
            command_pipe: Some(pipe),
            raw_error: Some(err),
            ..InstanceSnapshot::default()
        },
    }
}

pub fn fetch_apps_direct(log_dir: Option<&Path>) -> Result<Vec<(String, String)>, String> {
    let pipe = read_state_value(log_dir, "command_pipe")
        .ok_or_else(|| "未发现运行中的实例（请先启动 OpenWSA）".to_string())?;
    let reply = commands::send_request(&pipe, "{\"op\":\"LIST_APPS\"}")?;
    if !reply.contains("\"ok\":true") {
        let err = bridge::extract_json_string(&reply, "error").unwrap_or(reply);
        return Err(err);
    }
    Ok(apps::parse_apps(&reply))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn truncate_chars_handles_multibyte_utf8() {
        assert_eq!(truncate_chars("你好世界", 4), "你好世界");
        assert_eq!(truncate_chars("你好世界测试", 4), "你好世界...");
        assert_eq!(truncate_chars("abc", 10), "abc");
    }

    #[test]
    fn event_bus_stops_accepting_events_after_close() {
        let bus = EventBus::new(None);
        bus.push(UiEvent::LogLine("first".into()));
        assert_eq!(bus.drain().len(), 1);

        bus.close();
        bus.push(UiEvent::LogLine("after-close".into()));
        assert!(bus.drain().is_empty());
    }

    #[test]
    fn current_hms_formats_valid_clock() {
        let ts = current_hms();
        assert_eq!(ts.len(), 8);
        assert_eq!(&ts[2..3], ":");
        assert_eq!(&ts[5..6], ":");
    }
}
