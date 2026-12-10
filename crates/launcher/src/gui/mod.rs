//! OpenWSA 图形化启动器主窗口（基于 `eframe` / `egui` + `glow` 立即模式渲染）。
//!
//! 相比旧版原生 Win32 控件拼接方案：
//! - 每帧完整重绘，从根本上消除切页时的 `BS_GROUPBOX` / `WS_CLIPCHILDREN` 画面残留
//! - 内置 Per-Monitor 高 DPI 缩放、Windows 11 浅色/深色主题切换与 Microsoft YaHei UI 字体
//! - 保留全部 7 大功能页（含组件下载与开箱引导）、异步后台事件总线、`.apk`/压缩包拖放与常驻系统托盘集成

pub mod backend;
mod pages;
mod prefs;
mod theme;
mod tray;

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::time::{Duration, Instant};

use eframe::egui::{
    self, Align, Align2, Button, CentralPanel, Color32, CornerRadius, FontId, Frame, Layout,
    Margin, Panel, RichText, Stroke, Vec2, ViewportBuilder, ViewportCommand,
};

use crate::components;
use crate::doctor;
use crate::setup;
use crate::vm::tray::LauncherSettings;

pub use backend::Backend;
use backend::{EventBus, InstanceSnapshot, TrayAction, UiEvent, VmRunState};
use pages::vm_state_colors;
use prefs::GuiPrefs;
use theme::{
    Palette, apply_style, install_windows_fonts, make_app_icon, primary_button, status_pill,
};
use tray::{TrayHandle, open_in_explorer};

const POLL_INTERVAL: Duration = Duration::from_secs(3);

/// 启动器左侧导航页面枚举。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Page {
    Dashboard = 0,
    Components = 1,
    Apps = 2,
    Settings = 3,
    Devices = 4,
    Doctor = 5,
    Logs = 6,
}

impl Page {
    pub const ALL: [Page; 7] = [
        Page::Dashboard,
        Page::Components,
        Page::Apps,
        Page::Settings,
        Page::Devices,
        Page::Doctor,
        Page::Logs,
    ];

