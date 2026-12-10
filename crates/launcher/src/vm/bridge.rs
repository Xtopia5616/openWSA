//! OpenWSA 宿主交互桥：IME 提交桥（ADR-0014）、vsock 双通道代理与共享目录安全访问（ADR-0013）、
//! Display 0 弹窗兜底检测（ADR-0015）、剪贴板与宿主代理/DNS 同步。

use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::collections::VecDeque;
use std::fs::File;
use std::fs::OpenOptions;
use std::io;
use std::io::BufRead;
use std::io::BufReader;
use std::io::Read;
use std::io::Write;
use std::os::windows::ffi::OsStrExt;
use std::path::Component;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering;
use std::thread;
use std::thread::JoinHandle;
use std::time::Duration;
use std::time::Instant;
use std::time::SystemTime;
use std::time::UNIX_EPOCH;

use super::notify::Notifier;
use super::pipe::open_client_pipe;
use super::window::FrameHeader;
use super::window::WindowHost;

pub const VSOCK_CONTROL_PORT: u32 = 5000;
pub const VSOCK_DATA_PORT: u32 = 5001;
const MAX_COMMAND_RESULTS: usize = 64;

const MAX_IME_QUEUE: usize = 256;
const MAX_ALERT_QUEUE: usize = 64;
/// `Display 0` 绝对鼠标事件的积压上限；输入只保留最近的一小段，避免客机停顿时无限堆积。
const MAX_DISPLAY0_EVENTS: usize = 512;
const MAX_CHUNK_BYTES: usize = 4 * 1024 * 1024;
/// 单帧脏区载荷上限（864x1920 RGBA 约 6.6 MiB，留余量）。
const MAX_FRAME_BYTES: usize = 16 * 1024 * 1024;
const CF_UNICODETEXT: u32 = 13;
const GMEM_MOVEABLE: u32 = 0x0002;
const PIPE_ACCESS_DUPLEX: u32 = 0x0000_0003;
const PIPE_TYPE_BYTE: u32 = 0x0000_0000;
const PIPE_READMODE_BYTE: u32 = 0x0000_0000;
const PIPE_WAIT: u32 = 0x0000_0000;
const ERROR_PIPE_CONNECTED: i32 = 535;
const ERROR_IO_PENDING: i32 = 997;

#[repr(C)]
struct SecurityAttributes {
    n_length: u32,
    lp_security_descriptor: *mut core::ffi::c_void,
    b_inherit_handle: i32,
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn CreateNamedPipeW(
        lp_name: *const u16,
        dw_open_mode: u32,
        dw_pipe_mode: u32,
        n_max_instances: u32,
        n_out_buffer_size: u32,
        n_in_buffer_size: u32,
        n_default_time_out: u32,
        lp_security_attributes: *const SecurityAttributes,
    ) -> isize;
    fn ConnectNamedPipe(h_named_pipe: isize, lp_overlapped: *mut core::ffi::c_void) -> i32;
    fn DisconnectNamedPipe(h_named_pipe: isize) -> i32;
    fn LocalFree(h_mem: *mut core::ffi::c_void) -> *mut core::ffi::c_void;
    fn GlobalAlloc(u_flags: u32, dw_bytes: usize) -> isize;
    fn GlobalLock(h_mem: isize) -> *mut core::ffi::c_void;
    fn GlobalUnlock(h_mem: isize) -> i32;
    fn GlobalFree(h_mem: isize) -> isize;
}

#[link(name = "advapi32")]
unsafe extern "system" {
    fn ConvertStringSecurityDescriptorToSecurityDescriptorW(
        string_security_descriptor: *const u16,
        string_sd_revision: u32,
        security_descriptor: *mut *mut core::ffi::c_void,
        security_descriptor_size: *mut u32,
    ) -> i32;
}

#[link(name = "user32")]
unsafe extern "system" {
    fn OpenClipboard(h_wnd_new_owner: isize) -> i32;
    fn CloseClipboard() -> i32;
    fn EmptyClipboard() -> i32;
    fn GetClipboardData(u_format: u32) -> isize;
    fn SetClipboardData(u_format: u32, h_mem: isize) -> isize;
}

use std::os::windows::io::FromRawHandle;
use std::os::windows::io::RawHandle;

fn to_wide_null(s: &str) -> Vec<u16> {
    Path::new(s)
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

/// 创建 NamedPipe 服务端实例；`allow_low_il=true` 时允许 Low IL 沙箱 GPU 子进程写入。
pub(super) fn create_pipe_server(pipe_name: &str, allow_low_il: bool) -> io::Result<File> {
    let wide_name = to_wide_null(pipe_name);
    let mut sd_ptr: *mut core::ffi::c_void = std::ptr::null_mut();
    let mut sa = SecurityAttributes {
        n_length: size_of::<SecurityAttributes>() as u32,
        lp_security_descriptor: std::ptr::null_mut(),
        b_inherit_handle: 0,
    };
    let sa_ptr = if allow_low_il {
        let sddl = to_wide_null("D:(A;;GRGW;;;WD)S:(ML;;NW;;;LW)");
        // SAFETY: SDDL 字符串以 NUL 结尾，输出指针由 LocalFree 释放。
        let ok = unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                sddl.as_ptr(),
                1,
                &mut sd_ptr,
                std::ptr::null_mut(),
            )
        };
        if ok != 0 && !sd_ptr.is_null() {
            sa.lp_security_descriptor = sd_ptr;
            &sa as *const SecurityAttributes
        } else {
            std::ptr::null()
        }
    } else {
        std::ptr::null()
    };

    // SAFETY: 参数为有效的 NUL 结尾管道名和可选安全描述符。
    let handle = unsafe {
        CreateNamedPipeW(
            wide_name.as_ptr(),
            PIPE_ACCESS_DUPLEX,
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT,
            64,
            65536,
            65536,
            0,
            sa_ptr,
        )
    };
    if !sd_ptr.is_null() {
        // SAFETY: `sd_ptr` 由 ConvertStringSecurityDescriptorToSecurityDescriptorW 分配。
        unsafe {
            LocalFree(sd_ptr);
        }
    }
    if handle == -1 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: 刚创建的有效命名管道句柄，由 File 接管所有权。
    Ok(unsafe { File::from_raw_handle(handle as RawHandle) })
}

pub(super) fn accept_pipe_client(handle: RawHandle) -> io::Result<()> {
    // SAFETY: `handle` 为 `CreateNamedPipeW` 返回的有效句柄。
    let ok = unsafe { ConnectNamedPipe(handle as isize, std::ptr::null_mut()) };
    if ok != 0 {
        return Ok(());
    }
    let err = io::Error::last_os_error();
    if matches!(
        err.raw_os_error(),
        Some(ERROR_PIPE_CONNECTED) | Some(ERROR_IO_PENDING)
    ) {
        Ok(())
    } else {
        Err(err)
    }
}

fn wake_pipe_accept(pipe_name: &str) {
    let _ = open_client_pipe(pipe_name, false, Duration::from_millis(200), None);
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SharedRoot {
    pub alias: String,
    pub host_path: PathBuf,
}

impl SharedRoot {
    /// 解析 `<dir>` 或 `<alias>=<dir>` 形式的共享目录配置，并验证为已存在目录。
    pub fn parse(spec: &str) -> Result<Self, String> {
        let (alias, raw_path) = match spec.split_once('=') {
            Some((a, p)) if !a.trim().is_empty() && !p.trim().is_empty() => (a.trim(), p.trim()),
            _ => {
                let p = Path::new(spec.trim());
                let name = p
                    .file_name()
                    .and_then(|n| n.to_str())
                    .filter(|s| !s.is_empty())
                    .unwrap_or("share");
                (name, spec.trim())
            }
        };
        if alias.contains(['/', '\\', ':', '.']) {
            return Err(format!("共享目录别名 '{alias}' 不可包含路径分隔符"));
        }
        let canonical = std::fs::canonicalize(raw_path)
            .map_err(|e| format!("共享目录 '{}' 不存在或无法解析：{e}", raw_path))?;
        if !canonical.is_dir() {
            return Err(format!("共享路径 '{}' 不是目录", canonical.display()));
        }
        Ok(Self {
            alias: alias.to_string(),
            host_path: canonical,
        })
    }
}

/// 将共享逻辑路径 `<alias>/<rel>` 解析到授权目录内部，拒绝任何越权与目录穿越。
pub fn resolve_shared_path(roots: &[SharedRoot], virtual_path: &str) -> io::Result<PathBuf> {
    if roots.is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "未配置任何共享目录（默认不共享宿主路径）",
        ));
    }
    let trimmed = virtual_path.trim_start_matches(['/', '\\']);
    if trimmed.is_empty() || trimmed.contains('\0') {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "共享路径为空或包含非法字符",
        ));
    }
    let mut parts = trimmed.split(['/', '\\']).filter(|s| !s.is_empty());
    let alias = parts
        .next()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "缺少共享根目录别名"))?;
    let root = roots
        .iter()
        .find(|r| r.alias.eq_ignore_ascii_case(alias))
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!("共享别名 '{alias}' 未被授权"),
            )
        })?;

    let mut rel = PathBuf::new();
    for seg in parts {
        let mut comps = Path::new(seg).components();
        match (comps.next(), comps.next()) {
            (Some(Component::Normal(name)), None) => rel.push(name),
            _ => {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    format!("拒绝越权路径段: '{seg}'"),
                ));
            }
        }
    }

    let candidate = root.host_path.join(&rel);
    if candidate.exists() {
        let resolved = std::fs::canonicalize(&candidate)?;
        if !resolved.starts_with(&root.host_path) {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "拒绝越过共享根目录边界的符号链接/重解析点访问",
            ));
        }
        return Ok(resolved);
    }

    // 针对尚未创建的目标文件，校验其已存在祖先目录仍在 root 内。
    if let Some(parent) = candidate.parent()
        && parent.exists()
    {
        let resolved_parent = std::fs::canonicalize(parent)?;
        if !resolved_parent.starts_with(&root.host_path) {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "拒绝向共享根目录之外写入文件",
            ));
        }
        if let Some(file_name) = candidate.file_name() {
            return Ok(resolved_parent.join(file_name));
        }
    }
    Err(io::Error::new(io::ErrorKind::NotFound, "目标父目录不存在"))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImeCommitEvent {
    pub seq: u64,
    pub scanout_id: u32,
    pub window_id: Option<u32>,
    pub display_id: Option<u32>,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Display0Alert {
    pub id: u64,
    pub package: String,
    pub title: String,
    pub timestamp_ms: u64,
}

/// 宿主下发给客机代理的一条命令，由客机 `CMD_POLL` 取走并 `CMD_RESULT` 回报。
#[derive(Clone, Debug, PartialEq)]
pub enum HostCommand {
    AppLaunch {
        package: String,
        activity: String,
        display_id: u32,
    },
    AppStop {
        package: String,
    },
    ApkInstall {
        name: String,
        size: u64,
    },
    FileReceive {
        drop_id: u64,
        name: String,
        size: u64,
    },
    CameraFrame {
        drop_id: u64,
        name: String,
        width: u32,
        height: u32,
        size: u64,
    },
    /// 客机连续视频流：打开 `/dev/video10` 并持续写帧（`source=host` 时帧由
    /// 宿主数据通道 `CAMERA_PULL` 提供）。
    CameraStreamStart {
        width: u32,
        height: u32,
        format: String,
        fps: u32,
        source: String,
    },
    CameraStreamStop,
    LocationSet {
        fix: super::location::LocationFix,
    },
    LocationClear,
    Display0Focus,
    /// 动态设置客机主屏密度（`Settings.Secure.DISPLAY_DENSITY_FORCED`，等价 `wm density`）。
    DisplayDensity {
        density: u32,
    },
    /// 动态改客机主屏分辨率（`IWindowManager.setForcedDisplaySize`，等价 `wm size`）。
    DisplaySize {
        width: u32,
        height: u32,
    },
    /// 多窗口：在客机建一块可信虚拟显示并返回 `display_id`。
    WindowCreate {
        window_id: u64,
        package: String,
        activity: String,
        width: u32,
        height: u32,
        dpi: u32,
    },
    WindowResize {
        window_id: u64,
        width: u32,
        height: u32,
        dpi: u32,
    },
    WindowClose {
        window_id: u64,
    },
}

impl HostCommand {
    pub fn op(&self) -> &'static str {
        match self {
            Self::AppLaunch { .. } => "APP_LAUNCH",
            Self::AppStop { .. } => "APP_STOP",
            Self::ApkInstall { .. } => "APK_INSTALL",
            Self::FileReceive { .. } => "FILE_RECEIVE",
            Self::CameraFrame { .. } => "CAMERA_FRAME",
            Self::CameraStreamStart { .. } => "CAMERA_STREAM_START",
            Self::CameraStreamStop => "CAMERA_STREAM_STOP",
            Self::LocationSet { .. } => "LOCATION_SET",
            Self::LocationClear => "LOCATION_CLEAR",
            Self::Display0Focus => "DISPLAY0_FOCUS",
            Self::DisplayDensity { .. } => "DISPLAY_DENSITY",
            Self::DisplaySize { .. } => "DISPLAY_SIZE",
            Self::WindowCreate { .. } => "WINDOW_CREATE",
            Self::WindowResize { .. } => "WINDOW_RESIZE",
            Self::WindowClose { .. } => "WINDOW_CLOSE",
        }
    }

    /// 序列化成 `CMD_POLL` 应答里的一条命令。
    pub fn to_json(&self, id: u64) -> String {
        match self {
            Self::AppLaunch {
                package,
                activity,
                display_id,
            } => format!(
                "{{\"id\":{id},\"op\":\"APP_LAUNCH\",\"package\":{},\"activity\":{},\"display_id\":{display_id}}}",
                json_escape(package),
                json_escape(activity)
            ),
            Self::AppStop { package } => format!(
                "{{\"id\":{id},\"op\":\"APP_STOP\",\"package\":{}}}",
                json_escape(package)
            ),
            Self::ApkInstall { name, size } => format!(
                "{{\"id\":{id},\"op\":\"APK_INSTALL\",\"name\":{},\"size\":{size}}}",
                json_escape(name)
            ),
            Self::FileReceive {
                drop_id,
                name,
                size,
            } => format!(
                "{{\"id\":{id},\"op\":\"FILE_RECEIVE\",\"drop_id\":{drop_id},\"name\":{},\"size\":{size}}}",
                json_escape(name)
            ),
            Self::CameraFrame {
                drop_id,
                name,
                width,
                height,
                size,
            } => format!(
                "{{\"id\":{id},\"op\":\"CAMERA_FRAME\",\"drop_id\":{drop_id},\"name\":{},\"width\":{width},\"height\":{height},\"size\":{size}}}",
                json_escape(name)
            ),
            Self::CameraStreamStart {
                width,
                height,
                format,
                fps,
                source,
            } => format!(
                "{{\"id\":{id},\"op\":\"CAMERA_STREAM_START\",\"width\":{width},\"height\":{height},\"format\":{},\"fps\":{fps},\"source\":{}}}",
                json_escape(format),
                json_escape(source)
            ),
            Self::CameraStreamStop => format!("{{\"id\":{id},\"op\":\"CAMERA_STREAM_STOP\"}}"),
            Self::LocationSet { fix } => format!(
                "{{\"id\":{id},\"op\":\"LOCATION_SET\",\"lat\":{:.6},\"lon\":{:.6},\"alt\":{:.2},\"accuracy\":{:.2},\"speed\":{:.2},\"bearing\":{:.2}}}",
                fix.lat, fix.lon, fix.alt, fix.accuracy, fix.speed, fix.bearing
            ),
            Self::LocationClear => format!("{{\"id\":{id},\"op\":\"LOCATION_CLEAR\"}}"),
            Self::Display0Focus => format!("{{\"id\":{id},\"op\":\"DISPLAY0_FOCUS\"}}"),
            Self::DisplayDensity { density } => {
                format!("{{\"id\":{id},\"op\":\"DISPLAY_DENSITY\",\"density\":{density}}}")
            }
            Self::DisplaySize { width, height } => {
                format!(
                    "{{\"id\":{id},\"op\":\"DISPLAY_SIZE\",\"width\":{width},\"height\":{height}}}"
                )
            }
            Self::WindowCreate {
                window_id,
                package,
                activity,
                width,
                height,
                dpi,
            } => format!(
                "{{\"id\":{id},\"op\":\"WINDOW_CREATE\",\"window_id\":{window_id},\"package\":{},\"activity\":{},\"width\":{width},\"height\":{height},\"dpi\":{dpi}}}",
                json_escape(package),
                json_escape(activity)
            ),
            Self::WindowResize {
                window_id,
                width,
                height,
                dpi,
            } => format!(
                "{{\"id\":{id},\"op\":\"WINDOW_RESIZE\",\"window_id\":{window_id},\"width\":{width},\"height\":{height},\"dpi\":{dpi}}}"
            ),
            Self::WindowClose { window_id } => {
                format!("{{\"id\":{id},\"op\":\"WINDOW_CLOSE\",\"window_id\":{window_id}}}")
            }
        }
    }
}

