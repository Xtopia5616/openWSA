# OpenWSA

OpenWSA 让安卓应用在 Windows 11 上以接近原生的性能运行：每个应用一个独立的 Windows 窗口，接入开始菜单、系统通知、Windows 输入法与宿主文件系统；虚拟机只挂半虚拟化设备，图形调用经 gfxstream 交给宿主显卡执行。

项目定位为 Windows Subsystem for Android（WSA）停止服务后的开源继任者。系统镜像自建，虚拟化底座选用可裁剪的 VMM，性能目标为同一台机器上原生 Windows 成绩的 90%（CPU 跑分）与 80%（GPU 跑分）。项目不做商业发行版。OpenWSA 为工作名，正式名称在首个公开版本前确定。

仓库处于 M0：镜像已固定并校验，crosvm 的 Windows 构建可用，crosvm 与 gameDroid 的 VMM 都已在 WHP 上完成同一镜像的启动；启动时间、空闲 CPU、VM exit、冷启动与两个 VMM 的 Geekbench 都已有数据，剩下的是一轮重复测量与宿主窗口显示。

## 已定决策

| 事项 | 决定 |
|---|---|
| 宿主平台 | Windows 11 x86_64 |
| 应用范围 | 普通应用与游戏，首个公开版本以普通应用为先 |
| 系统镜像 | 自建 AOSP 17，设备树派生自 Cuttlefish 的 `aosp_cf_x86_64_only_phone` |
| 32 位应用 | 不支持，镜像为 x86_64_only |
| ARM 翻译 | 默认 Digitalis；libndk_translation 由用户自行提取，作为可选兼容包 |
| VMM 底座 | 已定案 crosvm（[ADR-0002](docs/adr/0002-vmm-base-selection.md)） |
| 内存 | 应用模式动态归还，游戏模式固定配额并全量预映射 |
| Play Integrity | 不尝试通过，不绕过 |
| 模拟器检测 | 只提供机型外观配置，不隐藏虚拟机特征 |
| 显卡适配 | 以参考机（Intel Arc B390）为基线，NVIDIA、AMD 等由社区按同一脚本提交，见 [GPU 兼容性矩阵](docs/gpu-compatibility.md) |
| 许可证 | 启动器 GPL-3.0-or-later，镜像补丁 Apache-2.0，crosvm 分支 BSD-3-Clause |

## 架构

```text
┌──────────────────────────── Windows 宿主 ────────────────────────────┐
│  启动器 / 每应用窗口 / 输入法桥 / 输入映射 / 安装器 / 兼容包下载器       │
│  VMM：crosvm（WHP 后端），沙箱内运行，按技术路线第 2 节加入低开销优化    │
│    ├─ virtio-gpu + gfxstream 宿主渲染器 → Vulkan（厂商驱动）→ 零拷贝上屏  │
│    ├─ virtio-input / virtio-blk / virtio-net / virtio-snd / vsock     │
│    ├─ virtio-balloon（应用模式）· 摄像头 · 视频解码                     │
│    └─ 队列通知走 WHP doorbell，计时器、APIC 交给 Hypervisor 处理        │
│  Windows Hypervisor Platform（与 WSL2、Hyper-V、VBS 共存）             │
└──────────────────────────────────────────────────────────────────────┘
                     │ 只有 virtio 设备，挂在 PCI 上
┌──────────────────────────── 安卓客户机 ──────────────────────────────┐
│  自建 AOSP 17，x86_64_only，设备树派生自 Cuttlefish                     │
│  自编内核：开启 Hyper-V 客户机支持（参考 TSC、合成定时器等）              │
│  gfxstream 客户端驱动（Vulkan）+ ANGLE（GLES on Vulkan）                │
│  Digitalis（NativeBridge）· microG（可选）· 桌面集成代理（系统应用）     │
└──────────────────────────────────────────────────────────────────────┘
```

设计原则：客户机里只放半虚拟化设备，不模拟硬件；VM exit 尽量由 Hypervisor 内部处理；与 Windows 交互的工作留在宿主进程；客户机一律视为不可信。

## 当前状态

