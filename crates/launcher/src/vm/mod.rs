//! OpenWSA 原生 VM 进程编排（替代 PowerShell / Python 运行时脚本）。

pub(crate) mod apps;
mod bootconfig;
pub(crate) mod bridge;
pub mod camera;
pub(crate) mod commands;
mod console;
mod display;
mod display_sync;
pub mod keymap;
pub mod location;
mod notify;
mod pipe;
mod shortcuts;
pub mod tray;
pub mod video;
pub mod video_ffmpeg;
mod window;

use std::env;
use std::fs;
use std::path::Path;
use std::path::PathBuf;
use std::process::Command;
use std::process::ExitCode;
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering;
use std::thread;
use std::time::Duration;
use std::time::Instant;
use std::time::SystemTime;
use std::time::UNIX_EPOCH;

pub use apps::AppAction;
pub use apps::AppConfig;
pub use display::DisplayPreset;
pub use display::GpuMode;
pub use window::WindowMode;

/// 客机 NativeBridge 后端模式（写入 initrd bootconfig 的 `androidboot.openwsa.native_bridge`）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum NativeBridge {
    #[default]
    Berberis,
    Libndk,
    Off,
}

impl NativeBridge {
    pub fn parse(raw: &str) -> Result<Self, String> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "berberis" => Ok(Self::Berberis),
            "libndk" | "libndk_translation" => Ok(Self::Libndk),
            "off" | "0" | "none" => Ok(Self::Off),
            other => Err(format!(
                "不支持的 native-bridge 模式 '{other}'（支持 berberis / libndk / off）"
            )),
        }
    }

    pub fn bootconfig_value(self) -> &'static str {
        match self {
            Self::Berberis => "berberis",
            Self::Libndk => "libndk",
            Self::Off => "off",
        }
    }
}

static CONTROL_STOP_SIGNAL: AtomicBool = AtomicBool::new(false);

#[link(name = "kernel32")]
unsafe extern "system" {
    fn SetConsoleCtrlHandler(
        handler_routine: Option<unsafe extern "system" fn(u32) -> i32>,
        add: i32,
    ) -> i32;
    fn SetPriorityClass(process: isize, priority_class: u32) -> i32;
}

const HIGH_PRIORITY_CLASS: u32 = 0x0000_0080;

unsafe extern "system" fn ctrl_handler(_ctrl_type: u32) -> i32 {
    CONTROL_STOP_SIGNAL.store(true, Ordering::SeqCst);
    1
}

/// `openwsa run` 的启动配置。
#[derive(Clone, Debug)]
pub struct RunConfig {
    pub media_dir: Option<PathBuf>,
    pub crosvm: Option<PathBuf>,
    pub log_dir: Option<PathBuf>,
    pub cpus: u32,
    pub memory_mib: u32,
    pub gpu: GpuMode,
    pub preset: DisplayPreset,
    pub dpi: Option<u32>,
    pub auto_dpi: bool,
    pub extra_blocks: Vec<String>,
    pub share_dirs: Vec<String>,
    pub quiet_serial: bool,
    pub boot_probe: bool,
    pub exit_stats: bool,
    pub balloon_page_reporting: bool,
    pub enable_sandbox: bool,
    pub host_ime: bool,
    pub clipboard_enabled: bool,
    pub mic_capture: bool,
    /// 启动探测成功后自动把宿主摄像头推成客机连续视频流（`--camera-auto`）。
    ///
    /// `/dev/video10` 是 `exclusive_caps=1` 的 v4l2loopback，没有生产者时客机相机应用
    /// 看不到外接镜头，所以默认关闭、按需用 `openwsa camera stream` 打开；打开这个开关
    /// 等于开机后立刻占用物理摄像头（指示灯常亮）。见
    /// `docs/status/2026-12-09-camera-auto-and-mouse-pipe.md`。
    pub camera_auto: bool,
    /// `--camera-auto` 推流的分辨率（`--camera-auto-size`，默认 1280x720）。
    ///
    /// 这个值不只决定宿主 ffmpeg 的缩放：`/dev/video10` 是 v4l2loopback，生产者
    /// `VIDIOC_S_FMT` 成多大，驱动 `VIDIOC_ENUM_FRAMESIZES` 就只报那一档（未协商格式时
    /// 报连续范围，而外接摄像头 HAL 只处理 DISCRETE），客机相机应用能选的尺寸因此
    /// 只有生产者这一个。默认 16:9：客机预览面是竖屏（`updatePreviewTransform` 518x1056），
    /// 16:9 会被铺满整宽；1:1 的 960x960 反而让相机应用反复重开会话（2026-12-10 实测
    /// Camera 110 打开 11 次 / closeCamera 45 次），所以默认回到 720p，960x960 仍可显式指定。
    pub camera_auto_size: (u32, u32),
    /// 把 Windows 的 HTTP 代理同步给客机（默认关闭）。见 `bridge::PROXY_INFO`：
    /// 客机经 slirp 只能到达 `10.0.2.2`，宿主代理必须在该网关上可连，否则全局
    /// `http_proxy` 会让联机探测全部失败、网络停在“未验证”。
    pub host_proxy: bool,
    pub restore: Option<PathBuf>,
    pub fixed_memory: bool,
    pub trim_devices: bool,
    pub hugepages: bool,
    pub game_mode: bool,
    /// 单窗口（默认）或多窗口。多窗口下 `openwsa launch --window` 会为每个应用建宿主窗口。
    pub window_mode: WindowMode,
    pub fps: u32,
    pub keymap: Option<PathBuf>,
    pub fair_mode: bool,
    pub location: Option<String>,
    pub host_guid: String,
    pub logcat: bool,
    pub debug_shell: bool,
    pub console_script: Option<PathBuf>,
    pub enable_sensors: bool,
    pub native_bridge: Option<NativeBridge>,
    pub keep_running: bool,
    /// 实验：让客机分辨率跟随宿主窗口（`--display-follow`，默认关闭）。
    ///
    /// crosvm 侧已经能用 `gpu resize-display` 把新模式交给 virtio-gpu，但当前镜像里的
    /// gfxstream composer 会把模式退回 virtio-gpu 的启动尺寸（720×1600），一次实测里
    /// 还带着虚拟机退出。默认关闭，等镜像侧的显示模式支持就绪再打开。
    pub display_follow: bool,
    pub stop_after_idle_secs: Option<u64>,
    pub timeout_secs: u64,
}

impl Default for RunConfig {
    fn default() -> Self {
        Self {
            media_dir: None,
            crosvm: None,
            log_dir: None,
            cpus: 2,
            memory_mib: 3072,
            gpu: GpuMode::GfxstreamGuestAngle,
            preset: DisplayPreset::Phone,
            dpi: None,
            auto_dpi: false,
            extra_blocks: Vec::new(),
            share_dirs: Vec::new(),
            quiet_serial: false,
            boot_probe: true,
            exit_stats: false,
            balloon_page_reporting: false,
            enable_sandbox: false,
            host_ime: true,
            clipboard_enabled: true,
            mic_capture: true,
            camera_auto: false,
            camera_auto_size: (1280, 720),
            host_proxy: false,
            restore: None,
            fixed_memory: false,
            trim_devices: false,
            hugepages: false,
            game_mode: false,
            window_mode: WindowMode::Single,
            fps: 60,
            keymap: None,
            fair_mode: false,
            location: None,
            host_guid: "openwsa".to_string(),
            logcat: false,
            debug_shell: false,
            console_script: None,
            enable_sensors: true,
            native_bridge: None,
            keep_running: false,
            display_follow: false,
            stop_after_idle_secs: None,
            timeout_secs: 120,
        }
    }
}

#[derive(Clone, Debug)]
pub struct StopConfig {
    pub crosvm: Option<PathBuf>,
    pub control_pipe: Option<String>,
    pub log_dir: Option<PathBuf>,
}

#[derive(Clone, Debug)]
pub enum BalloonAction {
    Stats,
    SetMib(u64),
}

#[derive(Clone, Debug)]
pub struct BalloonConfig {
    pub crosvm: Option<PathBuf>,
    pub control_pipe: Option<String>,
    pub log_dir: Option<PathBuf>,
    pub action: BalloonAction,
}

#[derive(Clone, Debug)]
pub enum DisplayAction {
    List,
    Add { width: u32, height: u32, dpi: u32 },
    Remove { display_ids: Vec<u32> },
}

#[derive(Clone, Debug)]
pub struct DisplayConfig {
    pub crosvm: Option<PathBuf>,
    pub control_pipe: Option<String>,
    pub log_dir: Option<PathBuf>,
    pub action: DisplayAction,
}

#[derive(Clone, Debug)]
pub struct SnapshotConfig {
    pub crosvm: Option<PathBuf>,
    pub control_pipe: Option<String>,
    pub log_dir: Option<PathBuf>,
    pub path: PathBuf,
    pub compress: bool,
}

#[derive(Clone, Debug)]
pub enum LocationAction {
    Set(String),
    SyncHost,
    Clear,
}

#[derive(Clone, Debug)]
pub struct LocationConfig {
    pub command_pipe: Option<String>,
    pub log_dir: Option<PathBuf>,
    pub action: LocationAction,
}

#[derive(Clone, Debug)]
pub enum CameraAction {
    List,
    Push {
        image: Option<PathBuf>,
    },
    /// `camera stream`：让运行中的实例开始把宿主摄像头推成客机的连续视频流
    /// （客机 `CAMERA_STREAM_START` + 宿主 `CAMERA_PULL`）。
    Stream {
        device: Option<String>,
        width: u32,
        height: u32,
        fps: u32,
        format: String,
        source: String,
    },
    /// `camera stop`：停止连续视频流并关闭客机 `/dev/video10`。
    Stop,
}

#[derive(Clone, Debug)]
pub struct CameraConfig {
    pub command_pipe: Option<String>,
    pub log_dir: Option<PathBuf>,
    pub action: CameraAction,
}

/// `openwsa video`：在镜像构建之前先验证宿主解码链路（M6 · 会话 4）。
#[derive(Clone, Debug)]
pub enum VideoAction {
    /// 枚举本机可用的 H.264 / HEVC 解码 MFT 与 ffmpeg 加速器。
    List { codec: video::VideoCodec },
    /// 解一段 Annex-B 码流，报告实际使用的后端与帧数。
    Probe {
        codec: video::VideoCodec,
        input: PathBuf,
        out_dir: Option<PathBuf>,
        backend: video::VideoBackend,
        accel: video_ffmpeg::HwAccel,
    },
}

