//! 首次使用引导与硬件自适应自动配置（`openwsa setup` 与图形化启动器共用）。
//!
//! 职责：
//! 1. 结合 `doctor::HostSummary` 与运行时组件探测（`crosvm.exe`、`gfxstream_backend.dll`、
//!    Android 系统镜像目录），生成结构化的启动就绪清单。
//! 2. 按宿主 CPU 核数、物理内存、可用提交内存与硬件 Vulkan 能力推荐合理的默认配置，
//!    避免大内存分配触发 Win32 1455 或无硬件 Vulkan 时误走加速通路。
//! 3. 提供 UAC 提权一键开启 Windows Hypervisor Platform (`HypervisorPlatform`) 的引导入口。

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::UI::Shell::ShellExecuteW;
use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

use crate::doctor::{self, HostSummary};
use crate::vm;
use crate::vm::tray::LauncherSettings;

/// `openwsa setup` 命令行参数。
#[derive(Clone, Debug, Default)]
pub struct SetupConfig {
    /// 写入（或覆盖）推荐配置到 `%LOCALAPPDATA%\OpenWSA\settings.toml`。
    pub apply: bool,
    /// 仅检查就绪状态与推荐配置，不写入文件；任一必要项缺失时返回非 0。
    pub check_only: bool,
    /// 当配置已存在时强制用推荐值覆盖。
    pub force: bool,
    /// 若 WHP 未启用，触发管理员 UAC 提权窗口启用 `HypervisorPlatform`。
    pub enable_whp: bool,
    /// 显式指定镜像目录（优先于自动探测）。
    pub media_dir: Option<PathBuf>,
    /// 显式指定 `crosvm.exe` 路径（优先于自动探测）。
    pub crosvm: Option<PathBuf>,
    /// 从本地压缩包 / 目录 / `crosvm.exe` 自动导入并部署到 `%LOCALAPPDATA%\OpenWSA\`。
    pub import_path: Option<PathBuf>,
    /// 从指定 HTTP/HTTPS 直链下载组件包并自动解压部署到 `%LOCALAPPDATA%\OpenWSA\`。
    pub download_url: Option<String>,
}

/// 单项就绪状态。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ItemState {
    Ready,
    Warn,
    Missing,
}

impl ItemState {
    pub fn tag(self) -> &'static str {
        match self {
            Self::Ready => "[✓]",
            Self::Warn => "[!]",
            Self::Missing => "[✗]",
        }
    }
}

/// 单项启动前检查记录。
#[derive(Clone, Debug)]
pub struct ReadinessItem {
    pub state: ItemState,
    pub label: &'static str,
    pub detail: String,
    pub action: Option<String>,
}

/// 完整的首次使用就绪评估。
#[derive(Clone, Debug)]
pub struct ReadinessReport {
    pub host: HostSummary,
    pub crosvm_path: Option<PathBuf>,
    pub gfxstream_dll: Option<PathBuf>,
    pub media_dir: Option<PathBuf>,
    pub items: Vec<ReadinessItem>,
}

impl ReadinessReport {
    pub fn is_ready_to_launch(&self) -> bool {
        self.host.windows_ok
            && self.host.whp_available
            && self.crosvm_path.is_some()
            && self.media_dir.is_some()
    }

    pub fn missing_count(&self) -> usize {
        self.items
            .iter()
            .filter(|i| i.state == ItemState::Missing)
            .count()
    }

    /// 供图形化启动器概览页展示的多行就绪清单（CRLF 换行）。
    pub fn format_for_dashboard(&self, settings: &LauncherSettings) -> String {
        let mut lines = Vec::new();
        if self.is_ready_to_launch() {
            lines.push(
                "启动前就绪检查：全部必要条件已就绪，可直接点击上方「启动 OpenWSA」。".to_string(),
            );
        } else {
            lines.push(format!(
                "启动前就绪检查：还有 {} 项必要条件待完成，请按下方提示处理：",
                self.missing_count()
            ));
        }
        lines.push(String::new());
        for item in &self.items {
            lines.push(format!(
                "{} {}：{}",
                item.state.tag(),
                item.label,
                item.detail
            ));
            if let Some(action) = &item.action {
                lines.push(format!("    → {action}"));
            }
        }
        lines.push(String::new());
        lines.push(format!(
            "当前配置：{} 核 CPU · {} MiB 内存 · {} · DPI {}",
            settings.cpus, settings.mem_mib, settings.gpu, settings.dpi
        ));
        lines.join("\r\n")
    }
}

