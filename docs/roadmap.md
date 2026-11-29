# 路线图

本文把技术路线中的里程碑拆成可执行的任务，并记录进度。完成标准沿用[技术路线第三版](design/technical-route-v3.md)第 9 节，状态随后续提交更新。

## 排序原则

- M0 完成、M1 底座定案后启动 M2。
- 首个公开版本在 M4 完成时发布，只承诺 M0 到 M4 的范围。
- M5 在 VMM 层进行，与 M3、M4 互不阻塞，有人力就并行。
- M6 之后按贡献者兴趣与用户反馈排期。

## 里程碑总表

| 编号 | 目标 | 完成标准 | 状态 |
|---|---|---|---|
| M0 | 启动基线与对照 | crosvm 与 gameDroid 的 VMM 各自在 WHP 上启动预编译的 Cuttlefish x86_64_only 镜像，多核时钟稳定；记录启动时间、Geekbench、VM exit 次数、空闲 CPU 占用 | 完成（多核时钟已达成：跨 vCPU 时钟测试测得两个 vCPU 的速率差 ≤0.04 ppm、同一 TSC 时刻读数差 ≤0.4 µs（自动授时开启）；Geekbench 有效性以跑分前关闭客机自动授时为前提；宿主时钟已于 2026-11-26 10:44 恢复同步（Leap 0，偏差 0.06 s 以内）。两个 VMM 都完成启动：crosvm 28.5 s / gameDroid 25.5 s，本轮重测 crosvm 34–76 s；稳定空闲 CPU：crosvm 7.16% 单核 / gameDroid 7.58% 单核；VM exit 已采到 crosvm 的：Io 737,813 / MMIO 91,135 / CPUID 1,531（141.6 s 窗口），gameDroid 无等价统计；两个 VMM 的 Geekbench 5 用同一方法交替复测：crosvm 6 轮有效、中位单核 942 / 多核 1777（926–1137 / 1739–1861），gameDroid 5 轮有效、中位单核 893 / 多核 1844（868–943 / 1808–1960），两者基本持平；crosvm 的客机网络修通（slirp DHCP `10.0.2.4/24`，需要 `0006` 与 `no_timer_check`），命令通道走 TCP 反连 shell，串口输入由 `0009` 提供、不再需要 `stdin=true`，客机内 UI 自动化已固定成 `tools/m0/scripts/crosvm-geekbench.script`；窗口几何与输入已打通（`0010` + `-WindowTouch`，见 `tools/m0/window-input.ps1`）） |
| M1 | 真实 GPU 与底座决策 | gfxstream 在参考机（Intel Arc B390）上跑通 Vulkan 与 GLES，其他显卡按 [GPU 兼容性矩阵](gpu-compatibility.md)记录社区结果；与 AVD 对比跑分，Google Play Games PC 对照在参考机标记为无法启动、不计入；按四项标准选定底座；评估多窗口方案与渲染器隔离 | 完成（2026-11-29）。参考机的 Vulkan、GLES、受限 GPU 子进程和 WHP 回报页复用已通过，AVD 与原生 Windows 的 GLES 对照已有；四项标准已满足，crosvm 已定案（[ADR-0002](adr/0002-vmm-base-selection.md)）。Google Play Games PC 对照标记为无法启动：安装器等待的共享服务反复启动超时，开发版前端停在启动画面，不再尝试。见 [M1 VMM 评估](status/2026-11-26-m1-vmm.md) |
| M2 | 自建镜像流水线 | 自动构建 AOSP 17：自编内核（Hyper-V 支持、无滴答、气球）、Digitalis、microG 补丁、系统裁剪、桌面窗口模式 | 进行中。自编 `stock` 与 `openwsa` 内核均已通过 WHP 启动和 GPU 验收，`openwsa` 通过气球、空闲页回报和空闲停滴答测试。AOSP 17 Cuttlefish 基线镜像已从源码构建并在 WHP 验收。OpenWSA 设备树与自编内核接入脚本已提交，解析和模块校验通过，完整构建等构建机恢复 |
| M3 | 应用日常可用 | 单窗口下 Windows 输入法、音频与麦克风、网络、剪贴板、文件共享、APK 安装、应用模式动态内存；多窗口方案定案 | 未开始 |
| M4 | 桌面集成，首发 | 每应用窗口、开始菜单、通知、文件拖放、DPI 适配；VMM 沙箱；安装器（含启用 WHP 的引导）；达到空闲 CPU 与内存目标 | 未开始 |
| M5 | 虚拟化开销优化 | crosvm 在 WHP 上开启合成处理器特性，并在 CPUID 中向客机报告 "Microsoft Hv" 签名与对应特性位；随后依次落地合成定时器与参考 TSC、APIC 模拟、doorbell、HLT 处理，每项单独量化收益；达到 CPU 目标；评估快照恢复 | 未开始。2026-11-28 的客机启动日志为 `Booting paravirtualized kernel on bare hardware`，时钟源 `tsc`，crosvm 目前不报告任何虚拟机签名 |
| M6 | 摄像头与视频解码 | 扫码、视频通话可用；短视频应用使用硬件解码；定位可用 | 未开始 |
| M7 | 游戏 | 游戏模式（固定内存、预映射）；零拷贝上屏并实测帧时延；高刷新率；移植 gameDroid 的输入映射；达到 GPU 目标 | 未开始 |
| M8 | 兼容性平台 | 自动化兼容测试与公开结果页（从 M2 起可并行建设） | 未开始 |