/// 客机上报的一个可启动应用（用于开始菜单与 `openwsa launch` 补全）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GuestApp {
    pub package: String,
    pub label: String,
    pub activity: String,
    pub icon_png_b64: String,
    pub updated_ms: u64,
}

/// 客机代理的运行状态。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GuestStatus {
    pub boot_completed: bool,
    pub ime_ready: bool,
    pub accessibility: bool,
    pub notification: bool,
    pub display_count: u32,
    pub native_bridge: String,
    /// `ro.openwsa.image.version`（缺失时为空串）。
    pub image_version: String,
    /// `openwsa-agent.apk` 版本号（`versionCode`，缺失时为 0）。
    pub agent_version: u64,
    /// `ro.build.type`（`user`/`userdebug`）。
    pub build_type: String,
    /// 可用解码组件名，筛选 `c2.openwsa.*`（MediaCodecList）。
    pub decoders: Vec<String>,
    pub updated_ms: u64,
}

/// 一条命令的执行结果。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommandResult {
    pub id: u64,
    pub ok: bool,
    pub error: String,
    pub timestamp_ms: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StagedDrop {
    pub id: u64,
    pub path: PathBuf,
    pub name: String,
    pub size: u64,
}

const MAX_STAGED_DROPS: usize = 32;

/// 桥接运行环境：日志目录、crosvm 控制通道、应用窗口默认尺寸与通知器。
///
/// 单测里可以构造一个只有默认值的环境（`run_dir` / `crosvm` 为空），
/// 涉及文件与显示分配的路径会被跳过或返回明确错误。
pub struct BridgeEnv {
    pub run_dir: Option<PathBuf>,
    pub clipboard_enabled: bool,
    /// 是否把宿主代理下发给客机；关闭时 `PROXY_INFO` 恒为 disabled。
    pub host_proxy: bool,
    /// `--window-mode multi` 时为宿主窗口管理器；单窗口模式为 `None`。
    pub windows: Option<Arc<WindowHost>>,
    /// 单窗口模式：`Display 0` 的鼠标事件来自 crosvm 的 `OPENWSA_MOUSE_PIPE`，
    /// `EVENT_POLL` 要把它们和窗口事件一起下发，并按 20 ms 长轮询等待。
    pub display0_input: bool,
    pub notifier: Option<Arc<Notifier>>,
    pub staged_apk: Mutex<Option<PathBuf>>,
    pub staged_drops: Mutex<(u64, VecDeque<StagedDrop>)>,
    /// 客机连续视频流（`CAMERA_STREAM_START source=host`）的宿主帧源。
    /// `CAMERA_PULL` 从这里按需取最新一帧；`CAMERA_STREAM_STOP` 或新一次 START
    /// 时替换/停止。
    pub camera_stream: Mutex<Option<super::camera::CameraStreamHandle>>,
    /// 客机上报的最近 `image_version`（供 `video.rs` 等无需持有 `BridgeState` 锁的模块读取）。
    pub guest_image_version: Mutex<String>,
}

impl BridgeEnv {
    pub fn new(
        run_dir: Option<PathBuf>,
        clipboard_enabled: bool,
        host_proxy: bool,
        windows: Option<Arc<WindowHost>>,
        notifier: Option<Arc<Notifier>>,
    ) -> Self {
        Self {
            run_dir,
            clipboard_enabled,
            host_proxy,
            windows,
            display0_input: false,
            notifier,
            staged_apk: Mutex::new(None),
            staged_drops: Mutex::new((0, VecDeque::new())),
            camera_stream: Mutex::new(None),
            guest_image_version: Mutex::new(String::new()),
        }
    }

