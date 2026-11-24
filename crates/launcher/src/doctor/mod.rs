//! `doctor` 子命令：判断本机是否具备运行 WHP 虚拟机与 gfxstream 渲染的条件。

mod render;
mod sysinfo;

use std::process::ExitCode;

use render::{Check, Level, Report};
use sysinfo::{EnvInfo, GpuInfo, MIN_WINDOWS_BUILD, MemoryInfo, OsInfo, VulkanStatus, WhpStatus};

pub fn run(strict: bool) -> ExitCode {
    let report = probe();
    render::print(&report);
    if strict && report.has_failure() {
        ExitCode::from(1)
    } else {
        ExitCode::SUCCESS
    }
}

fn probe() -> Report {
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

fn memory_line(memory: &MemoryInfo) -> String {
    format!(
        "{} 可用 / {} 总计",
        render::format_bytes(memory.available_bytes),
        render::format_bytes(memory.total_bytes)
    )
}

fn hypervisor_line(env: &EnvInfo) -> String {
    match &env.hypervisor.vendor {
        Some(vendor) => format!("已启动（{vendor}）"),
        None => "未检测到".to_string(),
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
        VulkanStatus::Devices(count) => format!("加载器可用，{count} 个物理设备"),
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

    match env.vbs {
        Some(1) => checks.push(Check::info(
            "VBS 正在运行：WHP 运行在 Hyper-V 之上，与 WSL2、VBS 共存",
        )),
        Some(0) => checks.push(Check::info("VBS 未启用：不影响 WHP 使用")),
        Some(_) | None => {}
    }

    match &env.vulkan {
        VulkanStatus::Devices(count) => checks.push(Check::ok(format!(
            "Vulkan 可用：{count} 个物理设备，满足 gfxstream 宿主渲染条件"
        ))),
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
        format!("结论：{failures} 项检查未通过，处理后才能开始 M0。")
    } else if warnings > 0 {
        format!("结论：WHP 可用，另有 {warnings} 项建议在 M1 前处理。")
    } else {
        "结论：环境满足 M0 的启动条件。".to_string()
    }
}
