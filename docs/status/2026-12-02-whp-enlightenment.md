# WHP 合成特性、Doorbell 与串口管道重连实测

日期：2026-12-02  
依据：[ADR-0020](../adr/0020-whp-enlightenment-schedule.md)、[vmm/crosvm/README.md](../../vmm/crosvm/README.md)

## 1. 补丁落地与单元测试

- `0009-windows-serial-input.patch`（更新）：`devices/src/serial/sys/windows.rs` 将 `Event::new_auto_reset()` 移出循环外复用，新增重叠 `ConnectNamedPipe` 等待，客户端断开时调用 `DisconnectNamedPipe` 允许后续客户端重连；`devices` 单测 `serial::sys::windows::tests::named_pipe`（含断线重连双向收发）通过。
- `0021-whpx-synthetic-features.patch`：`hypervisor/src/whpx/vm.rs` 在 `WHvSetupPartition` 前查询并设置 `WHV_PARTITION_PROPERTY_CODE_SYNTHETIC_PROCESSOR_FEATURES_BANKS`（本机启用 `bank0=0x440fff`），启用时跳过硬编码 `0x40000000`/`0x40000003` CPUID 项，让 WHP 暴露原生 Hyper-V CPUID 叶、Hypercall MSR、Reference TSC 页、SynIC 与合成定时器；不支持时回退原列表。
- `0022-whpx-doorbell-notification-port.patch`：`WhpxVm::register_ioevent` 对 `IoEventAddress::Mmio` 动态解析 `WHvCreateNotificationPort` / `WHvDeleteNotificationPort` 注册 Doorbell 通知端口，失败时自动回退至用户态 `handle_io_events`。
- `hypervisor` 单测（`--features whpx -- --test-threads=1`）：`whpx::vm::tests`（14 passed，含 `synthetic_processor_features_and_cpuid` 与 `mmio_doorbell_notification_port`）、`whpx::vcpu::tests`（13 passed）、`whpx::tests`（3 passed）全部通过。
- `image/prepare-whp.py`：移除 `no_timer_check` 内核参数。

## 2. 实机对比（去掉 `no_timer_check`）

两轮基线（`whp-m2-final`，2 vCPU / 3072 MiB，`gfxstream-guest-angle`，Legacy `720x1080@280dpi`，移除 `no_timer_check`）及 Digitalis 镜像（`whp-digitalis` + `digitalis-check.script`）均一次启动成功：

| 运行场景 | `-QuietSerial` | `boot_seconds` | 空闲窗口 (s) | 单核空闲 CPU | 整机空闲 CPU | `Io` exits | `Mmio` exits | Peak WS |
|---|---|---|---|---|---|---|---|---|
| M0 基线（[ADR-0020](../adr/0020-whp-enlightenment-schedule.md) 记录） | 是 | — | 141.6 | 7.16% | — | 737,813 | 91,135 | — |
| WHP 启用后（全串口日志） | 否 | 22.93s | 61.23 | 24.09% | 1.51% | 478,290 | 6,670 | 3,410.9 MiB |
| WHP 启用后（`-QuietSerial`） | 是 | **16.06s** | 60.38 | 20.24% | **1.26%** | **34,821**（65.5 ms） | **6,670**（118.1 ms） | 3,254.8 MiB |
| Digitalis（无 `no_timer_check`） | 否 | **17.46s** | — | — | — | — | — | — |

关键客机与统计观察：

- `main_syslog.log` 确认：`WHP native Hyper-V synthetic features enabled (bank0=0x440fff, apic_emulation=true)`，无 Doorbell 注册警告或回退。
- `console.out.log` 确认客机 Linux 6.12 输出：
  - `Hypervisor detected: Microsoft Hyper-V`
  - `Booting paravirtualized kernel on Hyper-V`
  - `clocksource: Switched to clocksource hyperv_clocksource_tsc_page`
  - 去掉 `no_timer_check` 后直接通过 timer 检查（`Calibrating delay loop (skipped), value calculated using timer frequency.. 7372.78 BogoMIPS`）。
- 全周期 `Mmio` exits 从 M0 的 `91,135` 降至 `6,670`（`-92.7%`），全部 virtio 设备队列通知均已走 WHP Doorbell（`--exit-stats` 中各设备通知计数为 `0`，仅保留 864 次 `userspace IOAPIC` 与设备初始化 MMIO）。`-QuietSerial` 下 `Io` exits 从 `737,813` 降至 `34,821`（`-95.3%`）。