    pub fn guest_image_version(&self) -> String {
        self.guest_image_version
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// 单窗口模式下启用 `Display 0` 的绝对坐标鼠标注入。
    pub fn with_display0_input(mut self, enabled: bool) -> Self {
        self.display0_input = enabled;
        self
    }

    pub fn stage_drop(&self, path: PathBuf, name: String, size: u64) -> u64 {
        let mut guard = self.staged_drops.lock().unwrap_or_else(|e| e.into_inner());
        guard.0 += 1;
        let id = guard.0;
        if guard.1.len() >= MAX_STAGED_DROPS {
            guard.1.pop_front();
        }
        guard.1.push_back(StagedDrop {
            id,
            path,
            name,
            size,
        });
        id
    }

    pub fn lookup_drop(&self, id: u64) -> Option<StagedDrop> {
        let guard = self.staged_drops.lock().unwrap_or_else(|e| e.into_inner());
        guard.1.iter().find(|d| d.id == id).cloned()
    }

    #[cfg(test)]
    pub fn for_tests(clipboard_enabled: bool) -> Self {
        Self::new(None, clipboard_enabled, false, None, None)
    }

    pub(super) fn log_line(&self, file: &str, line: &str) {
        let Some(dir) = &self.run_dir else {
            return;
        };
        let _ = std::fs::create_dir_all(dir);
        let mut handle = match OpenOptions::new()
            .create(true)
            .append(true)
            .open(dir.join(file))
        {
            Ok(handle) => handle,
            Err(_) => return,
        };
        let _ = writeln!(handle, "{line}");
    }

    fn apps_path(&self) -> Option<PathBuf> {
        self.run_dir.as_ref().map(|dir| dir.join("apps.jsonl"))
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

#[derive(Default)]
pub struct BridgeState {
    pub focused_scanout: u32,
    pub focused_window_id: Option<u32>,
    pub focused_display_id: Option<u32>,
    pub active_scanouts: BTreeSet<u32>,
    pub window_activation_seen: bool,
    next_seq: u64,
    ime_commits: VecDeque<ImeCommitEvent>,
    display0_alerts: VecDeque<Display0Alert>,
    next_command_id: u64,
    pub commands: VecDeque<(u64, HostCommand)>,
    pub command_results: VecDeque<CommandResult>,
    pub apps: BTreeMap<String, GuestApp>,
    pub notifications: BTreeMap<String, String>,
    pub status: GuestStatus,
    /// 单窗口模式：crosvm 窗口的右键/中键/滚轮经 `OPENWSA_MOUSE_PIPE` 送到这里，
    /// 由客机代理注入 `Display 0`。事件是已经拼好的 `EVENT_POLL` JSON。
    display0_events: VecDeque<String>,
    /// `Display 0` 鼠标按键掩码，用来给 `pointer` 事件填 `buttons`。
    display0_buttons: u32,
}

impl BridgeState {
    pub fn record_focus(&mut self, scanout_id: u32) {
        self.focused_scanout = scanout_id;
        self.focused_window_id = None;
        self.focused_display_id = Some(scanout_id);
    }

    pub fn record_app_window_focus(&mut self, window_id: u32, display_id: u32) {
        self.focused_window_id = Some(window_id);
        self.focused_display_id = Some(display_id);
    }

    pub fn record_window_activate(&mut self, scanout_id: u32, active: bool) {
        self.window_activation_seen = true;
        if active {
            self.active_scanouts.insert(scanout_id);
            self.focused_scanout = scanout_id;
        } else {
            self.active_scanouts.remove(&scanout_id);
        }
    }

    /// 剪贴板仅在安卓窗口处于前台（或尚未收到窗口激活事件前的兼容状态）时允许传入客机。
    pub fn is_foreground(&self) -> bool {
        !self.window_activation_seen || !self.active_scanouts.is_empty()
    }

    pub fn push_ime_commit(&mut self, scanout_id: u32, text: String) {
        self.next_seq += 1;
        if self.ime_commits.len() >= MAX_IME_QUEUE {
            self.ime_commits.pop_front();
        }
        self.ime_commits.push_back(ImeCommitEvent {
            seq: self.next_seq,
            scanout_id,
            window_id: None,
            display_id: None,
            text,
        });
    }

    /// 多窗口模式下由宿主窗口推入带目标 `window_id` / `display_id` 的 IME 提交。
    pub fn push_window_ime_commit(&mut self, window_id: u32, display_id: u32, text: String) {
        if let Some(active) = self.focused_window_id
            && active != window_id
        {
            return;
        }
        self.next_seq += 1;
        if self.ime_commits.len() >= MAX_IME_QUEUE {
            self.ime_commits.pop_front();
        }
        self.ime_commits.push_back(ImeCommitEvent {
            seq: self.next_seq,
            scanout_id: display_id,
            window_id: Some(window_id),
            display_id: Some(display_id),
            text,
        });
    }

    pub fn drain_ime_commits(&mut self) -> Vec<ImeCommitEvent> {
        let active_window = self.focused_window_id;
        self.ime_commits
            .drain(..)
            .filter(|ev| match (active_window, ev.window_id) {
                (Some(active), Some(win)) => active == win,
                _ => true,
            })
            .collect()
    }

    /// 把 crosvm 窗口的右键/中键事件转成 `EVENT_POLL` 事件。`button` 用 Android
    /// `MotionEvent.BUTTON_*`；`down` 决定掩码与动作。
    pub fn push_display0_button(&mut self, button: u32, down: bool, x: i32, y: i32) {
        let before = self.display0_buttons;
        let after = if down {
            before | button
        } else {
            before & !button
        };
        self.display0_buttons = after;
        let action = if down { "down" } else { "up" };
        self.push_display0_event(format!(
            "{{\"window_id\":0,\"kind\":\"pointer\",\"action\":\"{action}\",\"x\":{x},\"y\":{y},\"button\":{button},\"buttons\":{after}}}"
        ));
    }

    /// 把 crosvm 窗口的滚轮转成 `EVENT_POLL` 事件；`delta` 以 120 为一格，`axis` 为 `"x"` 或 `"y"`。
    pub fn push_display0_wheel(&mut self, x: i32, y: i32, delta: i32) {
        self.push_display0_wheel_axis(x, y, delta, "y");
    }

    pub fn push_display0_wheel_axis(&mut self, x: i32, y: i32, delta: i32, axis: &str) {
        let axis_norm = if axis.eq_ignore_ascii_case("x") {
            "x"
        } else {
            "y"
        };
        self.push_display0_event(format!(
            "{{\"window_id\":0,\"kind\":\"wheel\",\"x\":{x},\"y\":{y},\"delta\":{delta},\"axis\":\"{axis_norm}\"}}"
        ));
    }

    fn push_display0_event(&mut self, event: String) {
        if self.display0_events.len() >= MAX_DISPLAY0_EVENTS {
            self.display0_events.pop_front();
        }
        self.display0_events.push_back(event);
    }

    pub fn drain_display0_events(&mut self, max: usize) -> Vec<String> {
        let count = max.min(self.display0_events.len());
        self.display0_events.drain(..count).collect()
    }

    /// 记录客机主屏 `Display 0` 上出现的系统弹窗/授权对话框，避免主屏隐藏时用户无感知。
    pub fn record_display0_alert(&mut self, package: String, title: String) -> Display0Alert {
        self.next_seq += 1;
        let now_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u64;
        let alert = Display0Alert {
            id: self.next_seq,
            package,
            title,
            timestamp_ms: now_ms,
        };
        if self.display0_alerts.len() >= MAX_ALERT_QUEUE {
            self.display0_alerts.pop_front();
        }
        self.display0_alerts.push_back(alert.clone());
        alert
    }

    pub fn pending_display0_alerts(&self) -> Vec<Display0Alert> {
        self.display0_alerts.iter().cloned().collect()
    }

    pub fn dismiss_display0_alert(&mut self, id: u64) -> bool {
        if let Some(pos) = self.display0_alerts.iter().position(|a| a.id == id) {
            self.display0_alerts.remove(pos);
            true
        } else {
            false
        }
    }

    /// 入队一条宿主命令，返回命令 id。
    pub fn enqueue(&mut self, command: HostCommand) -> u64 {
        self.next_command_id += 1;
        let id = self.next_command_id;
        self.commands.push_back((id, command));
        id
    }

    /// 取走最多 `max` 条待执行命令。
    pub fn poll_commands(&mut self, max: usize) -> Vec<(u64, HostCommand)> {
        let count = max.clamp(1, 32).min(self.commands.len());
        self.commands.drain(..count).collect()
    }

    /// 记录客机回报的命令结果，只保留最近若干条供 `openwsa status` 查看。
    pub fn record_command_result(&mut self, id: u64, ok: bool, error: String) -> CommandResult {
        let result = CommandResult {
            id,
            ok,
            error,
            timestamp_ms: now_ms(),
        };
        if self.command_results.len() >= MAX_COMMAND_RESULTS {
            self.command_results.pop_front();
        }
        self.command_results.push_back(result.clone());
        result
    }
}

pub fn json_escape(input: &str) -> String {
    let mut out = String::with_capacity(input.len() + 2);
    out.push('"');
    for ch in input.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                use std::fmt::Write as _;
                let _ = write!(&mut out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn json_unescape(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars();
    while let Some(ch) = chars.next() {
        if ch != '\\' {
            out.push(ch);
            continue;
        }
        match chars.next() {
            Some('"') => out.push('"'),
            Some('\\') => out.push('\\'),
            Some('/') => out.push('/'),
            Some('n') => out.push('\n'),
            Some('r') => out.push('\r'),
            Some('t') => out.push('\t'),
            Some('u') => {
                let hex: String = chars.by_ref().take(4).collect();
                if let Ok(code) = u32::from_str_radix(&hex, 16)
                    && let Some(c) = char::from_u32(code)
                {
                    out.push(c);
                }
            }
            Some(other) => {
                out.push('\\');
                out.push(other);
            }
            None => break,
        }
    }
    out
}

pub(crate) fn extract_json_string(line: &str, key: &str) -> Option<String> {
    let val = json_val_after_key(line, key)?;
    if !val.starts_with('"') {
        return None;
    }
    let mut escaped = false;
    let mut end = None;
    for (idx, ch) in val[1..].char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if ch == '\\' {
            escaped = true;
            continue;
        }
        if ch == '"' {
            end = Some(1 + idx);
            break;
        }
    }
    let end = end?;
    Some(json_unescape(&val[1..end]))
}

/// 在 JSON 行里定位 `"key":` 的值起点（跳过空白）。
///
/// 必须只认“真正的对象键”：`"axis":"y"` 里那个 `"y"` 是**值**，早先的实现用
/// `line.find("\"y\"")` 会先命中它，于是鼠标滚轮的 `"y":917` 被解析成紧随其后的
/// `"delta":-120`（取不到数字就返回 0）。表现就是 `mouse.log` 里滚轮坐标恒为 0/120，
/// 客机把滚动注入到屏幕顶端，列表不动。判定规则：键前后只允许空白，键之前必须是 `{`
/// 或 `,`。
fn json_val_after_key<'a>(line: &'a str, key: &str) -> Option<&'a str> {
    let pat = format!("\"{key}\"");
    let mut from = 0;
    while let Some(rel) = line[from..].find(&pat) {
        let pos = from + rel;
        let after_key = &line[pos + pat.len()..];
        let colon = after_key.find(':')?;
        if after_key[..colon].trim().is_empty() {
            let before = line[..pos].trim_end();
            if before.ends_with('{') || before.ends_with(',') {
                return Some(after_key[colon + 1..].trim_start());
            }
        }
        from = pos + pat.len();
    }
    None
}

pub(crate) fn extract_json_u64(line: &str, key: &str) -> Option<u64> {
    let val = json_val_after_key(line, key)?;
    let digits: String = val.chars().take_while(|c| c.is_ascii_digit()).collect();
    digits.parse().ok()
}

pub(super) fn extract_json_f64(line: &str, key: &str) -> Option<f64> {
    let val = json_val_after_key(line, key)?;
    let num: String = val
        .chars()
        .take_while(|c| c.is_ascii_digit() || matches!(c, '-' | '+' | '.' | 'e' | 'E'))
        .collect();
    num.parse().ok()
}

pub(crate) fn extract_json_bool(line: &str, key: &str) -> Option<bool> {
    let val = json_val_after_key(line, key)?;
    if val.starts_with("true") {
        Some(true)
    } else if val.starts_with("false") {
        Some(false)
    } else {
        None
    }
}

/// 解析数据通道 `FRAME_POLL` 请求头。
pub(super) fn parse_frame_header(line: &str) -> Option<FrameHeader> {
    let width = extract_json_u64(line, "width")?;
    let height = extract_json_u64(line, "height")?;
    let stride = extract_json_u64(line, "stride")?;
    if width == 0 || height == 0 || stride == 0 {
        return None;
    }
    Some(FrameHeader {
        window_id: extract_json_u64(line, "window_id")?,
        seq: extract_json_u64(line, "seq")?,
        width: width as u32,
        height: height as u32,
        stride: stride as u32,
        rect: parse_rect(line)?,
    })
}

/// 解析 `FRAME_POLL` 头里的 `"rect":[x,y,w,h]`。
pub(super) fn parse_rect(line: &str) -> Option<[u32; 4]> {
    let key = "\"rect\"";
    let pos = line.find(key)? + key.len();
    let after = line[pos..].find(':')? + pos;
    let open = line[after..].find('[')? + after;
    let close = line[open..].find(']')? + open;
    let values: Vec<u32> = line[open + 1..close]
        .split(',')
        .filter_map(|part| part.trim().parse().ok())
        .collect();
    (values.len() == 4).then(|| [values[0], values[1], values[2], values[3]])
}

/// 从 JSON 字符串提取 `"key":["a","b",...]` 里的字符串列表。
pub(super) fn extract_json_string_array(line: &str, key: &str) -> Vec<String> {
    let pat = format!("\"{key}\"");
    let Some(pos) = line.find(&pat) else {
        return Vec::new();
    };
    let after_key = &line[pos + pat.len()..];
    let Some(colon) = after_key.find(':') else {
        return Vec::new();
    };
    let val = after_key[colon + 1..].trim_start();
    if !val.starts_with('[') {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut chars = val[1..].char_indices();
    while let Some((idx, ch)) = chars.next() {
        match ch {
            ']' => break,
            '"' => {
                let mut raw = String::new();
                let mut escaped = false;
                for (_, inner) in chars.by_ref() {
                    if escaped {
                        raw.push('\\');
                        raw.push(inner);
                        escaped = false;
                    } else if inner == '\\' {
                        escaped = true;
                    } else if inner == '"' {
                        break;
                    } else {
                        raw.push(inner);
                    }
                }
                let _ = idx;
                out.push(json_unescape(&raw));
            }
            _ => {}
        }
    }
    out
}

fn app_to_json_line(app: &GuestApp) -> String {
    format!(
        "{{\"package\":{},\"label\":{},\"activity\":{},\"icon_png_b64\":{},\"updated_ms\":{}}}",
        json_escape(&app.package),
        json_escape(&app.label),
        json_escape(&app.activity),
        json_escape(&app.icon_png_b64),
        app.updated_ms
    )
}

fn read_clipboard_text() -> Option<String> {
    // SAFETY: 仅读取剪贴板 Unicode 文本并在结束前关闭剪贴板句柄。
    unsafe {
        if OpenClipboard(0) == 0 {
            return None;
        }
        let result = (|| {
            let h = GetClipboardData(CF_UNICODETEXT);
            if h == 0 {
                return None;
            }
            let ptr = GlobalLock(h) as *const u16;
            if ptr.is_null() {
                return None;
            }
            let mut len = 0usize;
            while len < 1024 * 1024 && *ptr.add(len) != 0 {
                len += 1;
            }
            let slice = std::slice::from_raw_parts(ptr, len);
            let text = String::from_utf16_lossy(slice);
            GlobalUnlock(h);
            Some(text)
        })();
        CloseClipboard();
        result
    }
}

fn write_clipboard_text(text: &str) -> bool {
    let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    let bytes = wide.len() * 2;
    // SAFETY: Win32 剪贴板所有权语义：`SetClipboardData` 成功后由系统接管 `h_mem`。
    unsafe {
        if OpenClipboard(0) == 0 {
            return false;
        }
        EmptyClipboard();
        let h_mem = GlobalAlloc(GMEM_MOVEABLE, bytes);
        if h_mem == 0 {
            CloseClipboard();
            return false;
        }
        let dst = GlobalLock(h_mem) as *mut u16;
        if dst.is_null() {
            GlobalFree(h_mem);
            CloseClipboard();
            return false;
        }
        std::ptr::copy_nonoverlapping(wide.as_ptr(), dst, wide.len());
        GlobalUnlock(h_mem);
        if SetClipboardData(CF_UNICODETEXT, h_mem) == 0 {
            GlobalFree(h_mem);
            CloseClipboard();
            return false;
        }
        CloseClipboard();
        true
    }
}

/// 把 Windows 代理配置规整成客机 `Settings.Global.HTTP_PROXY` 可用的 `host:port`（将环回地址改写为 slirp 宿主网关 `10.0.2.2`）。
pub(super) fn normalize_proxy_server(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let selected = if trimmed.contains('=') {
        let mut pick: Option<&str> = None;
        for part in trimmed.split(';').map(str::trim).filter(|s| !s.is_empty()) {
            if let Some((proto, addr)) = part.split_once('=') {
                if proto.eq_ignore_ascii_case("http") {
                    pick = Some(addr.trim());
                    break;
                }
                if pick.is_none() {
                    pick = Some(addr.trim());
                }
            }
        }
        pick.unwrap_or(trimmed)
    } else {
        trimmed
    };
    let no_scheme = selected
        .strip_prefix("http://")
        .or_else(|| selected.strip_prefix("https://"))
        .unwrap_or(selected)
        .trim_end_matches('/');
    if let Some(rest) = no_scheme.strip_prefix("127.0.0.1:") {
        format!("10.0.2.2:{rest}")
    } else if let Some(rest) = no_scheme.strip_prefix("localhost:") {
        format!("10.0.2.2:{rest}")
    } else if let Some(rest) = no_scheme.strip_prefix("[::1]:") {
        format!("10.0.2.2:{rest}")
    } else if no_scheme.eq_ignore_ascii_case("127.0.0.1")
        || no_scheme.eq_ignore_ascii_case("localhost")
    {
        "10.0.2.2".to_string()
    } else {
        no_scheme.to_string()
    }
}

fn query_host_proxy_settings() -> (bool, String) {
    for key in ["HTTPS_PROXY", "HTTP_PROXY", "https_proxy", "http_proxy"] {
        if let Ok(v) = std::env::var(key)
            && !v.trim().is_empty()
        {
            let normalized = normalize_proxy_server(&v);
            if !normalized.is_empty() {
                return (true, normalized);
            }
        }
    }
    let Ok(hkey) = open_hkcu_internet_settings() else {
        return (false, String::new());
    };
    use windows_sys::Win32::System::Registry::RegCloseKey;
    use windows_sys::Win32::System::Registry::RegQueryValueExW;
    let enabled_name = to_wide_null("ProxyEnable");
    let mut enable_val: u32 = 0;
    let mut size: u32 = 4;
    let mut kind: u32 = 0;
    // SAFETY: `hkey` 已由 RegOpenKeyExW 成功打开。
    let rc = unsafe {
        RegQueryValueExW(
            hkey,
            enabled_name.as_ptr(),
            std::ptr::null(),
            &mut kind,
            (&mut enable_val as *mut u32).cast(),
            &mut size,
        )
    };
    if rc != 0 || enable_val == 0 {
        // SAFETY: 释放注册表句柄。
        unsafe {
            RegCloseKey(hkey);
        }
        return (false, String::new());
    }
    let srv_name = to_wide_null("ProxyServer");
    let mut buf = [0u16; 512];
    let mut srv_bytes = (buf.len() * 2) as u32;
    // SAFETY: `buf` 提供足够空间接收 NUL 结尾 UTF-16 字符串。
    let rc_srv = unsafe {
        RegQueryValueExW(
            hkey,
            srv_name.as_ptr(),
            std::ptr::null(),
            &mut kind,
            buf.as_mut_ptr().cast(),
            &mut srv_bytes,
        )
    };
    // SAFETY: 释放注册表句柄。
    unsafe {
        RegCloseKey(hkey);
    }
    if rc_srv != 0 {
        return (false, String::new());
    }
    let units = (srv_bytes as usize / 2).min(buf.len());
    let raw = String::from_utf16_lossy(&buf[..units]);
    let text = normalize_proxy_server(raw.trim_end_matches('\0'));
    (!text.is_empty(), text)
}

fn open_hkcu_internet_settings() -> Result<windows_sys::Win32::System::Registry::HKEY, u32> {
    use windows_sys::Win32::System::Registry::HKEY_CURRENT_USER;
    use windows_sys::Win32::System::Registry::KEY_READ;
    use windows_sys::Win32::System::Registry::RegOpenKeyExW;
    let subkey = to_wide_null(r"Software\Microsoft\Windows\CurrentVersion\Internet Settings");
    let mut out: windows_sys::Win32::System::Registry::HKEY = std::ptr::null_mut();
    // SAFETY: 传入静态 HKCU 与 NUL 结尾子键路径。
    let rc = unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, subkey.as_ptr(), 0, KEY_READ, &mut out) };
    if rc == 0 { Ok(out) } else { Err(rc) }
}

/// 读取一个 REG_SZ 值；键或值不存在、为空时返回 `None`。
fn read_registry_string(
    root: windows_sys::Win32::System::Registry::HKEY,
    subkey: &str,
    value: &str,
) -> Option<String> {
    use windows_sys::Win32::System::Registry::KEY_READ;
    use windows_sys::Win32::System::Registry::RegCloseKey;
    use windows_sys::Win32::System::Registry::RegOpenKeyExW;
    use windows_sys::Win32::System::Registry::RegQueryValueExW;
    let sub = to_wide_null(subkey);
    let mut hkey: windows_sys::Win32::System::Registry::HKEY = std::ptr::null_mut();
    // SAFETY: `root` 是预定义根键，`sub` 为 NUL 结尾子键路径。
    let rc = unsafe { RegOpenKeyExW(root, sub.as_ptr(), 0, KEY_READ, &mut hkey) };
    if rc != 0 {
        return None;
    }
    let name = to_wide_null(value);
    let mut buf = [0u16; 256];
    let mut bytes = (buf.len() * 2) as u32;
    let mut kind: u32 = 0;
    // SAFETY: `hkey` 已打开；`buf` 提供足够空间接收 NUL 结尾 UTF-16 字符串。
    let rc = unsafe {
        RegQueryValueExW(
            hkey,
            name.as_ptr(),
            std::ptr::null(),
            &mut kind,
            buf.as_mut_ptr().cast(),
            &mut bytes,
        )
    };
    // SAFETY: 释放注册表句柄。
    unsafe {
        RegCloseKey(hkey);
    }
    if rc != 0 {
        return None;
    }
    let units = (bytes as usize / 2).min(buf.len());
    let text = String::from_utf16_lossy(&buf[..units]);
    let text = text.trim_end_matches('\0').trim();
    (!text.is_empty()).then(|| text.to_string())
}

/// Windows 时区键名到 IANA 标识的常用映射（取 CLDR windowsZones 的主要地区项）。
/// 不在表内的返回空串，客机保持镜像默认的 UTC。
fn windows_zone_to_iana(name: &str) -> &'static str {
    match name {
        "UTC" => "Etc/UTC",
        "Dateline Standard Time" => "Etc/GMT+12",
        "Hawaiian Standard Time" => "Pacific/Honolulu",
        "Alaskan Standard Time" => "America/Anchorage",
        "Pacific Standard Time" => "America/Los_Angeles",
        "Mountain Standard Time" => "America/Denver",
        "US Mountain Standard Time" => "America/Phoenix",
        "Central Standard Time" => "America/Chicago",
        "Canada Central Standard Time" => "America/Regina",
        "Eastern Standard Time" => "America/New_York",
        "Atlantic Standard Time" => "America/Halifax",
        "Mexico Standard Time" => "America/Mexico_City",
        "SA Pacific Standard Time" => "America/Bogota",
        "E. South America Standard Time" => "America/Sao_Paulo",
        "Argentina Standard Time" => "America/Argentina/Buenos_Aires",
        "GMT Standard Time" => "Europe/London",
        "Greenwich Standard Time" => "Atlantic/Reykjavik",
        "W. Europe Standard Time" => "Europe/Berlin",
        "Romance Standard Time" => "Europe/Paris",
        "Central Europe Standard Time" => "Europe/Budapest",
        "Central European Standard Time" => "Europe/Warsaw",
        "GTB Standard Time" => "Europe/Bucharest",
        "E. Europe Standard Time" => "Europe/Chisinau",
        "FLE Standard Time" => "Europe/Kiev",
        "Russian Standard Time" => "Europe/Moscow",
        "Turkey Standard Time" => "Europe/Istanbul",
        "Israel Standard Time" => "Asia/Jerusalem",
        "Egypt Standard Time" => "Africa/Cairo",
        "South Africa Standard Time" => "Africa/Johannesburg",
        "W. Central Africa Standard Time" => "Africa/Lagos",
        "E. Africa Standard Time" => "Africa/Nairobi",
        "Arab Standard Time" => "Asia/Riyadh",
        "Arabian Standard Time" => "Asia/Dubai",
        "Iran Standard Time" => "Asia/Tehran",
        "Pakistan Standard Time" => "Asia/Karachi",
        "India Standard Time" => "Asia/Kolkata",
        "Bangladesh Standard Time" => "Asia/Dhaka",
        "Central Asia Standard Time" => "Asia/Almaty",
        "SE Asia Standard Time" => "Asia/Bangkok",
        "China Standard Time" => "Asia/Shanghai",
        "Taipei Standard Time" => "Asia/Taipei",
        "Singapore Standard Time" => "Asia/Singapore",
        "W. Australia Standard Time" => "Australia/Perth",
        "Tokyo Standard Time" => "Asia/Tokyo",
        "Korea Standard Time" => "Asia/Seoul",
        "E. Australia Standard Time" => "Australia/Brisbane",
        "AUS Eastern Standard Time" => "Australia/Sydney",
        "New Zealand Standard Time" => "Pacific/Auckland",
        _ => "",
    }
}

