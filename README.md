# OpenWSA

OpenWSA 让安卓应用在 Windows 11 上以接近原生的性能运行：每个应用一个独立的 Windows 窗口，接入开始菜单、系统通知、Windows 输入法上屏与宿主共享目录；虚拟机只挂半虚拟化设备，图形调用经 gfxstream 交给宿主显卡执行。

项目定位为 Windows Subsystem for Android（WSA）停止服务后的开源继任者。系统镜像自建，虚拟化底座选用可裁剪的 VMM，性能目标为同一台机器上原生 Windows 成绩的 90%（CPU 跑分）与 80%（GPU 跑分）。项目不做商业发行版。OpenWSA 为工作名，正式名称在首个公开版本前确定。

> **当前状态：0.2.0，已提供成品安装包。** 在 [Releases](https://github.com/Xtopia5616/openWSA/releases) 下载 `OpenWSA-v0.2.0-win64-bundle.zip`（约 1.4 GB，含启动器、crosvm、gfxstream 与 Android 系统镜像），解压后双击 `openwsa-gui.exe` 即可，不需要自己构建镜像。也可以只下启动器包，在图形界面的「组件与下载」页按需拉取 VMM 运行时与镜像。镜像来自 2026-12-09/10 两个变体的封版构建（`android-17.0.0_r2` 之前的 `r1` 源码清单，系统版本 1.1.0），本机实测 42 秒完成启动、显示与只读启动探针正常。功能完成度见 [路线图](docs/roadmap.md)，逐项证据见 [进度与交接](docs/status/2026-12-10-handoff.md)，本轮改动见 [CHANGELOG](CHANGELOG.md)。

M0、M1、M2 与 M5、M8 已完成，M3/M4 桌面集成与启动器正收口，M6/M7 已完成大部分端到端验证。M1 在 Intel Arc B390 上验证了 gfxstream 的 Vulkan 与 GLES 通路，按四项标准选定 crosvm 为虚拟化底座；参考机的 Google Play Games PC 对照标记为无法启动，不计入完成判定。

## 已定决策

| 事项 | 决定 |
|---|---|
| 宿主平台 | Windows 11 x86_64（[ADR-0001](docs/adr/0001-windows-11-x86_64.md)） |
| 应用范围 | 普通应用与游戏，首个公开版本以普通应用为先 |
| 系统镜像 | 自建 AOSP 17，x86_64_only；设备树从 Cuttlefish 切向桌面产品配置，内置静态默认 HAL 并移除手机专属服务（[ADR-0003](docs/adr/0003-aosp-image-x86_64-only.md)、[ADR-0018](docs/adr/0018-device-tree-desktop-and-hal.md)） |
| 32 位应用 | 不支持，镜像为 x86_64_only |
| ARM 翻译 | 默认 Digitalis；libndk_translation 由用户自行提取，作为可选兼容包（[ADR-0004](docs/adr/0004-arm-translation-digitalis.md)） |
| VMM 底座 | 已定案 crosvm（[ADR-0002](docs/adr/0002-vmm-base-selection.md)） |
| WHP 低开销路径 | 合成时钟/定时器与通知端口（doorbell）前移至首发前落地，消除 `no_timer_check` 绕法（[ADR-0020](docs/adr/0020-whp-enlightenment-schedule.md)） |
| 内存 | 应用模式分层回收（运行期空闲页丢弃降工作集，后台空闲期气球充气还提交内存）；游戏模式固定配额并全量预映射（[ADR-0005](docs/adr/0005-memory-modes.md)） |
| 内核 | 只内置启动必需的 virtio 驱动，不裁剪内核子系统；固定 android16-6.12；客机侧不做调频、空闲只走 HLT（[ADR-0010](docs/adr/0010-kernel-builtin-scope.md)、[ADR-0011](docs/adr/0011-guest-cpufreq-idle.md)、[ADR-0012](docs/adr/0012-kernel-pin-android16-6-12.md)） |
| 多窗口 | 单窗口默认 gfxstream 直上屏；`--window-mode multi` 下每个应用一个宿主窗口，客机可信虚拟显示 + `ImageReader` 帧回传 + `INJECT_EVENTS`，不依赖运行期新增 scanout（[ADR-0022](docs/adr/0022-per-app-window-frame-transport.md)） |
| 输入法 | 宿主上屏提交桥（`WM_IME_COMPOSITION` / `WM_IME_CHAR` 经 vsock 提交）加按键直通，不做完整双向 TSF 桥（[ADR-0014](docs/adr/0014-ime-guest-side.md)） |
| 文件共享 | 经 vsock 控制/数据双通道传输，结合 SAF 与用户态挂载路径，不移植 virtio-fs（[ADR-0013](docs/adr/0013-file-sharing-vsock.md)） |
| VMM 沙箱 | 进程隔离加受限令牌，性能优先，首发前移除调试版 UCRT 依赖（[ADR-0017](docs/adr/0017-vmm-sandbox-performance.md)） |
| microG | 默认编入镜像，签名伪造限定在固定包名与证书；构建时可用 `--no-microg` 去掉（[ADR-0021](docs/adr/0021-microg-default-restricted-spoofing.md)） |
| Play Integrity | 不尝试通过，不绕过（[ADR-0006](docs/adr/0006-play-integrity.md)） |
| 模拟器检测 | 只提供机型外观配置，不隐藏虚拟机特征（[ADR-0007](docs/adr/0007-emulator-detection.md)） |
| 显卡适配 | 以参考机（Intel Arc B390）为基线，其他显卡由社区只测 crosvm 通路提交，见 [GPU 兼容性矩阵](docs/gpu-compatibility.md)（[ADR-0009](docs/adr/0009-gpu-coverage-baseline.md)、[ADR-0019](docs/adr/0019-gpu-matrix-crosvm-only.md)） |
| 许可证 | 启动器 GPL-3.0-or-later，镜像补丁 Apache-2.0，crosvm 分支 BSD-3-Clause（[ADR-0008](docs/adr/0008-license-layering.md)） |

## 架构

```text
┌──────────────────────────── Windows 宿主 ────────────────────────────┐
│  启动器（Rust 原生编排）/ 每应用窗口 / 上屏提交桥 / 输入映射 / 安装器  │
│  VMM：crosvm（WHP 后端），独立受限 GPU 子进程（正式版 UCRT）          │
│    ├─ virtio-gpu + gfxstream 宿主渲染器 → Vulkan（厂商驱动）→ 直接上屏  │
│    ├─ virtio-input / virtio-blk / virtio-net / virtio-snd / vsock     │
│    ├─ virtio-balloon（工作集丢弃 + 空闲期充气）· 摄像头 · 视频解码     │
│    └─ Hyper-V 合成时钟/定时器、APIC 与 WHP doorbell 由 Hypervisor 处理 │
│  Windows Hypervisor Platform（与 WSL2、Hyper-V、VBS 共存）             │
└──────────────────────────────────────────────────────────────────────┘
                     │ 只有 virtio 设备，挂在 PCI 上
┌──────────────────────────── 安卓客户机 ──────────────────────────────┐
│  自建 AOSP 17，x86_64_only，桌面产品配置 + 客机内静态默认 HAL          │
│  自编内核（android16-6.12）：Hyper-V 客户机支持、无滴答、只走 HLT      │
│  gfxstream 客户端驱动（Vulkan）+ ANGLE（GLES on Vulkan）                │
│  Digitalis（NativeBridge）· microG · 桌面集成代理（vsock 双通道）       │
└──────────────────────────────────────────────────────────────────────┘
```

设计原则：客户机里只放半虚拟化设备，不模拟硬件；VM exit 尽量由 Hypervisor 内部处理；与 Windows 交互的工作留在宿主进程；客户机一律视为不可信。

## 当前状态

| 事项 | 状态 |
|---|---|
| 技术路线（第三版） | 已定稿并随实施修订，见 [docs/design/technical-route-v3.md](docs/design/technical-route-v3.md) |
| 架构决策记录 | 25 项，见 [docs/adr/README.md](docs/adr/README.md) |
| 启动器与 `openwsa doctor` | 已完成基线、`openwsa` 原生编排（`run` / `apps` / `launch` / `install` 等）与基于 `eframe`/`egui` 的图形化启动器（`openwsa.exe` / `openwsa-gui.exe`），含提交内存、硬件 Vulkan 与监控程序检测 |
| M0：crosvm 与 gameDroid VMM 的 WHP 基线 | 已完成。两个 VMM 在 WHP 上启动同一镜像，多核时钟达标，启动时间和空闲 CPU 已记录，crosvm 已采集 VM exit。最终交替 Geekbench 5 复测中，crosvm 的单核 / 多核中位数为 942 / 1777，gameDroid 为 893 / 1844。见 [M0 基线记录](docs/status/2026-11-25-m0-baseline.md) |
| M1：gfxstream 与 VMM 底座定案 | 已完成，2026-11-29 收口。Intel 上两种 VMM 通过 Vulkan 与 GLES，已有 AVD 和原生 Windows 的 GLES 对照。crosvm 已验证 scanout 热插拔、受限 GPU 子进程和 WHP 回报页复用；四项标准已满足，[ADR-0002](docs/adr/0002-vmm-base-selection.md) 已定案 crosvm。参考机的 Google Play Games PC 对照标记为无法启动，不再尝试。参考机之外的显卡由 [GPU 兼容性矩阵](docs/gpu-compatibility.md)跟踪。见 [M1 VMM 评估](docs/status/2026-11-26-m1-vmm.md) |
| M2 自建镜像流水线 | 已完成（2026-12-02）。干净版本号的最终 `openwsa` 内核已在本地 WSL2 完成合批编译与校验（`6.12.74-android16-6-g5d97738d6b33`，无 `-dirty` 后缀）；`openwsa_x86_64` 桌面镜像在云构建机完成整包构建，含 131 个自编内核模块，Digitalis 以源码方式合入，产物下载后 SHA-256 复核通过。WHP 验收通过：`sys.boot_completed` 28.48 秒、`desktop` 特征、dm-verity `enforcing`、`cpufreq` 与 `cpuidle` 为空、退出码全 0，GPU 读回探针 `VULKAN=PASS`（Arc B390）与 `GLES=PASS`（ANGLE 3.2），ARM64-only 探针实测翻译执行。见 [云端构建记录](docs/status/2026-12-02-m2-cloud-build.md)、[Digitalis 接入记录](docs/status/2026-12-02-digitalis-integration.md) 与 [系统镜像构建](image/README.md) |
| 封版镜像（两个变体） | 已完成（2026-12-09/10）。`user` 与 `userdebug` 各在自建云构建机上整包构建（每个变体约 2.5 小时），11 项启动判据全部通过：API 37、`dm-verity` 与 `SELinux` 均 enforcing、Vulkan 与 GLES 3.2 走宿主 Intel Arc B390、VMM 与宿主管道退出码全 0。内核 `6.12.74-android16-6-g17d50baab172`。见 [user 验收](docs/status/2026-12-09-user-acceptance.md)、[userdebug 验收](docs/status/2026-12-09-userdebug-acceptance.md) |

参考机器（Intel Arc 核显、WHP 已启用）的探测结果记录在 [docs/status/2026-11-25-environment.md](docs/status/2026-11-25-environment.md)。这台机器也是显卡适配的验收基线，其他显卡的结果记录在 [GPU 兼容性矩阵](docs/gpu-compatibility.md)。

## 快速开始

环境要求：

- Windows 11 x86_64，Build 22000 或更高
- 已启用“Windows 虚拟机监控程序平台”功能（WHP；未开启时可通过安装脚本、`openwsa setup --enable-whp` 或图形界面一键提权启用）
- 从源码构建时需要 Rust 1.99 或更高（MSRV 1.91），MSVC 工具链（版本由 `rust-toolchain.toml` 固定，rustup 会自动安装）

### 方式一：下载发行包（推荐）

| 发行包 | 内容 | 大小 |
|---|---|---|
| `OpenWSA-v0.2.0-win64-bundle.zip` | 开箱即用：启动器、crosvm、gfxstream 运行时 DLL、`media/` 系统镜像、客机代理 APK | 约 1.4 GB |
| `OpenWSA-v0.2.0-win64-launcher.zip` | 只含启动器与安装脚本，组件在「组件与下载」页按需下载 | 约 8 MB |
| `OpenWSA-v0.2.0-win64-vmm-crosvm.zip` | VMM 运行时：`crosvm.exe`、`gfxstream_backend.dll`、`libslirp-0.dll`、`r8Brain.dll` | 约 7 MB |
| `OpenWSA-v0.2.0-win64-media.zip` | Android 系统镜像目录 `media/` | 约 1.4 GB |

整合包解压到任意目录后双击 `openwsa-gui.exe`，启动器会按本机硬件生成推荐配置，首次启动时若图形界面提示缺少 WHP，可按引导一键启用。校验命令：`Get-FileHash <包名> -Algorithm SHA256`，与 Release 上的 `SHA256SUMS.txt` 对照。

也可以把解压目录交给安装脚本，部署到 `%LOCALAPPDATA%\OpenWSA`、注册开始菜单与 `.apk` 关联：

```powershell
.\install-openwsa.ps1                 # 发行包或源码仓库都可用
.\install-openwsa.ps1 -AutoBuild      # 源码仓库中尚未编译时自动编译
```

### 方式二：从源码构建与运行

构建指南见 [docs/building.md](docs/building.md)：启动器几秒钟，客机代理需要 Android SDK/NDK，crosvm 需要拉上游源码并应用 [`vmm/crosvm`](vmm/crosvm/README.md) 的补丁栈，系统镜像需要一次 AOSP 同步与整包构建（云构建机每个变体约 2.5 小时）。只验证本机条件时不需要镜像：

```powershell
git clone https://github.com/Xtopia5616/openWSA.git
cd openWSA
cargo build --workspace
cargo run -p openwsa-launcher                       # 图形化启动器
cargo run -p openwsa-launcher -- setup --auto       # 首次使用引导：就绪检查 + 按硬件写入推荐配置
cargo run -p openwsa-launcher -- setup --enable-whp # WHP 未开启时通过 UAC 一键启用
cargo run -p openwsa-launcher -- doctor             # 只做环境探测
```

要真正启动安卓应用，还需要 crosvm（[构建说明](docs/building.md#vmmcrosvm-windows-分支)）、gfxstream 渲染器与一次镜像构建（[构建指南](docs/building.md#系统镜像m2)、[系统镜像构建](image/README.md)）。代理 APK 不进版本库，镜像构建前先跑 `pwsh guest/agent/build-agent.ps1`。
`openwsa.exe` 一个文件承担两种入口：不带参数时打开图形化启动器（含启动前就绪清单、实例控制、应用列表、智能推荐配置、设备工具、环境诊断与一键启用 WHP、运行日志，并支持拖放 `.apk` 安装），带子命令时按命令行工具运行。`openwsa-gui.exe` 是同实现的 windows 子系统入口，供需要零控制台窗口的快捷方式使用。

启动器使用 `eframe`（`egui` + `glow`）与 `rfd` 实现图形化界面与原生文件选择框，并用 `windows-sys` 处理注册表、管道 I/O、多窗口渲染与系统托盘集成。需要离线构建时，在有网络的机器上先执行 `bash tools/dev/vendor.sh` 把依赖取到 `vendor/` 并写 `.cargo/config.toml`，之后就能用 `cargo build --workspace --offline` 构建；`vendor/` 不进版本库，CI 每次都会跑一遍这条路径。

`doctor` 检查 Windows 版本、WHP 接口与虚拟机监控程序、VBS、固件虚拟化、显示适配器、Vulkan 设备、物理内存与可用提交内存、进程权限。Vulkan 部分按 `deviceType` 区分硬件设备与软件实现（SwiftShader、lavapipe 之类），只有软件实现时给出警告；可用提交内存（`available_page_file`）低于 4 GiB 时同样告警，避免启动客机时才撞上 Win32 1455；监控程序厂商取自 CPUID，识别到 VMware、VirtualBox 这类非 Hyper-V 的实现时给出警告。默认退出码为 0；`--strict` 在任一检查失败时返回 1，供安装脚本与 CI 调用。

样例输出（Intel 核显、WHP 已启用的机器）：

```text
openwsa 0.1.0 doctor

OS           Windows 11 Pro Dev（Build 29708.1003，x86_64）
CPU          Intel(R) Core(TM) Ultra X7 358H / 16 逻辑核
Memory       9.0 GiB 可用 / 31.5 GiB 总计，提交可用 22.0 GiB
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
[ok]   提交内存充足：可用 22.0 GiB，够启动客机
[info] VBS 正在运行：WHP 运行在 Hyper-V 之上，与 WSL2、VBS 共存
[ok]   Vulkan 可用：2 个硬件设备，满足 gfxstream 宿主渲染条件

结论：环境满足 OpenWSA 的启动条件。
```

## 仓库结构

| 路径 | 内容 | 许可证 |
|---|---|---|
| `crates/launcher` | 启动器与环境探测（`openwsa` / `openwsa-gui`） | GPL-3.0-or-later |
| `guest` | 客机桌面代理（`OpenWSAAgent`）与 Codec2 解码组件 | Apache-2.0 |
| `image` | AOSP 设备树、内核配置与镜像构建 | Apache-2.0 |
| `vmm` | crosvm 分支说明、补丁与启动脚本（源码在独立仓库） | BSD-3-Clause |
| `tools/installer`、`tools/compat`、`tools/m0`–`tools/m7` | 安装引导、兼容性测试平台与里程碑验证脚本 | GPL-3.0-or-later |
| `tools/cloud` | 云构建机带宽、构建与产物回传脚本 | Apache-2.0 |
| `tools/dev` | 离线构建、文档链接检查、平台测试密钥与验收探针 | GPL-3.0-or-later |
| `docs` | 文档索引、技术路线、设计记录、ADR 与过程记录 | GPL-3.0-or-later |
| `.github` | CI、Dependabot 与协作模板 | — |

只登记源码与文档。APK、`.class`、`classes.dex`、`debug.keystore` 与 `build/` 下的产物都由脚本现编，见[构建指南](docs/building.md#客机代理与探针-apk)；`tools/dev/android-test-keys` 里的 AOSP 公开 `test-keys` 附有 [NOTICE](tools/dev/android-test-keys/NOTICE.md)。

## 文档

完整索引见 [docs/README.md](docs/README.md)。常用入口：

- [路线图与任务清单](docs/roadmap.md)、[进度与交接](docs/status/2026-12-10-handoff.md)
- [技术路线（第三版）](docs/design/technical-route-v3.md)、[架构决策记录](docs/adr/README.md)
- [构建指南](docs/building.md)、[系统镜像构建](image/README.md)、[云构建机工具](tools/cloud/README.md)
- [封版镜像验收](docs/status/2026-12-09-user-acceptance.md)（user）与 [userdebug](docs/status/2026-12-09-userdebug-acceptance.md)
- [M0 基线记录](docs/status/2026-11-25-m0-baseline.md)、[M1 VMM 评估](docs/status/2026-11-26-m1-vmm.md)、[M2 启动与镜像构建验收](docs/status/2026-11-28-m2-cuttlefish-whp.md)
- [GPU 兼容性矩阵](docs/gpu-compatibility.md)、[应用兼容性报告](docs/compat/COMPATIBILITY.md)
- [变更记录](CHANGELOG.md)、[安全模型与漏洞报告](SECURITY.md)、[贡献指南](CONTRIBUTING.md)、[行为准则](CODE_OF_CONDUCT.md)

## 许可证

项目按模块分层授权，完整文本见 `LICENSES/`：

| 部分 | 许可证 |
|---|---|
| 启动器、窗口、输入映射、安装器、文档 | GPL-3.0-or-later |
| AOSP 设备树、框架补丁、桌面集成代理 | Apache-2.0 |
| crosvm 分支（独立仓库） | BSD-3-Clause |
| 内核改动 | GPL-2.0 |

根目录 `LICENSE` 为 GPL-3.0 全文。分发镜像或二进制时，按对应许可证提供源码。提交代码需要 DCO 签署：提交时加 `-s`，然后运行 `python tools/dev/check-signoff.py --range origin/main..HEAD` 自查，CI 也会检查每个提交的 `Signed-off-by`。全文见 [DCO](DCO)。

## 参与

项目处于早期阶段，最有价值的贡献是实测数据与底层改进：crosvm 在 WHP 上的合成时钟与通知端口优化，以及你手上那张显卡的 gfxstream 验证结果。项目只有一台 Intel 核显参考机，NVIDIA、AMD 与 Intel 独显的适配靠社区补充：按 `tools/m1` 说明用 crosvm 跑通探针，把结果填进 [GPU 兼容性矩阵](docs/gpu-compatibility.md) 即可，不要求改代码，也不再要求跑对照 VMM（[ADR-0019](docs/adr/0019-gpu-matrix-crosvm-only.md)）。提交前请阅读 [CONTRIBUTING.md](CONTRIBUTING.md)。
