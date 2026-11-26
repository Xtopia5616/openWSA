# 环境探测记录：2026-11-25

仓库立项时在参考机器上运行 `openwsa doctor`，记录环境事实，作为 M0 的起点数据。

## 机器

| 项目 | 值 |
|---|---|
| 系统 | Windows 11 Pro（Dev），Build 29708.1003，x86_64 |
| CPU | Intel(R) Core(TM) Ultra X7 358H，16 逻辑核 |
| 内存 | 32 GB（探测时 9.0 GiB 可用） |
| 显卡 | Intel(R) Arc(TM) B390 GPU（驱动 32.0.101.8860）；另有 GameViewer 虚拟显示适配器 |
| 虚拟机监控程序 | Microsoft Hv，运行中 |
| WHP | 可用 |
| VBS | 已启用 |
| Vulkan | 加载器 1.4.313，枚举到 2 个物理设备 |
| Rust | 1.96.0（x86_64-pc-windows-msvc） |

上表的 Rust 版本是探测时的版本。随后工具链升级到 1.100.0，并固定在仓库根目录的 `rust-toolchain.toml`；其余环境数据不受影响。

## doctor 输出

```text
openwsa 0.1.0 doctor

OS           Windows 11 Pro Dev（Build 29708.1003，x86_64）
CPU          Intel(R) Core(TM) Ultra X7 358H / 16 逻辑核
Memory       9.0 GiB 可用 / 31.5 GiB 总计
Hypervisor   已启动（Microsoft Hv）
WHP          可用
VBS          已启用
Elevation    标准用户
GPU          GameViewer Virtual Display Adapter（驱动 15.6.5.199）
             Intel(R) Arc(TM) B390 GPU（驱动 32.0.101.8860）
Vulkan       加载器可用，2 个物理设备

检查
[ok]   Windows Build 29708 满足 WHP 要求（≥ 22000）
[ok]   WHP 可用：可以创建虚拟机
[info] 固件虚拟化标记不可读：WHP 已可用，CPU 虚拟化由 Hypervisor 接管
[info] VBS 正在运行：WHP 运行在 Hyper-V 之上，与 WSL2、VBS 共存
[ok]   Vulkan 可用：2 个物理设备，满足 gfxstream 宿主渲染条件

结论：环境满足 M0 的启动条件。
```

## 探测中发现的两件事

**固件虚拟化标记在 Hyper-V 运行时不反映真实状态。** `IsProcessorFeaturePresent(PF_VIRT_FIRMWARE_ENABLED)` 返回假，而 Hyper-V 与 WHP 均正常工作。原因是 CPU 虚拟化已由 Hypervisor 接管，该标记不再向根分区暴露。`doctor` 因此只在 WHP 不可用时把它当作警告。

**Khronos 注册表项为空，但 Vulkan 可用。** `HKLM\SOFTWARE\Khronos\Vulkan\Drivers` 不存在，Intel 的 ICD 清单却存在于驱动仓库 `iigd_dch.inf_amd64_a3adb4591dc420f3\igvk64.json`。Vulkan 加载器 1.4.313 通过设备的 PnP 注册信息发现 ICD，不依赖这个键。只查注册表会误报“没有 Vulkan”，因此 `doctor` 直接加载 `vulkan-1.dll` 并调用 `vkCreateInstance`、`vkEnumeratePhysicalDevices` 枚举设备。M1 验证 gfxstream 时也要以实际枚举结果为准。

## 对 M0 的影响

- WHP 与 Vulkan 两项前提在本机成立，可以直接做 crosvm 与 Cuttlefish 镜像的启动实验。
- 本机只有 Intel 核显，从 M1 起作为适配与回归的基线；NVIDIA 与 AMD 的机器不另行准备，结果由社区按 [GPU 兼容性矩阵](../gpu-compatibility.md)提交（[ADR-0009](../adr/0009-gpu-coverage-baseline.md)）。
- 下一步是获取 Google 预编译的 Cuttlefish `aosp_cf_x86_64_only_phone` 镜像，构建 crosvm 的 Windows 版本并采集基线。