/// 宿主的界面语言（BCP-47，如 `zh-CN`）与 IANA 时区；取不到的部分为空串。
fn query_host_locale() -> (String, String) {
    use windows_sys::Win32::System::Registry::HKEY_CURRENT_USER;
    use windows_sys::Win32::System::Registry::HKEY_LOCAL_MACHINE;
    let locale = read_registry_string(
        HKEY_CURRENT_USER,
        r"Control Panel\International",
        "LocaleName",
    )
    .unwrap_or_default();
    let zone = read_registry_string(
        HKEY_LOCAL_MACHINE,
        r"SYSTEM\CurrentControlSet\Control\TimeZoneInformation",
        "TimeZoneKeyName",
    )
    .map(|name| windows_zone_to_iana(&name).to_string())
    .unwrap_or_default();
    (locale, zone)
}

/// 处理控制通道单条 NDJSON 请求（窗口/IME/剪贴板/代理/Display 0 弹窗兜底/命令与应用清单）。
pub fn handle_control_request(line: &str, state: &Mutex<BridgeState>, env: &BridgeEnv) -> String {
    let op = extract_json_string(line, "op").unwrap_or_default();
    match op.as_str() {
        "PING" => {
            "{\"ok\":true,\"protocol\":\"openwsa-vsock-v1\",\"channels\":[\"control\",\"data\"]}\n"
                .to_string()
        }
        "FOCUS_GET" => {
            let guard = state.lock().unwrap_or_else(|e| e.into_inner());
            format!(
                "{{\"ok\":true,\"focused_scanout\":{}}}\n",
                guard.focused_scanout
            )
        }
        "IME_POLL" => {
            let commits = state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .drain_ime_commits();
            let items: Vec<String> = commits
                .into_iter()
                .map(|c| {
                    let mut extra = String::new();
                    if let Some(wid) = c.window_id {
                        extra.push_str(&format!(",\"window_id\":{wid}"));
                    }
                    if let Some(did) = c.display_id {
                        extra.push_str(&format!(",\"display_id\":{did}"));
                    }
                    format!(
                        "{{\"seq\":{},\"scanout_id\":{}{extra},\"text\":{}}}",
                        c.seq,
                        c.scanout_id,
                        json_escape(&c.text)
                    )
                })
                .collect();
            format!("{{\"ok\":true,\"events\":[{}]}}\n", items.join(","))
        }
        "DISPLAY0_ALERT" => {
            let package = extract_json_string(line, "package").unwrap_or_default();
            let title = extract_json_string(line, "title").unwrap_or_default();
            let (alert, focused, app_label) = {
                let mut guard = state.lock().unwrap_or_else(|e| e.into_inner());
                let focused = guard.focused_scanout;
                let app_label = guard
                    .apps
                    .get(&package)
                    .map(|a| a.label.clone())
                    .filter(|l| !l.is_empty())
                    .unwrap_or_else(|| package.clone());
                let alert = guard.record_display0_alert(package, title.clone());
                (alert, focused, app_label)
            };
            let needs_fallback = focused != 0;
            if needs_fallback {
                if let Some(notifier) = &env.notifier {
                    let body = if title.is_empty() {
                        format!("{app_label} 在主屏弹出系统对话框\n请运行 openwsa focus 查看")
                    } else {
                        format!("{app_label}：{title}\n请运行 openwsa focus 查看")
                    };
                    let _ = notifier.notify("OpenWSA · 系统弹窗 (Display 0)", &body);
                }
                env.log_line(
                    "commands.log",
                    &format!(
                        "display0_alert id={} label={app_label} title={title}",
                        alert.id
                    ),
                );
            }
            format!(
                "{{\"ok\":true,\"id\":{},\"focused_scanout\":{},\"needs_fallback\":{}}}\n",
                alert.id, focused, needs_fallback
            )
        }
        "DISPLAY0_PENDING" => {
            let guard = state.lock().unwrap_or_else(|e| e.into_inner());
            let items: Vec<String> = guard
                .pending_display0_alerts()
                .into_iter()
                .map(|a| {
                    format!(
                        "{{\"id\":{},\"package\":{},\"title\":{},\"timestamp_ms\":{}}}",
                        a.id,
                        json_escape(&a.package),
                        json_escape(&a.title),
                        a.timestamp_ms
                    )
                })
                .collect();
            format!("{{\"ok\":true,\"alerts\":[{}]}}\n", items.join(","))
        }
        "DISPLAY0_DISMISS" => {
            let id = extract_json_u64(line, "id").unwrap_or(0);
            let removed = state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .dismiss_display0_alert(id);
            format!("{{\"ok\":true,\"removed\":{removed}}}\n")
        }
        "CLIPBOARD_GET" => {
            if !env.clipboard_enabled {
                return "{\"ok\":false,\"error\":\"clipboard_disabled\"}\n".to_string();
            }
            if !state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .is_foreground()
            {
                return "{\"ok\":true,\"text\":\"\",\"inactive\":true}\n".to_string();
            }
            match read_clipboard_text() {
                Some(text) => format!("{{\"ok\":true,\"text\":{}}}\n", json_escape(&text)),
                None => "{\"ok\":true,\"text\":\"\"}\n".to_string(),
            }
        }
        "CLIPBOARD_SET" => {
            if !env.clipboard_enabled {
                return "{\"ok\":false,\"error\":\"clipboard_disabled\"}\n".to_string();
            }
            let text = extract_json_string(line, "text").unwrap_or_default();
            let ok = write_clipboard_text(&text);
            format!("{{\"ok\":{ok}}}\n")
        }
        "PROXY_INFO" => {
            // 客机到宿主只有 slirp 的 10.0.2.2 一跳；宿主代理没监听在可达地址时，
            // 把 http_proxy 写进客机会让全部联机探测改走这条死路，网络停在“未验证”。
            // 所以默认不下发，只有显式 `--host-proxy` 才同步。
            if !env.host_proxy {
                return "{\"ok\":true,\"enabled\":false,\"server\":\"\",\"transport\":\"ethernet\"}\n"
                    .to_string();
            }
            let (enabled, server) = query_host_proxy_settings();
            format!(
                "{{\"ok\":true,\"enabled\":{},\"server\":{},\"transport\":\"ethernet\"}}\n",
                enabled,
                json_escape(&server)
            )
        }
        "LOCALE_INFO" => {
            let (locale, timezone) = query_host_locale();
            format!(
                "{{\"ok\":true,\"locale\":{},\"timezone\":{}}}\n",
                json_escape(&locale),
                json_escape(&timezone)
            )
        }
        "CMD_POLL" => {
            let max = extract_json_u64(line, "max").unwrap_or(16) as usize;
            let commands = state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .poll_commands(max);
            let items: Vec<String> = commands
                .iter()
                .map(|(id, command)| {
                    env.log_line("commands.log", &format!("dispatch {id} {}", command.op()));
                    command.to_json(*id)
                })
                .collect();
            format!("{{\"ok\":true,\"commands\":[{}]}}\n", items.join(","))
        }
        "CMD_RESULT" => {
            let id = extract_json_u64(line, "id").unwrap_or(0);
            let ok = extract_json_bool(line, "ok").unwrap_or(false);
            let error = extract_json_string(line, "error").unwrap_or_default();
            let window_id = extract_json_u64(line, "window_id");
            let display_id = extract_json_u64(line, "display_id").map(|v| v as u32);
            let input_ok = extract_json_bool(line, "input_ok");
            state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .record_command_result(id, ok, error.clone());
            if let (Some(host), Some(window_id)) = (&env.windows, window_id) {
                host.on_command_result(window_id, ok, display_id, &error);
                if let Some(input_ok) = input_ok {
                    host.note_input(window_id, input_ok);
                }
            } else if let Some(host) = &env.windows
                && let Some(window_id) = host.take_launch_window(id)
            {
                host.on_launch_result(window_id, ok, &error);
            }
            env.log_line(
                "commands.log",
                &format!("result {id} ok={ok} error={error}"),
            );
            "{\"ok\":true}\n".to_string()
        }
        "EVENT_POLL" => {
            process_window_drops(env, state);
            let wait_ms = extract_json_u64(line, "wait_ms").unwrap_or(0).min(50);
            let has_windows = env.windows.as_ref().is_some_and(|host| host.has_windows());
            let has_display0 = env.display0_input;
            let deadline = Instant::now() + Duration::from_millis(wait_ms);
            let mut events = Vec::new();
            loop {
                if let Some(host) = &env.windows {
                    events = host.drain_events(64);
                }
                if has_display0 && events.len() < 64 {
                    let mut guard = state.lock().unwrap_or_else(|e| e.into_inner());
                    events.extend(guard.drain_display0_events(64 - events.len()));
                }
                if !has_windows && !has_display0 {
                    break;
                }
                if !events.is_empty() || Instant::now() >= deadline {
                    break;
                }
                thread::sleep(Duration::from_millis(5));
            }
            format!("{{\"ok\":true,\"events\":[{}]}}\n", events.join(","))
        }
        "APP_REPORT" => {
            let package = extract_json_string(line, "package").unwrap_or_default();
            if package.is_empty() {
                return "{\"ok\":false,\"error\":\"missing_package\"}\n".to_string();
            }
            let app = GuestApp {
                label: extract_json_string(line, "label").unwrap_or_else(|| package.clone()),
                activity: extract_json_string(line, "activity").unwrap_or_default(),
                icon_png_b64: extract_json_string(line, "icon_png_b64").unwrap_or_default(),
                updated_ms: now_ms(),
                package: package.clone(),
            };
            state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .apps
                .insert(package, app.clone());
            if let Some(path) = env.apps_path()
                && let Ok(mut handle) = OpenOptions::new().create(true).append(true).open(path)
            {
                let _ = writeln!(handle, "{}", app_to_json_line(&app));
            }
            "{\"ok\":true}\n".to_string()
        }
        "APPS_CLEAR" => {
            state.lock().unwrap_or_else(|e| e.into_inner()).apps.clear();
            if let Some(path) = env.apps_path() {
                let _ = std::fs::write(path, b"");
            }
            "{\"ok\":true}\n".to_string()
        }
        "NOTIFY_POST" => {
            let id = extract_json_string(line, "id").unwrap_or_default();
            let package = extract_json_string(line, "package").unwrap_or_default();
            let title = extract_json_string(line, "title").unwrap_or_default();
            let text = extract_json_string(line, "text").unwrap_or_default();
            let summary = if title.is_empty() {
                text.clone()
            } else {
                title.clone()
            };
            let app_label = {
                let mut guard = state.lock().unwrap_or_else(|e| e.into_inner());
                let label = guard
                    .apps
                    .get(&package)
                    .map(|a| a.label.clone())
                    .filter(|l| !l.is_empty())
                    .unwrap_or_else(|| package.clone());
                guard.notifications.insert(id.clone(), summary.clone());
                label
            };
            if let Some(notifier) = &env.notifier {
                let body = if text.is_empty() || title.is_empty() {
                    summary
                } else {
                    format!("{title}\n{text}")
                };
                let _ = notifier.notify(&app_label, &body);
            }
            env.log_line(
                "notifications.log",
                &format!(
                    "post id={} package={} title={} text={}",
                    id, package, title, text
                ),
            );
            "{\"ok\":true}\n".to_string()
        }
        "NOTIFY_REMOVE" => {
            let id = extract_json_string(line, "id").unwrap_or_default();
            state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .notifications
                .remove(&id);
            env.log_line("notifications.log", &format!("remove id={id}"));
            "{\"ok\":true}\n".to_string()
        }
        "STATUS_REPORT" => {
            let status = GuestStatus {
                boot_completed: extract_json_bool(line, "boot_completed").unwrap_or(false),
                ime_ready: extract_json_bool(line, "ime_ready").unwrap_or(false),
                accessibility: extract_json_bool(line, "accessibility").unwrap_or(false),
                notification: extract_json_bool(line, "notification").unwrap_or(false),
                display_count: extract_json_u64(line, "display_count").unwrap_or(0) as u32,
                native_bridge: extract_json_string(line, "native_bridge").unwrap_or_default(),
                image_version: extract_json_string(line, "image_version").unwrap_or_default(),
                agent_version: extract_json_u64(line, "agent_version").unwrap_or(0),
                build_type: extract_json_string(line, "build_type").unwrap_or_default(),
                decoders: extract_json_string_array(line, "decoders"),
                updated_ms: now_ms(),
            };
            if !status.image_version.is_empty() {
                *env.guest_image_version
                    .lock()
                    .unwrap_or_else(|e| e.into_inner()) = status.image_version.clone();
            }
            state.lock().unwrap_or_else(|e| e.into_inner()).status = status.clone();
            let decoders = status
                .decoders
                .iter()
                .map(|d| json_escape(d))
                .collect::<Vec<_>>()
                .join(",");
            let json = format!(
                "{{\"boot_completed\":{},\"ime_ready\":{},\"accessibility\":{},\"notification\":{},\"display_count\":{},\"native_bridge\":{},\"image_version\":{},\"agent_version\":{},\"build_type\":{},\"decoders\":[{}],\"updated_ms\":{}}}",
                status.boot_completed,
                status.ime_ready,
                status.accessibility,
                status.notification,
                status.display_count,
                json_escape(&status.native_bridge),
                json_escape(&status.image_version),
                status.agent_version,
                json_escape(&status.build_type),
                decoders,
                status.updated_ms
            );
            if let Some(dir) = &env.run_dir {
                let _ = std::fs::create_dir_all(dir);
                let _ = std::fs::write(dir.join("guest-status.json"), &json);
            }
            env.log_line("agent.log", &format!("status {json}"));
            "{\"ok\":true}\n".to_string()
        }
        "EVENT_LOG" => {
            let level = extract_json_string(line, "level").unwrap_or_else(|| "info".to_string());
            let message = extract_json_string(line, "message").unwrap_or_default();
            env.log_line("agent.log", &format!("{level} {message}"));
            "{\"ok\":true}\n".to_string()
        }
        _ => format!(
            "{{\"ok\":false,\"error\":{}}}\n",
            json_escape(&format!("unknown_op:{op}"))
        ),
    }
}