| 事项 | 状态 |
|---|---|
| 技术路线（第三版） | 已定稿，见 [docs/design/technical-route-v3.md](docs/design/technical-route-v3.md) |
| 架构决策记录 | 9 项，见 [docs/adr/README.md](docs/adr/README.md) |
| 启动器脚手架与 `openwsa doctor` | 已完成，2026-11-25 |
| M0：crosvm 与 gameDroid VMM 的 WHP 基线 | 进行中：两个 VMM 都完成启动（crosvm 28.5 s / gameDroid 25.5 s，本轮重测 crosvm 34–76 s），稳定空闲 CPU 7.16% / 7.58% 单核；多核时钟已达成（跨 vCPU 测试：速率差 ≤0.04 ppm、读数差 ≤0.4 µs；Geekbench 以关闭客机自动授时为前提；宿主时钟已同步，见状态文档）；crosvm 的 VM exit 已可采（Io 737,813 / MMIO 91,135 / CPUID 1,531，141.6 s 窗口，需要 `vmm/crosvm/0005-windows-exit-stats-deadlock.patch`）；两个 VMM 的 Geekbench 5 都已采到：crosvm 三次中位数单核 978 / 多核 1871（959–1017 / 1827–1890），gameDroid 单核 502 / 多核 772（2 vCPU / 4 GiB，同一 APK 与镜像）；crosvm 的客机网络已修通（`0006` 修掉 Windows net 队列启动的 bug，slirp DHCP `10.0.2.4/24`），命令通道改走 TCP 反连 shell，ttyS0 输入由 `vmm/crosvm/0009-windows-serial-input.patch` 提供、不再需要 `stdin=true`，客机内 UI 自动化固定成 `tools/m0/scripts/crosvm-geekbench.script`；冷启动到可操作已用客机 logcat 打点（crosvm home resumed ≈38 s，gameDroid boot + Settings 3.1 s，框架层判定）；窗口几何与输入已打通（`0010` 按工作区缩放居中，`-WindowTouch` 后手势能进客机）；还差一轮同方法的交替 Geekbench 复测，见 [status/2026-11-25-m0-baseline.md](docs/status/2026-11-25-m0-baseline.md) |
| M1：gfxstream 与 VMM 底座定案 | 进行中，仅剩 Google Play Games PC 对照。Intel 上两种 VMM 通过 Vulkan 与 GLES，已有 AVD 和原生 Windows 的 GLES 对照。crosvm 已验证 scanout 热插拔、受限 GPU 子进程和 WHP 回报页复用；四项标准已满足，[ADR-0002](docs/adr/0002-vmm-base-selection.md) 已定案 crosvm。参考机之外的显卡不再列入 M1 完成条件，改由 [GPU 兼容性矩阵](docs/gpu-compatibility.md)跟踪。见 [M1 VMM 评估](docs/status/2026-11-26-m1-vmm.md) |

参考机器（Intel Arc 核显、WHP 已启用）的探测结果记录在 [docs/status/2026-11-25-environment.md](docs/status/2026-11-25-environment.md)。这台机器也是显卡适配的验收基线，其他显卡的结果记录在 [GPU 兼容性矩阵](docs/gpu-compatibility.md)。

## 快速开始

环境要求：

- Windows 11 x86_64，Build 22000 或更高
- 已启用“Windows 虚拟机监控程序平台”功能（WHP）
- Rust 1.100 或更高，MSVC 工具链（版本由 `rust-toolchain.toml` 固定，rustup 会自动安装）

```powershell
cargo build --workspace
cargo run -p openwsa-launcher -- doctor
```

`doctor` 检查 Windows 版本、WHP 接口与虚拟机监控程序、VBS、固件虚拟化、显示适配器、Vulkan 物理设备、内存与进程权限。默认退出码为 0；`--strict` 在任一检查失败时返回 1，供安装脚本与 CI 调用。

样例输出（Intel 核显、WHP 已启用的机器）：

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

## 仓库结构

| 路径 | 内容 | 许可证 |
|---|---|---|
| `crates/launcher` | 启动器与环境探测（`openwsa` 命令） | GPL-3.0-or-later |
| `tools/m0` | M0 的取镜像、构建 crosvm 与采集脚本 | GPL-3.0-or-later |
| `docs/design` | 技术路线与设计记录 | GPL-3.0-or-later |
| `docs/adr` | 架构决策记录 | GPL-3.0-or-later |
| `image` | AOSP 设备树、内核配置与镜像构建（M2 起填充） | Apache-2.0 |
| `vmm` | crosvm 分支说明、补丁与启动脚本（源码在独立仓库） | BSD-3-Clause |
| `.github` | CI 与协作模板 | — |

## 文档

- [技术路线（第三版）](docs/design/technical-route-v3.md)
- [路线图与 M0 任务清单](docs/roadmap.md)
- [M0 基线记录](docs/status/2026-11-25-m0-baseline.md)
- [M0 交接记录](docs/status/2026-11-25-m0-handoff.md)：现状、这轮的改动与未完成项
- [架构决策记录](docs/adr/README.md)
- [构建指南](docs/building.md)
- [环境探测记录](docs/status/2026-11-25-environment.md)
- [M0 脚本与 crosvm 说明](tools/m0/README.md)
- [安全模型与漏洞报告](SECURITY.md)
- [贡献指南](CONTRIBUTING.md)

## 许可证

项目按模块分层授权，完整文本见 `LICENSES/`：

| 部分 | 许可证 |
|---|---|
| 启动器、窗口、输入映射、安装器、文档 | GPL-3.0-or-later |
| AOSP 设备树、框架补丁、桌面集成代理 | Apache-2.0 |
| crosvm 分支（独立仓库） | BSD-3-Clause |
| 内核改动 | GPL-2.0 |

根目录 `LICENSE` 为 GPL-3.0 全文。分发镜像或二进制时按许可证要求提供对应源码；提交代码需要 DCO 签署（`git commit -s`）。

## 参与

项目处于早期阶段，最有价值的贡献是 M0、M1 的实验数据：crosvm 在 Windows 上的构建与启动记录、WHP 各项优化的收益，以及你手上那张显卡的 gfxstream 结果。项目只有一台 Intel 核显机器，NVIDIA、AMD 的适配靠社区补：用 `tools/m1` 的同一套探针跑完，把结果填进 [GPU 兼容性矩阵](docs/gpu-compatibility.md) 即可，不要求改代码。提交前请阅读 [CONTRIBUTING.md](CONTRIBUTING.md)。







