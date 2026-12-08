//! `doctor` 子命令：判断本机是否具备运行 WHP 虚拟机与 gfxstream 渲染的条件。

pub mod render;
mod sysinfo;

use std::process::ExitCode;

pub use render::{Check, Level, Report};
use sysinfo::{
    EnvInfo, GpuInfo, MIN_WINDOWS_BUILD, MemoryInfo, OsInfo, VulkanDeviceCounts, VulkanStatus,
    WhpStatus,
};

/// 供 `setup` 自动配置与图形化就绪向导使用的结构化宿主环境摘要。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostSummary {
    pub windows_build: u32,
    pub windows_ok: bool,
    pub whp_available: bool,
    pub whp_status_text: String,
    pub logical_cores: usize,
    pub total_memory_bytes: u64,
    pub commit_available_bytes: u64,
    pub hardware_vulkan_devices: u32,
    pub elevated: bool,
}

impl HostSummary {
    fn from_env(env: &EnvInfo) -> Self {
        let hardware_vulkan_devices = match &env.vulkan {
            VulkanStatus::Devices(counts) => counts.hardware(),
            _ => 0,
        };
        Self {
            windows_build: env.os.build,
            windows_ok: env.os.build >= MIN_WINDOWS_BUILD,
            whp_available: matches!(env.whp, WhpStatus::Available),
            whp_status_text: whp_line(&env.whp),
            logical_cores: env.cpu.logical_cores,
            total_memory_bytes: env.memory.total_bytes,
            commit_available_bytes: env.memory.commit_available_bytes,
            hardware_vulkan_devices,
            elevated: env.elevated,
        }
    }
}

pub fn probe_with_summary() -> (Report, HostSummary) {
    let env = sysinfo::collect();
    let checks = checks(&env);
    let report = Report {
        facts: facts(&env),
        summary: summary(&checks),
        checks,
    };
    let host = HostSummary::from_env(&env);
    (report, host)
}

pub fn probe_host_summary() -> HostSummary {
    let env = sysinfo::collect();
    HostSummary::from_env(&env)
}

pub fn run(strict: bool) -> ExitCode {
    let report = probe();
    render::print(&report);
    if strict && report.has_failure() {
        ExitCode::from(1)
    } else {
        ExitCode::SUCCESS
    }
}

pub fn probe() -> Report {
    let env = sysinfo::collect();
    let checks = checks(&env);
    Report {
        facts: facts(&env),
        summary: summary(&checks),
        checks,
    }
}

fn facts(env: &EnvInfo) -> Vec<(String, String)> {
    vec![
        ("OS".to_string(), os_line(&env.os)),
        (
            "CPU".to_string(),
            format!("{} / {} 逻辑核", env.cpu.brand, env.cpu.logical_cores),
        ),
        ("Memory".to_string(), memory_line(&env.memory)),
        ("Hypervisor".to_string(), hypervisor_line(env)),
        ("WHP".to_string(), whp_line(&env.whp)),
        ("VBS".to_string(), vbs_line(env.vbs)),
        (
            "Elevation".to_string(),
            if env.elevated {
                "管理员".to_string()
            } else {
                "标准用户".to_string()
            },
        ),
        ("GPU".to_string(), gpu_lines(&env.gpus)),
        ("Vulkan".to_string(), vulkan_line(&env.vulkan)),
    ]
}

fn os_line(os: &OsInfo) -> String {
    let mut name = os.name.clone();
    if let Some(version) = os.display_version.as_deref().filter(|v| !v.is_empty()) {
        name.push(' ');
        name.push_str(version);
    }
    if os.ubr == 0 {
        format!("{name}（Build {}，{}）", os.build, os.arch)
    } else {
        format!("{name}（Build {}.{}，{}）", os.build, os.ubr, os.arch)
    }
}

/// 启动一台客机至少要在提交额度里预留的空间。低于这个值时 crosvm 分配客机内存
/// 会拿到 Win32 1455（ERROR_COMMITMENT_LIMIT）。
const MIN_COMMIT_BYTES: u64 = 4 * 1024 * 1024 * 1024;

fn memory_line(memory: &MemoryInfo) -> String {
    format!(
        "{} 可用 / {} 总计，提交可用 {}",
        render::format_bytes(memory.available_bytes),
        render::format_bytes(memory.total_bytes),
        render::format_bytes(memory.commit_available_bytes)
    )
}