fn write_fs_error(pipe: &mut File, err: &io::Error) -> io::Result<()> {
    let resp = format!(
        "{{\"ok\":false,\"error\":{}}}\n",
        json_escape(&err.to_string())
    );
    pipe.write_all(resp.as_bytes())
}

fn meta_mtime_secs(meta: &std::fs::Metadata) -> u64 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// 处理数据流通道单条请求（共享目录安全浏览/分块读写，独立于控制通道避免队头阻塞）。
fn handle_data_connection(
    pipe: &mut File,
    roots: &[SharedRoot],
    env: &BridgeEnv,
) -> io::Result<()> {
    env.log_line("data.log", "connection open");
    let mut reader = BufReader::new(pipe.try_clone()?);
    // CAMERA_PULL 是 30 fps 级热路径：只记首条与每 300 条，避免 data.log 淹没。
    let mut camera_pulls: u64 = 0;
    let mut camera_frames: u64 = 0;
    loop {
        let mut header_line = String::new();
        let n = reader.read_line(&mut header_line)?;
        if n == 0 {
            env.log_line("data.log", "connection closed by guest");
            return Ok(());
        }
        let op = extract_json_string(&header_line, "op").unwrap_or_default();
        // FRAME_POLL 在多窗口下是 30 fps 的热路径，CAMERA_PULL 在摄像头流下是
        // ~10 fps 的热路径：都不逐条记录，否则 data.log 会被淹没；其余请求很少，
        // 记下来才能在"装 APK 卡住"这类问题里区分是客机没发、还是宿主没回。
        if op != "FRAME_POLL" && op != "CAMERA_PULL" {
            env.log_line("data.log", &format!("op {op} {}", header_line.trim()));
        }
        let path_arg = extract_json_string(&header_line, "path").unwrap_or_default();
        match op.as_str() {
            "FS_ROOTS" => {
                let items: Vec<String> = roots.iter().map(|r| json_escape(&r.alias)).collect();
                let resp = format!("{{\"ok\":true,\"roots\":[{}]}}\n", items.join(","));
                pipe.write_all(resp.as_bytes())?;
            }
            "FS_LIST" => match resolve_shared_path(roots, &path_arg) {
                Ok(dir) => match std::fs::read_dir(&dir) {
                    Ok(rd) => {
                        let mut entries = Vec::new();
                        for ent in rd.flatten() {
                            if let Ok(meta) = ent.metadata() {
                                let name = ent.file_name().to_string_lossy().into_owned();
                                let mtime_s = meta_mtime_secs(&meta);
                                entries.push(format!(
                                    "{{\"name\":{},\"is_dir\":{},\"size\":{},\"mtime_s\":{mtime_s}}}",
                                    json_escape(&name),
                                    meta.is_dir(),
                                    meta.len()
                                ));
                            }
                        }
                        let resp = format!("{{\"ok\":true,\"entries\":[{}]}}\n", entries.join(","));
                        pipe.write_all(resp.as_bytes())?;
                    }
                    Err(e) => {
                        let resp = format!(
                            "{{\"ok\":false,\"error\":{}}}\n",
                            json_escape(&e.to_string())
                        );
                        pipe.write_all(resp.as_bytes())?;
                    }
                },
                Err(e) => {
                    let resp = format!(
                        "{{\"ok\":false,\"error\":{}}}\n",
                        json_escape(&e.to_string())
                    );
                    pipe.write_all(resp.as_bytes())?;
                }
            },
            "FS_STAT" => match resolve_shared_path(roots, &path_arg) {
                Ok(target) => match std::fs::metadata(&target) {
                    Ok(meta) => {
                        let mtime_s = meta_mtime_secs(&meta);
                        let resp = format!(
                            "{{\"ok\":true,\"is_dir\":{},\"size\":{},\"mtime_s\":{mtime_s}}}\n",
                            meta.is_dir(),
                            meta.len()
                        );
                        pipe.write_all(resp.as_bytes())?;
                    }
                    Err(e) => {
                        let resp = format!(
                            "{{\"ok\":false,\"error\":{}}}\n",
                            json_escape(&e.to_string())
                        );
                        pipe.write_all(resp.as_bytes())?;
                    }
                },
                Err(e) => {
                    let resp = format!(
                        "{{\"ok\":false,\"error\":{}}}\n",
                        json_escape(&e.to_string())
                    );
                    pipe.write_all(resp.as_bytes())?;
                }
            },
            "FS_READ" => {
                let offset = extract_json_u64(&header_line, "offset").unwrap_or(0);
                let len = (extract_json_u64(&header_line, "len").unwrap_or(65536) as usize)
                    .min(MAX_CHUNK_BYTES);
                match resolve_shared_path(roots, &path_arg) {
                    Ok(target) => match File::open(&target) {
                        Ok(mut f) => {
                            use std::io::Seek;
                            let _ = f.seek(io::SeekFrom::Start(offset));
                            let mut buf = vec![0u8; len];
                            let read = f.read(&mut buf)?;
                            let resp = format!("{{\"ok\":true,\"bytes\":{read}}}\n");
                            pipe.write_all(resp.as_bytes())?;
                            if read > 0 {
                                pipe.write_all(&buf[..read])?;
                            }
                        }
                        Err(e) => {
                            let resp = format!(
                                "{{\"ok\":false,\"error\":{}}}\n",
                                json_escape(&e.to_string())
                            );
                            pipe.write_all(resp.as_bytes())?;
                        }
                    },
                    Err(e) => {
                        let resp = format!(
                            "{{\"ok\":false,\"error\":{}}}\n",
                            json_escape(&e.to_string())
                        );
                        pipe.write_all(resp.as_bytes())?;
                    }
                }
            }
            "FS_WRITE" => {
                let bytes_len = (extract_json_u64(&header_line, "bytes").unwrap_or(0) as usize)
                    .min(MAX_CHUNK_BYTES);
                let offset = extract_json_u64(&header_line, "offset").unwrap_or(0);
                // POSIX FUSE (`openwsa_sharefs`) 传 `truncate:false` 保持 pwrite 语义；
                // 旧客机（OpenWsaDocuments）不带该字段时沿用 offset==0 && bytes>0 截断旧文件。
                let truncate = extract_json_bool(&header_line, "truncate");
                let mut payload = vec![0u8; bytes_len];
                if bytes_len > 0 {
                    reader.read_exact(&mut payload)?;
                }
                match resolve_shared_path(roots, &path_arg) {
                    Ok(target) => match OpenOptions::new()
                        .create(true)
                        .write(true)
                        .truncate(false)
                        .open(&target)
                    {
                        Ok(mut f) => {
                            use std::io::Seek;
                            if truncate == Some(true)
                                || (truncate.is_none() && offset == 0 && bytes_len > 0)
                            {
                                let _ = f.set_len(0);
                            }
                            let _ = f.seek(io::SeekFrom::Start(offset));
                            f.write_all(&payload)?;
                            f.flush()?;
                            let resp = format!("{{\"ok\":true,\"written\":{bytes_len}}}\n");
                            pipe.write_all(resp.as_bytes())?;
                        }
                        Err(e) => {
                            let resp = format!(
                                "{{\"ok\":false,\"error\":{}}}\n",
                                json_escape(&e.to_string())
                            );
                            pipe.write_all(resp.as_bytes())?;
                        }
                    },
                    Err(e) => {
                        let resp = format!(
                            "{{\"ok\":false,\"error\":{}}}\n",
                            json_escape(&e.to_string())
                        );
                        pipe.write_all(resp.as_bytes())?;
                    }
                }
            }
            "FS_TRUNCATE" => {
                let size = extract_json_u64(&header_line, "size").unwrap_or(0);
                match resolve_shared_path(roots, &path_arg) {
                    Ok(target) => match OpenOptions::new()
                        .write(true)
                        .open(&target)
                        .and_then(|f| f.set_len(size))
                    {
                        Ok(()) => pipe.write_all(b"{\"ok\":true}\n")?,
                        Err(e) => write_fs_error(pipe, &e)?,
                    },
                    Err(e) => write_fs_error(pipe, &e)?,
                }
            }
            "FS_MKDIR" => match resolve_shared_path(roots, &path_arg) {
                Ok(target) => match std::fs::create_dir(&target) {
                    Ok(()) => pipe.write_all(b"{\"ok\":true}\n")?,
                    Err(e) => write_fs_error(pipe, &e)?,
                },
                Err(e) => write_fs_error(pipe, &e)?,
            },
            "FS_UNLINK" => match resolve_shared_path(roots, &path_arg) {
                Ok(target) => {
                    let res = std::fs::metadata(&target).and_then(|meta| {
                        if meta.is_dir() {
                            std::fs::remove_dir(&target)
                        } else {
                            std::fs::remove_file(&target)
                        }
                    });
                    match res {
                        Ok(()) => pipe.write_all(b"{\"ok\":true}\n")?,
                        Err(e) => write_fs_error(pipe, &e)?,
                    }
                }
                Err(e) => write_fs_error(pipe, &e)?,
            },
            "FS_RENAME" => {
                let new_path = extract_json_string(&header_line, "new_path").unwrap_or_default();
                match (
                    resolve_shared_path(roots, &path_arg),
                    resolve_shared_path(roots, &new_path),
                ) {
                    (Ok(src), Ok(dst)) => match std::fs::rename(&src, &dst) {
                        Ok(()) => pipe.write_all(b"{\"ok\":true}\n")?,
                        Err(e) => write_fs_error(pipe, &e)?,
                    },
                    (Err(e), _) | (_, Err(e)) => write_fs_error(pipe, &e)?,
                }
            }
            "APK_INFO" => match staged_apk_info(env) {
                Some((name, size)) => {
                    let resp = format!(
                        "{{\"ok\":true,\"name\":{},\"size\":{size}}}\n",
                        json_escape(&name)
                    );
                    pipe.write_all(resp.as_bytes())?;
                }
                None => {
                    pipe.write_all(b"{\"ok\":false,\"error\":\"no_apk\"}\n")?;
                }
            },
            "APK_READ" => {
                let offset = extract_json_u64(&header_line, "offset").unwrap_or(0);
                let len = (extract_json_u64(&header_line, "len").unwrap_or(65536) as usize)
                    .min(MAX_CHUNK_BYTES);
                write_apk_chunk(pipe, env, offset, len)?;
            }
            "DROP_READ" => {
                let drop_id = extract_json_u64(&header_line, "drop_id")
                    .or_else(|| extract_json_u64(&header_line, "id"))
                    .unwrap_or(0);
                let offset = extract_json_u64(&header_line, "offset").unwrap_or(0);
                let len = (extract_json_u64(&header_line, "len").unwrap_or(65536) as usize)
                    .min(MAX_CHUNK_BYTES);
                write_drop_chunk(pipe, env, drop_id, offset, len)?;
            }
            "FRAME_POLL" => {
                let bytes = extract_json_u64(&header_line, "bytes").unwrap_or(0) as usize;
                if bytes > MAX_FRAME_BYTES {
                    // 超限帧也要把载荷读掉：留在流里会被当成下一帧的帧头解析，整条数据
                    // 通道（相机拉流、文件传输、窗口帧共用）就此报废。应答与背压同形。
                    let mut sink = io::sink();
                    io::copy(&mut (&mut reader).take(bytes as u64), &mut sink)?;
                    pipe.write_all(b"{\"ok\":true,\"accepted\":false}\n")?;
                } else {
                    let mut payload = vec![0u8; bytes];
                    if bytes > 0 {
                        reader.read_exact(&mut payload)?;
                    }
                    let accepted = match (&env.windows, parse_frame_header(&header_line)) {
                        (Some(host), Some(header)) => host.accept_frame(&header, &payload),
                        _ => false,
                    };
                    let response = format!("{{\"ok\":true,\"accepted\":{accepted}}}\n");
                    pipe.write_all(response.as_bytes())?;
                }
            }
            "CAMERA_PULL" => {
                // 客机连续视频流（source=host）：客机带上次拿到的 seq 来拉"更新的帧"，
                // 宿主回 `{"ok":true,"bytes":N,"seq":S}` + N 字节 YUYV 载荷；没有新帧
                // 回 bytes:0（客机等 5 ms 再拉，不重发旧帧）。未启动时回错误码
                // `camera_not_started`，客机按协议计数并在 50 次失败后停流。
                let seq = extract_json_u64(&header_line, "seq").unwrap_or(0);
                let wait_ms = extract_json_u64(&header_line, "wait_ms")
                    .unwrap_or(0)
                    .min(1_000);
                camera_pulls += 1;
                if camera_pulls == 1 || camera_pulls.is_multiple_of(300) {
                    env.log_line(
                        "data.log",
                        &format!("camera pulls={camera_pulls} seq={seq} wait_ms={wait_ms}"),
                    );
                }
                let session = env.camera_stream.lock().unwrap_or_else(|e| e.into_inner());
                let pulled = match session.as_ref() {
                    Some(stream) => stream.pull(seq, wait_ms),
                    None => Err("camera_not_started".to_string()),
                };
                drop(session);
                match pulled {
                    Ok(Some((frame_seq, payload))) => {
                        camera_frames += 1;
                        if camera_frames == 1 || camera_frames.is_multiple_of(150) {
                            env.log_line(
                                "data.log",
                                &format!(
                                    "camera frames={camera_frames} seq={frame_seq} bytes={}",
                                    payload.len()
                                ),
                            );
                        }
                        let resp = format!(
                            "{{\"ok\":true,\"bytes\":{},\"seq\":{frame_seq}}}\n",
                            payload.len()
                        );
                        pipe.write_all(resp.as_bytes())?;
                        pipe.write_all(&payload)?;
                    }
                    Ok(None) => pipe.write_all(b"{\"ok\":true,\"bytes\":0}\n")?,
                    Err(err) => {
                        let resp = format!("{{\"ok\":false,\"error\":{}}}\n", json_escape(&err));
                        pipe.write_all(resp.as_bytes())?;
                    }
                }
            }
            _ => {
                let resp = format!(
                    "{{\"ok\":false,\"error\":{}}}\n",
                    json_escape(&format!("unknown_data_op:{op}"))
                );
                pipe.write_all(resp.as_bytes())?;
            }
        }
        pipe.flush()?;
    }
}