    pub fn title(self) -> &'static str {
        match self {
            Page::Dashboard => "概览与控制",
            Page::Components => "组件与下载",
            Page::Apps => "应用管理",
            Page::Settings => "启动设置",
            Page::Devices => "设备与工具",
            Page::Doctor => "环境诊断",
            Page::Logs => "运行日志",
        }
    }

    pub fn subtitle(self) -> &'static str {
        match self {
            Page::Dashboard => "管理 OpenWSA 虚拟机生命周期与查看就绪状态",
            Page::Components => "从 GitHub Releases 下载运行时与系统镜像，或一键导入离线包",
            Page::Apps => "搜索、启动、停止客机应用或拖放安装 APK",
            Page::Settings => "配置 CPU、内存、渲染后端、路径与功能开关",
            Page::Devices => "气球内存、虚拟显示、摄像头、定位与快照工具",
            Page::Doctor => "检查 WHP 虚拟化、提交内存与 Vulkan 硬件渲染环境",
            Page::Logs => "实时查看启动器与子命令运行输出",
        }
    }

    pub fn icon(self) -> &'static str {
        match self {
            Page::Dashboard => "●",
            Page::Components => "↓",
            Page::Apps => "▦",
            Page::Settings => "◆",
            Page::Devices => "◈",
            Page::Doctor => "+",
            Page::Logs => "≡",
        }
    }

    pub fn from_index(idx: usize) -> Option<Self> {
        Self::ALL.get(idx).copied()
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "dashboard" | "home" => Some(Self::Dashboard),
            "components" | "downloads" | "download" | "setup" => Some(Self::Components),
            "apps" => Some(Self::Apps),
            "settings" => Some(Self::Settings),
            "devices" => Some(Self::Devices),
            "doctor" => Some(Self::Doctor),
            "logs" => Some(Self::Logs),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct GuiConfig {
    pub log_dir: Option<PathBuf>,
    pub initial_page: Option<Page>,
}

/// 界面内非阻塞确认弹窗类型。
#[derive(Clone, Debug)]
pub(crate) enum PendingDialog {
    MissingWhp(String),
    MissingCrosvm(String),
    MissingMedia(String),
    EnableWhp,
    UpgradeAgent {
        guest_version: u64,
        bundled_version: u64,
        apk_path: PathBuf,
    },
}

pub(crate) struct OpenWsaApp {
    pub bus: EventBus,
    pub backend: Backend,
    tray: TrayHandle,

    pub active_page: Page,
    pub dark_mode: bool,
    prefs: GuiPrefs,
    last_inner_size: Option<Vec2>,
    pending_size_since: Option<Instant>,

    pub settings_path: PathBuf,
    pub settings: LauncherSettings,
    pub settings_draft: LauncherSettings,
    pub override_log_dir: Option<PathBuf>,

    pub vm_state: VmRunState,
    pub snapshot: InstanceSnapshot,

    pub all_apps: Vec<(String, String)>,
    pub app_search: String,
    pub selected_app_pkg: Option<String>,

    pub host_summary: Option<doctor::HostSummary>,
    pub doctor_report: Option<doctor::Report>,
    pub doctor_text: String,

    pub release_info: Option<components::ReleaseInfo>,
    pub release_loading: bool,
    pub release_error: Option<String>,
    pub direct_download_url: String,
    pub component_progress: Option<components::InstallProgress>,
    pub component_last_result: Option<(bool, String)>,

    pub camera_devices: Vec<String>,
    pub selected_camera_idx: usize,
    pub dev_balloon_mib: String,
    pub dev_disp_spec: String,
    pub dev_disp_rm: String,
    pub dev_cam_size: String,
    pub dev_cam_fps: u32,
    pub dev_location: String,
    pub dev_snap_dir: String,
    pub dev_snap_compress: bool,
    pub device_output: String,

    pub log_lines: Vec<String>,
    pub log_filter: String,
    pub logs_autoscroll: bool,

    pub status_bar_text: String,
    pub pending_dialog: Option<PendingDialog>,
    prompted_agent_upgrade_version: Option<u64>,

    last_poll: Instant,
    force_exit: bool,
}

impl OpenWsaApp {
    fn new(cc: &eframe::CreationContext<'_>, cfg: GuiConfig, prefs: GuiPrefs) -> Self {
        install_windows_fonts(&cc.egui_ctx);
        let dark_mode = prefs.dark_mode;
        apply_style(&cc.egui_ctx, dark_mode);

        let settings_path = LauncherSettings::default_path();
        let (settings, is_first_run, init_notes) =
            setup::load_or_auto_init_settings(&settings_path);
        let active_page = cfg.initial_page.unwrap_or(Page::Dashboard);

        let bus = EventBus::new(Some(cc.egui_ctx.clone()));
        let backend = Backend::new(bus.clone());
        let tray = TrayHandle::spawn(bus.clone());

        let initial_status_bar = if is_first_run {
            format!(
                "✓ 首次运行：已根据本机硬件自动生成推荐配置（{} 核 / {} MiB / {}）",
                settings.cpus, settings.mem_mib, settings.gpu
            )
        } else {
            "就绪 · 支持拖放 .apk 安装应用，或拖放 .zip / crosvm.exe 导入运行组件".to_string()
        };

        let app = Self {
            bus,
            backend,
            tray,
            active_page,
            dark_mode,
            prefs,
            last_inner_size: prefs.window_size,
            pending_size_since: None,
            settings_path,
            settings_draft: settings.clone(),
            settings,
            override_log_dir: cfg.log_dir,
            vm_state: VmRunState::Stopped,
            snapshot: InstanceSnapshot::default(),
            all_apps: Vec::new(),
            app_search: String::new(),
            selected_app_pkg: None,
            host_summary: None,
            doctor_report: None,
            doctor_text: String::new(),
            release_info: None,
            release_loading: false,
            release_error: None,
            direct_download_url: String::new(),
            component_progress: None,
            component_last_result: None,
            camera_devices: Vec::new(),
            selected_camera_idx: 0,
            dev_balloon_mib: "2048".into(),
            dev_disp_spec: "1280x720@240".into(),
            dev_disp_rm: "1".into(),
            dev_cam_size: "640x480".into(),
            dev_cam_fps: 30,
            dev_location: "31.2304,121.4737".into(),
            dev_snap_dir: String::new(),
            dev_snap_compress: false,
            device_output: String::new(),
            log_lines: Vec::new(),
            log_filter: String::new(),
            logs_autoscroll: true,
            status_bar_text: initial_status_bar,
            pending_dialog: None,
            prompted_agent_upgrade_version: None,
            last_poll: Instant::now(),
            force_exit: false,
        };

        app.bus.log("OpenWSA 图形化启动器已就绪");
        if is_first_run {
            app.bus.log(format!(
                "首次运行，已自动初始化配置至 {}",
                app.settings_path.display()
            ));
            for note in &init_notes {
                app.bus.log(format!("  {note}"));
            }
        }
        app.backend.run_doctor();
        app.backend.poll_status(app.effective_log_dir());
        app.backend.refresh_cameras();
        app
    }

    pub fn effective_log_dir(&self) -> Option<PathBuf> {
        if let Some(d) = &self.override_log_dir {
            return Some(d.clone());
        }
        let s = self.settings.log_dir.trim();
        if s.is_empty() {
            None
        } else {
            Some(PathBuf::from(s))
        }
    }

    pub fn append_log_dir_arg(&self, args: &mut Vec<String>) {
        if let Some(dir) = self.effective_log_dir() {
            args.push("--log-dir".into());
            args.push(dir.to_string_lossy().into_owned());
        }
    }

    pub fn set_status_bar(&mut self, text: impl Into<String>) {
        self.status_bar_text = text.into();
    }

    /// 把当前主题与窗口尺寸写回 `gui.toml`（切换主题时立即写，退出时再写一次尺寸）。
    fn save_prefs(&mut self) {
        self.prefs.dark_mode = self.dark_mode;
        self.prefs.window_size = self.last_inner_size;
        if let Err(err) = self.prefs.save_to(&prefs::default_path()) {
            self.bus.log(format!("保存窗口偏好失败：{err}"));
        }
    }

    pub fn switch_page(&mut self, page: Page) {
        if self.active_page == page {
            return;
        }
        self.active_page = page;
        if page == Page::Apps && self.all_apps.is_empty() {
            self.backend.refresh_apps(self.effective_log_dir());
        }
    }

    pub fn install_apk_path(&mut self, path: &Path) {
        let mut args = vec!["install".to_string(), path.to_string_lossy().into_owned()];
        self.append_log_dir_arg(&mut args);
        self.set_status_bar(format!("正在安装 APK：{}", path.display()));
        self.backend
            .run_cli_async("安装 APK", args, Some(self.effective_log_dir()));
    }

    pub fn launch_app_pkg(&mut self, pkg: &str, independent_window: bool) {
        let mut args = vec!["launch".into(), pkg.to_string()];
        if independent_window {
            args.push("--window".into());
        }
        self.append_log_dir_arg(&mut args);
        let title = if independent_window {
            format!("独立窗口启动 {pkg}")
        } else {
            format!("启动应用 {pkg}")
        };
        self.backend.run_cli_async(title, args, None);
    }

    pub fn action_browse_and_install_apk(&mut self) {
        if let Some(apk) = rfd::FileDialog::new()
            .set_title("选择要安装的 Android APK 文件")
            .add_filter("Android 安装包", &["apk"])
            .pick_file()
        {
            self.install_apk_path(&apk);
        }
    }

    pub fn action_sync_shortcuts(&mut self) {
        let mut args = vec!["shortcuts".into()];
        self.append_log_dir_arg(&mut args);
        self.backend
            .run_cli_async("同步开始菜单快捷方式", args, None);
    }

    fn validate_and_normalize_draft(&self) -> Result<LauncherSettings, String> {
        let mut s = self.settings_draft.clone();
        s.dpi = s.dpi.trim().to_string();
        if s.dpi.is_empty() {
            s.dpi = "auto".to_string();
        } else if !s.dpi.eq_ignore_ascii_case("auto") {
            let n = s
                .dpi
                .parse::<u32>()
                .map_err(|_| format!("DPI 格式无效：'{}'（应为 auto 或 72..1000）", s.dpi))?;
            if !(72..=1000).contains(&n) {
                return Err(format!("DPI 范围应为 72..1000，当前为 {n}"));
            }
        }
        s.media_dir = s.media_dir.trim().to_string();
        s.crosvm_path = s.crosvm_path.trim().to_string();
        s.log_dir = s.log_dir.trim().to_string();
        s.keymap_path = s.keymap_path.trim().to_string();
        s.restore_snapshot = s.restore_snapshot.trim().to_string();
        s.share_dirs = s.share_dirs.trim().to_string();
        s.release_repo = components::effective_repo(&s.release_repo);
        s.release_mirror = s.release_mirror.trim().to_string();
        Ok(s)
    }

    pub fn action_save_settings(&mut self) {
        match self.validate_and_normalize_draft() {
            Ok(new_settings) => match new_settings.save(&self.settings_path) {
                Ok(()) => {
                    self.settings = new_settings.clone();
                    self.settings_draft = new_settings;
                    self.bus
                        .log(format!("已保存启动配置至 {}", self.settings_path.display()));
                    self.set_status_bar("✓ 启动配置已保存");
                }
                Err(err) => self.set_status_bar(format!("⚠ 保存失败：{err}")),
            },
            Err(err) => self.set_status_bar(format!("⚠ 配置校验失败：{err}")),
        }
    }

    pub fn action_autoconfig_settings(&mut self) {
        let host = self
            .host_summary
            .clone()
            .unwrap_or_else(doctor::probe_host_summary);
        let readiness = setup::evaluate_readiness(host, None, None);
        let (recommended, notes) = setup::recommend_settings(
            &readiness.host,
            readiness.crosvm_path.as_deref(),
            readiness.media_dir.as_deref(),
            readiness.gfxstream_dll.is_some(),
        );
        self.settings_draft = recommended.clone();
        self.bus.log("已按本机硬件生成推荐配置：");
        for note in &notes {
            self.bus.log(format!("  {note}"));
        }
        self.set_status_bar(format!(
            "✓ 已填充推荐配置（{} 核 / {} MiB / {}），点击「保存配置」生效",
            recommended.cpus, recommended.mem_mib, recommended.gpu
        ));
    }

    pub fn action_reset_settings(&mut self) {
        self.settings = LauncherSettings::default();
        self.settings_draft = self.settings.clone();
        let _ = self.settings.save(&self.settings_path);
        self.set_status_bar("✓ 已恢复默认配置");
    }

    pub fn action_start_vm(&mut self) {
        if self.snapshot.connected {
            self.set_status_bar("⚠ 检测到已有运行中的 OpenWSA 实例");
            return;
        }
        match self.validate_and_normalize_draft() {
            Ok(cur) => {
                self.settings = cur.clone();
                self.settings_draft = cur;
                if let Err(err) = self.settings.save(&self.settings_path) {
                    self.bus
                        .log(format!("保存配置失败（继续按当前配置启动）：{err}"));
                }
            }
            Err(err) => {
                self.set_status_bar(format!("⚠ 启动前配置校验失败：{err}"));
                return;
            }
        }
        if let Some(whp_status_text) = self
            .host_summary
            .as_ref()
            .filter(|h| !h.whp_available)
            .map(|h| h.whp_status_text.clone())
        {
            self.bus
                .log(format!("启动预检失败：WHP 不可用（{whp_status_text}）"));
            self.set_status_bar("⚠ WHP 虚拟化平台未就绪，请先启用后重启");
            self.pending_dialog = Some(PendingDialog::MissingWhp(whp_status_text));
            return;
        }
        let explicit_crosvm = (!self.settings.crosvm_path.trim().is_empty())
            .then(|| Path::new(self.settings.crosvm_path.trim()));
        if let Err(err) = crate::vm::resolve_crosvm(explicit_crosvm) {
            self.bus.log(format!("启动预检失败：{err}"));
            self.set_status_bar(format!("⚠ {err}"));
            self.pending_dialog = Some(PendingDialog::MissingCrosvm(err));
            return;
        }
        let explicit_media = (!self.settings.media_dir.trim().is_empty())
            .then(|| Path::new(self.settings.media_dir.trim()));
        if crate::vm::detect_media_dir(explicit_media).is_none() {
            let msg = "未找到有效的 OpenWSA 镜像目录（需含 kernel / initrd.img / cmdline.txt / os.cdisk）";
            self.bus.log(format!("启动预检失败：{msg}"));
            self.set_status_bar(format!("⚠ {msg}"));
            self.pending_dialog = Some(PendingDialog::MissingMedia(msg.to_string()));
            return;
        }
        let mut run_settings = self.settings.clone();
        if let Some(dir) = self.effective_log_dir() {
            run_settings.log_dir = dir.to_string_lossy().into_owned();
        }
        self.set_status_bar("正在启动 OpenWSA 实例...");
        self.backend.start_vm(run_settings);
    }

    pub fn action_stop_vm(&mut self) {
        self.set_status_bar("正在发送优雅停止请求...");
        self.backend.stop_vm(self.effective_log_dir());
    }

    pub fn action_open_log_dir(&self) {
        let dir = self
            .effective_log_dir()
            .or_else(|| {
                let m = self.settings.media_dir.trim();
                (!m.is_empty()).then(|| PathBuf::from(m).join("logs"))
            })
            .or_else(|| self.settings_path.parent().map(Path::to_path_buf))
            .unwrap_or_else(std::env::temp_dir);
        if !dir.exists() {
            let _ = std::fs::create_dir_all(&dir);
        }
        open_in_explorer(&dir);
    }

    pub fn action_open_install_dir(&self) {
        let dir = components::install_root_dir();
        if !dir.exists() {
            let _ = std::fs::create_dir_all(&dir);
        }
        open_in_explorer(&dir);
    }

    pub fn action_open_url(&mut self, url: &str) {
        match components::open_url_in_browser(url) {
            Ok(()) => {
                self.bus.log(format!("已在浏览器打开：{url}"));
                self.set_status_bar(format!("已在浏览器打开 {url}"));
            }
            Err(err) => {
                self.bus.log(format!("打开链接失败：{err}"));
                self.set_status_bar(format!("⚠ {err}"));
            }
        }
    }

    pub fn persist_release_source(&mut self) {
        let repo = components::effective_repo(&self.settings_draft.release_repo);
        let mirror = self.settings_draft.release_mirror.trim().to_string();
        self.settings_draft.release_repo = repo.clone();
        self.settings_draft.release_mirror = mirror.clone();
        if self.settings.release_repo != repo || self.settings.release_mirror != mirror {
            self.settings.release_repo = repo;
            self.settings.release_mirror = mirror;
            let _ = self.settings.save(&self.settings_path);
        }
    }

    pub fn action_check_releases(&mut self) {
        if self.release_loading {
            return;
        }
        self.persist_release_source();
        self.release_loading = true;
        self.release_error = None;
        let repo = self.settings.release_repo.clone();
        self.set_status_bar(format!("正在查询 GitHub Releases ({repo})..."));
        self.backend.fetch_latest_release(repo);
    }

    pub fn action_download_asset(&mut self, url: &str, expected_size: Option<u64>, label: &str) {
        self.persist_release_source();
        let resolved_url = components::apply_mirror(url.trim(), &self.settings.release_mirror);
        self.component_last_result = None;
        self.set_status_bar(format!("正在下载 {label}..."));
        self.backend
            .download_and_install_component(resolved_url, expected_size, label.to_string());
    }

    pub fn action_download_direct_url(&mut self) {
        let raw = self.direct_download_url.trim().to_string();
        if raw.is_empty() {
            self.set_status_bar("⚠ 请先粘贴组件压缩包或 crosvm.exe 的下载链接");
            return;
        }
        self.action_download_asset(&raw, None, "自定义直链组件包");
    }

    pub fn action_import_component_path(&mut self, path: &Path) {
        self.component_last_result = None;
        let label = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("本地组件")
            .to_string();
        self.set_status_bar(format!("正在导入 {label}..."));
        self.backend
            .import_local_component(path.to_path_buf(), label);
    }

    pub fn action_browse_import_archive(&mut self) {
        if let Some(file) = rfd::FileDialog::new()
            .set_title("选择 OpenWSA 整合包、VMM 包或镜像压缩包")
            .add_filter(
                "组件压缩包或可执行文件",
                &["zip", "gz", "tgz", "xz", "tar", "7z", "exe", "dll"],
            )
            .pick_file()
        {
            self.switch_page(Page::Components);
            self.action_import_component_path(&file);
        }
    }

    pub fn action_browse_import_crosvm(&mut self) {
        if let Some(file) = rfd::FileDialog::new()
            .set_title("选择 crosvm.exe（将自动部署到 OpenWSA 安装目录）")
            .add_filter("crosvm 可执行文件", &["exe"])
            .pick_file()
        {
            self.switch_page(Page::Components);
            self.action_import_component_path(&file);
        }
    }

    pub fn action_browse_import_media_dir(&mut self) {
        if let Some(dir) = rfd::FileDialog::new()
            .set_title("选择已解压的 Android 系统镜像目录（含 kernel / os.cdisk 等）")
            .pick_folder()
        {
            self.switch_page(Page::Components);
            self.action_import_component_path(&dir);
        }
    }

    fn drain_events(&mut self, ctx: &egui::Context) {
        for ev in self.bus.drain() {
            match ev {
                UiEvent::LogLine(line) => {
                    self.log_lines.push(line);
                    if self.log_lines.len() > 2000 {
                        let drain = self.log_lines.len() - 1500;
                        self.log_lines.drain(0..drain);
                    }
                }
                UiEvent::VmStateChanged(st) => {
                    if self.vm_state != st {
                        self.vm_state = st;
                        self.tray
                            .set_tooltip(&format!("OpenWSA 启动器 - {}", st.label()));
                        // 标题栏同步运行状态，最小化到托盘后从任务栏也能分辨是否在跑。
                        ctx.send_viewport_cmd(ViewportCommand::Title(format!(
                            "OpenWSA 启动器 - {}",
                            st.label()
                        )));
                    }
                }
                UiEvent::StatusUpdated(snap) => {
                    let newly_booted = !self.snapshot.boot_completed && snap.boot_completed;
                    let check_upgrade = snap.connected && snap.boot_completed;
                    let guest_ver = snap.agent_version;
                    self.snapshot = snap;
                    if newly_booted {
                        self.backend.refresh_apps(self.effective_log_dir());
                    }
                    if check_upgrade
                        && let Some(bundled) = crate::vm::apps::detect_bundled_agent()
                        && bundled.version_code > guest_ver
                        && self.prompted_agent_upgrade_version != Some(bundled.version_code)
                        && self.pending_dialog.is_none()
                    {
                        self.prompted_agent_upgrade_version = Some(bundled.version_code);
                        self.pending_dialog = Some(PendingDialog::UpgradeAgent {
                            guest_version: guest_ver,
                            bundled_version: bundled.version_code,
                            apk_path: bundled.apk_path,
                        });
                    }
                }
                UiEvent::AppsUpdated(res) => match res {
                    Ok(list) => {
                        // 客机返回的顺序取决于安装时间；按显示名排序，长列表里更好找人。
                        let mut list = list;
                        sort_app_list(&mut list);
                        let count = list.len();
                        self.all_apps = list;
                        if let Some(sel) = &self.selected_app_pkg
                            && !self.all_apps.iter().any(|(_, pkg)| pkg == sel)
                        {
                            self.selected_app_pkg = None;
                        }
                        self.set_status_bar(format!("✓ 已加载 {count} 个客机应用"));
                    }
                    Err(err) => {
                        self.set_status_bar(format!("⚠ 获取应用列表失败：{err}"));
                    }
                },
                UiEvent::DoctorUpdated(report, host) => {
                    self.doctor_text = doctor::render::format_report(&report);
                    self.doctor_report = Some(report);
                    self.host_summary = Some(host);
                }
                UiEvent::CamerasUpdated(res) => match res {
                    Ok(devs) => {
                        let n = devs.len();
                        self.camera_devices = devs;
                        if self.selected_camera_idx > self.camera_devices.len() {
                            self.selected_camera_idx = 0;
                        }
                        self.set_status_bar(format!("已枚举 {n} 个 Windows 摄像头设备"));
                    }
                    Err(err) => {
                        self.set_status_bar(format!("⚠ 枚举摄像头失败：{err}"));
                    }
                },
                UiEvent::ActionOutput { title, ok, output } => {
                    self.device_output = format!(
                        "=== {title}（{}）===\n{output}",
                        if ok { "成功" } else { "失败" }
                    );
                }
                UiEvent::Toast { ok, message } => {
                    let prefix = if ok { "✓ " } else { "⚠ " };
                    self.set_status_bar(format!("{prefix}{message}"));
                }
                UiEvent::ReleaseFetched(res) => {
                    self.release_loading = false;
                    match res {
                        Ok(info) => {
                            let count = info.assets.len();
                            let tag = info.tag_name.clone();
                            self.bus.log(format!(
                                "已获取 {} 最新发布 {tag}（共 {count} 个附件）",
                                info.repo
                            ));
                            self.set_status_bar(format!(
                                "✓ 已获取版本 {tag}（{count} 个可下载附件）"
                            ));
                            self.release_error = None;
                            self.release_info = Some(info);
                        }
                        Err(err) => {
                            self.bus.log(format!("查询 GitHub Releases 失败：{err}"));
                            self.set_status_bar("⚠ 未获取到 GitHub Release，可导入本地离线包");
                            self.release_error = Some(err);
                        }
                    }
                }
                UiEvent::ComponentProgress(prog) => {
                    self.set_status_bar(format!("{}：{}", prog.stage.label(), prog.detail));
                    self.component_progress = Some(prog);
                }
                UiEvent::ComponentInstallFinished(res) => {
                    self.component_progress = None;
                    match res {
                        Ok(summary) => {
                            for note in &summary.notes {
                                self.bus.log(format!("[组件] {note}"));
                            }
                            // 若设置中原本留着失效的手动路径，自动切回新部署好的安装目录，避免遮挡自动探测。
                            let mut changed = false;
                            if let Some(p) = &summary.crosvm_installed {
                                let cur = self.settings.crosvm_path.trim();
                                if !cur.is_empty() && !Path::new(cur).is_file() {
                                    let val = p.to_string_lossy().into_owned();
                                    self.settings.crosvm_path = val.clone();
                                    self.settings_draft.crosvm_path = val;
                                    changed = true;
                                }
                            }
                            if let Some(p) = &summary.media_installed {
                                let cur = self.settings.media_dir.trim();
                                if !cur.is_empty() && !crate::vm::is_media_dir(Path::new(cur)) {
                                    let val = p.to_string_lossy().into_owned();
                                    self.settings.media_dir = val.clone();
                                    self.settings_draft.media_dir = val;
                                    changed = true;
                                }
                            }
                            if changed {
                                let _ = self.settings.save(&self.settings_path);
                            }
                            let brief = summary.short_summary();
                            self.component_last_result =
                                Some((true, format!("{brief}\n{}", summary.notes.join("\n"))));
                            self.set_status_bar(format!("✓ {brief}"));
                            self.backend.run_doctor();
                        }
                        Err(err) => {
                            self.bus.log(format!("[组件] 失败：{err}"));
                            self.component_last_result = Some((false, err.clone()));
                            self.set_status_bar(format!("⚠ 组件获取失败：{err}"));
                        }
                    }
                }
                UiEvent::TrayAction(action) => match action {
                    TrayAction::ShowWindow => {
                        ctx.send_viewport_cmd(ViewportCommand::Visible(true));
                        ctx.send_viewport_cmd(ViewportCommand::Minimized(false));
                        ctx.send_viewport_cmd(ViewportCommand::Focus);
                    }
                    TrayAction::StartVm => self.action_start_vm(),
                    TrayAction::StopVm => self.action_stop_vm(),
                    TrayAction::SyncShortcuts => self.action_sync_shortcuts(),
                    TrayAction::Exit => {
                        self.force_exit = true;
                        ctx.send_viewport_cmd(ViewportCommand::Close);
                    }
                },
            }
        }
    }

    /// 全局快捷键：`Ctrl+1..7` 切换页面、`F5` 刷新实例状态（设置页的 `Ctrl+S` 由保存栏处理）。
    fn handle_shortcuts(&mut self, ctx: &egui::Context) {
        if self.pending_dialog.is_some() {
            return;
        }
        const PAGE_KEYS: [egui::Key; 7] = [
            egui::Key::Num1,
            egui::Key::Num2,
            egui::Key::Num3,
            egui::Key::Num4,
            egui::Key::Num5,
            egui::Key::Num6,
            egui::Key::Num7,
        ];
        let mut jump = None;
        let mut refresh = false;
        ctx.input(|i| {
            if i.modifiers.command {
                for (idx, key) in PAGE_KEYS.iter().enumerate() {
                    if i.key_pressed(*key) {
                        jump = Page::from_index(idx);
                    }
                }
            }
            refresh = i.key_pressed(egui::Key::F5);
        });
        if let Some(page) = jump {
            self.switch_page(page);
        }
        if refresh {
            self.set_status_bar("正在刷新实例状态...");
            self.backend.poll_status(self.effective_log_dir());
        }
    }

    fn handle_dropped_files(&mut self, ctx: &egui::Context) {
        let dropped = ctx.input(|i| i.raw.dropped_files.clone());
        for file in dropped {
            let path = file.path();
            if path.as_os_str().is_empty() {
                continue;
            }
            let is_apk = path
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("apk"));
            let file_name_lower = path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            let is_component = components::is_supported_archive(path)
                || file_name_lower == "crosvm.exe"
                || file_name_lower == "gfxstream_backend.dll"
                || (path.is_dir() && crate::vm::is_media_dir(path));
            if is_apk {
                // 与界面上的「安装 APK...」保持一致：客机代理未连上时直接说明原因。
                if self.vm_state == VmRunState::Running || self.snapshot.connected {
                    self.install_apk_path(path);
                } else {
                    self.set_status_bar("⚠ 安装 APK 需要先启动 OpenWSA 实例");
                }
            } else if is_component {
                self.switch_page(Page::Components);
                self.action_import_component_path(path);
            } else {
                self.set_status_bar(format!(
                    "已忽略不支持的拖放文件：{}",
                    path.file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or("未知文件")
                ));
            }
        }
    }

    fn render_drag_overlay(&self, ctx: &egui::Context, p: &Palette) {
        let hovering = ctx.input(|i| !i.raw.hovered_files.is_empty());
        if !hovering {
            return;
        }
        let rect = ctx.content_rect();
        let painter = ctx.layer_painter(egui::LayerId::new(
            egui::Order::Foreground,
            egui::Id::unique("apk_drop_overlay"),
        ));
        painter.rect_filled(rect, 0.0, Color32::from_black_alpha(150));
        let box_rect = rect.shrink2(Vec2::new(rect.width() * 0.2, rect.height() * 0.3));
        painter.rect(
            box_rect,
            CornerRadius::same(12),
            p.card_bg,
            Stroke::new(2.0, p.accent),
            egui::StrokeKind::Inside,
        );
        painter.text(
            box_rect.center(),
            Align2::CENTER_CENTER,
            "释放 .apk 安装应用，或释放 .zip / crosvm.exe 导入运行组件",
            FontId::proportional(19.0),
            p.accent_text,
        );
    }

    fn render_pending_dialog(&mut self, ctx: &egui::Context, p: &Palette) {
        let Some(dialog) = self.pending_dialog.clone() else {
            return;
        };
        let (title, body, confirm_label, secondary_label) = match &dialog {
            PendingDialog::MissingWhp(detail) => (
                "需要启用 Windows 虚拟机监控程序平台",
                format!(
                    "检测到 Windows Hypervisor Platform (WHP) 尚未就绪：\n{detail}\n\n是否前往「环境诊断」页面一键启用 WHP（需要管理员权限，启用后需重启电脑）？"
                ),
                "前往环境诊断",
                None,
            ),
            PendingDialog::MissingCrosvm(err) => (
                "缺少运行组件 crosvm.exe",
                format!(
                    "{err}\n\n推荐前往「组件与下载」在线获取或一键导入离线包，也可去「启动设置」手动指定本机路径。"
                ),
                "前往组件与下载",
                Some("手动选择路径"),
            ),
            PendingDialog::MissingMedia(msg) => (
                "缺少 Android 系统镜像",
                format!(
                    "{msg}\n\n推荐前往「组件与下载」在线获取或一键导入镜像包，也可去「启动设置」手动选择目录。"
                ),
                "前往组件与下载",
                Some("手动选择目录"),
            ),
            PendingDialog::EnableWhp => (
                "启用 Windows Hypervisor Platform",
                "将请求管理员权限打开 PowerShell 并启用「Windows 虚拟机监控程序平台 (HypervisorPlatform)」。\n\n启用完成后需要重启 Windows 才能生效，是否继续？"
                    .to_string(),
                "以管理员启用",
                None,
            ),
            PendingDialog::UpgradeAgent {
                guest_version,
                bundled_version,
                ..
            } => (
                "发现新版客机代理",
                format!(
                    "随附的 openwsa-agent.apk 为 v{bundled_version}，高于当前客机代理 v{guest_version}。\n\n是否立即通过 APK_INSTALL 推送并升级客机代理？"
                ),
                "立即升级",
                None,
            ),
        };

        let mut close_dialog = false;
        let mut confirmed = false;
        let mut secondary_clicked = false;

        egui::Window::new(title)
            .collapsible(false)
            .resizable(false)
            .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
            .fixed_size(Vec2::new(450.0, 0.0))
            .show(ctx, |ui| {
                ui.add(egui::Label::new(RichText::new(body).color(p.text_primary)).wrap());
                ui.add_space(14.0);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if primary_button(ui, p, confirm_label, true).clicked() {
                        confirmed = true;
                        close_dialog = true;
                    }
                    if let Some(sec) = secondary_label
                        && ui.button(sec).clicked()
                    {
                        secondary_clicked = true;
                        close_dialog = true;
                    }
                    if ui.button("取消").clicked() {
                        close_dialog = true;
                    }
                });
            });

        if secondary_clicked {
            self.switch_page(Page::Settings);
        } else if confirmed {
            match dialog {
                PendingDialog::MissingWhp(_) => self.switch_page(Page::Doctor),
                PendingDialog::MissingCrosvm(_) | PendingDialog::MissingMedia(_) => {
                    self.switch_page(Page::Components);
                }
                PendingDialog::EnableWhp => {
                    match setup::launch_enable_whp_elevated(std::ptr::null_mut()) {
                        Ok(()) => {
                            self.bus
                                .log("已启动管理员 PowerShell 启用 HypervisorPlatform");
                            self.set_status_bar("✓ 已打开管理员窗口启用 WHP，完成后请重启 Windows");
                        }
                        Err(err) => {
                            self.bus.log(format!("启用 WHP 失败：{err}"));
                            self.set_status_bar(format!("⚠ {err}"));
                        }
                    }
                }
                PendingDialog::UpgradeAgent { apk_path, .. } => {
                    let mut args = vec!["install".into(), apk_path.to_string_lossy().into_owned()];
                    if let Some(dir) = self.effective_log_dir() {
                        args.push("--log-dir".into());
                        args.push(dir.to_string_lossy().into_owned());
                    }
                    self.set_status_bar("正在推送新版客机代理...");
                    self.backend.run_cli_async("升级客机代理", args, None);
                }
            }
        }
        if close_dialog {
            self.pending_dialog = None;
        }
    }
}