## M0：启动基线与对照

M0 的判断标准是同一份基线数据，不是功能数量。两个 VMM 用同一镜像、同一组测量方法，数据才可对照。

- [x] 建立仓库、许可证分层与架构决策记录（2026-11-25）
- [x] 启动器脚手架与 `doctor` 在参考机器上通过（2026-11-25，记录见 [status/2026-11-25-environment.md](status/2026-11-25-environment.md)）
- [x] 获取 Google 预编译的 Cuttlefish `aosp_cf_x86_64_only_phone` 镜像，固定构建 16968706 与校验和（见 [status/2026-11-25-m0-baseline.md](status/2026-11-25-m0-baseline.md)）
- [x] 构建 crosvm 的 Windows 版本（WHP 后端，BSD-3-Clause 分支，构建脚本与补丁见 `tools/m0/` 与 `vmm/crosvm/`）
- [x] 在 WHP 上启动该镜像：gameDroid 的 bvmm 已完成；crosvm 补齐 sensors 的两条宿主通道（`/dev/hvc18` control、`/dev/hvc19` data）后也到 `sys.boot_completed=1`（2026-11-25，见 [status/2026-11-25-m0-baseline.md](status/2026-11-25-m0-baseline.md)）
- [x] 多核时钟稳定：**达成**（2026-11-26）——`tools/m0/clock-test.ps1` 在自动授时开启时测得两个 vCPU 的速率差 ≤0.04 ppm、同一 TSC 时刻读数差 ≤0.4 µs、10 s 内漂移 ≤0.3 µs；Geekbench 5 的有效性以跑分前关闭客机自动授时为前提；宿主时钟已恢复同步（Leap 0，偏差 0.06 s 以内），见 [status/2026-11-25-m0-baseline.md](status/2026-11-25-m0-baseline.md)
- [x] 用 gameDroid 的 VMM 启动同一构建的镜像，2 vCPU / 4 GiB 下 `sys.boot_completed=1` 用时 31.5 s（同一方法重测为 25.5 s，见 [status/2026-11-25-m0-baseline.md](status/2026-11-25-m0-baseline.md)）
- [x] 采集 crosvm 的 VM exit 次数：修掉统计打印里的死锁后，用控制套接字让 crosvm 干净退出即可打印；141.6 s 窗口（启动 + 60 s 空闲）Io 737,813 / MMIO 91,135 / CPUID 1,531（2026-11-25，补丁 `vmm/crosvm/0005-windows-exit-stats-deadlock.patch`，见 [status/2026-11-25-m0-baseline.md](status/2026-11-25-m0-baseline.md)）
- [x] 采集 gameDroid 的 Geekbench：2 vCPU / 4 GiB 下 Geekbench 5.4.1 单核 502、多核 772（2026-11-25；需要先上滑解锁屏幕、把网卡改回 `eth2` 拿到 DHCP，再用宿主上的 204 服务让连通性验证通过，结果页见 [status/2026-11-25-geekbench5-gamedroid.png](status/2026-11-25-geekbench5-gamedroid.png)）
- [x] 采集 crosvm 的 Geekbench：Geekbench 5.4.1 三次运行单核 978 / 1017 / 959、多核 1890 / 1871 / 1827，中位数单核 978 / 多核 1871（2 vCPU / 4 GiB，2026-11-25）。通路是 ttyS0 一行引导拉起 TCP 反连 shell，之后解锁、`am start`、点 RUN、`screencap` 取回都走这条通道；ttyS0 输入由 `0009` 的阻塞读者提供，`stdin=true` 已删除。第 3 次跑分窗口宿主总 CPU 28–47%。结果页见 [第一次](status/2026-11-25-geekbench5-crosvm.png)、[第二次](status/2026-11-25-geekbench5-crosvm-2.png)、[第三次](status/2026-11-25-geekbench5-crosvm-3.png)，根因与复现见 [status/2026-11-25-m0-handoff.md](status/2026-11-25-m0-handoff.md)
- [x] 采集冷启动到可操作：crosvm 用 logcat（virtio-console num=3）打点，home resumed 约 38 s（框架层判定）；gameDroid 为 boot 46.6 s + Settings `am start -W` 3.1 s（2026-11-25，见 [status/2026-11-25-m0-baseline.md](status/2026-11-25-m0-baseline.md)）
- [x] 让 crosvm 的窗口显示并接输入：`0007` + `0008` 让 scanout 0 可见并呈现画面；`0010` 让窗口按工作区缩放居中（720×1080 的显示 → 598×912 窗口、582×873 客户区，工作区 1536×912），`-WindowTouch` 后客机出现 `Crosvm Virtio Multitouch Touchscreen 0`，投递的上滑手势从应用抽屉切到 Clock 应用（2026-11-26，截图 [前](status/2026-11-26-window-before.png) / [后](status/2026-11-26-window-after.png)，工具 `tools/m0/window-input.ps1`）
- [x] 整理两份数据，作为 M1 底座决策的输入：启动时间、空闲 CPU、VM exit、两个 VMM 的 Geekbench、冷启动都已写进 [status/2026-11-25-m0-baseline.md](status/2026-11-25-m0-baseline.md)，逐项证据与复现见 [status/2026-11-25-m0-handoff.md](status/2026-11-25-m0-handoff.md)
- [x] 同一方法交替复测 Geekbench 5：两批各 6 轮，有效 crosvm 6 轮、gameDroid 5 轮；中位数 crosvm 单核 942 / 多核 1777、gameDroid 893 / 1844，两者基本持平（2026-11-26，宿主负载 94–100%，两轮无效与工具改动见 [基线记录的最终复测](status/2026-11-25-m0-baseline.md)）