/// 读取宿主暂存 APK 的分块：返回 (文件名, 文件大小)。
fn staged_apk_info(env: &BridgeEnv) -> Option<(String, u64)> {
    let path = env
        .staged_apk
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()?;
    let metadata = std::fs::metadata(&path).ok()?;
    if !metadata.is_file() {
        return None;
    }
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("package.apk")
        .to_string();
    Some((name, metadata.len()))
}

fn write_drop_chunk(
    pipe: &mut File,
    env: &BridgeEnv,
    drop_id: u64,
    offset: u64,
    len: usize,
) -> io::Result<()> {
    let Some(drop) = env.lookup_drop(drop_id) else {
        pipe.write_all(b"{\"ok\":false,\"error\":\"no_drop\"}\n")?;
        return Ok(());
    };
    write_file_chunk(pipe, &drop.path, offset, len)
}

fn write_apk_chunk(pipe: &mut File, env: &BridgeEnv, offset: u64, len: usize) -> io::Result<()> {
    let Some(path) = env
        .staged_apk
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
    else {
        pipe.write_all(b"{\"ok\":false,\"error\":\"no_apk\"}\n")?;
        return Ok(());
    };
    write_file_chunk(pipe, &path, offset, len)
}

fn write_file_chunk(pipe: &mut File, path: &Path, offset: u64, len: usize) -> io::Result<()> {
    let mut file = match File::open(path) {
        Ok(file) => file,
        Err(error) => {
            let resp = format!(
                "{{\"ok\":false,\"error\":{}}}\n",
                json_escape(&error.to_string())
            );
            pipe.write_all(resp.as_bytes())?;
            return Ok(());
        }
    };
    use std::io::Seek;
    let _ = file.seek(io::SeekFrom::Start(offset));
    let mut buf = vec![0u8; len];
    let read = file.read(&mut buf)?;
    let resp = format!("{{\"ok\":true,\"bytes\":{read}}}\n");
    pipe.write_all(resp.as_bytes())?;
    if read > 0 {
        pipe.write_all(&buf[..read])?;
    }
    Ok(())
}

/// 处理 crosvm 鼠标桥的行：右键/中键按键与滚轮，转成 `Display 0` 的 `EVENT_POLL` 事件。
fn handle_mouse_bridge_line(line: &str, state: &Mutex<BridgeState>, env: &BridgeEnv) {
    match extract_json_string(line, "type")
        .unwrap_or_default()
        .as_str()
    {
        "mouse_button" => {
            let button = extract_json_u64(line, "button").unwrap_or(0) as u32;
            if button == 0 {
                return;
            }
            let down = extract_json_bool(line, "down").unwrap_or(false);
            let x = extract_json_u64(line, "x").unwrap_or(0) as i32;
            let y = extract_json_u64(line, "y").unwrap_or(0) as i32;
            env.log_line(
                "mouse.log",
                &format!("button={button} down={down} x={x} y={y}"),
            );
            state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push_display0_button(button, down, x, y);
        }
        "mouse_wheel" => {
            let delta = extract_json_f64(line, "delta").unwrap_or(0.0) as i32;
            if delta == 0 {
                return;
            }
            let axis = extract_json_string(line, "axis").unwrap_or_else(|| "y".to_string());
            let x = extract_json_u64(line, "x").unwrap_or(0) as i32;
            let y = extract_json_u64(line, "y").unwrap_or(0) as i32;
            env.log_line(
                "mouse.log",
                &format!("wheel axis={axis} delta={delta} x={x} y={y}"),
            );
            state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push_display0_wheel_axis(x, y, delta, &axis);
        }
        _ => {}
    }
}

/// 把一个拖入的文件接到现有的传输链路：`.apk` 走安装，其余文件暂存后由客机写入
/// `Download`。`source` 只用于日志（`scanout=0` 或 `window=1`）。
fn stage_dropped_path(env: &BridgeEnv, state: &Mutex<BridgeState>, raw: &str, source: &str) {
    let Ok(canonical) = std::fs::canonicalize(raw) else {
        return;
    };
    let Ok(meta) = std::fs::metadata(&canonical) else {
        return;
    };
    if !meta.is_file() {
        return;
    }
    let name = canonical
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("file.bin")
        .to_string();
    let size = meta.len();
    let is_apk = canonical
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("apk"));
    if is_apk {
        {
            let mut staged = env.staged_apk.lock().unwrap_or_else(|e| e.into_inner());
            *staged = Some(canonical);
        }
        let id = state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .enqueue(HostCommand::ApkInstall {
                name: name.clone(),
                size,
            });
        env.log_line(
            "commands.log",
            &format!("drop_apk {id} {source} {name} {size} bytes"),
        );
    } else {
        let drop_id = env.stage_drop(canonical, name.clone(), size);
        let id =
            state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .enqueue(HostCommand::FileReceive {
                    drop_id,
                    name: name.clone(),
                    size,
                });
        env.log_line(
            "commands.log",
            &format!("drop_file {id} drop_id={drop_id} {source} {name} {size} bytes"),
        );
    }
}

/// 应用窗口 `WM_DROPFILES` 收集到的文件，在客机轮询事件时并入同一条拖放链路。
fn process_window_drops(env: &BridgeEnv, state: &Mutex<BridgeState>) {
    let Some(host) = &env.windows else {
        return;
    };
    for (window_id, paths) in host.drain_drops() {
        for path in paths {
            stage_dropped_path(
                env,
                state,
                &path.to_string_lossy(),
                &format!("window={window_id}"),
            );
        }
    }
}

/// 处理来自 crosvm `gpu_display_win` 窗口线程的事件行（焦点、激活、IME 上屏、文件拖放、DPI）。
pub fn handle_display_bridge_line(line: &str, state: &Mutex<BridgeState>, env: &BridgeEnv) {
    let kind = extract_json_string(line, "type").unwrap_or_default();
    let scanout = extract_json_u64(line, "scanout_id").unwrap_or(0) as u32;
    match kind.as_str() {
        "focus" => {
            state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .record_focus(scanout);
        }
        "window_activate" => {
            let active = extract_json_bool(line, "active").unwrap_or(false);
            state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .record_window_activate(scanout, active);
        }
        "ime_commit" => {
            if let Some(text) = extract_json_string(line, "text") {
                state
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .push_ime_commit(scanout, text);
            }
        }
        "file_drop" => {
            let paths = extract_json_string_array(line, "paths");
            for raw in paths {
                stage_dropped_path(env, state, &raw, &format!("scanout={scanout}"));
            }
        }
        "dpi_changed" => {
            let dpi = extract_json_u64(line, "dpi").unwrap_or(0);
            env.log_line(
                "commands.log",
                &format!("dpi_changed scanout={scanout} dpi={dpi}"),
            );
        }
        _ => {}
    }
}

pub struct HostBridge {
    ime_pipe: String,
    mouse_pipe: Option<String>,
    control_pipe: String,
    data_pipe: String,
    video_pipe: String,
    command_pipe: String,
    stop: Arc<AtomicBool>,
    threads: Vec<JoinHandle<()>>,
    windows: Option<Arc<WindowHost>>,
}