/// 按显示名（大小写不敏感）排序应用列表；同名时按包名，保证顺序稳定。
fn sort_app_list(list: &mut [(String, String)]) {
    list.sort_by(|(a_label, a_pkg), (b_label, b_pkg)| {
        a_label
            .to_lowercase()
            .cmp(&b_label.to_lowercase())
            .then_with(|| a_pkg.cmp(b_pkg))
    });
}

impl eframe::App for OpenWsaApp {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.drain_events(ctx);
        self.handle_shortcuts(ctx);
        // 记住窗口内部尺寸：拖动缩放停止约 0.8 秒后写进 gui.toml，退出时再写一次。
        // 这样即使用户把窗口最小化到托盘（不会触发 on_exit）或被强制结束，尺寸也已经落盘。
        if let Some(rect) = ctx.input(|i| i.viewport().inner_rect) {
            let size = rect.size();
            let changed = self
                .last_inner_size
                .is_none_or(|old| (old - size).length() > 1.0);
            if changed {
                self.last_inner_size = Some(size);
                self.pending_size_since = Some(Instant::now());
            }
            if let Some(since) = self.pending_size_since
                && since.elapsed() >= Duration::from_millis(800)
            {
                self.pending_size_since = None;
                self.save_prefs();
            }
        }

        // 点击标题栏关闭按钮时，若启用了最小化到托盘且托盘正常，则隐藏窗口而非退出。
        if ctx.input(|i| i.viewport().close_requested())
            && !self.force_exit
            && self.settings.minimize_to_tray
            && self.tray.is_active()
        {
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            ctx.send_viewport_cmd(ViewportCommand::Visible(false));
        }