采集基线时记录机器配置、Windows Build、驱动版本与镜像版本；数据不附环境的，不进入比较。

## M1：底座决策

首轮沿用 M0 实测的 Cuttlefish 16644040 镜像，crosvm 和 gameDroid 都在 Intel Arc B390 上通过 gfxstream 的 Vulkan 与 GLES 探针。crosvm 未挂接 logcat 管道的复测正常退出。复现命令和软件对照见 [M1 实验记录](status/2026-11-26-m1-gfxstream.md)。

后续修复了 crosvm 的 logcat 断连 panic 和 WHP 回报页复用。已验证第二个 scanout 可热插拔、气球可充放 256 MiB，独立 GPU 进程可在 Windows 低完整性的受限令牌下完成 Intel Vulkan 和 GLES。GLES 离屏对照已覆盖两个 VMM、AVD 和原生 Windows。四项标准满足后，crosvm 已定案为底座。见 [M1 VMM 评估](status/2026-11-26-m1-vmm.md)。

两个候选在 Intel 驱动 `32.0.101.9034` 上复测通过，参考机的 GPU 验收到此为止。NVIDIA、AMD 与 Intel 独显都不在 M1 的完成条件里：作者手头只有这一台机器，其他显卡由社区用同一脚本提交，结果记入 [GPU 兼容性矩阵](gpu-compatibility.md)，不阻塞 M1 定案（[ADR-0009](adr/0009-gpu-coverage-baseline.md)）。参考机的 Google Play Games PC 对照标记为无法启动：2026-11-28 安装开发版时，安装器等待的 Google Play Games Services 共享服务反复启动超时（Win32 1053，事件 7009），开发版能拉起 crosvm，但前端停在启动画面，ADB 停在 `unauthorized`；排查未定位到可修复的根因。2026-11-29 记为无法启动，不再尝试，也不计入 M1 的完成判定。AVD 与原生 Windows 的 GLES 对照保留为外部对照。见 [M1 复现步骤](../tools/m1/README.md#按显卡验证两个-vmm)。

M1 已按四项标准在 crosvm 与 gameDroid 的 VMM 之间定案：

| 标准 | 判断方式 |
|---|---|
| GPU 是否跑通 | gfxstream 在参考机（Intel Arc B390）上完成 Vulkan 与 GLES 基本负载；其他厂商的结果见 [GPU 兼容性矩阵](gpu-compatibility.md)，只作参考 |
| CPU 与 GPU 跑分 | 同一镜像、同一测试，与原生 Windows 和 AVD 对照 |
| 加入 WHP 优化的难易 | 第 2.2 节各项在代码中的落点、需要的改动量与上游接受度 |
| 多 scanout 与气球设备 | 动态增减 scanout、virtio-balloon 与空闲页回报的现有支持 |

两个候选的 gfxstream 都不可用时，转为评估 OpenVMM 加移植 gfxstream（rutabaga_gfx），最后退路是 AEMU。本次结论已写入 [ADR-0002](adr/0002-vmm-base-selection.md)，状态改为“已接受”。

## M2 自建镜像流水线

- [x] 固定 AOSP `android-17.0.0_r1`，提供同步、构建和产物校验入口。见 [系统镜像构建](../image/README.md)。
- [x] 初始化锁定的 manifest，试同步 `build/release`、`build/make` 和 `device/google/cuttlefish`。从 Google 预编译的 Cuttlefish 镜像和 host 包生成直连内核和两块磁盘，在 WHP 验证启动、dm-verity 和 GPU 探针。见 [M2 启动验收](status/2026-11-28-m2-cuttlefish-whp.md)。
- [x] 校验下载锁中同为 `16968706` 的镜像和 host 包的 SHA-256，在 Windows crosvm/WHP 上复验启动、dm-verity 和 gfxstream 的 Vulkan、GLES。见 [同构建包复验](status/2026-11-28-m2-cuttlefish-whp.md#2026-11-29-同构建包复验)。
- [x] 按构建 `15076761` 的源码清单用 Kleaf 编译 `stock` 变体。替换 `16968706` 的直连内核和 19 个第一阶段模块后，Windows crosvm/WHP 验证通过。见 [自编 stock 内核](status/2026-11-28-m2-cuttlefish-whp.md#自编-stock-内核)。
- [x] 构建 `openwsa`，编入 Hyper-V 客户机支持、关闭 IA32 兼容。WHP 验证启动、第一阶段气球与 zram 模块加载、气球充气与回收、空闲页回报和空闲停滴答。见 [自编 openwsa 内核](status/2026-11-28-m2-cuttlefish-whp.md#自编-openwsa-内核)。
- [x] 在独立的 Kleaf x86_64 内核目标中内置 virtio 块设备、PCI、控制台、网络与气球驱动。WHP 验证了启动、块设备、控制台设备、网络回连、GPU 和气球充放。见 [virtio 内置验收](status/2026-11-28-m2-cuttlefish-whp.md#virtio-内置)。
- [x] 在 Linux 构建机同步 AOSP 17 源码，生成 Cuttlefish 基线镜像和同次构建的 host 包。下载并校验后，在 Windows crosvm/WHP 上验证启动、dm-verity、Vulkan 和 GLES。见 [自建系统镜像验收](status/2026-11-28-m2-cuttlefish-whp.md#自建系统镜像验收)。
- [ ] 派生 OpenWSA 的 64 位设备树，把自编内核接入系统镜像构建，同时重建 `system_dlkm` 与 `vendor_dlkm`。设备树、`stage` 流程和构建后校验已提交，等待构建机恢复后做完整构建与 WHP 复验，见 [设备树与内核接入](status/2026-11-28-m2-cuttlefish-whp.md#设备树与内核接入)。
- [ ] 集成 Digitalis `android17`，运行 ARM64-only APK 并验证翻译实际执行。
- [ ] 裁剪电话、蓝牙等组件，验证预编译覆盖率、镜像体积、冷启动和实例数据隔离。
- [ ] 启用 Android 桌面窗口模式，在客机内验证应用窗口行为。已在自建基线上验证运行时自由窗口：两个 `mode=freeform` 任务带标题栏并排显示；桌面优先的任务栏与桌面产品配置随下一次镜像构建接入，见 [自由窗口探针](status/2026-11-28-m2-cuttlefish-whp.md#自由窗口探针)。
- [ ] 验证可选 microG 集成，检查框架改动的包名与证书限制。

参考机的 Debian WSL2 有 16 个逻辑 CPU 和 23.5 GiB 可见内存，已用于本地内核构建。AOSP 全量同步和构建使用香港 Linux 云主机，16 vCPU、61.7 GiB 可见内存，启动任务时约有 516 GiB 可用磁盘。见 [云端构建记录](status/2026-11-28-m2-cuttlefish-whp.md#2026-11-29-aosp-云端构建)。

## 发布范围

首发版本（M4）承诺：每应用窗口、Windows 输入法、音频与麦克风、网络、剪贴板、文件共享、APK 安装、应用模式动态内存、安装器与 VMM 沙箱。游戏模式、摄像头、硬件解码、高刷新率与键位映射在首发之后。