/// 探测 `gfxstream_backend.dll`（优先检查 `crosvm.exe` 同目录，再查 `openwsa.exe` 同目录、安装目录与仓库构建目录）。
pub fn detect_gfxstream_dll(crosvm_path: Option<&Path>) -> Option<PathBuf> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Some(crosvm) = crosvm_path
        && let Some(dir) = crosvm.parent()
    {
        candidates.push(dir.join("gfxstream_backend.dll"));
    }
    if let Some(dir) = vm::exe_dir() {
        candidates.push(dir.join("gfxstream_backend.dll"));
        candidates.push(dir.join("runtime").join("gfxstream_backend.dll"));
        candidates.push(dir.join("vmm").join("gfxstream_backend.dll"));
    }
    if let Some(dir) = vm::installed_data_dir() {
        candidates.push(dir.join("gfxstream_backend.dll"));
        candidates.push(dir.join("runtime").join("gfxstream_backend.dll"));
        candidates.push(dir.join("vmm").join("gfxstream_backend.dll"));
    }
    if let Some(repo) = vm::find_repo_root() {
        candidates.push(
            repo.join(".artifacts")
                .join("gfxstream-build")
                .join("gfxstream_backend.dll"),
        );
        candidates.push(
            repo.join(".m1")
                .join("gfxstream-build")
                .join("gfxstream_backend.dll"),
        );
    }
    candidates.into_iter().find(|p| p.is_file())
}

/// 收集宿主环境与运行时组件的就绪评估。
pub fn evaluate_readiness(
    host: HostSummary,
    explicit_crosvm: Option<&Path>,
    explicit_media: Option<&Path>,
) -> ReadinessReport {
    let crosvm_path = vm::detect_crosvm_path(explicit_crosvm);
    let gfxstream_dll = detect_gfxstream_dll(crosvm_path.as_deref());
    let media_dir = vm::detect_media_dir(explicit_media);

    let mut items = Vec::new();

    if host.windows_ok {
        items.push(ReadinessItem {
            state: ItemState::Ready,
            label: "Windows 版本",
            detail: format!("Build {}（满足 ≥ 22000 要求）", host.windows_build),
            action: None,
        });
    } else {
        items.push(ReadinessItem {
            state: ItemState::Missing,
            label: "Windows 版本",
            detail: format!("Build {} 低于 22000", host.windows_build),
            action: Some("需要升级到 Windows 11 x86_64".to_string()),
        });
    }

    if host.whp_available {
        items.push(ReadinessItem {
            state: ItemState::Ready,
            label: "WHP 虚拟化平台",
            detail: "已启用且可用".to_string(),
            action: None,
        });
    } else {
        items.push(ReadinessItem {
            state: ItemState::Missing,
            label: "WHP 虚拟化平台",
            detail: host.whp_status_text.clone(),
            action: Some(
                "在「环境诊断」点击「启用 WHP (管理员)」，或运行 openwsa setup --enable-whp 后重启电脑"
                    .to_string(),
            ),
        });
    }

    if host.hardware_vulkan_devices > 0 {
        if let Some(dll) = &gfxstream_dll {
            items.push(ReadinessItem {
                state: ItemState::Ready,
                label: "GPU 图形加速",
                detail: format!(
                    "{} 个硬件 Vulkan 设备，已找到 gfxstream_backend.dll（{}）",
                    host.hardware_vulkan_devices,
                    dll.display()
                ),
                action: None,
            });
        } else {
            items.push(ReadinessItem {
                state: ItemState::Warn,
                label: "GPU 图形加速",
                detail: format!(
                    "{} 个硬件 Vulkan 设备，但未找到 gfxstream_backend.dll",
                    host.hardware_vulkan_devices
                ),
                action: Some(
                    "将 gfxstream_backend.dll 放到 crosvm.exe 同目录，或在「启动设置」切到 2d 模式"
                        .to_string(),
                ),
            });
        }
    } else {
        items.push(ReadinessItem {
            state: ItemState::Warn,
            label: "GPU 图形加速",
            detail: "未检测到硬件 Vulkan 设备（将回退 2d 软件模式）".to_string(),
            action: Some("安装或更新显卡驱动以启用 gfxstream 硬件加速".to_string()),
        });
    }

    if let Some(p) = &crosvm_path {
        items.push(ReadinessItem {
            state: ItemState::Ready,
            label: "VMM (crosvm.exe)",
            detail: p.display().to_string(),
            action: None,
        });
    } else {
        items.push(ReadinessItem {
            state: ItemState::Missing,
            label: "VMM (crosvm.exe)",
            detail: "未找到 crosvm.exe".to_string(),
            action: Some(
                "前往「组件与下载」在线下载或导入离线包，或在「启动设置」中手动选择".to_string(),
            ),
        });
    }

    if let Some(p) = &media_dir {
        items.push(ReadinessItem {
            state: ItemState::Ready,
            label: "Android 系统镜像",
            detail: p.display().to_string(),
            action: None,
        });
    } else {
        items.push(ReadinessItem {
            state: ItemState::Missing,
            label: "Android 系统镜像",
            detail: "未找到镜像目录（需含 kernel / initrd.img / cmdline.txt / os.cdisk）"
                .to_string(),
            action: Some(
                "前往「组件与下载」下载或导入系统镜像包，或在「启动设置」中选择目录".to_string(),
            ),
        });
    }

    ReadinessReport {
        host,
        crosvm_path,
        gfxstream_dll,
        media_dir,
        items,
    }
}