        // 每 3 秒后台轮询一次实例状态；空闲时不会高频刷帧。
        if self.last_poll.elapsed() >= POLL_INTERVAL {
            self.last_poll = Instant::now();
            self.backend.poll_status(self.effective_log_dir());
        }
        ctx.request_repaint_after(POLL_INTERVAL);
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        let p = Palette::for_mode(self.dark_mode);

        self.handle_dropped_files(&ctx);

        // 1. 底部状态栏
        Panel::bottom("openwsa_status_bar")
            .exact_size(30.0)
            .resizable(false)
            .frame(
                Frame::new()
                    .fill(p.status_bar_bg)
                    .stroke(Stroke::new(1.0, p.border))
                    .inner_margin(Margin::symmetric(14, 5)),
            )
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.add(
                        egui::Label::new(
                            RichText::new(&self.status_bar_text)
                                .size(12.0)
                                .color(p.text_secondary),
                        )
                        .truncate(),
                    );
                });
            });

        // 2. 左侧导航栏
        Panel::left("openwsa_sidebar")
            .exact_size(204.0)
            .resizable(false)
            .frame(
                Frame::new()
                    .fill(p.sidebar_bg)
                    .stroke(Stroke::new(1.0, p.border))
                    .inner_margin(Margin::symmetric(12, 14)),
            )
            .show(ui, |ui| {
                // 品牌标题
                ui.label(
                    RichText::new("OpenWSA")
                        .size(21.0)
                        .strong()
                        .color(p.accent_text),
                );
                ui.label(
                    RichText::new("Windows 安卓子系统")
                        .size(12.0)
                        .color(p.text_secondary),
                );
                ui.add_space(16.0);

                // 导航按钮
                for page in Page::ALL {
                    let active = self.active_page == page;
                    let fill = if active {
                        p.sidebar_active
                    } else {
                        Color32::TRANSPARENT
                    };
                    let text_color = if active {
                        p.accent_text
                    } else {
                        p.text_primary
                    };
                    let btn = Button::new(
                        RichText::new(format!("{}   {}", page.icon(), page.title()))
                            .size(13.5)
                            .color(text_color)
                            .strong(),
                    )
                    .fill(fill)
                    .stroke(Stroke::NONE)
                    .corner_radius(CornerRadius::same(7))
                    .min_size(Vec2::new(ui.available_width(), 36.0));

                    let resp = ui.add(btn);
                    if active {
                        let rect = resp.rect;
                        let pill = egui::Rect::from_min_max(
                            egui::pos2(rect.left() + 2.0, rect.top() + 8.0),
                            egui::pos2(rect.left() + 5.5, rect.bottom() - 8.0),
                        );
                        ui.painter()
                            .rect_filled(pill, CornerRadius::same(2), p.accent);
                    }
                    if resp.clicked() {
                        self.switch_page(page);
                    }
                    ui.add_space(2.0);
                }

                // 底部主题切换与版本号
                ui.with_layout(Layout::bottom_up(Align::LEFT), |ui| {
                    ui.label(
                        RichText::new(format!("版本 v{}", env!("CARGO_PKG_VERSION")))
                            .size(11.5)
                            .color(p.text_secondary),
                    );
                    ui.add_space(6.0);
                    let theme_label = if self.dark_mode {
                        "切换到浅色主题"
                    } else {
                        "切换到深色主题"
                    };
                    if ui
                        .add(
                            Button::new(
                                RichText::new(theme_label)
                                    .size(12.0)
                                    .color(p.text_secondary),
                            )
                            .min_size(Vec2::new(ui.available_width(), 28.0)),
                        )
                        .clicked()
                    {
                        self.dark_mode = !self.dark_mode;
                        apply_style(&ctx, self.dark_mode);
                        self.save_prefs();
                    }
                });
            });

        // 3. 顶部页面标题栏
        Panel::top("openwsa_header")
            .exact_size(58.0)
            .resizable(false)
            .frame(
                Frame::new()
                    .fill(p.header_bg)
                    .stroke(Stroke::new(1.0, p.border))
                    .inner_margin(Margin::symmetric(20, 10)),
            )
            .show(ui, |ui| {
                ui.horizontal_centered(|ui| {
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 2.0;
                        ui.label(
                            RichText::new(self.active_page.title())
                                .size(16.5)
                                .strong()
                                .color(p.text_primary),
                        );
                        ui.label(
                            RichText::new(self.active_page.subtitle())
                                .size(11.5)
                                .color(p.text_secondary),
                        );
                    });
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let (fg, bg) = vm_state_colors(self.vm_state, &p);
                        status_pill(ui, fg, bg, self.vm_state.label());
                    });
                });
            });

        // 4. 中央内容区（每帧完整重绘，零切页残留）
        CentralPanel::default()
            .frame(
                Frame::new()
                    .fill(p.content_bg)
                    .inner_margin(Margin::same(16)),
            )
            .show(ui, |ui| {
                pages::render_active_page(self, ui, &p);
            });

        self.render_drag_overlay(&ctx, &p);
        self.render_pending_dialog(&ctx, &p);
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.save_prefs();
        self.bus.close();
    }
}