#[derive(Clone, Debug)]
pub struct VideoConfig {
    pub action: VideoAction,
}

#[derive(Clone, Debug)]
pub struct KeymapValidateConfig {
    pub file: PathBuf,
    pub fair_mode: bool,
}

#[derive(Clone, Debug)]
pub struct TrayConfig {
    pub log_dir: Option<PathBuf>,
}

#[derive(Clone, Debug)]
pub struct SettingsConfig {
    pub open_ui: bool,
}

struct MediaFiles {
    dir: PathBuf,
    kernel: PathBuf,
    initrd: PathBuf,
    cmdline: PathBuf,
    os_disk: PathBuf,
    persistent_disk: Option<PathBuf>,
}

fn find_repo_root_from(start: PathBuf) -> Option<PathBuf> {
    let mut cur = start;
    for _ in 0..8 {
        if cur.join("vmm").join("crosvm").is_dir() && cur.join("crates").join("launcher").is_dir() {
            return Some(cur);
        }
        if !cur.pop() {
            break;
        }
    }
    None
}

pub(crate) fn find_repo_root() -> Option<PathBuf> {
    env::current_dir()
        .ok()
        .and_then(find_repo_root_from)
        .or_else(|| exe_dir().and_then(find_repo_root_from))
}

pub(crate) fn exe_dir() -> Option<PathBuf> {
    env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf))
}

pub(crate) fn installed_data_dir() -> Option<PathBuf> {
    env::var_os("LOCALAPPDATA").map(|p| PathBuf::from(p).join("OpenWSA"))
}