/// 根据宿主硬件规格与探测到的运行时组件生成推荐的 `LauncherSettings` 及说明列表。
pub fn recommend_settings(
    host: &HostSummary,
    crosvm_path: Option<&Path>,
    media_dir: Option<&Path>,
    gfxstream_available: bool,
) -> (LauncherSettings, Vec<String>) {
    let mut s = LauncherSettings::default();
    let mut notes = Vec::new();

    // 1. CPU：给 Windows 宿主保留足够余量，同时匹配 GUI 选项集合（2/4/6/8）。
    s.cpus = match host.logical_cores {
        16.. => 8,
        12..=15 => 6,
        6..=11 => 4,
        _ => 2,
    };
    notes.push(format!(
        "CPU：本机 {} 逻辑核 → 推荐分配 {} 核",
        host.logical_cores, s.cpus
    ));

    // 2. 内存：同时受物理内存与可用提交内存约束，防止启动时触发 Win32 1455。
    const GIB: u64 = 1024 * 1024 * 1024;
    let total_gib = host.total_memory_bytes / GIB;
    let commit_gib = host.commit_available_bytes / GIB;
    s.mem_mib = if total_gib >= 30 && commit_gib >= 16 {
        8192
    } else if total_gib >= 22 && commit_gib >= 12 {
        6144
    } else if total_gib >= 14 && commit_gib >= 8 {
        4096
    } else if total_gib >= 8 && commit_gib >= 5 {
        3072
    } else {
        2048
    };
    notes.push(format!(
        "内存：物理 {} / 可用提交 {} → 推荐 {} MiB",
        doctor::render::format_bytes(host.total_memory_bytes),
        doctor::render::format_bytes(host.commit_available_bytes),
        s.mem_mib
    ));

    // 3. 图形模式：存在硬件 Vulkan 且未缺失 gfxstream 时启用硬件加速，否则安全回退 2d。
    if host.hardware_vulkan_devices > 0 && gfxstream_available {
        s.gpu = "gfxstream-guest-angle".to_string();
        notes.push(format!(
            "图形：检测到 {} 个硬件 Vulkan 设备 → 推荐 gfxstream-guest-angle",
            host.hardware_vulkan_devices
        ));
    } else if host.hardware_vulkan_devices == 0 {
        s.gpu = "2d".to_string();
        notes.push("图形：未检测到硬件 Vulkan 设备 → 自动回退 2d 兼容模式".to_string());
    } else {
        s.gpu = "gfxstream-guest-angle".to_string();
        notes.push(
            "图形：检测到硬件 Vulkan（暂缺 gfxstream_backend.dll，补齐后即启用硬件加速）"
                .to_string(),
        );
    }

    // 4. DPI 默认自动匹配宿主缩放。
    s.dpi = "auto".to_string();

    // 5. 自动填充已探测到的 VMM 与镜像目录。
    if let Some(p) = crosvm_path {
        s.crosvm_path = p.to_string_lossy().into_owned();
        notes.push(format!("crosvm：已自动定位 {}", p.display()));
    }
    if let Some(p) = media_dir {
        s.media_dir = p.to_string_lossy().into_owned();
        notes.push(format!("镜像目录：已自动定位 {}", p.display()));
    }

    (s, notes)
}