/// 启动 OpenWSA 图形化启动器主窗口。
pub fn run(cfg: GuiConfig) -> ExitCode {
    let icon = Arc::new(make_app_icon());
    let prefs = GuiPrefs::load();
    let options = eframe::NativeOptions {
        viewport: ViewportBuilder::default()
            .with_title("OpenWSA 启动器")
            .with_inner_size(prefs.initial_window_size())
            .with_min_inner_size([prefs::MIN_WIDTH, prefs::MIN_HEIGHT])
            .with_drag_and_drop(true)
            .with_icon(icon),
        ..Default::default()
    };

    match eframe::run_native(
        "OpenWSA 启动器",
        options,
        Box::new(move |cc| Ok(Box::new(OpenWsaApp::new(cc, cfg, prefs)))),
    ) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("无法启动 OpenWSA 图形界面：{err}");
            ExitCode::from(1)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn page_parse_handles_known_and_unknown_names() {
        assert_eq!(Page::parse("dashboard"), Some(Page::Dashboard));
        assert_eq!(Page::parse("SETTINGS"), Some(Page::Settings));
        assert_eq!(Page::parse(" apps "), Some(Page::Apps));
        assert_eq!(Page::parse("devices"), Some(Page::Devices));
        assert_eq!(Page::parse("doctor"), Some(Page::Doctor));
        assert_eq!(Page::parse("logs"), Some(Page::Logs));
        assert_eq!(Page::parse("unknown"), None);
    }

    #[test]
    fn app_icon_has_valid_rgba_dimensions() {
        let icon = make_app_icon();
        assert_eq!(icon.width, 32);
        assert_eq!(icon.height, 32);
        assert_eq!(icon.rgba.len(), 32 * 32 * 4);
    }

    #[test]
    fn apps_are_sorted_case_insensitively_by_label_then_package() {
        let mut apps = vec![
            ("zeta".to_string(), "com.b".to_string()),
            ("Alpha".to_string(), "com.c".to_string()),
            ("alpha".to_string(), "com.a".to_string()),
        ];
        sort_app_list(&mut apps);
        let order: Vec<&str> = apps.iter().map(|(label, _)| label.as_str()).collect();
        // 小写比较后同名，再按包名：com.a 排在 com.c 前。
        assert_eq!(order, vec!["alpha", "Alpha", "zeta"]);
    }
}