impl HostBridge {
    /// 启动 IME 管道接收器、双通道 vsock 宿主服务端与宿主命令管道。
    pub fn spawn(
        ime_pipe: String,
        mouse_pipe: Option<String>,
        command_pipe: String,
        host_guid: &str,
        shared_roots: Vec<SharedRoot>,
        env: BridgeEnv,
        stop: Arc<AtomicBool>,
    ) -> Self {
        let control_pipe = format!(r"\\.\pipe\{host_guid}\vsock-{VSOCK_CONTROL_PORT}");
        let data_pipe = format!(r"\\.\pipe\{host_guid}\vsock-{VSOCK_DATA_PORT}");
        let video_pipe = format!(
            r"\\.\pipe\{host_guid}\vsock-{}",
            super::video::VSOCK_VIDEO_PORT
        );
        let state = Arc::new(Mutex::new(BridgeState::default()));
        if env.display0_input {
            // 唤醒客机的事件长轮询：代理收到后把 wait_ms 提到 20 ms，之后鼠标事件才能低延迟下发。
            state
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push_display0_event("{\"window_id\":0,\"kind\":\"input_ready\"}".to_string());
        }
        if let Some(windows) = &env.windows {
            windows.attach_state(Arc::clone(&state));
        }
        let env = Arc::new(env);
        let mut threads = Vec::new();

        // 1. 显示桥接管道监听（Low IL 沙箱或非沙箱 gpu_display_win 上报焦点、激活、IME 上屏与文件拖放）
        {
            let pipe_name = ime_pipe.clone();
            let stop_flag = Arc::clone(&stop);
            let st = Arc::clone(&state);
            let env_ime = Arc::clone(&env);
            if let Ok(h) = thread::Builder::new()
                .name("openwsa-ime-srv".into())
                .spawn(move || {
                    use std::os::windows::io::AsRawHandle;
                    while !stop_flag.load(Ordering::Relaxed) {
                        let Ok(pipe) = create_pipe_server(&pipe_name, true) else {
                            thread::sleep(Duration::from_millis(50));
                            continue;
                        };
                        if accept_pipe_client(pipe.as_raw_handle()).is_err()
                            || stop_flag.load(Ordering::Relaxed)
                        {
                            // SAFETY: 清理等待状态句柄。
                            unsafe {
                                DisconnectNamedPipe(pipe.as_raw_handle() as isize);
                            }
                            continue;
                        }
                        let mut reader = BufReader::new(pipe);
                        let mut line = String::new();
                        while !stop_flag.load(Ordering::Relaxed) {
                            line.clear();
                            match reader.read_line(&mut line) {
                                Ok(0) | Err(_) => break,
                                Ok(_) => handle_display_bridge_line(&line, &st, &env_ime),
                            }
                        }
                    }
                })
            {
                threads.push(h);
            }
        }

        // 1b. 单窗口鼠标桥：crosvm 窗口把右键/中键/滚轮写成 JSON 行，这里转给客机代理。
        if let Some(pipe_name) = mouse_pipe.as_ref() {
            let pipe_name = pipe_name.clone();
            let stop_flag = Arc::clone(&stop);
            let st = Arc::clone(&state);
            let env_mouse = Arc::clone(&env);
            if let Ok(h) = thread::Builder::new()
                .name("openwsa-mouse-srv".into())
                .spawn(move || {
                    use std::os::windows::io::AsRawHandle;
                    while !stop_flag.load(Ordering::Relaxed) {
                        let Ok(pipe) = create_pipe_server(&pipe_name, true) else {
                            thread::sleep(Duration::from_millis(50));
                            continue;
                        };
                        if accept_pipe_client(pipe.as_raw_handle()).is_err()
                            || stop_flag.load(Ordering::Relaxed)
                        {
                            // SAFETY: 清理等待状态句柄。
                            unsafe {
                                DisconnectNamedPipe(pipe.as_raw_handle() as isize);
                            }
                            continue;
                        }
                        let mut reader = BufReader::new(pipe);
                        let mut line = String::new();
                        while !stop_flag.load(Ordering::Relaxed) {
                            line.clear();
                            match reader.read_line(&mut line) {
                                Ok(0) | Err(_) => break,
                                Ok(_) => handle_mouse_bridge_line(&line, &st, &env_mouse),
                            }
                        }
                    }
                })
            {
                threads.push(h);
            }
        }

        // 2. Vsock 控制通道服务端（无大块阻塞）
        {
            let pipe_name = control_pipe.clone();
            let stop_flag = Arc::clone(&stop);
            let st = Arc::clone(&state);
            let env = Arc::clone(&env);
            if let Ok(h) = thread::Builder::new()
                .name("openwsa-vsock-ctl".into())
                .spawn(move || {
                    use std::os::windows::io::AsRawHandle;
                    while !stop_flag.load(Ordering::Relaxed) {
                        let Ok(mut pipe) = create_pipe_server(&pipe_name, true) else {
                            thread::sleep(Duration::from_millis(50));
                            continue;
                        };
                        if accept_pipe_client(pipe.as_raw_handle()).is_err()
                            || stop_flag.load(Ordering::Relaxed)
                        {
                            // SAFETY: 断开失败或退出中的实例。
                            unsafe {
                                DisconnectNamedPipe(pipe.as_raw_handle() as isize);
                            }
                            continue;
                        }
                        let st_conn = Arc::clone(&st);
                        let env_conn = Arc::clone(&env);
                        let stop_conn = Arc::clone(&stop_flag);
                        thread::spawn(move || {
                            let Ok(clone_rd) = pipe.try_clone() else {
                                return;
                            };
                            let mut reader = BufReader::new(clone_rd);
                            let mut line = String::new();
                            while !stop_conn.load(Ordering::Relaxed) {
                                line.clear();
                                match reader.read_line(&mut line) {
                                    Ok(0) | Err(_) => break,
                                    Ok(_) => {
                                        let resp =
                                            handle_control_request(&line, &st_conn, &env_conn);
                                        if pipe.write_all(resp.as_bytes()).is_err()
                                            || pipe.flush().is_err()
                                        {
                                            break;
                                        }
                                    }
                                }
                            }
                        });
                    }
                })
            {
                threads.push(h);
            }
        }

        // 3. Vsock 数据流通道服务端（共享文件分块读写）
        {
            let pipe_name = data_pipe.clone();
            let stop_flag = Arc::clone(&stop);
            let roots = Arc::new(shared_roots);
            let env = Arc::clone(&env);
            if let Ok(h) = thread::Builder::new()
                .name("openwsa-vsock-data".into())
                .spawn(move || {
                    use std::os::windows::io::AsRawHandle;
                    while !stop_flag.load(Ordering::Relaxed) {
                        let Ok(mut pipe) = create_pipe_server(&pipe_name, true) else {
                            thread::sleep(Duration::from_millis(50));
                            continue;
                        };
                        if accept_pipe_client(pipe.as_raw_handle()).is_err()
                            || stop_flag.load(Ordering::Relaxed)
                        {
                            // SAFETY: 断开失败或退出中的实例。
                            unsafe {
                                DisconnectNamedPipe(pipe.as_raw_handle() as isize);
                            }
                            continue;
                        }
                        let roots_conn = Arc::clone(&roots);
                        let env_conn = Arc::clone(&env);
                        thread::spawn(move || {
                            let _ = handle_data_connection(&mut pipe, &roots_conn, &env_conn);
                        });
                    }
                })
            {
                threads.push(h);
            }
        }

        // 4. Vsock 视频通道服务端（客机 Codec2 组件 ↔ 宿主 Media Foundation 解码器）
        {
            let pipe_name = video_pipe.clone();
            let stop_flag = Arc::clone(&stop);
            let env = Arc::clone(&env);
            if let Ok(h) = thread::Builder::new()
                .name("openwsa-vsock-video".into())
                .spawn(move || {
                    use std::os::windows::io::AsRawHandle;
                    while !stop_flag.load(Ordering::Relaxed) {
                        let Ok(mut pipe) = create_pipe_server(&pipe_name, true) else {
                            thread::sleep(Duration::from_millis(50));
                            continue;
                        };
                        if accept_pipe_client(pipe.as_raw_handle()).is_err()
                            || stop_flag.load(Ordering::Relaxed)
                        {
                            // SAFETY: 断开失败或退出中的实例。
                            unsafe {
                                DisconnectNamedPipe(pipe.as_raw_handle() as isize);
                            }
                            continue;
                        }
                        let env_conn = Arc::clone(&env);
                        thread::spawn(move || {
                            let _ = super::video::handle_video_connection(&mut pipe, &env_conn);
                        });
                    }
                })
            {
                threads.push(h);
            }
        }

        // 5. 宿主命令管道（`openwsa launch` / `openwsa install` 等短命令入口）
        threads.push(super::commands::spawn_command_server(
            command_pipe.clone(),
            Arc::clone(&state),
            Arc::clone(&env),
            Arc::clone(&stop),
        ));

        Self {
            ime_pipe,
            mouse_pipe,
            control_pipe,
            data_pipe,
            video_pipe,
            command_pipe,
            stop,
            threads,
            windows: env.windows.clone(),
        }
    }