/// 首次运行自动初始化：若 `settings.toml` 尚未存在，则按当前宿主硬件生成并保存推荐配置。
///
/// 返回 `(settings, is_first_run, summary_notes)`。
pub fn load_or_auto_init_settings(path: &Path) -> (LauncherSettings, bool, Vec<String>) {
    if path.is_file() {
        return (LauncherSettings::load(path), false, Vec::new());
    }
    let host = doctor::probe_host_summary();
    let report = evaluate_readiness(host, None, None);
    let (settings, notes) = recommend_settings(
        &report.host,
        report.crosvm_path.as_deref(),
        report.media_dir.as_deref(),
        report.gfxstream_dll.is_some(),
    );
    let _ = settings.save(path);
    (settings, true, notes)
}

fn to_wide_null(s: &str) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    std::ffi::OsStr::new(s)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

/// 通过 Windows UAC 提权打开管理员 PowerShell 窗口，一键开启 `HypervisorPlatform` 并提示重启。
pub(crate) fn launch_enable_whp_elevated(hwnd: HWND) -> Result<(), String> {
    let verb = to_wide_null("runas");
    let file = to_wide_null("powershell.exe");
    let script = concat!(
        "-NoProfile -ExecutionPolicy Bypass -Command \"",
        "Write-Host '正在启用 Windows Hypervisor Platform (HypervisorPlatform)...' -ForegroundColor Cyan; ",
        "$r = Enable-WindowsOptionalFeature -Online -FeatureName HypervisorPlatform -All -NoRestart; ",
        "if ($r.RestartNeeded) { ",
        "Write-Host '已启用 WHP，请重启 Windows 使更改生效。' -ForegroundColor Green ",
        "} else { ",
        "Write-Host 'Windows Hypervisor Platform 已启用。' -ForegroundColor Green ",
        "}; ",
        "Write-Host ''; Read-Host '按回车键关闭窗口'\""
    );
    let params = to_wide_null(script);
    let res = unsafe {
        ShellExecuteW(
            hwnd,
            verb.as_ptr(),
            file.as_ptr(),
            params.as_ptr(),
            std::ptr::null(),
            SW_SHOWNORMAL,
        )
    };
    // ShellExecuteW 返回值 > 32 表示调用成功。
    if (res as isize) > 32 {
        Ok(())
    } else {
        Err(format!(
            "无法启动管理员 PowerShell（代码 {}，可能取消了 UAC 授权）",
            res as isize
        ))
    }
}