fn find_in_path(binary_name: &str) -> Option<PathBuf> {
    let path_var = env::var_os("PATH")?;
    for dir in env::split_paths(&path_var) {
        let candidate = dir.join(binary_name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

pub(crate) fn resolve_crosvm(explicit: Option<&Path>) -> Result<PathBuf, String> {
    if let Some(path) = explicit {
        if path.is_file() {
            return Ok(path.to_path_buf());
        }
        return Err(format!("指定的 crosvm 不存在：{}", path.display()));
    }
    if let Some(dir) = exe_dir() {
        for rel in [
            Path::new("crosvm.exe"),
            Path::new("runtime\\crosvm.exe"),
            Path::new("vmm\\crosvm.exe"),
        ] {
            let candidate = dir.join(rel);
            if candidate.is_file() {
                return Ok(candidate);
            }
        }
    }
    if let Some(dir) = installed_data_dir() {
        for rel in [
            Path::new("crosvm.exe"),
            Path::new("runtime\\crosvm.exe"),
            Path::new("vmm\\crosvm.exe"),
        ] {
            let candidate = dir.join(rel);
            if candidate.is_file() {
                return Ok(candidate);
            }
        }
    }
    if let Some(repo) = find_repo_root() {
        let dev_candidates = [
            repo.join(".artifacts")
                .join("crosvm-gfx")
                .join("release")
                .join("crosvm.exe"),
            repo.join(".m1")
                .join("crosvm")
                .join("release")
                .join("crosvm.exe"),
            repo.join(".m1")
                .join("crosvm-sandbox")
                .join("release")
                .join("crosvm.exe"),
            repo.join(".m0")
                .join("crosvm")
                .join("target")
                .join("release")
                .join("crosvm.exe"),
            repo.join(".m0")
                .join("src")
                .join("crosvm")
                .join("target")
                .join("release")
                .join("crosvm.exe"),
            repo.join(".artifacts")
                .join("crosvm")
                .join("release")
                .join("crosvm.exe"),
            repo.join(".artifacts").join("crosvm.exe"),
        ];
        for candidate in dev_candidates {
            if candidate.is_file() {
                return Ok(candidate);
            }
        }
    }
    if let Some(in_path) = find_in_path("crosvm.exe") {
        return Ok(in_path);
    }
    Err(
        "未找到 crosvm.exe；请前往「组件与下载」获取或导入组件，或在「启动设置」中手动指定"
            .to_string(),
    )
}

pub(crate) fn detect_crosvm_path(explicit: Option<&Path>) -> Option<PathBuf> {
    resolve_crosvm(explicit).ok()
}

pub(crate) fn detect_media_dir(explicit: Option<&Path>) -> Option<PathBuf> {
    resolve_media(explicit).ok().map(|m| m.dir)
}

pub(crate) fn is_media_dir(dir: &Path) -> bool {
    dir.join("os.cdisk").is_file()
        && dir.join("kernel").is_file()
        && dir.join("initrd.img").is_file()
        && dir.join("cmdline.txt").is_file()
}

fn push_child_dirs_desc(parent: &Path, out: &mut Vec<PathBuf>) {
    let Ok(rd) = fs::read_dir(parent) else {
        return;
    };
    let mut subs: Vec<PathBuf> = rd
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .collect();
    subs.sort_by(|a, b| b.file_name().cmp(&a.file_name()));
    out.extend(subs);
}

fn resolve_media(explicit: Option<&Path>) -> Result<MediaFiles, String> {
    let dir = if let Some(dir) = explicit {
        dir.to_path_buf()
    } else {
        let mut candidates: Vec<PathBuf> = Vec::new();
        if let Some(dir) = exe_dir() {
            candidates.push(dir.join("media"));
        }
        if let Some(dir) = installed_data_dir() {
            candidates.push(dir.join("media"));
        }
        candidates.push(PathBuf::from("media"));
        if let Some(repo) = find_repo_root() {
            candidates.push(repo.join("media"));
            candidates.push(repo.join(".artifacts").join("whp-digitalis"));
            candidates.push(repo.join(".artifacts").join("whp-m2-final"));
            push_child_dirs_desc(&repo.join(".work"), &mut candidates);
            push_child_dirs_desc(&repo.join(".artifacts"), &mut candidates);
        }
        candidates
            .into_iter()
            .find(|c| is_media_dir(c))
            .ok_or_else(|| {
                "未找到导出的 OpenWSA 镜像目录（需含 kernel / initrd.img / cmdline.txt / os.cdisk）；请前往「组件与下载」获取或导入，或在「启动设置」中选择"
                    .to_string()
            })?
    };

    let kernel = dir.join("kernel");
    let initrd = dir.join("initrd.img");
    let cmdline = dir.join("cmdline.txt");
    let os_disk = dir.join("os.cdisk");
    for (label, path) in [
        ("kernel", &kernel),
        ("initrd.img", &initrd),
        ("cmdline.txt", &cmdline),
        ("os.cdisk", &os_disk),
    ] {
        if !path.is_file() {
            return Err(format!("镜像缺少 {label}：{}", path.display()));
        }
    }
    let persistent = dir.join("persistent.cdisk");
    Ok(MediaFiles {
        dir,
        kernel,
        initrd,
        cmdline,
        os_disk,
        persistent_disk: persistent.is_file().then_some(persistent),
    })
}

/// 为 `persistent.cdisk` / `persistent_composite.img` 自动补齐 `pci-address=00:14.0`。
pub fn normalize_block_spec(spec: &str) -> String {
    let first = spec.split(',').next().unwrap_or("");
    let file_name = Path::new(first)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("");
    let is_persistent = file_name.eq_ignore_ascii_case("persistent.cdisk")
        || file_name.eq_ignore_ascii_case("persistent_composite.img");
    let has_pci_addr = spec
        .split(',')
        .skip(1)
        .any(|part| part.trim().starts_with("pci-address="));
    if is_persistent && !has_pci_addr {
        format!("{spec},pci-address=00:14.0")
    } else {
        spec.to_string()
    }
}

/// 基于 `cmdline.txt` 构造传递给 crosvm `-p` 的内核命令行。
pub fn build_kernel_cmdline(raw_cmdline: &str, quiet_serial: bool) -> String {
    let mut tokens: Vec<&str> = raw_cmdline
        .split_whitespace()
        .filter(|tok| {
            let base_ok = !tok.starts_with("console=") && !tok.starts_with("earlycon=");
            if quiet_serial {
                base_ok
                    && !tok.starts_with("loglevel=")
                    && *tok != "ignore_loglevel"
                    && *tok != "quiet"
                    && *tok != "debug"
            } else {
                base_ok
            }
        })
        .collect();
    tokens.push("console=ttyS0");
    if quiet_serial {
        tokens.push("loglevel=4");
    } else {
        tokens.push("earlycon=uart8250,io,0x3f8");
    }
    // v4l2loopback 的 `max_buffers` 默认是 2，`VIDIOC_REQBUFS(4)` 会被截成 2，而镜像里
    // external camera HAL 的 `external_camera_config.xml` 是 `numVideoBuffers 4`，它会拿
    // `bufReq.count != 4` 直接判失败（logcat：`VIDIOC_REQBUFS expected 4 buffers, got 2
    // instead` → `V4L configuration failed!` → 相机应用报“未连接到相机”）。
    // dlkm_loader 从内核命令行读 `module.param=value`，所以这里补上就够了，不用重打镜像；
    // 与 BoardConfig.mk / prepare-whp.py 三处保持一致。
    const LOOPBACK_BUFFERS: &str = "v4l2loopback.max_buffers=4";
    if !tokens.contains(&LOOPBACK_BUFFERS) {
        tokens.push(LOOPBACK_BUFFERS);
    }
    tokens.join(" ")
}

fn unique_run_id() -> String {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let pid = std::process::id();
    format!("{:016x}{:08x}", now.as_nanos() as u64, pid)
}

fn prepare_run_dir(base_dir: &Path, run_id: &str) -> Result<PathBuf, String> {
    let run_dir = base_dir.join(format!("run-{run_id}"));
    fs::create_dir_all(&run_dir)
        .map_err(|e| format!("无法创建日志目录 {}：{e}", run_dir.display()))?;
    Ok(run_dir)
}

pub(crate) fn build_child_path(crosvm: &Path) -> Option<String> {
    let mut dirs: Vec<PathBuf> = Vec::new();
    let mut push_unique = |dir: PathBuf| {
        if !dirs.iter().any(|existing| existing == &dir) {
            dirs.push(dir);
        }
    };
    if let Some(parent) = crosvm.parent() {
        push_unique(parent.to_path_buf());
    }
    if let Some(dir) = exe_dir() {
        for sub in [dir.clone(), dir.join("runtime"), dir.join("vmm")] {
            if sub.join("gfxstream_backend.dll").is_file() {
                push_unique(sub);
            }
        }
    }
    if let Some(dir) = installed_data_dir() {
        for sub in [dir.clone(), dir.join("runtime"), dir.join("vmm")] {
            if sub.join("gfxstream_backend.dll").is_file() {
                push_unique(sub);
            }
        }
    }
    if let Some(repo) = find_repo_root() {
        for gfx in [
            repo.join(".artifacts").join("gfxstream-build"),
            repo.join(".m1").join("gfxstream-build"),
        ] {
            if gfx.join("gfxstream_backend.dll").is_file() {
                push_unique(gfx);
            }
        }
    }
    if dirs.is_empty() {
        return None;
    }
    let prefix = dirs
        .iter()
        .map(|d| d.to_string_lossy().into_owned())
        .collect::<Vec<_>>()
        .join(";");
    let existing = env::var("PATH").unwrap_or_default();
    Some(if existing.is_empty() {
        prefix
    } else {
        format!("{prefix};{existing}")
    })
}

fn save_state(
    state_root: &Path,
    run_dir: &Path,
    vmm_pid: u32,
    control_pipe: &str,
    console_pipe: &str,
    command_pipe: &str,
    shell_pipe: Option<&str>,
) {
    let _ = fs::create_dir_all(state_root);
    let shell_line = shell_pipe
        .map(|p| format!("shell_pipe={p}\n"))
        .unwrap_or_default();
    let content = format!(
        "vmm_pid={vmm_pid}\ncontrol_pipe={control_pipe}\nconsole_pipe={console_pipe}\ncommand_pipe={command_pipe}\n{shell_line}run_dir={}\n",
        run_dir.display()
    );
    let _ = fs::write(state_root.join("last-state.env"), &content);
    let _ = fs::write(run_dir.join("state.env"), content);
}

pub fn run(cfg: RunConfig) -> ExitCode {
    match run_inner(cfg) {
        Ok(code) => code,
        Err(err) => {
            eprintln!("openwsa run 失败：{err}");
            ExitCode::from(1)
        }
    }
}

fn run_inner(cfg: RunConfig) -> Result<ExitCode, String> {
    let crosvm = resolve_crosvm(cfg.crosvm.as_deref())?;
    let media = resolve_media(cfg.media_dir.as_deref())?;
    let shared_roots = cfg
        .share_dirs
        .iter()
        .map(|spec| bridge::SharedRoot::parse(spec))
        .collect::<Result<Vec<_>, _>>()?;
    let state_root = cfg
        .log_dir
        .clone()
        .unwrap_or_else(|| media.dir.join("logs"));
    let run_id = unique_run_id();
    let run_dir = prepare_run_dir(&state_root, &run_id)?;

    // crosvm 的 2D 后端（Rutabaga2D）不提供 gfxstream 上下文，客机 Vulkan 需切到 pastel；
    // 若用户显式指定 `--native-bridge`，同样通过重写 bootconfig 让 openwsa.rc 在 early-init 生效。
    let mut bootconfig_updates: Vec<(&str, &str)> = Vec::new();
    if cfg.gpu == GpuMode::TwoD {
        bootconfig_updates.push((bootconfig::VULKAN_KEY, bootconfig::TWO_D_VULKAN_DRIVER));
    }
    if let Some(nb) = cfg.native_bridge {
        bootconfig_updates.push((bootconfig::NATIVE_BRIDGE_KEY, nb.bootconfig_value()));
    }
    let initrd_path = if !bootconfig_updates.is_empty() {
        let bytes = fs::read(&media.initrd)
            .map_err(|e| format!("读取 {} 失败：{e}", media.initrd.display()))?;
        let patched = bootconfig::rewrite_keys(&bytes, &bootconfig_updates)?;
        let path = run_dir.join("initrd.img");
        fs::write(&path, patched).map_err(|e| format!("写入 {} 失败：{e}", path.display()))?;
        if cfg.gpu == GpuMode::TwoD {
            println!(
                "openwsa：2D 模式，客机 Vulkan 已切到 SwiftShader（{}）",
                bootconfig::TWO_D_VULKAN_DRIVER
            );
        }
        if let Some(nb) = cfg.native_bridge {
            println!(
                "openwsa：bootconfig NativeBridge 已设为 {}",
                nb.bootconfig_value()
            );
        }
        path
    } else {
        media.initrd.clone()
    };

    let control_pipe = format!(r"\\.\pipe\openwsa-ctl-{run_id}");
    let console_pipe = format!(r"\\.\pipe\openwsa-console-{run_id}");
    let ime_pipe = format!(r"\\.\pipe\openwsa-ime-{run_id}");
    let mouse_pipe = format!(r"\\.\pipe\openwsa-mouse-{run_id}");
    let command_pipe = format!(r"\\.\pipe\openwsa-cmd-{run_id}");
    let logcat_pipe = cfg
        .logcat
        .then(|| format!(r"\\.\pipe\openwsa-logcat-{run_id}"));
    let sensors_control = format!(r"\\.\pipe\openwsa-sensors-ctl-{run_id}");
    let sensors_data = format!(r"\\.\pipe\openwsa-sensors-data-{run_id}");
    // `--debug-shell`：把 virtio-console num=6（客机 /dev/hvc5）开成命名管道。客机里
    // `exec sh </dev/hvc5 >/dev/hvc5 2>&1 &` 之后，宿主用 `tools/m0/console.py pipeshell`
    // 连上去就能拿到一条不走 8250 的可靠命令通道（串口输入在客机输出拥挤时会丢行）。
    let debug_shell_pipe = cfg
        .debug_shell
        .then(|| format!(r"\\.\pipe\openwsa-shell-{run_id}"));

    let (width, height) = cfg.preset.dimensions();
    let effective_dpi = match cfg.dpi {
        Some(dpi) => dpi,
        None if cfg.auto_dpi => display::auto_dpi(cfg.preset),
        None => cfg.preset.default_dpi(),
    };

    let raw_cmdline = fs::read_to_string(&media.cmdline)
        .map_err(|e| format!("读取 {} 失败：{e}", media.cmdline.display()))?;
    let kernel_params = build_kernel_cmdline(&raw_cmdline, cfg.quiet_serial);

    let validated_keymap = cfg
        .keymap
        .as_deref()
        .map(|p| keymap::KeymapProfile::load(p, cfg.fair_mode))
        .transpose()?;
    let initial_location = match cfg.location.as_deref() {
        Some(spec) if spec.eq_ignore_ascii_case("host") => {
            Some(location::query_windows_location(8)?)
        }
        Some(spec) => Some(location::parse_location_spec(spec)?),
        None => None,
    };

    let mut args: Vec<String> = vec![
        "--log-level".into(),
        "INFO".into(),
        "run-mp".into(),
        "--logs-directory".into(),
        run_dir.to_string_lossy().into_owned(),
        "--cpus".into(),
        cfg.cpus.to_string(),
        "--mem".into(),
        cfg.memory_mib.to_string(),
        "--vsock".into(),
        "cid=3".into(),
        "--host-guid".into(),
        cfg.host_guid.clone(),
        "--gpu".into(),
        cfg.gpu
            .crosvm_gpu_arg_with_fps(width, height, effective_dpi, cfg.fps),
    ];
    if !cfg.enable_sandbox {
        args.push("--disable-sandbox".into());
    }
    args.push("-s".into());
    args.push(control_pipe.clone());
    if cfg.balloon_page_reporting && !cfg.game_mode && !cfg.fixed_memory {
        args.push("--balloon-page-reporting".into());
    }
    if cfg.game_mode || cfg.fixed_memory {
        args.push("--no-balloon".into());
    }
    if cfg.hugepages {
        args.push("--hugepages".into());
    }
    if cfg.trim_devices {
        // Cuttlefish HALs（bt_hci / oemlock / keymint）依赖 /dev/hvc* 与 virtio-rng，不可裁剪；
        // 仅裁剪老旧 PC 平台设备 i8042（PS/2）。
        args.push("--no-i8042".into());
    }
    if let Some(restore_path) = &cfg.restore {
        args.push("--restore".into());
        args.push(restore_path.to_string_lossy().into_owned());
    }
    if cfg.exit_stats {
        args.push("--exit-stats".into());
    }

    args.push(media.kernel.to_string_lossy().into_owned());
    args.push("-i".into());
    args.push(initrd_path.to_string_lossy().into_owned());
    args.push("-p".into());
    args.push(kernel_params);
    args.push("--block".into());
    args.push(format!("path={}", media.os_disk.display()));

    let mut has_persistent_block = false;
    for raw_block in &cfg.extra_blocks {
        let normalized = normalize_block_spec(raw_block);
        if normalized.contains("pci-address=00:14.0") {
            has_persistent_block = true;
        }
        args.push("--block".into());
        args.push(format!("path={normalized}"));
    }
    if !has_persistent_block && let Some(persistent) = &media.persistent_disk {
        args.push("--block".into());
        args.push(format!("path={},pci-address=00:14.0", persistent.display()));
    }

    args.push("--serial".into());
    args.push(format!(
        "hardware=serial,num=1,type=namedpipe,path={console_pipe}"
    ));

    // Cuttlefish 固定顺序 /dev/hvc0..hvc19（num=1..20）；即使 `--trim-devices` 也保留 sink，
    // 否则 bt_hci / oemlock / confirmationui 会反复崩溃并卡死 sys.boot_completed。
    for num in 1..=20 {
        let serial_spec = match num {
            3 if logcat_pipe.is_some() => format!(
                "hardware=virtio-console,num={num},type=namedpipe,path={}",
                logcat_pipe.as_deref().unwrap()
            ),
            19 if cfg.enable_sensors => {
                format!("hardware=virtio-console,num={num},type=namedpipe,path={sensors_control}")
            }
            20 if cfg.enable_sensors => {
                format!("hardware=virtio-console,num={num},type=namedpipe,path={sensors_data}")
            }
            6 if debug_shell_pipe.is_some() => format!(
                "hardware=virtio-console,num={num},type=namedpipe,path={}",
                debug_shell_pipe.as_deref().unwrap()
            ),
            _ => format!("hardware=virtio-console,num={num},type=sink"),
        };
        args.push("--serial".into());
        args.push(serial_spec);
    }

    // 宿主窗口触摸：crosvm 的 multi-touch 设备把窗口里的鼠标手势投递给客机触摸屏。
    // M0 的 run-direct.ps1 用 `-WindowTouch` 做同样的事，Rust 启动器此前漏掉了这个设备。
    let touch_pipe = format!(r"\\.\pipe\openwsa-touch-{run_id}");
    args.push("--input".into());
    args.push(format!(
        "multi-touch[path={touch_pipe},width={width},height={height}]"
    ));

    let _ = fs::write(run_dir.join("crosvm-args.txt"), args.join(" ") + "\n");

    let stop_flag = Arc::new(AtomicBool::new(false));
    // SAFETY: 注册一次性控制台 Ctrl+C 回调，不分配也不持锁。
    unsafe {
        SetConsoleCtrlHandler(Some(ctrl_handler), 1);
    }

    let sensors_thread = cfg
        .enable_sensors
        .then(|| pipe::spawn_sensors_host(sensors_control, sensors_data, Arc::clone(&stop_flag)));
    let logcat_thread = logcat_pipe.as_ref().map(|pipe_path| {
        pipe::spawn_logcat_host(
            pipe_path.clone(),
            run_dir.join("logcat.log"),
            Arc::clone(&stop_flag),
        )
    });

    // 多窗口模式：应用窗口的帧走 vsock 数据通道回传，宿主窗口与 Win32 贴图都由
    // `vm::window` 负责；单窗口模式不创建它，gfxstream 直上屏的路径一行不改。
    let mut app_window_size = (
        window::APP_WINDOW_WIDTH,
        window::APP_WINDOW_HEIGHT,
        window::APP_WINDOW_DPI,
    );
    let windows = cfg.window_mode.is_multi().then(|| {
        // 按显示器缩放把应用窗口建成物理像素尺寸：启动器已声明 per-monitor DPI 感知，
        // 客户区就是物理像素，虚拟显示按同一尺寸创建才能 1:1 贴图。
        let scale = window::system_dpi_scale();
        let (app_width, app_height, app_dpi) = window::scaled_app_window(scale);
        app_window_size = (app_width, app_height, app_dpi);
        window::WindowHost::new(app_width, app_height, app_dpi, Some(run_dir.clone()), false)
    });
    if cfg.window_mode.is_multi() {
        println!(
            "openwsa：多窗口模式（应用窗口 {}x{} @ {} dpi，`openwsa launch <包名> --window`）",
            window::APP_WINDOW_WIDTH,
            window::APP_WINDOW_HEIGHT,
            window::APP_WINDOW_DPI
        );
    }

    // 单窗口模式：Display 0 的右键/中键/滚轮由 crosvm 窗口经命名管道交给客机代理，
    // 左键仍走 crosvm 的 virtio 触摸。多窗口应用窗口有自己的 EVENT_POLL 路径。
    // 旧 crosvm 不认识 OPENWSA_MOUSE_PIPE，按二进制里的标记字符串判断，避免让客机白白
    // 以 20 ms 节奏长轮询。
    let display0_input = !cfg.window_mode.is_multi() && crosvm_supports_mouse_bridge(&crosvm);
    if !cfg.window_mode.is_multi() && !display0_input {
        eprintln!("openwsa：crosvm 未包含鼠标桥补丁（0030），主窗口右键/滚轮不可用");
    }
    let host_bridge = {
        let env = bridge::BridgeEnv::new(
            Some(run_dir.clone()),
            cfg.clipboard_enabled,
            cfg.host_proxy,
            windows,
            notify::Notifier::new().map(Arc::new),
        )
        .with_display0_input(display0_input);
        bridge::HostBridge::spawn(
            ime_pipe.clone(),
            display0_input.then(|| mouse_pipe.clone()),
            command_pipe.clone(),
            &cfg.host_guid,
            shared_roots,
            env,
            Arc::clone(&stop_flag),
        )
    };

    let stdout_file = fs::File::create(run_dir.join("crosvm.out.log"))
        .map_err(|e| format!("创建 crosvm.out.log 失败：{e}"))?;
    let stderr_file = fs::File::create(run_dir.join("crosvm.err.log"))
        .map_err(|e| format!("创建 crosvm.err.log 失败：{e}"))?;

    let mut cmd = Command::new(&crosvm);
    cmd.args(&args)
        .stdout(Stdio::from(stdout_file))
        .stderr(Stdio::from(stderr_file));
    cmd.env("OPENWSA_IME_PIPE", &ime_pipe);
    if display0_input {
        cmd.env("OPENWSA_MOUSE_PIPE", &mouse_pipe);
    }
    cmd.env(
        "OPENWSA_MIC_CAPTURE",
        if cfg.mic_capture { "1" } else { "0" },
    );
    if !cfg.host_ime {
        cmd.env("OPENWSA_IME_DISABLE", "1");
    }
    if cfg.game_mode {
        cmd.env("OPENWSA_GAME_MODE", "1");
    }
    if let Some(km) = &validated_keymap {
        cmd.env("OPENWSA_KEYMAP_JSON", km.to_json_summary());
    }
    if let Some(new_path) = build_child_path(&crosvm) {
        cmd.env("PATH", new_path);
    }

    let started = Instant::now();
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("启动 {} 失败：{e}", crosvm.display()))?;
    if cfg.game_mode {
        use std::os::windows::io::AsRawHandle;
        // SAFETY: `child` 为刚启动的子进程，调整其优先级为 HIGH_PRIORITY_CLASS 以配合游戏模式调度。
        unsafe {
            SetPriorityClass(child.as_raw_handle() as isize, HIGH_PRIORITY_CLASS);
        }
    }
    if let Some(fix) = initial_location {
        let pipe_loc = command_pipe.clone();
        thread::spawn(move || {
            for _ in 0..30 {
                thread::sleep(Duration::from_secs(2));
                let req = format!(
                    "{{\"op\":\"LOCATION_SET\",\"lat\":{:.6},\"lon\":{:.6},\"alt\":{:.2},\"accuracy\":{:.2}}}",
                    fix.lat, fix.lon, fix.alt, fix.accuracy
                );
                if commands::send_request(&pipe_loc, &req).is_ok() {
                    break;
                }
            }
        });
    }
    let vmm_pid = child.id();
    save_state(
        &state_root,
        &run_dir,
        vmm_pid,
        &control_pipe,
        &console_pipe,
        &command_pipe,
        debug_shell_pipe.as_deref(),
    );

    println!("openwsa：已启动 VMM (pid={vmm_pid})");
    println!("日志目录：{}", run_dir.display());
    println!("控制管道：{control_pipe}");

    let boot_token = format!("OWBOOT{}", &run_id[..8.min(run_id.len())]);
    // `--no-boot-probe` 时不去碰 ttyS0：crosvm 的串口命名管道只服务一个客户端，启动器
    // 连上以后外部工具（`tools/m0/console.py`）就连不进来，验收时没法在客机里跑命令。
    // 跳过探测时把串口整个让出去，启动探测与命令下发由外部工具完成。
    let mut console_handle = if cfg.boot_probe {
        match console::ConsoleHandle::connect(
            &console_pipe,
            run_dir.join("console-input.log"),
            boot_token.clone(),
            Duration::from_secs(60),
            Arc::clone(&stop_flag),
        ) {
            Ok(handle) => Some(handle),
            Err(err) => {
                // 串口只是 userdebug 回退通道（user 镜像没有 console shell）；连不上不该妨碍
                // 以客机代理为准的开机判定，--console-script 之类的串口功能降级为不可用。
                eprintln!("openwsa：连接串口控制台失败（{err}），继续以客机代理判定启动");
                None
            }
        }
    } else {
        None
    };

    let mut boot_seconds: Option<f64> = None;
    let mut boot_source = "";
    let mut display_sync_thread: Option<std::thread::JoinHandle<()>> = None;
    if cfg.boot_probe {
        // 开机判定以客机代理为准：轮询 bridge 落盘的最近一次 STATUS_REPORT（guest-status.json）。
        // 串口 getprop 只在串口上出现 userdebug/eng 的 console shell 提示符时才作为回退，
        // `user` 镜像（ro.debuggable=0）没有 console 服务，不会走串口探测。
        let boot = wait_for_boot(
            &run_dir,
            console_handle.as_mut(),
            started,
            Duration::from_secs(cfg.timeout_secs),
            &boot_token,
            &stop_flag,
        )
        .inspect_err(|_| {
            let _ = stop_via_pipe(&crosvm, &control_pipe);
        })?;
        boot_seconds = Some(boot.seconds);
        boot_source = boot.source.name();
        println!(
            "客机启动完成：{:.2}s（{}）",
            boot.seconds,
            boot.source.describe(&boot.build_type)
        );
        // 镜像身份（ADR-0025）：冻结版镜像在 STATUS_REPORT 里上报 `ro.openwsa.image.version`、
        // `ro.build.type` 与 `c2.openwsa.*` 解码组件；启动时打印一份，验收时不用再翻日志。
        let mut guest_agent_version: u64 = 0;
        if let Ok(status) = commands::query_status(&command_pipe) {
            if !status.image_version.is_empty() {
                println!("客机镜像版本：{}", status.image_version);
            }
            if !status.build_type.is_empty() {
                println!("客机构建类型：{}", status.build_type);
            }
            if !status.decoders.is_empty() {
                println!("客机解码组件：{}", status.decoders.join(", "));
            }
            if status.agent_version > 0 {
                println!("客机代理版本：v{}", status.agent_version);
            }
            guest_agent_version = status.agent_version;
        }
        if cfg.dpi.is_some() || cfg.auto_dpi || cfg.preset != DisplayPreset::Legacy {
            // DPI 走代理命令通道：写 Settings.Secure.DISPLAY_DENSITY_FORCED（与 wm density 等价）。
            // user 镜像没有串口 shell 也没有 su，这里不再有串口回退。
            match commands::apply_display_density(
                &command_pipe,
                effective_dpi,
                Duration::from_secs(15),
                &stop_flag,
            ) {
                Ok(()) => println!("openwsa：客机显示密度已设为 {effective_dpi} dpi"),
                Err(err) => eprintln!("openwsa：动态 DPI 下发失败：{err}"),
            }
        }
        // 相机：镜像里的外接镜头是 `exclusive_caps=1` 的 v4l2loopback，只有宿主推流之后
        // 才呈现为采集设备。默认按需（`openwsa camera stream`），`--camera-auto` 在启动
        // 完成后立刻打开，代价是物理摄像头指示灯常亮。
        if cfg.camera_auto {
            let (cam_w, cam_h) = cfg.camera_auto_size;
            auto_start_camera_stream(&command_pipe, &stop_flag, (cam_w, cam_h));
        } else {
            eprintln!(
                "openwsa：宿主摄像头未提供（未开启 --camera-auto）；客机相机应用看不到外接镜头时，\
                 先在宿主执行 `openwsa camera stream --format mjpg --size 1280x720`"
            );
        }
        // 代理升级询问放到最后：它会阻塞等 stdin，而启动完成时焦点通常在客机窗口上，
        // 实测停在 [y/N] 把后面的 DPI 与相机一起卡住（2026-12-09 16:33 那次）。
        maybe_prompt_agent_upgrade(&command_pipe, guest_agent_version, &stop_flag);

        // 窗口尺寸跟随（Windows Subsystem for Android 的行为）：拖动 crosvm 窗口后把
        // 客户区尺寸同步成客机分辨率，宿主就能 1:1 显示，界面保持物理大小、看到更多内容。
        if cfg.display_follow {
            display_sync_thread = Some(display_sync::spawn(
                display_sync::DisplaySyncConfig {
                    pid: vmm_pid,
                    command_pipe: command_pipe.clone(),
                    control_pipe: control_pipe.clone(),
                    crosvm: crosvm.clone(),
                    log_path: run_dir.join("display-sync.log"),
                },
                Arc::clone(&stop_flag),
            ));
        }
    }

    if let Some(secs) = boot_seconds {
        let metrics = format!(
            "boot_seconds={secs:.3}\nboot_source={boot_source}\nvmm_pid={vmm_pid}\ndisplay={}x{}@{effective_dpi}\ngpu={}\nwindow_mode={}\n",
            width,
            height,
            cfg.gpu.name(),
            cfg.window_mode.name()
        );
        let _ = fs::write(run_dir.join("boot-metrics.txt"), metrics);
    }

    // `--console-script`：启动完成后把追加到该文件的行写进 ttyS0（见 `spawn_console_script`）。
    let mut console_script_thread = None;
    if let (Some(path), Some(handle)) = (cfg.console_script.clone(), console_handle.as_ref())
        && let Ok(Some(writer)) = handle.clone_writer()
    {
        console_script_thread = Some(console::spawn_console_script(
            path,
            writer,
            Arc::clone(&stop_flag),
        ));
    }

    let mut final_exit = ExitCode::SUCCESS;
    if cfg.keep_running {
        println!(
            "openwsa：实例保持运行（命令管道 {command_pipe}），可用 `openwsa apps|launch|install|status` \
             操作客机，`openwsa stop` 或 Ctrl+C 结束。"
        );
    }

    if let Some(idle_secs) = cfg.stop_after_idle_secs {
        let deadline = Instant::now() + Duration::from_secs(idle_secs);
        while Instant::now() < deadline && !CONTROL_STOP_SIGNAL.load(Ordering::Relaxed) {
            if let Ok(Some(status)) = child.try_wait() {
                final_exit = ExitCode::from(status.code().unwrap_or(1) as u8);
                break;
            }
            thread::sleep(Duration::from_millis(100));
        }
        if let Err(err) = stop_via_pipe(&crosvm, &control_pipe) {
            eprintln!("openwsa：{err}");
            final_exit = ExitCode::from(1);
        }
    } else {
        println!("openwsa：运行中，关闭 Android 窗口或按 Ctrl+C 退出。");
        loop {
            if CONTROL_STOP_SIGNAL.load(Ordering::SeqCst) {
                println!("openwsa：收到退出信号，正在停止 VMM...");
                if let Err(err) = stop_via_pipe(&crosvm, &control_pipe) {
                    eprintln!("openwsa：{err}");
                    final_exit = ExitCode::from(1);
                }
                break;
            }
            match child.try_wait() {
                Ok(Some(status)) => {
                    if !status.success() {
                        final_exit = ExitCode::from(status.code().unwrap_or(1) as u8);
                    }
                    break;
                }
                Ok(None) => thread::sleep(Duration::from_millis(100)),
                Err(e) => {
                    let _ = e;
                    break;
                }
            }
        }
    }

    let status = wait_child_with_timeout(&mut child, Duration::from_secs(30));
    if let Ok(Some(exit_status)) = status
        && !exit_status.success()
    {
        final_exit = ExitCode::from(exit_status.code().unwrap_or(1) as u8);
    }
    stop_flag.store(true, Ordering::SeqCst);
    if let Some(handle) = display_sync_thread {
        let _ = handle.join();
    }
    if let Some(handle) = console_script_thread {
        let _ = handle.join();
    }
    if let Some(handle) = console_handle {
        handle.join();
    }
    host_bridge.shutdown();
    if let Some(handle) = sensors_thread {
        let _ = handle.join();
    }
    if let Some(handle) = logcat_thread {
        let _ = handle.join();
    }
    Ok(final_exit)
}

/// 启动探测完成后自动打开宿主摄像头视频流（`--camera-auto`）。
///
/// 时序：`CAMERA_STREAM_START` 让客机代理打开 `/dev/video10` 并启动写帧线程，代理写完
/// 首帧才置 `sys.openwsa.camera.stream=1`，`openwsa.rc` 再重启
/// `vendor.camera.provider-ext` 让 Camera2 枚举到设备。命令应答只代表写帧线程起来了，
/// 所以还要给首帧 + provider 重启留时间（3 秒）才认为摄像头可用。
///
/// 失败只打日志，不影响 VM 本身：物理摄像头不存在、被别的程序占用或驱动不支持 MJPEG
/// 时客机侧会回到“没有外接镜头”，用户仍可手动 `openwsa camera stream`。
///
/// `size` 同时是宿主 ffmpeg 的输出尺寸和客机能看到的唯一尺寸：`/dev/video10` 是
/// v4l2loopback，生产者 `VIDIOC_S_FMT` 成什么，驱动 `VIDIOC_ENUM_FRAMESIZES` 就只报
/// 那一档（未协商时给的是 CONTINUOUS 范围，而外接摄像头 HAL 只认 DISCRETE），
/// 所以客机相机应用的分辨率完全由这里决定。
fn auto_start_camera_stream(command_pipe: &str, stop: &AtomicBool, size: (u32, u32)) {
    // 客机 Camera2 只认 MJPEG/Z16，必须用 `mjpg`。
    //
    // 默认 1280x720（16:9）：宿主摄像头原生档，ffmpeg 不缩放；客机预览面是竖屏，
    // 16:9 铺满整宽且相机应用不会反复重开会话。1:1 的 960x960 仍是可选项，但实测会让
    // 应用每秒重开一次会话（`closeCamera` 45 次/50 秒）。
    let (width, height) = size;
    const FPS: u32 = 30;
    // 首帧写入 loopback + provider 重启的观察窗口。
    const READY_DELAY: Duration = Duration::from_secs(3);
    let req = format!(
        "{{\"op\":\"CAMERA_STREAM_START\",\"width\":{width},\"height\":{height},\"fps\":{FPS},\"format\":\"mjpg\",\"source\":\"host\"}}"
    );
    // 串口回退的开机路径（agent 还没连上命令管道）会让第一次请求报 broken pipe：
    // 等 20 秒，每 2 秒重试一次，只打一条等待提示。
    let mut reply = None;
    for attempt in 1..=10u32 {
        match commands::send_request(command_pipe, &req) {
            Ok(r) => {
                reply = Some(r);
                break;
            }
            Err(err) if attempt < 10 => {
                if attempt == 1 {
                    eprintln!(
                        "openwsa：自动开启摄像头：命令通道未就绪（{err}），等待客机代理连上…"
                    );
                }
                thread::sleep(Duration::from_secs(2));
            }
            Err(err) => {
                eprintln!("openwsa：自动开启摄像头失败（命令通道）：{err}");
                return;
            }
        }
    }
    let Some(reply) = reply else {
        return;
    };
    if bridge::extract_json_bool(&reply, "ok") == Some(false) {
        let err = bridge::extract_json_string(&reply, "error")
            .unwrap_or_else(|| reply.trim().to_string());
        eprintln!("openwsa：自动开启摄像头失败（宿主采集）：{err}");
        return;
    }
    let Some(id) = bridge::extract_json_u64(&reply, "command_id") else {
        eprintln!(
            "openwsa：自动开启摄像头失败：客机应答缺少 command_id（{}）",
            reply.trim()
        );
        return;
    };
    if let Err(err) =
        commands::wait_for_command_result(command_pipe, id, Duration::from_secs(20), stop)
    {
        eprintln!("openwsa：自动开启摄像头失败（客机未确认）：{err}");
        return;
    }
    thread::sleep(READY_DELAY);
    println!(
        "openwsa：已自动开启宿主摄像头流（{width}x{height}@{FPS} mjpg），客机相机应用可直接使用"
    );
}

fn maybe_prompt_agent_upgrade(command_pipe: &str, guest_version: u64, stop: &AtomicBool) {
    use std::io::{IsTerminal, Write};

    let Some(bundled) = apps::detect_bundled_agent() else {
        return;
    };
    if guest_version == 0 {
        // 客机代理还没上报版本（串口回退的开机路径会在代理连上之前就报“启动完成”，
        // 老代理也不报这个字段）。此时不能判断新旧，误报会卡在 [y/N] 上——而启动完成时
        // 焦点通常在客机窗口里，[y/N] 根本打不进去。
        println!(
            "openwsa：客机代理版本尚未上报，跳过升级询问（需要时执行 `openwsa install \"{}\"`）",
            bundled.apk_path.display()
        );
        return;
    }
    if bundled.version_code <= guest_version {
        return;
    }
    if !std::io::stdin().is_terminal() {
        println!(
            "openwsa：检测到新版客机代理 v{}（客机当前 v{}），可运行 `openwsa install \"{}\"` 升级",
            bundled.version_code,
            guest_version,
            bundled.apk_path.display()
        );
        return;
    }
    print!(
        "检测到新版客机代理 v{}（客机当前 v{}），是否立即安装升级？[y/N]（直接回车跳过；请先把焦点切回本终端） ",
        bundled.version_code, guest_version
    );
    let _ = std::io::stdout().flush();
    let mut answer = String::new();
    if std::io::stdin().read_line(&mut answer).is_err() {
        return;
    }
    let yes = matches!(answer.trim().to_ascii_lowercase().as_str(), "y" | "yes");
    if !yes {
        println!("已跳过客机代理升级。");
        return;
    }
    let req = format!(
        "{{\"op\":\"INSTALL_APK\",\"path\":{}}}",
        bridge::json_escape(&bundled.apk_path.to_string_lossy())
    );
    match commands::send_request(command_pipe, &req) {
        Ok(reply) => {
            if let Some(cmd_id) = bridge::extract_json_u64(&reply, "command_id") {
                println!("正在推送新版客机代理（命令 {cmd_id}）...");
                match commands::wait_for_command_result(
                    command_pipe,
                    cmd_id,
                    Duration::from_secs(45),
                    stop,
                ) {
                    Ok(()) => println!("openwsa：客机代理已升级至 v{}。", bundled.version_code),
                    Err(err) => eprintln!("openwsa：客机代理升级失败：{err}"),
                }
            } else {
                eprintln!("openwsa：客机代理升级请求未被受理：{reply}");
            }
        }
        Err(err) => eprintln!("openwsa：发送升级请求失败：{err}"),
    }
}

/// 轮询客机代理 `STATUS_REPORT` 落盘文件的间隔（`guest-status.json`）。
const BOOT_STATUS_POLL: Duration = Duration::from_millis(250);
/// 串口回退时写 `getprop sys.boot_completed` 探测的间隔（8250 输入侧会丢行，宁慢勿密）。
const BOOT_SERIAL_PROBE: Duration = Duration::from_millis(600);
/// 串口先看到启动标记时，再给代理一点时间，避免把来源误记成串口回退。
const SERIAL_BOOT_GRACE: Duration = Duration::from_millis(1000);

/// 开机判定来自客机代理还是串口回退。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BootSource {
    /// 客机代理 `STATUS_REPORT.boot_completed`（user 与 userdebug 都可用，主判定）。
    AgentStatusReport,
    /// 串口 `getprop sys.boot_completed`（仅 userdebug/eng：串口上有 `console` shell 提示符）。
    SerialConsoleFallback,
}

impl BootSource {
    fn name(self) -> &'static str {
        match self {
            Self::AgentStatusReport => "agent",
            Self::SerialConsoleFallback => "serial",
        }
    }

    fn describe(self, build_type: &str) -> String {
        match self {
            Self::AgentStatusReport if build_type.is_empty() => {
                "客机代理 STATUS_REPORT".to_string()
            }
            Self::AgentStatusReport => {
                format!("客机代理 STATUS_REPORT，build_type={build_type}")
            }
            Self::SerialConsoleFallback => "串口 getprop 回退（userdebug console）".to_string(),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
struct BootOutcome {
    seconds: f64,
    source: BootSource,
    /// 代理上报的 `ro.build.type`（串口回退时通常也已经拿到；未知时为空串）。
    build_type: String,
}

/// 读 bridge 落盘的最近一次 `STATUS_REPORT`：返回 `(boot_completed, build_type)`。
/// 文件还没出现（代理未连接）或正在被写时返回 `None`，下一轮再试。
fn read_guest_status(run_dir: &Path) -> Option<(bool, String)> {
    let text = fs::read_to_string(run_dir.join("guest-status.json")).ok()?;
    Some((
        bridge::extract_json_bool(&text, "boot_completed").unwrap_or(false),
        bridge::extract_json_string(&text, "build_type").unwrap_or_default(),
    ))
}

/// 等客机启动完成：优先客机代理的 `STATUS_REPORT.boot_completed`，串口只作 userdebug 回退。
///
/// 串口回退的启用条件不是镜像变体标志（media 目录里没有变体元数据），而是 ttyS0 上是否
/// 真的出现了 `console` shell 提示符：`user` 构建 `ro.debuggable=0`，init 不启动 console
/// 服务，串口上没有 shell、写了 getprop 也没人执行，因此不会误用回退通道。
fn wait_for_boot(
    run_dir: &Path,
    mut console: Option<&mut console::ConsoleHandle>,
    started: Instant,
    timeout: Duration,
    token: &str,
    stop: &AtomicBool,
) -> Result<BootOutcome, String> {
    let deadline = Instant::now() + timeout;
    let mut next_status_poll = Instant::now();
    let mut next_serial_probe = Instant::now();
    let mut agent_reported = false;
    let mut agent_build_type = String::new();
    let mut serial_shell_seen = false;
    let mut serial_probe_written = false;
    let mut serial_boot_at: Option<Instant> = None;

    loop {
        if stop.load(Ordering::Relaxed) {
            return Err("收到停止信号，终止等待客机启动".to_string());
        }
        let now = Instant::now();
        if now >= deadline {
            return Err(boot_timeout_message(
                timeout,
                agent_reported,
                &agent_build_type,
                serial_shell_seen,
                serial_probe_written,
            ));
        }

        if now >= next_status_poll {
            next_status_poll = now + BOOT_STATUS_POLL;
            if let Some((booted, build_type)) = read_guest_status(run_dir) {
                agent_reported = true;
                if !build_type.is_empty() {
                    agent_build_type = build_type;
                }
                if booted {
                    return Ok(BootOutcome {
                        seconds: started.elapsed().as_secs_f64(),
                        source: BootSource::AgentStatusReport,
                        build_type: agent_build_type,
                    });
                }
            }
        }

        if let Some(handle) = console.as_deref_mut() {
            serial_shell_seen |= handle.shell_seen();
            if serial_boot_at.is_none() && handle.booted() {
                serial_boot_at = Some(Instant::now());
            }
            if serial_shell_seen && now >= next_serial_probe {
                let _ = handle.send_boot_probe(token);
                serial_probe_written = true;
                next_serial_probe = now + BOOT_SERIAL_PROBE;
            }
        }

        // 串口先看到 boot_completed 时留一点宽限：正常情况下代理会在同一时刻上报，
        // 优先记成代理判定，串口仅作为代理不工作时真正兜底的来源。
        if let Some(at) = serial_boot_at
            && at.elapsed() >= SERIAL_BOOT_GRACE
        {
            return Ok(BootOutcome {
                seconds: started.elapsed().as_secs_f64(),
                source: BootSource::SerialConsoleFallback,
                build_type: agent_build_type,
            });
        }

        thread::sleep(Duration::from_millis(50));
    }
}

/// 启动等待超时的错误信息：说清代理是否上报过、串口回退是否可用，方便直接定位
/// `user` 镜像里代理没起来还是代理正常但系统卡在启动。
fn boot_timeout_message(
    timeout: Duration,
    agent_reported: bool,
    build_type: &str,
    serial_shell_seen: bool,
    serial_probe_written: bool,
) -> String {
    let mut message = format!("等待客机启动完成超时（{:.0}s）：", timeout.as_secs_f64());
    if agent_reported {
        message.push_str("客机代理已上报 STATUS_REPORT，但 boot_completed 一直为 false");
        if !build_type.is_empty() {
            message.push_str(&format!("（build_type={build_type}）"));
        }
    } else {
        message.push_str("没有收到客机代理的 STATUS_REPORT（代理未连接或服务没起来）");
    }
    if serial_shell_seen && serial_probe_written {
        message.push_str("；串口回退探测也没有看到 sys.boot_completed=1");
    } else if serial_shell_seen {
        message.push_str("；串口 console shell 已出现但还没写出探测");
    } else {
        message.push_str(
            "；串口上没有出现 console shell（user 构建符合预期：user 镜像没有串口 shell 和 su，\
             开机判定只能由代理完成）",
        );
    }
    message
}

fn wait_child_with_timeout(
    child: &mut std::process::Child,
    timeout: Duration,
) -> std::io::Result<Option<std::process::ExitStatus>> {
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(Some(status));
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            return Ok(child.wait().ok());
        }
        thread::sleep(Duration::from_millis(50));
    }
}

/// 只有带 `0030` 补丁的 crosvm 才认识 `OPENWSA_MOUSE_PIPE`，二进制里能找到这个标记。
fn crosvm_supports_mouse_bridge(crosvm: &Path) -> bool {
    const MARKER: &[u8] = b"OPENWSA_MOUSE_PIPE";
    std::fs::read(crosvm)
        .map(|bytes| bytes.windows(MARKER.len()).any(|window| window == MARKER))
        .unwrap_or(false)
}

fn run_crosvm_control(crosvm: &Path, args: &[String]) -> Result<String, String> {
    let mut cmd = Command::new(crosvm);
    cmd.args(args);
    if let Some(new_path) = build_child_path(crosvm) {
        cmd.env("PATH", new_path);
    }
    let output = cmd.output().map_err(|e| {
        format!(
            "执行 crosvm {} 失败：{e}",
            args.first().map(String::as_str).unwrap_or("")
        )
    })?;
    if output.status.success() {
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    } else {
        let stderr = String::from_utf8_lossy(&output.stderr);
        Err(format!(
            "crosvm {} 失败（{}）：{stderr}",
            args.first().map(String::as_str).unwrap_or(""),
            output.status
        ))
    }
}

fn stop_via_pipe(crosvm: &Path, control_pipe: &str) -> Result<(), String> {
    run_crosvm_control(crosvm, &["stop".to_string(), control_pipe.to_string()]).map(|_| ())
}

fn resolve_control_context(
    explicit_crosvm: Option<&Path>,
    explicit_pipe: Option<String>,
    log_dir: Option<&Path>,
) -> Result<(PathBuf, String), String> {
    let crosvm = resolve_crosvm(explicit_crosvm)?;
    let pipe = explicit_pipe
        .or_else(|| read_control_pipe_from_state(log_dir))
        .ok_or_else(|| "未指定 --control-pipe 且未找到运行状态文件".to_string())?;
    Ok((crosvm, pipe))
}

fn read_control_pipe_from_state(log_dir: Option<&Path>) -> Option<String> {
    read_state_value(log_dir, "control_pipe")
}

/// 从最近一次 `openwsa run` 写下的 `last-state.env` / `state.env` 里取 `key=` 的值。
///
/// 先找显式 `log_dir`，再找持久化配置目录、安装目录与仓库开发默认目录；
/// `control_pipe`、`command_pipe` 等管道名都靠它定位运行中的实例。
pub(crate) fn read_state_value(log_dir: Option<&Path>, key: &str) -> Option<String> {
    let prefix = format!("{key}=");
    let mut candidates = Vec::new();
    if let Some(dir) = log_dir {
        candidates.push(dir.join("last-state.env"));
        candidates.push(dir.join("state.env"));
    } else {
        let settings_path = tray::LauncherSettings::default_path();
        if settings_path.is_file() {
            let settings = tray::LauncherSettings::load(&settings_path);
            let cfg_log = settings.log_dir.trim();
            if !cfg_log.is_empty() {
                candidates.push(Path::new(cfg_log).join("last-state.env"));
            }
            let cfg_media = settings.media_dir.trim();
            if !cfg_media.is_empty() {
                candidates.push(Path::new(cfg_media).join("logs").join("last-state.env"));
            }
        }
        if let Some(dir) = exe_dir() {
            candidates.push(dir.join("logs").join("last-state.env"));
            candidates.push(dir.join("media").join("logs").join("last-state.env"));
        }
        if let Some(dir) = installed_data_dir() {
            candidates.push(dir.join("logs").join("last-state.env"));
            candidates.push(dir.join("media").join("logs").join("last-state.env"));
        }
        candidates.push(PathBuf::from("media").join("logs").join("last-state.env"));
    }
    if let Some(repo) = find_repo_root() {
        candidates.push(
            repo.join(".artifacts")
                .join("whp-digitalis")
                .join("logs")
                .join("last-state.env"),
        );
        candidates.push(
            repo.join(".artifacts")
                .join("whp-m2-final")
                .join("logs")
                .join("last-state.env"),
        );
        candidates.push(repo.join("media").join("logs").join("last-state.env"));
    }
    for path in candidates {
        if let Ok(text) = fs::read_to_string(&path) {
            for line in text.lines() {
                if let Some(value) = line.strip_prefix(prefix.as_str()) {
                    let trimmed = value.trim();
                    if !trimmed.is_empty() {
                        return Some(trimmed.to_string());
                    }
                }
            }
        }
    }
    None
}

pub fn stop(cfg: StopConfig) -> ExitCode {
    let (crosvm, pipe) = match resolve_control_context(
        cfg.crosvm.as_deref(),
        cfg.control_pipe,
        cfg.log_dir.as_deref(),
    ) {
        Ok(ctx) => ctx,
        Err(err) => {
            eprintln!("openwsa stop 失败：{err}");
            return ExitCode::from(2);
        }
    };
    match stop_via_pipe(&crosvm, &pipe) {
        Ok(()) => {
            println!("openwsa：已请求停止 {pipe}");
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("openwsa stop 失败：{err}");
            ExitCode::from(1)
        }
    }
}

/// `openwsa apps | launch | kill | install | status | focus | shortcuts`。
pub fn apps(cfg: AppConfig) -> ExitCode {
    apps::run(cfg)
}

pub fn balloon(cfg: BalloonConfig) -> ExitCode {
    let (crosvm, pipe) = match resolve_control_context(
        cfg.crosvm.as_deref(),
        cfg.control_pipe,
        cfg.log_dir.as_deref(),
    ) {
        Ok(ctx) => ctx,
        Err(err) => {
            eprintln!("openwsa balloon 失败：{err}");
            return ExitCode::from(2);
        }
    };
    let args = match cfg.action {
        BalloonAction::Stats => vec!["balloon_stats".to_string(), pipe],
        BalloonAction::SetMib(mib) => {
            let bytes = mib.saturating_mul(1024 * 1024);
            vec!["balloon".to_string(), bytes.to_string(), pipe]
        }
    };
    match run_crosvm_control(&crosvm, &args) {
        Ok(stdout) => {
            if !stdout.trim().is_empty() {
                print!("{stdout}");
            }
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("openwsa balloon 失败：{err}");
            ExitCode::from(1)
        }
    }
}

pub fn display(cfg: DisplayConfig) -> ExitCode {
    let (crosvm, pipe) = match resolve_control_context(
        cfg.crosvm.as_deref(),
        cfg.control_pipe,
        cfg.log_dir.as_deref(),
    ) {
        Ok(ctx) => ctx,
        Err(err) => {
            eprintln!("openwsa display 失败：{err}");
            return ExitCode::from(2);
        }
    };
    let args = match cfg.action {
        DisplayAction::List => vec!["gpu".to_string(), "list-displays".to_string(), pipe],
        DisplayAction::Add { width, height, dpi } => vec![
            "gpu".to_string(),
            "add-displays".to_string(),
            pipe,
            "--gpu-display".to_string(),
            format!("mode=windowed[{width},{height}],dpi=[{dpi},{dpi}]"),
        ],
        DisplayAction::Remove { display_ids } => {
            if display_ids.contains(&0) {
                eprintln!(
                    "openwsa display 失败：Display 0 为系统弹窗兜底主屏，不允许移除（ADR-0015）"
                );
                return ExitCode::from(2);
            }
            let mut v = vec!["gpu".to_string(), "remove-displays".to_string(), pipe];
            for id in display_ids {
                v.push("--display-id".to_string());
                v.push(id.to_string());
            }
            v
        }
    };
    match run_crosvm_control(&crosvm, &args) {
        Ok(stdout) => {
            if !stdout.trim().is_empty() {
                print!("{stdout}");
            }
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("openwsa display 失败：{err}");
            ExitCode::from(1)
        }
    }
}

pub fn snapshot(cfg: SnapshotConfig) -> ExitCode {
    let (crosvm, pipe) = match resolve_control_context(
        cfg.crosvm.as_deref(),
        cfg.control_pipe,
        cfg.log_dir.as_deref(),
    ) {
        Ok(ctx) => ctx,
        Err(err) => {
            eprintln!("openwsa snapshot 失败：{err}");
            return ExitCode::from(2);
        }
    };
    let mut args = vec![
        "snapshot".to_string(),
        "take".to_string(),
        cfg.path.to_string_lossy().into_owned(),
        pipe,
    ];
    if cfg.compress {
        args.push("--compress-memory".to_string());
    }
    let started = Instant::now();
    match run_crosvm_control(&crosvm, &args) {
        Ok(stdout) => {
            let ms = started.elapsed().as_millis();
            if !stdout.trim().is_empty() {
                print!("{stdout}");
            }
            println!(
                "openwsa snapshot：已保存至 {}（耗时 {} ms）",
                cfg.path.display(),
                ms
            );
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("openwsa snapshot 失败：{err}");
            ExitCode::from(1)
        }
    }
}

fn resolve_command_pipe_or_exit(
    command_pipe: Option<String>,
    log_dir: Option<&Path>,
    cmd_name: &str,
) -> Result<String, ExitCode> {
    command_pipe
        .or_else(|| read_state_value(log_dir, "command_pipe"))
        .ok_or_else(|| {
            eprintln!("openwsa {cmd_name} 失败：未指定 --command-pipe 且未找到运行状态文件");
            ExitCode::from(2)
        })
}

pub fn location(cfg: LocationConfig) -> ExitCode {
    let pipe =
        match resolve_command_pipe_or_exit(cfg.command_pipe, cfg.log_dir.as_deref(), "location") {
            Ok(p) => p,
            Err(code) => return code,
        };
    let req = match cfg.action {
        LocationAction::Clear => "{\"op\":\"LOCATION_CLEAR\"}".to_string(),
        LocationAction::SyncHost => match location::query_windows_location(8) {
            Ok(fix) => format!(
                "{{\"op\":\"LOCATION_SET\",\"lat\":{:.6},\"lon\":{:.6},\"alt\":{:.2},\"accuracy\":{:.2}}}",
                fix.lat, fix.lon, fix.alt, fix.accuracy
            ),
            Err(err) => {
                eprintln!("openwsa location 失败：{err}");
                return ExitCode::from(1);
            }
        },
        LocationAction::Set(spec) => match location::parse_location_spec(&spec) {
            Ok(fix) => format!(
                "{{\"op\":\"LOCATION_SET\",\"lat\":{:.6},\"lon\":{:.6},\"alt\":{:.2},\"accuracy\":{:.2}}}",
                fix.lat, fix.lon, fix.alt, fix.accuracy
            ),
            Err(err) => {
                eprintln!("openwsa location 失败：{err}");
                return ExitCode::from(2);
            }
        },
    };
    match commands::send_request(&pipe, &req) {
        Ok(resp) => {
            println!("{resp}");
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("openwsa location 失败：{err}");
            ExitCode::from(1)
        }
    }
}

pub fn camera(cfg: CameraConfig) -> ExitCode {
    match cfg.action {
        CameraAction::List => match camera::enumerate_cameras() {
            Ok(devices) => {
                println!("{}", camera::devices_to_json(&devices));
                ExitCode::SUCCESS
            }
            Err(err) => {
                eprintln!("openwsa camera list 失败：{err}");
                ExitCode::from(1)
            }
        },
        CameraAction::Push { image } => {
            let pipe = match resolve_command_pipe_or_exit(
                cfg.command_pipe,
                cfg.log_dir.as_deref(),
                "camera",
            ) {
                Ok(p) => p,
                Err(code) => return code,
            };
            let path = match image {
                Some(p) => p,
                None => {
                    let (name, bytes) = match camera::load_or_generate_frame(None) {
                        Ok(pair) => pair,
                        Err(err) => {
                            eprintln!("openwsa camera push 失败：{err}");
                            return ExitCode::from(1);
                        }
                    };
                    let tmp = env::temp_dir().join(name);
                    if let Err(err) = fs::write(&tmp, bytes) {
                        eprintln!("写出临时摄像头帧失败：{err}");
                        return ExitCode::from(1);
                    }
                    tmp
                }
            };
            let req = format!(
                "{{\"op\":\"CAMERA_PUSH\",\"path\":{},\"width\":1280,\"height\":720}}",
                bridge::json_escape(&path.to_string_lossy())
            );
            match commands::send_request(&pipe, &req) {
                Ok(resp) => {
                    println!("{resp}");
                    ExitCode::SUCCESS
                }
                Err(err) => {
                    eprintln!("openwsa camera push 失败：{err}");
                    ExitCode::from(1)
                }
            }
        }
        CameraAction::Stream {
            device,
            width,
            height,
            fps,
            format,
            source,
        } => {
            let pipe = match resolve_command_pipe_or_exit(
                cfg.command_pipe,
                cfg.log_dir.as_deref(),
                "camera",
            ) {
                Ok(p) => p,
                Err(code) => return code,
            };
            let req = format!(
                "{{\"op\":\"CAMERA_STREAM_START\",\"width\":{width},\"height\":{height},\"fps\":{fps},\"format\":{},\"source\":{}{}}}",
                bridge::json_escape(&format),
                bridge::json_escape(&source),
                device
                    .as_deref()
                    .filter(|d| !d.is_empty())
                    .map(|d| format!(",\"device\":{}", bridge::json_escape(d)))
                    .unwrap_or_default()
            );
            match commands::send_request(&pipe, &req) {
                Ok(resp) => {
                    println!("{resp}");
                    ExitCode::SUCCESS
                }
                Err(err) => {
                    eprintln!("openwsa camera stream 失败：{err}");
                    ExitCode::from(1)
                }
            }
        }
        CameraAction::Stop => {
            let pipe = match resolve_command_pipe_or_exit(
                cfg.command_pipe,
                cfg.log_dir.as_deref(),
                "camera",
            ) {
                Ok(p) => p,
                Err(code) => return code,
            };
            match commands::send_request(&pipe, "{\"op\":\"CAMERA_STREAM_STOP\"}") {
                Ok(resp) => {
                    println!("{resp}");
                    ExitCode::SUCCESS
                }
                Err(err) => {
                    eprintln!("openwsa camera stop 失败：{err}");
                    ExitCode::from(1)
                }
            }
        }
    }
}

pub fn video(cfg: VideoConfig) -> ExitCode {
    match cfg.action {
        VideoAction::List { codec } => {
            println!("{}", video::backends_json(codec));
            ExitCode::SUCCESS
        }
        VideoAction::Probe {
            codec,
            input,
            out_dir,
            backend,
            accel,
        } => match video::probe_file(codec, &input, out_dir.as_deref(), backend, accel) {
            Ok(report) => {
                println!("{}", report.to_json());
                ExitCode::SUCCESS
            }
            Err(err) => {
                eprintln!("openwsa video probe 失败：{err}");
                ExitCode::from(1)
            }
        },
    }
}

pub fn keymap_validate(cfg: KeymapValidateConfig) -> ExitCode {
    match keymap::KeymapProfile::load(&cfg.file, cfg.fair_mode) {
        Ok(profile) => {
            println!("{}", profile.to_json_summary());
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("openwsa keymap validate 失败：{err}");
            ExitCode::from(1)
        }
    }
}

pub fn run_tray(cfg: TrayConfig) -> ExitCode {
    let log_dir = cfg.log_dir.unwrap_or_else(|| {
        read_state_value(None, "run_dir")
            .and_then(|p| PathBuf::from(p).parent().map(Path::to_path_buf))
            .unwrap_or_else(|| PathBuf::from("."))
    });
    match tray::run_tray_loop(log_dir) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("openwsa tray 失败：{err}");
            ExitCode::from(1)
        }
    }
}