    pub fn shutdown(self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(windows) = &self.windows {
            windows.close_all();
        }
        wake_pipe_accept(&self.ime_pipe);
        if let Some(pipe) = &self.mouse_pipe {
            wake_pipe_accept(pipe);
        }
        wake_pipe_accept(&self.control_pipe);
        wake_pipe_accept(&self.data_pipe);
        wake_pipe_accept(&self.video_pipe);
        wake_pipe_accept(&self.command_pipe);
        for handle in self.threads {
            let _ = handle.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "openwsa-bridge-{name}-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn windows_zone_names_map_to_iana_and_unknown_is_empty() {
        assert_eq!(windows_zone_to_iana("China Standard Time"), "Asia/Shanghai");
        assert_eq!(windows_zone_to_iana("UTC"), "Etc/UTC");
        assert_eq!(
            windows_zone_to_iana("Pacific Standard Time"),
            "America/Los_Angeles"
        );
        assert_eq!(windows_zone_to_iana("No Such Zone"), "");
        assert_eq!(windows_zone_to_iana(""), "");
    }

    #[test]
    fn locale_info_reply_is_well_formed() {
        let state = Mutex::new(BridgeState::default());
        let env = BridgeEnv::for_tests(false);
        let reply = handle_control_request("{\"op\":\"LOCALE_INFO\"}\n", &state, &env);
        assert!(reply.starts_with("{\"ok\":true,\"locale\":"), "{reply}");
        assert!(reply.contains("\"timezone\":"), "{reply}");
        assert!(reply.ends_with("}\n"), "{reply}");
    }

    #[test]
    fn proxy_info_is_disabled_unless_the_host_asks_for_it() {
        // 客机只能经 slirp 的 10.0.2.2 到宿主；默认下发宿主代理会让联机探测
        // 改走死路（第五批第 18 项），所以只有 --host-proxy 才允许同步。
        let state = Mutex::new(BridgeState::default());
        let env = BridgeEnv::for_tests(false);
        let reply = handle_control_request("{\"op\":\"PROXY_INFO\"}\n", &state, &env);
        assert!(reply.contains("\"enabled\":false"), "{reply}");
        assert!(reply.contains("\"server\":\"\""), "{reply}");
        assert!(reply.contains("\"transport\":\"ethernet\""), "{reply}");
    }

    #[test]
    fn shared_path_rejects_default_empty_and_traversal() {
        let err = resolve_shared_path(&[], "docs/readme.txt").unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);

        let dir = temp_dir("sec");
        let root = SharedRoot::parse(&format!("docs={}", dir.display())).unwrap();
        std::fs::write(dir.join("hello.txt"), b"ok").unwrap();

        let ok_path = resolve_shared_path(std::slice::from_ref(&root), "docs/hello.txt").unwrap();
        assert_eq!(std::fs::read(ok_path).unwrap(), b"ok");

        for bad in [
            "docs/../secret.txt",
            "docs\\..\\secret.txt",
            "other/hello.txt",
            "docs/sub/../../escape.txt",
        ] {
            let e = resolve_shared_path(std::slice::from_ref(&root), bad).unwrap_err();
            assert_eq!(e.kind(), io::ErrorKind::PermissionDenied, "path={bad}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn frame_header_parser_reads_geometry_and_rect() {
        let header = parse_frame_header(
            "{\"op\":\"FRAME_POLL\",\"window_id\":7,\"seq\":9,\"width\":480,\"height\":800,\"stride\":1920,\"rect\":[1,2,3,4],\"bytes\":12}\n",
        )
        .expect("header");
        assert_eq!(header.window_id, 7);
        assert_eq!(header.seq, 9);
        assert_eq!(
            (header.width, header.height, header.stride),
            (480, 800, 1920)
        );
        assert_eq!(header.rect, [1, 2, 3, 4]);
        assert!(parse_frame_header("{\"op\":\"FRAME_POLL\"}\n").is_none());
        assert!(
            parse_frame_header(
                "{\"window_id\":1,\"seq\":1,\"width\":0,\"height\":1,\"stride\":4,\"rect\":[0,0,1,1]}\n"
            )
            .is_none()
        );
    }

    #[test]
    fn event_poll_returns_queued_window_input() {
        let host = WindowHost::new(480, 800, 240, None, true);
        let window_id = host.create("com.example", "").unwrap();
        host.push_pointer(window_id, "down", 12, 34, 0, 1);
        let env = BridgeEnv::new(None, false, false, Some(host), None);
        let state = Mutex::new(BridgeState::default());
        let reply = handle_control_request("{\"op\":\"EVENT_POLL\",\"wait_ms\":0}\n", &state, &env);
        assert!(reply.contains("\"kind\":\"pointer\""), "{reply}");
        assert!(reply.contains("\"window_id\":1"), "{reply}");
    }

    #[test]
    fn display0_mouse_events_are_delivered_by_event_poll() {
        let state = Mutex::new(BridgeState::default());
        let env = BridgeEnv::for_tests(false).with_display0_input(true);
        state
            .lock()
            .unwrap()
            .push_display0_event("{\"window_id\":0,\"kind\":\"input_ready\"}".to_string());
        handle_mouse_bridge_line(
            "{\"type\":\"mouse_button\",\"button\":2,\"down\":true,\"x\":10,\"y\":20}\n",
            &state,
            &env,
        );
        handle_mouse_bridge_line(
            "{\"type\":\"mouse_wheel\",\"delta\":120,\"x\":10,\"y\":20}\n",
            &state,
            &env,
        );
        let reply = handle_control_request("{\"op\":\"EVENT_POLL\",\"wait_ms\":0}\n", &state, &env);
        assert!(reply.contains("\"kind\":\"input_ready\""), "{reply}");
        assert!(reply.contains("\"action\":\"down\""), "{reply}");
        assert!(reply.contains("\"button\":2,\"buttons\":2"), "{reply}");
        assert!(reply.contains("\"kind\":\"wheel\""), "{reply}");
        assert!(reply.contains("\"delta\":120"), "{reply}");
    }

    #[test]
    fn wheel_axis_does_not_steal_the_y_coordinate() {
        // `"axis":"y"` 里的 `"y"` 是值不是键；解析 y 必须拿到真正的坐标，否则滚轮会被
        // 注入到屏幕顶端（y=0），列表不动。
        let line = "{\"type\":\"mouse_wheel\",\"axis\":\"y\",\"delta\":-120,\"x\":371,\"y\":917}\n";
        assert_eq!(extract_json_u64(line, "x"), Some(371));
        assert_eq!(extract_json_u64(line, "y"), Some(917));
        assert_eq!(extract_json_string(line, "axis").as_deref(), Some("y"));

        let state = Mutex::new(BridgeState::default());
        let env = BridgeEnv::for_tests(false).with_display0_input(true);
        handle_mouse_bridge_line(line, &state, &env);
        let reply = handle_control_request("{\"op\":\"EVENT_POLL\",\"wait_ms\":0}\n", &state, &env);
        assert!(reply.contains("\"kind\":\"wheel\""), "{reply}");
        assert!(reply.contains("\"x\":371,\"y\":917"), "{reply}");

        // 带空格的 JSON 仍按对象键解析。
        let spaced = "{\"op\": \"STATUS\", \"ok\": true, \"display_count\": 2}";
        assert_eq!(extract_json_u64(spaced, "display_count"), Some(2));
        assert_eq!(extract_json_bool(spaced, "ok"), Some(true));
    }

    #[test]
    fn window_drop_stages_files_and_apks() {
        let dir = temp_dir("window-drop");
        std::fs::create_dir_all(&dir).unwrap();
        let txt = dir.join("note.txt");
        std::fs::write(&txt, b"hello").unwrap();
        let apk = dir.join("app.apk");
        std::fs::write(&apk, b"apk").unwrap();
        let state = Mutex::new(BridgeState::default());
        let env = BridgeEnv::for_tests(false);
        stage_dropped_path(&env, &state, txt.to_str().unwrap(), "window=1");
        stage_dropped_path(&env, &state, apk.to_str().unwrap(), "window=1");
        let guard = state.lock().unwrap();
        let commands: Vec<_> = guard.commands.iter().map(|(_, command)| command).collect();
        assert!(matches!(commands[0], HostCommand::FileReceive { .. }));
        assert!(matches!(commands[1], HostCommand::ApkInstall { .. }));
        assert!(env.staged_apk.lock().unwrap().is_some());
        drop(guard);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn control_channel_handles_ime_focus_and_display0_fallback() {
        let state = Mutex::new(BridgeState::default());
        {
            let mut g = state.lock().unwrap();
            g.record_focus(2);
            g.push_ime_commit(2, "中文\"输入\n".to_string());
        }
        let env = BridgeEnv::for_tests(false);
        let ping = handle_control_request("{\"op\":\"PING\"}\n", &state, &env);
        assert!(ping.contains("\"ok\":true"));

        let focus = handle_control_request("{\"op\":\"FOCUS_GET\"}\n", &state, &env);
        assert!(focus.contains("\"focused_scanout\":2"));

        let poll = handle_control_request("{\"op\":\"IME_POLL\"}\n", &state, &env);
        assert!(poll.contains("\"scanout_id\":2"));
        assert!(poll.contains("中文\\\"输入\\n"));

        let alert = handle_control_request(
            "{\"op\":\"DISPLAY0_ALERT\",\"package\":\"com.android.permissioncontroller\",\"title\":\"Allow?\"}\n",
            &state,
            &env,
        );
        assert!(alert.contains("\"needs_fallback\":true"));

        let clip = handle_control_request("{\"op\":\"CLIPBOARD_GET\"}\n", &state, &env);
        assert!(clip.contains("clipboard_disabled"));
    }

    #[test]
    fn live_named_pipe_dual_channel_round_trip() {
        let dir = temp_dir("pipe");
        let root = SharedRoot::parse(&format!("work={}", dir.display())).unwrap();
        let guid = format!("openwsa-test-{}", std::process::id());
        let ime_pipe = format!(r"\\.\pipe\openwsa-ime-test-{}", std::process::id());
        let command_pipe = format!(r"\\.\pipe\openwsa-cmd-test-{}", std::process::id());
        let stop = Arc::new(AtomicBool::new(false));

        let bridge = HostBridge::spawn(
            ime_pipe.clone(),
            None,
            command_pipe,
            &guid,
            vec![root],
            BridgeEnv::for_tests(false),
            Arc::clone(&stop),
        );

        // 1. 通过 IME 管道发送聚焦 + 中文上屏事件
        let mut ime_client =
            open_client_pipe(&ime_pipe, true, Duration::from_secs(2), None).unwrap();
        ime_client
            .write_all(b"{\"type\":\"focus\",\"scanout_id\":3}\n{\"type\":\"ime_commit\",\"scanout_id\":3,\"text\":\"\xE4\xBD\xA0\xE5\xA5\xBD\"}\n")
            .unwrap();
        ime_client.flush().unwrap();
        drop(ime_client);

        // 2. 通过 vsock 控制管道轮询 IME 与 Display 0 告警
        let ctl_pipe = format!(r"\\.\pipe\{guid}\vsock-{VSOCK_CONTROL_PORT}");
        let mut ctl = open_client_pipe(&ctl_pipe, true, Duration::from_secs(2), None).unwrap();
        let mut ctl_rd = BufReader::new(ctl.try_clone().unwrap());
        let mut polled = String::new();
        for _ in 0..20 {
            ctl.write_all(b"{\"op\":\"IME_POLL\"}\n").unwrap();
            ctl.flush().unwrap();
            polled.clear();
            ctl_rd.read_line(&mut polled).unwrap();
            if polled.contains("你好") {
                break;
            }
            thread::sleep(Duration::from_millis(20));
        }
        assert!(polled.contains("\"scanout_id\":3"), "polled={polled}");
        assert!(polled.contains("你好"), "polled={polled}");

        // 3. 通过 vsock 数据流管道写入并读回文件（独立通道不阻塞控制信令）
        let data_pipe = format!(r"\\.\pipe\{guid}\vsock-{VSOCK_DATA_PORT}");
        let mut data = open_client_pipe(&data_pipe, true, Duration::from_secs(2), None).unwrap();
        let mut data_rd = BufReader::new(data.try_clone().unwrap());
        data.write_all(b"{\"op\":\"FS_WRITE\",\"path\":\"work/note.txt\",\"offset\":0,\"bytes\":11}\nhello-vsock")
            .unwrap();
        data.flush().unwrap();
        let mut w_resp = String::new();
        data_rd.read_line(&mut w_resp).unwrap();
        assert!(w_resp.contains("\"written\":11"), "w_resp={w_resp}");

        data.write_all(
            b"{\"op\":\"FS_READ\",\"path\":\"work/note.txt\",\"offset\":0,\"len\":32}\n",
        )
        .unwrap();
        data.flush().unwrap();
        let mut r_hdr = String::new();
        data_rd.read_line(&mut r_hdr).unwrap();
        assert!(r_hdr.contains("\"bytes\":11"), "r_hdr={r_hdr}");
        let mut body = [0u8; 11];
        data_rd.read_exact(&mut body).unwrap();
        assert_eq!(&body, b"hello-vsock");

        bridge.shutdown();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn proxy_normalization_maps_loopback_to_slirp_gateway() {
        assert_eq!(normalize_proxy_server("127.0.0.1:7890"), "10.0.2.2:7890");
        assert_eq!(
            normalize_proxy_server("http://localhost:8080/"),
            "10.0.2.2:8080"
        );
        assert_eq!(
            normalize_proxy_server("http=127.0.0.1:10809;https=127.0.0.1:10810"),
            "10.0.2.2:10809"
        );
        assert_eq!(
            normalize_proxy_server("proxy.corp.local:3128"),
            "proxy.corp.local:3128"
        );
    }

    #[test]
    fn clipboard_requires_foreground_once_window_activation_is_tracked() {
        let state = Mutex::new(BridgeState::default());
        let env = BridgeEnv::for_tests(true);
        handle_display_bridge_line(
            "{\"type\":\"window_activate\",\"scanout_id\":1,\"active\":false}\n",
            &state,
            &env,
        );
        let resp = handle_control_request("{\"op\":\"CLIPBOARD_GET\"}\n", &state, &env);
        assert!(resp.contains("\"inactive\":true"), "resp={resp}");
    }

    #[test]
    fn file_drop_stages_normal_file_and_apk() {
        let dir = temp_dir("drop");
        let note = dir.join("hello.txt");
        let apk = dir.join("demo.apk");
        std::fs::write(&note, b"drop-body").unwrap();
        std::fs::write(&apk, b"PK\x03\x04").unwrap();

        let state = Mutex::new(BridgeState::default());
        let env = BridgeEnv::for_tests(false);
        let line = format!(
            "{{\"type\":\"file_drop\",\"scanout_id\":1,\"paths\":[{},{}]}}\n",
            json_escape(&note.to_string_lossy()),
            json_escape(&apk.to_string_lossy())
        );
        handle_display_bridge_line(&line, &state, &env);

        let cmds = state.lock().unwrap().poll_commands(8);
        assert_eq!(cmds.len(), 2);
        assert_eq!(cmds[0].1.op(), "FILE_RECEIVE");
        assert_eq!(cmds[1].1.op(), "APK_INSTALL");
        assert!(env.lookup_drop(1).is_some());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn fs_sharefs_ops_and_ime_focus_and_horizontal_wheel() {
        // 1. STATUS_REPORT updates guest_image_version & agent_version
        let state = Mutex::new(BridgeState::default());
        let env = BridgeEnv::for_tests(false);
        let resp = handle_control_request(
            "{\"op\":\"STATUS_REPORT\",\"boot_completed\":true,\"image_version\":\"1.1.0\",\"agent_version\":2}\n",
            &state,
            &env,
        );
        assert!(resp.contains("\"ok\":true"));
        assert_eq!(env.guest_image_version(), "1.1.0");
        assert_eq!(state.lock().unwrap().status.agent_version, 2);

        // 2. Multi-window IME focus filter + horizontal mouse_wheel
        {
            let mut st = state.lock().unwrap();
            st.record_app_window_focus(2, 7);
            st.push_window_ime_commit(1, 5, "stale".to_string());
            st.push_window_ime_commit(2, 7, "hello".to_string());
        }
        let polled = handle_control_request("{\"op\":\"IME_POLL\"}\n", &state, &env);
        assert!(polled.contains("\"window_id\":2"), "polled={polled}");
        assert!(polled.contains("\"display_id\":7"), "polled={polled}");
        assert!(polled.contains("hello"), "polled={polled}");
        assert!(!polled.contains("stale"), "polled={polled}");

        handle_mouse_bridge_line(
            "{\"type\":\"mouse_wheel\",\"axis\":\"x\",\"delta\":-120,\"x\":10,\"y\":20}\n",
            &state,
            &env,
        );
        let events = state.lock().unwrap().drain_display0_events(4);
        assert_eq!(events.len(), 1);
        assert!(events[0].contains("\"axis\":\"x\""), "ev={}", events[0]);

        // 3. FS_MKDIR / FS_WRITE(truncate=false) / FS_TRUNCATE / FS_RENAME / FS_UNLINK / FS_STAT
        let root_dir = temp_dir("sharefs");
        let root_canon = std::fs::canonicalize(&root_dir).unwrap();
        let roots = vec![SharedRoot {
            alias: "work".to_string(),
            host_path: root_canon,
        }];
        let guid = format!("openwsa-test-fs-{}", std::process::id());
        let pipe_name = format!(r"\\.\pipe\{guid}-fs");
        let mut srv = create_pipe_server(&pipe_name, true).unwrap();
        let roots_srv = roots.clone();
        let env_srv = Arc::new(BridgeEnv::for_tests(false));
        let srv_thread = thread::spawn(move || {
            use std::os::windows::io::AsRawHandle;
            accept_pipe_client(srv.as_raw_handle()).unwrap();
            let _ = handle_data_connection(&mut srv, &roots_srv, &env_srv);
        });

        let mut cli = open_client_pipe(&pipe_name, true, Duration::from_secs(2), None).unwrap();
        let mut rd = BufReader::new(cli.try_clone().unwrap());
        let mut send_req = |req: &[u8]| -> String {
            cli.write_all(req).unwrap();
            cli.flush().unwrap();
            let mut line = String::new();
            rd.read_line(&mut line).unwrap();
            line
        };

        assert!(send_req(b"{\"op\":\"FS_MKDIR\",\"path\":\"work/sub\"}\n").contains("\"ok\":true"));
        assert!(
            send_req(
                b"{\"op\":\"FS_WRITE\",\"path\":\"work/sub/a.txt\",\"offset\":0,\"bytes\":10,\"truncate\":false}\n0123456789"
            )
            .contains("\"written\":10")
        );
        assert!(
            send_req(
                b"{\"op\":\"FS_WRITE\",\"path\":\"work/sub/a.txt\",\"offset\":0,\"bytes\":2,\"truncate\":false}\nXY"
            )
            .contains("\"written\":2")
        );
        assert_eq!(
            std::fs::read_to_string(root_dir.join("sub").join("a.txt")).unwrap(),
            "XY23456789"
        );
        assert!(
            send_req(b"{\"op\":\"FS_TRUNCATE\",\"path\":\"work/sub/a.txt\",\"size\":4}\n")
                .contains("\"ok\":true")
        );
        let stat = send_req(b"{\"op\":\"FS_STAT\",\"path\":\"work/sub/a.txt\"}\n");
        assert!(
            stat.contains("\"size\":4") && stat.contains("\"mtime_s\":"),
            "stat={stat}"
        );
        assert!(
            send_req(
                b"{\"op\":\"FS_RENAME\",\"path\":\"work/sub/a.txt\",\"new_path\":\"work/sub/b.txt\"}\n"
            )
            .contains("\"ok\":true")
        );
        assert!(
            send_req(b"{\"op\":\"FS_UNLINK\",\"path\":\"work/sub/b.txt\"}\n")
                .contains("\"ok\":true")
        );
        assert!(
            send_req(b"{\"op\":\"FS_UNLINK\",\"path\":\"work/sub\"}\n").contains("\"ok\":true")
        );

        drop(rd);
        drop(cli);
        let _ = srv_thread.join();
        let _ = std::fs::remove_dir_all(&root_dir);
    }
}