/// `openwsa setup` 命令行入口。
pub fn run(cfg: SetupConfig) -> ExitCode {
    println!(
        "openwsa {} setup — 首次使用引导与自动配置",
        env!("CARGO_PKG_VERSION")
    );
    println!();

    let cancel = std::sync::atomic::AtomicBool::new(false);
    if let Some(import_path) = &cfg.import_path {
        println!("0. 从本地导入运行时组件：{}", import_path.display());
        match crate::components::install_from_local_path(
            import_path,
            "导入组件",
            &cancel,
            |p| println!("  [{}] {}", p.stage.label(), p.detail),
        ) {
            Ok(summary) => {
                for note in &summary.notes {
                    println!("  [✓] {note}");
                }
                println!();
            }
            Err(err) => {
                eprintln!("  [✗] 导入失败：{err}");
                return ExitCode::from(1);
            }
        }
    }
    if let Some(url) = &cfg.download_url {
        println!("0. 在线下载并部署组件：{url}");
        let mut last_print = std::time::Instant::now()
            .checked_sub(std::time::Duration::from_secs(5))
            .unwrap_or_else(std::time::Instant::now);
        match crate::components::download_and_install(url, None, "下载组件", &cancel, |p| {
            if last_print.elapsed() >= std::time::Duration::from_secs(2)
                || p.stage != crate::components::InstallStage::Downloading
            {
                println!("  [{}] {}", p.stage.label(), p.detail);
                last_print = std::time::Instant::now();
            }
        }) {
            Ok(summary) => {
                for note in &summary.notes {
                    println!("  [✓] {note}");
                }
                println!();
            }
            Err(err) => {
                eprintln!("  [✗] 下载部署失败：{err}");
                return ExitCode::from(1);
            }
        }
    }

    let host = doctor::probe_host_summary();
    let report = evaluate_readiness(host, cfg.crosvm.as_deref(), cfg.media_dir.as_deref());

    println!("1. 启动前就绪检查");
    for item in &report.items {
        println!("  {} {:<16} {}", item.state.tag(), item.label, item.detail);
        if let Some(action) = &item.action {
            println!("      → {action}");
        }
    }

    if cfg.enable_whp && !report.host.whp_available {
        println!();
        println!("正在请求管理员权限以启用 Windows Hypervisor Platform...");
        match launch_enable_whp_elevated(std::ptr::null_mut()) {
            Ok(()) => {
                println!(
                    "  已打开管理员 PowerShell 窗口；完成后请重启 Windows，再重新运行 openwsa setup。"
                );
            }
            Err(err) => {
                eprintln!("  启用失败：{err}");
                eprintln!("  也可以手动以管理员身份运行：");
                eprintln!(
                    "    Enable-WindowsOptionalFeature -Online -FeatureName HypervisorPlatform -All"
                );
                return ExitCode::from(1);
            }
        }
    }

    let (recommended, notes) = recommend_settings(
        &report.host,
        report.crosvm_path.as_deref(),
        report.media_dir.as_deref(),
        report.gfxstream_dll.is_some(),
    );

    println!();
    println!("2. 硬件自适应推荐配置");
    for note in &notes {
        println!("  - {note}");
    }

    let settings_path = LauncherSettings::default_path();
    let existed = settings_path.is_file();

    println!();
    println!("3. 配置文件（{}）", settings_path.display());
    if cfg.check_only {
        if existed {
            println!("  已存在配置文件（--check 模式不修改）。");
        } else {
            println!("  尚未生成配置文件；运行 `openwsa setup --apply` 可写入以上推荐配置。");
        }
    } else if cfg.apply || !existed || cfg.force {
        if existed && !cfg.force && !cfg.apply {
            println!("  已存在配置文件，保留当前配置（传 --apply 或 --force 可覆盖）。");
        } else {
            // 若是增量 --apply 且未传 --force，保留用户已经手动填过的非空路径（除非本次显式传入）。
            let mut to_save = recommended.clone();
            if existed && !cfg.force {
                let prev = LauncherSettings::load(&settings_path);
                if cfg.media_dir.is_none() && !prev.media_dir.trim().is_empty() {
                    to_save.media_dir = prev.media_dir;
                }
                if cfg.crosvm.is_none() && !prev.crosvm_path.trim().is_empty() {
                    to_save.crosvm_path = prev.crosvm_path;
                }
                if !prev.log_dir.trim().is_empty() {
                    to_save.log_dir = prev.log_dir;
                }
                if !prev.share_dirs.trim().is_empty() {
                    to_save.share_dirs = prev.share_dirs;
                }
            }
            match to_save.save(&settings_path) {
                Ok(()) => {
                    if existed {
                        println!("  [✓] 已更新推荐配置。");
                    } else {
                        println!("  [✓] 已自动生成首次运行配置。");
                    }
                }
                Err(err) => {
                    eprintln!("  [✗] 写入配置失败：{err}");
                    return ExitCode::from(1);
                }
            }
        }
    } else {
        println!("  已存在配置文件，保持不变（传 --apply 可更新为推荐值）。");
    }

    println!();
    if report.is_ready_to_launch() {
        println!("结论：环境与组件均已就绪！下一步：");
        println!("  - 打开图形界面：直接运行 `openwsa` 或从开始菜单打开「OpenWSA」");
        println!("  - 命令行启动：  `openwsa run --dpi auto`");
        ExitCode::SUCCESS
    } else {
        println!(
            "结论：还有 {} 项必要条件未就绪，请按上方「→」提示完成处理后再启动。",
            report.missing_count()
        );
        if cfg.check_only {
            ExitCode::from(1)
        } else {
            ExitCode::SUCCESS
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gib(n: u64) -> u64 {
        n * 1024 * 1024 * 1024
    }

    fn sample_host(cores: usize, total_gib: u64, commit_gib: u64, vk_hw: u32) -> HostSummary {
        HostSummary {
            windows_build: 26100,
            windows_ok: true,
            whp_available: true,
            whp_status_text: "可用".to_string(),
            logical_cores: cores,
            total_memory_bytes: gib(total_gib),
            commit_available_bytes: gib(commit_gib),
            hardware_vulkan_devices: vk_hw,
            elevated: false,
        }
    }

    #[test]
    fn recommend_scales_resources_for_high_spec_host() {
        let host = sample_host(16, 32, 20, 1);
        let (s, notes) = recommend_settings(
            &host,
            Some(Path::new(r"C:\OpenWSA\crosvm.exe")),
            Some(Path::new(r"C:\OpenWSA\media")),
            true,
        );
        assert_eq!(s.cpus, 8);
        assert_eq!(s.mem_mib, 8192);
        assert_eq!(s.gpu, "gfxstream-guest-angle");
        assert_eq!(s.dpi, "auto");
        assert_eq!(s.crosvm_path, r"C:\OpenWSA\crosvm.exe");
        assert_eq!(s.media_dir, r"C:\OpenWSA\media");
        assert!(!notes.is_empty());
    }

    #[test]
    fn recommend_respects_low_commit_memory_and_no_vulkan() {
        let host = sample_host(4, 16, 4, 0);
        let (s, _notes) = recommend_settings(&host, None, None, false);
        assert_eq!(s.cpus, 2);
        assert_eq!(s.mem_mib, 2048);
        assert_eq!(s.gpu, "2d");
    }

    #[test]
    fn recommend_picks_midrange_for_16gib_laptop() {
        let host = sample_host(8, 16, 10, 1);
        let (s, _notes) = recommend_settings(&host, None, None, true);
        assert_eq!(s.cpus, 4);
        assert_eq!(s.mem_mib, 4096);
        assert_eq!(s.gpu, "gfxstream-guest-angle");
    }

    #[test]
    fn readiness_reports_missing_whp_and_components() {
        let mut host = sample_host(8, 16, 10, 1);
        host.whp_available = false;
        host.whp_status_text = "不可用（缺少 WinHvPlatform.dll）".to_string();
        let report = evaluate_readiness(
            host,
            Some(Path::new(r"C:\nonexistent\crosvm.exe")),
            Some(Path::new(r"C:\nonexistent\media")),
        );
        assert!(!report.is_ready_to_launch());
        assert!(report.missing_count() >= 3);
        let text = report.format_for_dashboard(&LauncherSettings::default());
        assert!(text.contains("WHP 虚拟化平台"));
        assert!(text.contains("VMM (crosvm.exe)"));
        assert!(text.contains("Android 系统镜像"));
    }
}