pub fn run_settings(cfg: SettingsConfig) -> ExitCode {
    let path = tray::LauncherSettings::default_path();
    let settings = tray::LauncherSettings::load(&path);
    if cfg.open_ui {
        crate::console::hide_owned_console();
        crate::init_dpi_awareness();
        crate::gui::run(crate::gui::GuiConfig {
            log_dir: None,
            initial_page: Some(crate::gui::Page::Settings),
        })
    } else {
        println!(
            "path={}\ncpus={}\nmem_mib={}\ndisplay={}\ndpi={}\ngpu={}\nwindow_mode={}\nfps={}\nmedia_dir={}\ncrosvm_path={}\nlog_dir={}\nmic_capture={}\ngame_mode={}",
            path.display(),
            settings.cpus,
            settings.mem_mib,
            settings.display,
            settings.dpi,
            settings.gpu,
            settings.window_mode,
            settings.fps,
            settings.media_dir,
            settings.crosvm_path,
            settings.log_dir,
            settings.mic_capture,
            settings.game_mode
        );
        ExitCode::SUCCESS
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_adds_pci_address_for_persistent_disk() {
        assert_eq!(
            normalize_block_spec(r"D:\img\persistent.cdisk"),
            r"D:\img\persistent.cdisk,pci-address=00:14.0"
        );
        assert_eq!(
            normalize_block_spec(r"D:\img\persistent.cdisk,pci-address=00:14.0"),
            r"D:\img\persistent.cdisk,pci-address=00:14.0"
        );
        assert_eq!(
            normalize_block_spec(r"D:\img\arm64probe.img,ro=true,pci-address=00:15.0"),
            r"D:\img\arm64probe.img,ro=true,pci-address=00:15.0"
        );
    }

    #[test]
    fn kernel_cmdline_switches_between_verbose_and_quiet_serial() {
        let raw = "printk.devkmsg=on audit=1 loglevel=7 earlycon=uart8250,io,0x3f8 console=hvc0 bootconfig";
        let quiet = build_kernel_cmdline(raw, true);
        assert!(!quiet.contains("loglevel=7"));
        assert!(!quiet.contains("earlycon="));
        assert!(!quiet.contains("console=hvc0"));
        assert!(quiet.contains("console=ttyS0 loglevel=4"));

        let verbose = build_kernel_cmdline(raw, false);
        assert!(verbose.contains("console=ttyS0 earlycon=uart8250,io,0x3f8"));
    }

    #[test]
    fn kernel_cmdline_always_allows_four_loopback_buffers() {
        // 外接摄像头 HAL 要 numVideoBuffers=4；模块默认 max_buffers=2 会让 REQBUFS 只回 2 个。
        let media = "printk.devkmsg=on v4l2loopback.exclusive_caps=1 v4l2loopback.video_nr=10";
        let cmdline = build_kernel_cmdline(media, false);
        assert_eq!(
            cmdline.matches("v4l2loopback.max_buffers=4").count(),
            1,
            "{cmdline}"
        );
        // 已经带上的媒体不再重复追加。
        let with_param =
            "v4l2loopback.exclusive_caps=1 v4l2loopback.video_nr=10 v4l2loopback.max_buffers=4";
        let cmdline = build_kernel_cmdline(with_param, false);
        assert_eq!(
            cmdline.matches("v4l2loopback.max_buffers=4").count(),
            1,
            "{cmdline}"
        );
    }

    fn temp_run_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "openwsa-boot-{name}-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn boot_wait_prefers_the_agent_status_report() {
        let dir = temp_run_dir("agent");
        let status_path = dir.join("guest-status.json");
        let writer = thread::spawn(move || {
            // 模拟代理：先报 boot_completed=false（此时镜像身份已可见），再报 true。
            thread::sleep(Duration::from_millis(100));
            fs::write(
                &status_path,
                "{\"boot_completed\":false,\"build_type\":\"userdebug\"}",
            )
            .unwrap();
            thread::sleep(Duration::from_millis(200));
            fs::write(
                &status_path,
                "{\"boot_completed\":true,\"build_type\":\"userdebug\"}",
            )
            .unwrap();
        });
        let stop = AtomicBool::new(false);
        let started = Instant::now();
        let outcome = wait_for_boot(
            &dir,
            None,
            started,
            Duration::from_secs(5),
            "OWBOOTtest",
            &stop,
        )
        .unwrap();
        writer.join().unwrap();
        assert_eq!(outcome.source, BootSource::AgentStatusReport);
        assert_eq!(outcome.build_type, "userdebug");
        assert!(outcome.seconds < 5.0);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn boot_wait_times_out_with_a_clear_error() {
        let dir = temp_run_dir("timeout");
        let stop = AtomicBool::new(false);
        let started = Instant::now();
        let err = wait_for_boot(
            &dir,
            None,
            started,
            Duration::from_millis(300),
            "OWBOOTtest",
            &stop,
        )
        .unwrap_err();
        assert!(err.contains("等待客机启动完成超时"), "{err}");
        assert!(err.contains("STATUS_REPORT"), "{err}");
        assert!(err.contains("user 构建"), "{err}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn boot_wait_aborts_on_the_stop_signal() {
        let dir = temp_run_dir("stop");
        let stop = AtomicBool::new(true);
        let started = Instant::now();
        let err = wait_for_boot(
            &dir,
            None,
            started,
            Duration::from_secs(5),
            "OWBOOTtest",
            &stop,
        )
        .unwrap_err();
        assert!(err.contains("停止信号"), "{err}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn boot_timeout_message_describes_both_channels() {
        let agent_missing = boot_timeout_message(Duration::from_secs(120), false, "", false, false);
        assert!(
            agent_missing.contains("没有收到客机代理"),
            "{agent_missing}"
        );
        assert!(agent_missing.contains("console shell"), "{agent_missing}");

        // userdebug 上串口 shell 出现过、也写了探测，但系统卡在启动。
        let serial_stuck =
            boot_timeout_message(Duration::from_secs(120), true, "userdebug", true, true);
        assert!(
            serial_stuck.contains("build_type=userdebug"),
            "{serial_stuck}"
        );
        assert!(serial_stuck.contains("串口回退探测"), "{serial_stuck}");
    }

    #[test]
    fn mouse_bridge_marker_detection() {
        let dir = std::env::temp_dir().join(format!("openwsa-mouse-marker-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let with = dir.join("with.exe");
        std::fs::write(&with, b"....OPENWSA_MOUSE_PIPE....").unwrap();
        let without = dir.join("without.exe");
        std::fs::write(&without, b"....crosvm....").unwrap();
        assert!(crosvm_supports_mouse_bridge(&with));
        assert!(!crosvm_supports_mouse_bridge(&without));
        assert!(!crosvm_supports_mouse_bridge(&dir.join("missing.exe")));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn media_dir_requires_all_four_boot_files() {
        let dir = temp_run_dir("media-check");
        assert!(!is_media_dir(&dir));
        for name in ["kernel", "initrd.img", "cmdline.txt"] {
            std::fs::write(dir.join(name), b"x").unwrap();
            assert!(!is_media_dir(&dir));
        }
        std::fs::write(dir.join("os.cdisk"), b"x").unwrap();
        assert!(is_media_dir(&dir));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn resolve_crosvm_reports_missing_explicit_path() {
        let err = resolve_crosvm(Some(Path::new(r"Z:\nonexistent\crosvm.exe"))).unwrap_err();
        assert!(err.contains("指定的 crosvm 不存在"), "{err}");
    }
}