fn hypervisor_line(env: &EnvInfo) -> String {
    match &env.hypervisor.vendor {
        Some(vendor) if sysinfo::is_hyperv(vendor) => format!("已启动（{vendor}）"),
        Some(vendor) => format!("检测到第三方监控程序（{vendor}）"),
        None => "未检测到".to_string(),
    }
}

/// 非 Hyper-V 的监控程序与 WHP 互斥：VMware、VirtualBox、KVM 的厂商标识不同，
/// 这种情况下即使 WHP 接口在，客机也起不来，要提示先卸载或关闭它们。
fn hypervisor_check(vendor: Option<&str>) -> Option<Check> {
    match vendor {
        Some(vendor) if sysinfo::is_hyperv(vendor) => None,
        Some(vendor) => Some(Check::warn(format!(
            "检测到非 Hyper-V 的虚拟机监控程序（{vendor}）：WHP 需要 Hyper-V 式监控程序，请先关闭或卸载它",
        ))),
        None => None,
    }
}

fn whp_line(status: &WhpStatus) -> String {
    match status {
        WhpStatus::Available => "可用".to_string(),
        WhpStatus::HypervisorAbsent => "接口存在，虚拟机监控程序未运行".to_string(),
        WhpStatus::DllMissing => "不可用（缺少 WinHvPlatform.dll）".to_string(),
        WhpStatus::ApiMissing => "不可用（WinHvPlatform.dll 无 WHvGetCapability）".to_string(),
        WhpStatus::LoadFailed => "不可用（WinHvPlatform.dll 加载失败）".to_string(),
        WhpStatus::CallFailed(code) => format!("不可用（WHvGetCapability 返回 0x{code:08X}）"),
    }
}

fn vbs_line(vbs: Option<u32>) -> String {
    match vbs {
        Some(1) => "已启用".to_string(),
        Some(0) => "未启用".to_string(),
        Some(other) => format!("未知取值 {other}"),
        None => "未读取到配置".to_string(),
    }
}

fn gpu_lines(gpus: &[GpuInfo]) -> String {
    if gpus.is_empty() {
        return "未检测到显示适配器".to_string();
    }
    gpus.iter()
        .map(|gpu| match &gpu.driver_version {
            Some(version) => format!("{}（驱动 {version}）", gpu.name),
            None => gpu.name.clone(),
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn vulkan_line(vulkan: &VulkanStatus) -> String {
    match vulkan {
        VulkanStatus::NotInstalled => "未安装 vulkan-1.dll".to_string(),
        VulkanStatus::Incomplete => "加载器缺少必要导出".to_string(),
        VulkanStatus::NoDevices => "加载器可用，未枚举到物理设备".to_string(),
        VulkanStatus::Devices(counts) if counts.software == 0 => {
            format!("加载器可用，{} 个物理设备", counts.total)
        }
        VulkanStatus::Devices(counts) => format!(
            "加载器可用，{} 个物理设备（其中 {} 个软件 ICD）",
            counts.total, counts.software
        ),
        VulkanStatus::Error(code) => format!("实例创建失败（VkResult {code}）"),
    }
}

fn checks(env: &EnvInfo) -> Vec<Check> {
    let mut checks = Vec::new();

    if env.os.build >= MIN_WINDOWS_BUILD {
        checks.push(Check::ok(format!(
            "Windows Build {} 满足 WHP 要求（≥ {MIN_WINDOWS_BUILD}）",
            env.os.build
        )));
    } else {
        checks.push(Check::fail(format!(
            "Windows Build {} 低于 {MIN_WINDOWS_BUILD}：请升级到 Windows 11",
            env.os.build
        )));
    }

    match env.whp {
        WhpStatus::Available => checks.push(Check::ok("WHP 可用：可以创建虚拟机")),
        WhpStatus::HypervisorAbsent => checks.push(Check::fail(
            "WHP 接口存在，但虚拟机监控程序未运行：启用“Windows 虚拟机监控程序平台”后重启；已启用时检查 Hyper-V 与 VBS 配置",
        )),
        WhpStatus::DllMissing => checks.push(Check::fail(
            "未找到 WinHvPlatform.dll：在“启用或关闭 Windows 功能”中勾选“Windows 虚拟机监控程序平台”，重启后生效（需要管理员权限）",
        )),
        WhpStatus::ApiMissing => checks.push(Check::fail(
            "WinHvPlatform.dll 未导出 WHvGetCapability：WHP 组件版本过旧，请通过 Windows 更新升级",
        )),
        WhpStatus::LoadFailed => checks.push(Check::fail(
            "WinHvPlatform.dll 加载失败：检查系统文件完整性，以及安全软件是否拦截",
        )),
        WhpStatus::CallFailed(code) => checks.push(Check::fail(format!(
            "WHvGetCapability 返回 0x{code:08X}：WHP 接口不可用"
        ))),
    }

    if let Some(check) = hypervisor_check(env.hypervisor.vendor.as_deref()) {
        checks.push(check);
    }

    if env.cpu.firmware_virtualization {
        checks.push(Check::ok("固件已开启 CPU 虚拟化（VT-x/AMD-V）"));
    } else if matches!(env.whp, WhpStatus::Available) {
        checks.push(Check::info(
            "固件虚拟化标记不可读：WHP 已可用，CPU 虚拟化由 Hypervisor 接管",
        ));
    } else {
        checks.push(Check::warn(
            "固件未开启 CPU 虚拟化：在 BIOS/UEFI 中开启 VT-x 或 AMD-V，否则 WHP 无法启动",
        ));
    }

    checks.push(commit_check(env.memory.commit_available_bytes));

    match env.vbs {
        Some(1) => checks.push(Check::info(
            "VBS 正在运行：WHP 运行在 Hyper-V 之上，与 WSL2、VBS 共存",
        )),
        Some(0) => checks.push(Check::info("VBS 未启用：不影响 WHP 使用")),
        Some(_) | None => {}
    }

    match &env.vulkan {
        VulkanStatus::Devices(counts) => checks.push(vulkan_device_check(*counts)),
        VulkanStatus::NoDevices => checks.push(Check::warn(
            "Vulkan 加载器可用，但未枚举到物理设备：检查显卡驱动",
        )),
        VulkanStatus::NotInstalled => checks.push(Check::warn(
            "未找到 Vulkan 加载器：gfxstream 宿主渲染依赖厂商 Vulkan 驱动",
        )),
        VulkanStatus::Incomplete => checks.push(Check::warn(
            "Vulkan 加载器缺少必要导出：更新显卡驱动与 Vulkan 运行时",
        )),
        VulkanStatus::Error(code) => checks.push(Check::warn(format!(
            "Vulkan 实例创建失败（VkResult {code}）：检查显卡驱动与隐式层"
        ))),
    }

    if env.gpus.is_empty() {
        checks.push(Check::warn("注册表未列出显示适配器：请确认显卡驱动已安装"));
    }

    if !env.elevated && !matches!(env.whp, WhpStatus::Available) {
        checks.push(Check::info("当前进程未提权：启用 WHP 功能需要管理员权限"));
    }

    checks
}

fn commit_check(commit_available_bytes: u64) -> Check {
    if commit_available_bytes >= MIN_COMMIT_BYTES {
        Check::ok(format!(
            "提交内存充足：可用 {}，够启动客机",
            render::format_bytes(commit_available_bytes)
        ))
    } else {
        Check::warn(format!(
            "可用提交内存仅 {}：低于 {}，分配客机内存时可能报 Win32 1455，先关闭占内存的程序或调大页面文件",
            render::format_bytes(commit_available_bytes),
            render::format_bytes(MIN_COMMIT_BYTES)
        ))
    }
}

fn vulkan_device_check(counts: VulkanDeviceCounts) -> Check {
    if counts.hardware() > 0 {
        let software = counts.software;
        let detail = if software == 0 {
            String::new()
        } else {
            format!("，另有 {software} 个软件 ICD 不计入")
        };
        Check::ok(format!(
            "Vulkan 可用：{} 个硬件设备{detail}，满足 gfxstream 宿主渲染条件",
            counts.hardware()
        ))
    } else {
        Check::warn(format!(
            "只枚举到 {} 个软件 Vulkan 实现（如 SwiftShader、lavapipe）：gfxstream 需要厂商 Vulkan 驱动，请安装或更新显卡驱动",
            counts.total
        ))
    }
}

fn summary(checks: &[Check]) -> String {
    let failures = checks
        .iter()
        .filter(|check| check.level == Level::Fail)
        .count();
    let warnings = checks
        .iter()
        .filter(|check| check.level == Level::Warn)
        .count();
    if failures > 0 {
        format!(
            "结论：{failures} 项必要条件未满足，处理后才能启动 OpenWSA（可运行 openwsa setup 查看引导）。"
        )
    } else if warnings > 0 {
        format!("结论：核心条件已满足，另有 {warnings} 项建议优化。")
    } else {
        "结论：环境满足 OpenWSA 的启动条件。".to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gib(count: u64) -> u64 {
        count * 1024 * 1024 * 1024
    }

    #[test]
    fn commit_memory_above_threshold_passes() {
        let check = commit_check(gib(8));
        assert_eq!(check.level, Level::Ok);
        assert!(check.text.contains("提交内存充足"));
    }

    #[test]
    fn commit_memory_below_threshold_warns_about_1455() {
        let check = commit_check(gib(1));
        assert_eq!(check.level, Level::Warn);
        assert!(check.text.contains("1455"), "{}", check.text);
        assert!(check.text.contains("4.0 GiB"), "{}", check.text);
    }

    #[test]
    fn commit_memory_at_threshold_passes() {
        assert_eq!(commit_check(MIN_COMMIT_BYTES).level, Level::Ok);
    }

    #[test]
    fn memory_line_reports_physical_and_commit() {
        let line = memory_line(&MemoryInfo {
            total_bytes: gib(32),
            available_bytes: gib(16),
            commit_available_bytes: gib(40),
        });
        assert!(line.contains("16.0 GiB"), "{line}");
        assert!(line.contains("32.0 GiB"), "{line}");
        assert!(line.contains("提交可用 40.0 GiB"), "{line}");
    }

    fn counts(total: u32, software: u32) -> VulkanDeviceCounts {
        VulkanDeviceCounts { total, software }
    }

    #[test]
    fn vulkan_with_only_hardware_passes() {
        let check = vulkan_device_check(counts(2, 0));
        assert_eq!(check.level, Level::Ok);
        assert!(check.text.contains("2 个硬件设备"), "{}", check.text);
        assert!(!check.text.contains("软件 ICD"), "{}", check.text);
    }

    #[test]
    fn vulkan_with_mixed_devices_passes_and_mentions_software() {
        let check = vulkan_device_check(counts(3, 1));
        assert_eq!(check.level, Level::Ok);
        assert!(check.text.contains("2 个硬件设备"), "{}", check.text);
        assert!(check.text.contains("1 个软件 ICD"), "{}", check.text);
    }

    #[test]
    fn vulkan_with_only_software_warns() {
        let check = vulkan_device_check(counts(1, 1));
        assert_eq!(check.level, Level::Warn);
        assert!(check.text.contains("软件 Vulkan 实现"), "{}", check.text);
        assert!(check.text.contains("gfxstream"), "{}", check.text);
    }

    #[test]
    fn vulkan_line_distinguishes_software_icd() {
        assert_eq!(
            vulkan_line(&VulkanStatus::Devices(counts(2, 0))),
            "加载器可用，2 个物理设备"
        );
        assert_eq!(
            vulkan_line(&VulkanStatus::Devices(counts(3, 1))),
            "加载器可用，3 个物理设备（其中 1 个软件 ICD）"
        );
    }

    #[test]
    fn hypervisor_check_ignores_hyperv_and_absent_vendors() {
        assert!(hypervisor_check(Some("Microsoft Hv")).is_none());
        assert!(hypervisor_check(None).is_none());
        assert_eq!(
            hypervisor_check(Some("VMwareVMware")).map(|check| check.level),
            Some(Level::Warn)
        );
    }

    #[test]
    fn third_party_hypervisor_check_mentions_vendor() {
        let check = hypervisor_check(Some("VBoxVBoxVBox")).expect("应当给出提示");
        assert_eq!(check.level, Level::Warn);
        assert!(check.text.contains("VBoxVBoxVBox"), "{}", check.text);
        assert!(check.text.contains("Hyper-V"), "{}", check.text);
    }
}
