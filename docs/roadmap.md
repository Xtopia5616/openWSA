# 路线图

本文把技术路线中的里程碑拆成可执行的任务，并记录进度。完成标准沿用[技术路线第三版](design/technical-route-v3.md)第 9 节，状态随后续提交更新。

## 排序原则

- M0 完成、M1 底座定案后启动 M2。
- 首个公开版本在 M4 完成时发布，只承诺 M0 到 M4 的范围。
- 影响首发空闲功耗与网络中断稳定的两项 WHP 低开销能力（合成时钟/定时器与通知端口 doorbell）前移至 M3/M4 完成（[ADR-0020](adr/0020-whp-enlightenment-schedule.md)）；其余深度虚拟化优化与快照恢复留在 M5。
- M6 之后按贡献者兴趣与用户反馈排期。
- 性能目标仍按技术路线 0.1 节执行。是否改为“只作参照、不作发布门槛”尚未定，见[技术路线](design/technical-route-v3.md)第 0.1 节。
- 剩余镜像构建按成本排期（实例小时与流量），见[剩余构建排期与编译期检查](status/2026-12-04-remaining-build-plan.md)。

## 里程碑总表

| 编号 | 目标 | 完成标准 | 状态 |
|---|---|---|---|
| M0 | 启动基线与对照 | crosvm 与 gameDroid 的 VMM 各自在 WHP 上启动预编译的 Cuttlefish x86_64_only 镜像，多核时钟稳定；记录启动时间、Geekbench、VM exit 次数、空闲 CPU 占用 | 完成（多核时钟已达成：跨 vCPU 时钟测试测得两个 vCPU 的速率差 ≤0.04 ppm、同一 TSC 时刻读数差 ≤0.4 µs（自动授时开启）；Geekbench 有效性以跑分前关闭客机自动授时为前提；宿主时钟已于 2026-11-26 10:44 恢复同步（Leap 0，偏差 0.06 s 以内）。两个 VMM 都完成启动：crosvm 28.5 s / gameDroid 25.5 s，本轮重测 crosvm 34–76 s；稳定空闲 CPU：crosvm 7.16% 单核 / gameDroid 7.58% 单核；VM exit 已采到 crosvm 的：Io 737,813 / MMIO 91,135 / CPUID 1,531（141.6 s 窗口），gameDroid 无等价统计；两个 VMM 的 Geekbench 5 用同一方法交替复测：crosvm 6 轮有效、中位单核 942 / 多核 1777（926–1137 / 1739–1861），gameDroid 5 轮有效、中位单核 893 / 多核 1844（868–943 / 1808–1960），两者基本持平；crosvm 的客机网络修通（slirp DHCP `10.0.2.4/24`，需要 `0006` 与 `no_timer_check`），命令通道走 TCP 反连 shell，串口输入由 `0009` 提供、不再需要 `stdin=true`，客机内 UI 自动化已固定成 `tools/m0/scripts/crosvm-geekbench.script`；窗口几何与输入已打通（`0010` + `-WindowTouch`，见 `tools/m0/window-input.ps1`）） |
| M1 | 真实 GPU 与底座决策 | gfxstream 在参考机（Intel Arc B390）上跑通 Vulkan 与 GLES，其他显卡按 [GPU 兼容性矩阵](gpu-compatibility.md)记录社区结果；与 AVD 对比跑分，Google Play Games PC 对照在参考机标记为无法启动、不计入；按四项标准选定底座；评估多窗口方案与渲染器隔离 | 完成（2026-11-29）。参考机的 Vulkan、GLES、受限 GPU 子进程和 WHP 回报页复用已通过，AVD 与原生 Windows 的 GLES 对照已有；四项标准已满足，crosvm 已定案（[ADR-0002](adr/0002-vmm-base-selection.md)）；后续社区显卡记录只验收 crosvm（[ADR-0019](adr/0019-gpu-matrix-crosvm-only.md)）。Google Play Games PC 对照标记为无法启动：安装器等待的共享服务反复启动超时，开发版前端停在启动画面，不再尝试。见 [M1 VMM 评估](status/2026-11-26-m1-vmm.md) |
| M2 | 自建镜像流水线 | 自动构建 AOSP 17：自编内核（Hyper-V 支持、无滴答、气球、干净版本号）、桌面产品配置与静态默认 HAL、移除手机专属用户态服务与 `buried_eth0`、集成 Digitalis；不裁剪内核子系统，microG 默认编入（[ADR-0010](adr/0010-kernel-builtin-scope.md)、[ADR-0021](adr/0021-microg-default-restricted-spoofing.md)、[ADR-0018](adr/0018-device-tree-desktop-and-hal.md)） | 完成（2026-12-02）。干净版本号的 `openwsa` 内核（`6.12.74-android16-6-g5d97738d6b33`，132 模块）已在本地 WSL2 合批编出；`openwsa_x86_64` 桌面配置与 Digitalis 源码集成已在云端构建并完成 WHP 验收，ARM64-only 探针实测 `memfd_exec=4` 翻译执行，microG 随第五批镜像编入（[ADR-0021](adr/0021-microg-default-restricted-spoofing.md)），待构建验收 |
| M3 | 应用日常可用与底层收敛 | Rust 启动器接管 VM 编排并补强 `doctor`；前移落地 WHP 合成时钟/定时器与 doorbell（[ADR-0020](adr/0020-whp-enlightenment-schedule.md)）；宿主输入法上屏提交桥加按键直通（[ADR-0014](adr/0014-ime-guest-side.md)）、音频与麦克风、网络（未计费 Wi-Fi 上报与宿主代理同步）、剪贴板、vsock 控制/数据双通道文件共享与挂载路径（[ADR-0013](adr/0013-file-sharing-vsock.md)）、APK 安装、应用模式工作集与提交内存双层回收；单窗口直上屏与多窗口两种模式：多窗口的每个应用窗口是宿主窗口加客机可信虚拟显示，帧经 vsock 回传（[ADR-0022](adr/0022-per-app-window-frame-transport.md)，部分替代 [ADR-0015](adr/0015-multi-window-scanout.md)）与 `Display 0` 系统弹窗兜底 | 进行中（`OpenWSAAgent` 已编入 `openwsa_x86_64` 并以 `u:r:openwsa_agent` 域在 `--sandbox` WHP 上端到端运行，`0029` + Low-IL `vsock` 管道 ACL 修复后 `apps=12`、`APK_INSTALL`、`IME_COMMIT`、`accessibility=true`、`notification=true`、剪贴板、`DISPLAY0_FOCUS` 与 `0024` 工作集收缩全部实测通过；`openwsa launch` 默认落 `Display 0` 主窗口；多窗口改走 ADR-0022 的宿主窗口加私有可信虚拟显示，不再依赖扩展屏 `canHostTasks`，第十批镜像已验收（可信显示、帧回传、输入、缩放与关窗均通过，见[第十批验收](status/2026-12-04-image-batch-10-acceptance.md)）；待补 `--share` SAF 挂载联调；网络已实测可用（`eth0` 经 slirp DHCP 拿到 `10.0.2.4/24`，DNS 与默认路由正常），宿主代理改为 `--host-proxy` 显式开启；未计费 Wi-Fi 上报 2026-12-05 改回本轮并在 b12 落地：框架层 `config_ethernet_interfaces` 把 eth0 报成 `TRANSPORT_WIFI`（默认能力集含 `NOT_METERED`），见[镜像冻结 b12](status/2026-12-05-image-freeze-b12.md)，见[第七批记录](status/2026-12-04-image-batch-7.md)） |
| M4 | 桌面集成，首发 | 单窗口直上屏正式化、开始菜单、通知、文件拖放、动态 DPI 适配；VMM 沙箱（进程隔离加受限令牌，消除调试版 UCRT 依赖，[ADR-0017](adr/0017-vmm-sandbox-performance.md)）；安装器（含启用 WHP 的引导）；达到空闲 CPU 与内存目标。多窗口（[ADR-0022](adr/0022-per-app-window-frame-transport.md)）排到首发后 | 进行中（`0023` 纯 Win32 沙箱无 `ucrtbased.dll`、`0028` Per-Monitor V2 DPI（`720×1600@320` 0 交换链错误）、`shortcuts` 12 项 `.lnk`/`.ico` 同步、真实通知转发 `notifications.log`、`tray`/`settings`、WHP 安装脚本预检及 `0.748%` 空闲 CPU / `1717.6 MiB` WS 已实测通过；多应用独立窗口 `canHostTasks` 切换待收口；单窗口窗口拖放端到端已验收（普通文件落 `Download`、APK 走 `APK_INSTALL`，见[拖放验收](status/2026-12-05-window-drag-and-drop.md)），验收用的 2D crosvm 已重建以包含 `0026`；首发只启用单窗口（[ADR-0022](adr/0022-per-app-window-frame-transport.md) 已接受，多窗口排到首发后）） |
| M5 | 深度虚拟化优化与快照 | 在 M3 合成时钟与 doorbell 基础上，细化 APIC 与空闲 HLT 处理、测量大页与预映射收益，每项单独量化收益；达到 CPU 90% 目标；评估快照保存与 3 秒恢复 | 已阶段完成（2026-12-03，`Io` exit 降 `94.7%`、`Mmio` 降 `92.7%`、`Cpuid` 降 `54.1%`；`snapshot take` `5,382 ms` 落盘 `3 GiB`，`--restore` **`2,214 ms`（< 3 s）**恢复，见 [M5 实测记录](status/m5-virtio-opt-and-snapshot.md)；M5 未重测 Geekbench 对原生 CPU 90% 比率） |
| M6 | 摄像头与视频解码 | 扫码、视频通话可用；短视频应用使用硬件解码；定位可用。内核固定 android16-6.12（[ADR-0012](adr/0012-kernel-pin-android16-6-12.md)），只使用产物中已有的驱动 | 部分完成（2026-12-03，`openwsa camera list/push` 与 `openwsa location` 已完成 `Media Foundation -> vsock -> MediaStore` 与 `GPS_PROVIDER` 真实注入验收；完成 `virtio-media` 与 6.12 内核配合评估，硬解走 [ADR-0023](adr/0023-guest-codec2-vsock-host-decode.md) 的 Codec2→vsock 5002→宿主路线：宿主侧已实现并实测（`openwsa video list/probe`，90 项测试通过），但参考机上 Media Foundation 只枚举到软解、且软解在 EOS 前不出帧，硬件解码按 [ADR-0024](adr/0024-ffmpeg-video-backend.md) 交给可选的 ffmpeg 子进程（d3d11va/qsv 实测 `hardware:true`，300 帧 1080p 1.5–2.1 s），见[宿主解码桥实测](status/2026-12-04-video-decode-host-bridge.md)；客机组件在 b11 验收为 `frames=0`（320×240 默认尺寸提示 + 逐帧阻塞），`78b3bf2` 修复后随 b12 重新进镜像，按首帧 CRC、首帧延迟与强制失败回退验收，见[客机 Codec2](status/2026-12-04-video-decode-guest-codec2.md)） |
| M7 | 游戏 | 游戏模式（固定内存、全量预映射）；评估 DXGI 翻转模型 + DirectComposition 零拷贝上屏并实测帧时延；高刷新率；移植 gameDroid 的输入映射；达到 GPU 80% 目标 | 部分完成（2026-12-03，`--game-mode`、`--fps 120` 启动与 gameDroid TOML 键位/公平模式校验已实测；完成 DXGI Flip Model + DirectComposition 零拷贝方案评估，见 [M7 评估与设计记录](status/m7-dxgi-dcomp-evaluation.md)；实游戏 GPU 80% 跑分对比待续） |
| M8 | 兼容性平台 | 自动化兼容测试与公开结果页（从 M2 起可并行建设） | 已建成（2026-12-03，[run-compat.py](../tools/compat/run-compat.py) 已完成 `--sandbox` 实机 `e2eprobe` + `arm64probe`（182 次 Berberis 命中）`100.0%` PASS 验收并生成 [COMPATIBILITY.md](compat/COMPATIBILITY.md) 与 HTML 结果页） |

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

两个候选在 Intel 驱动 `32.0.101.9034` 上复测通过，参考机的 GPU 验收到此为止。NVIDIA、AMD 与 Intel 独显都不在 M1 的完成条件里：作者手头只有这一台机器，其他显卡由社区提交，结果记入 [GPU 兼容性矩阵](gpu-compatibility.md)，不阻塞里程碑，且定案后只需跑 crosvm 通路（[ADR-0009](adr/0009-gpu-coverage-baseline.md)、[ADR-0019](adr/0019-gpu-matrix-crosvm-only.md)）。参考机的 Google Play Games PC 对照标记为无法启动，不再尝试，也不计入完成判定。AVD 与原生 Windows 的 GLES 对照保留为外部对照。

M1 已按四项标准在 crosvm 与 gameDroid 的 VMM 之间定案：

| 标准 | 判断方式 |
|---|---|
| GPU 是否跑通 | gfxstream 在参考机（Intel Arc B390）上完成 Vulkan 与 GLES 基本负载；其他厂商的结果见 [GPU 兼容性矩阵](gpu-compatibility.md)，只作参考 |
| CPU 与 GPU 跑分 | 同一镜像、同一测试，与原生 Windows 和 AVD 对照 |
| 加入 WHP 优化的难易 | 第 2.2 节各项在代码中的落点、需要的改动量与上游接受度 |
| 多 scanout 与气球设备 | 动态增减 scanout、virtio-balloon 与空闲页回报的现有支持 |

本次结论已写入 [ADR-0002](adr/0002-vmm-base-selection.md)，状态改为“已接受”。

## M2 自建镜像流水线

- [x] 固定 AOSP `android-17.0.0_r1`，提供同步、构建和产物校验入口。见 [系统镜像构建](../image/README.md)。
- [x] 初始化锁定的 manifest，试同步 `build/release`、`build/make` 和 `device/google/cuttlefish`。从 Google 预编译的 Cuttlefish 镜像和 host 包生成直连内核和两块磁盘，在 WHP 验证启动、dm-verity 和 GPU 探针。见 [M2 启动验收](status/2026-11-28-m2-cuttlefish-whp.md)。
- [x] 校验下载锁中同为 `16968706` 的镜像和 host 包的 SHA-256，在 Windows crosvm/WHP 上复验启动、dm-verity 和 gfxstream 的 Vulkan、GLES。见 [同构建包复验](status/2026-11-28-m2-cuttlefish-whp.md#2026-11-29-同构建包复验)。
- [x] 按构建 `15076761` 的源码清单用 Kleaf 编译 `stock` 变体。替换 `16968706` 的直连内核和 19 个第一阶段模块后，Windows crosvm/WHP 验证通过。见 [自编 stock 内核](status/2026-11-28-m2-cuttlefish-whp.md#自编-stock-内核)。
- [x] 构建 `openwsa`，编入 Hyper-V 客户机支持、关闭 IA32 兼容。WHP 验证启动、第一阶段气球与 zram 模块加载、气球充气与回收、空闲页回报和空闲停滴答。见 [自编 openwsa 内核](status/2026-11-28-m2-cuttlefish-whp.md#自编-openwsa-内核)。
- [x] 在独立的 Kleaf x86_64 内核目标中内置 virtio 块设备、PCI、控制台、网络与气球驱动。WHP 验证了启动、块设备、控制台设备、网络回连、GPU 和气球充放。见 [virtio 内置验收](status/2026-11-28-m2-cuttlefish-whp.md#virtio-内置)。
- [x] 在 Linux 构建机同步 AOSP 17 源码，生成 Cuttlefish 基线镜像和同次构建的 host 包。下载并校验后，在 Windows crosvm/WHP 上验证启动、dm-verity、Vulkan 和 GLES。见 [自建系统镜像验收](status/2026-11-28-m2-cuttlefish-whp.md#自建系统镜像验收)。
- [x] **合批最终内核构建**：在本地 Debian WSL2 执行 `image/kernel.sh preflight` 与 `build ... openwsa --jobs=6`，产出无 `-dirty` 后缀的 `6.12.74-android16-6-g5d97738d6b33`（132 模块），`kernel.config` 验证 `CONFIG_HYPERV=y`、`CONFIG_HYPERV_TIMER=y`、`CONFIG_NO_HZ_IDLE=y`、`CONFIG_PAGE_REPORTING=y`、`CONFIG_IA32_EMULATION` 关闭且五大启动 virtio 驱动全部内置（[ADR-0010](adr/0010-kernel-builtin-scope.md)）。
- [x] **合批最终 `openwsa_x86_64` 桌面镜像构建与 WHP 验收**：2026-12-02 在云构建机完成整包构建，产出 `openwsa_x86_64-img-builder.zip` 与同次构建的 `cvd-host_package.tar.gz`（下载后 SHA-256 复核通过），镜像含 131 个自编内核模块（`system_dlkm` 90、`vendor_dlkm` 33、`vendor_ramdisk` 11），NFC 应用已按 [ADR-0018](adr/0018-device-tree-desktop-and-hal.md) 剔除。重建 crosvm 与 gfxstream 后在 WHP 上启动，`sys.boot_completed` 28.48 秒，`ro.build.characteristics=desktop`、dm-verity `enforcing`、`uname -r` 与 `kernel-release.txt` 一致、`CONFIG_HYPERV=y` 且 IA32 关闭、`cpufreq` 与 `cpuidle` 均为空，运镜/停机/VMM 退出码全为 0；GPU 读回探针 `VULKAN=PASS`（Arc B390）与 `GLES=PASS`（ANGLE 3.2）。见 [云端构建记录](status/2026-12-02-m2-cloud-build.md)。
  - [x] 将 `openwsa_x86_64` 设备树从 `phone` 切向桌面产品配置（`PRODUCT_CHARACTERISTICS := desktop`、`large_screen_common.mk`、`android.software.freeform_window_management`），接入干净自编内核并配置重建 `system_dlkm` 与 `vendor_dlkm`（[ADR-0018](adr/0018-device-tree-desktop-and-hal.md)）。
  - [x] 将传感器替换为客机内静态默认 HAL（`com.android.hardware.sensors` APEX）、裁剪电话与蜂窝基带等手机专属用户态服务、设置 `ro.vendor.disable_rename_eth0=true` 与 `DEVICE_VIRTWIFI_PORT := eth0` 去掉 `buried_eth0` 重命名，解除对 20 路 `virtio-console` 与外部 `sensors-host.py` 的启动依赖（[ADR-0018](adr/0018-device-tree-desktop-and-hal.md)）。
  - [x] 内核命令行 `intel_pstate=disable`、`cpuidle.off=1`、`cpufreq.default_governor=performance` 已同步写入 `prepare-whp.py` 与 `BoardConfig.mk`，`aosp17.sh preflight` 与 `verify-modules.py` 已拦截 `dummy-cpufreq.ko` 进入第一阶段（[ADR-0011](adr/0011-guest-cpufreq-idle.md)）。
  - [x] Digitalis 以源码方式接入（`OPENWSA_DIGITALIS_SOURCE=1` 让 `sync` 用 Repo local manifest 把 `frameworks/libs/binary_translation` 换成 Digitalis `android17` 分支，钉死到 `5d66dd11`，产品继承 `enable_arm64_to_x86_64.mk`），`BoardConfig.mk` 补 `TARGET_NATIVE_BRIDGE_*` 四行，`artifacts` 属性与 `libblasV8` 经 AOSP 自带的两条白名单放行。上游预编译包在 Android 17 上不可用（`PRODUCT_COPY_FILES` 分发 guest ELF 库被 fsgen 判为路径越界）。2026-12-02 云端构建通过，镜像含 21 个 proxy 库、ARM64 guest 世界与 `ro.dalvik.vm.native.bridge=libberberis_arm64.so`。见 [Digitalis 接入记录](status/2026-12-02-digitalis-integration.md)。
  - [x] 已排除 WHP 启动阻塞并完成 Digitalis 运行时翻译验收（2026-12-02）：阻塞原因为 `.artifacts/boot-media.ps1` 等脚本挂载 `persistent.cdisk` 时漏传 `,pci-address=00:14.0`，与 `prepare-whp.py` 写入的 `androidboot.boot_devices` 不匹配，导致 `/dev/block/by-name/frp` 缺失、`PersistentDataBlockService` 10 秒初始化超时并拖垮 `system_server`；已在 `vmm/crosvm/run-direct.ps1` 自动补齐 `pci-address=00:14.0`（见 [WHP 启动阻塞说明](status/2026-12-02-whp-boot-blocker.md)）。复验结果：基线 `whp-m2-final` 23.50 秒进 `sys.boot_completed=1`；Digitalis 镜像 `whp-digitalis` 21.18 秒启动，`cpufreq` 与 `cpuidle` 均为空；安装并启动 `tools/dev/arm64-probe/` 的 ARM64-only APK 后，`primaryCpuAbi=arm64-v8a`、`/proc/1818/maps` 检出 **`memfd_exec=4`**、`logcat` 确认 `berberis: trans#5100` 与 `Arm64Probe: ABI: arm64-v8a WORKLOAD: 60000299994`。
- [x] 按 ADR-0010 不裁剪内核子系统，测量并记录移除手机用户态服务后的镜像体积、冷启动时间和实例数据隔离：基线 `aosp_cf_x86_64_only_phone` ZIP 1,163,637,206 字节；裁剪手机服务后的 `openwsa_x86_64`（不含 Digitalis）1,091,958,289 字节（减少 71.7 MB），含 Digitalis 为 1,104,485,973 字节；冷启动 `sys.boot_completed=1` 在 `whp-m2-final` 为 23.50–28.48 s、`whp-digitalis` 为 21.18–43.08 s；每个导出实例目录拥有独立的 `os/10-userdata.img`、`os/11-metadata.img` 与 `persistent/` 分区文件实现数据隔离（见 `image/prepare-whp.py`）。
- [x] microG 编入验收（[ADR-0021](adr/0021-microg-default-restricted-spoofing.md)）：签名伪造补丁对 Android 17 源码应用成功，`GmsCore` 与 `FakeStore` 装入 `system_ext`，自检页签名伪造项通过（见 [第五批记录](status/2026-12-03-image-batch-5.md)）；带 microG 的镜像在两个变体上重测空闲 CPU 与内存，见 [user 验收](status/2026-12-09-user-acceptance.md)。

参考机的 Debian WSL2 有 16 个逻辑 CPU 和 23.5 GiB 可见内存，已用于本地内核构建。AOSP 全量同步和构建使用 ap-northeast-1 的 Linux 云主机，16 vCPU、61.7 GiB 可见内存，源码与产物放在一块 492 GiB 的独立数据盘上。公网按使用流量计费，传输产物时临时把峰值提到 50 Mbps。见 [云端构建记录](status/2026-12-02-m2-cloud-build.md)。

## M3：应用日常可用与底层收敛

- [x] 启动器与工程收敛：已把 `run-direct.ps1` 与外部 Python 辅助脚本收归 `openwsa` 原生编排（`openwsa run` / `stop` / `balloon` / `display`，支持 `--dpi auto` 动态下发与 `--share` 共享目录配置），并经宿主命令管道（`openwsa-cmd-<run_id>`）提供 `apps` / `launch` / `kill` / `install` / `status` / `focus` / `shortcuts`（命令由客机代理用 `CMD_POLL` 取走、`CMD_RESULT` 回报；`shortcuts` 只清理自己写过的快捷方式），去除对 PowerShell 7 与 Python 3 运行时的依赖，离线构建由 CI 的 `cargo build --offline` 守住。
- [x] `openwsa doctor` 补强：系统可用提交内存 `available_page_file` 检查（低于 4 GiB 时告警，提前拦截 Win32 1455）；Vulkan 按 `deviceType` 区分硬件设备与软件 ICD，只有软件实现时告警；监控程序厂商取自 CPUID 0x40000000，识别到非 Hyper-V 实现（VMware、VirtualBox 等）时告警。
- [x] crosvm 管道修复与 CI 补丁栈对齐：已修复 `0009` 串口读线程的事件句柄重复创建并补齐重叠 `ConnectNamedPipe` + `DisconnectNamedPipe` 客户端重连（单测 `serial::sys::windows::tests::named_pipe` 通过）；`0029` 已修复 `device_virtio_vsock` Windows RX 路径以描述符 `available_bytes() - 44` 动态切片适配 Linux 6.12 ≤ 4 KiB 接收队列；`0001`–`0029` 全套补丁栈由 `git apply --intent-to-add` 校验。
- [x] WHP 合成时钟与 doorbell 前移（[ADR-0020](adr/0020-whp-enlightenment-schedule.md)）：已落地 `0021`（`WHV_PARTITION_PROPERTY_CODE_SYNTHETIC_PROCESSOR_FEATURES_BANKS`，`bank0=0x440fff`）与 `0022`（`WHvCreateNotificationPort` Doorbell），客机切换为 `hyperv_clocksource_tsc_page` 并从 `prepare-whp.py` 及导出的 `cmdline.txt` 全面移除 `no_timer_check`；逐项对比与单测见 [WHP 启用记录](status/2026-12-02-whp-enlightenment.md)。
- [ ] 多窗口（[ADR-0022](adr/0022-per-app-window-frame-transport.md)，取代 [ADR-0015](adr/0015-multi-window-scanout.md) 的运行期 scanout 方案）：已完成 `openwsa display list|add|remove`（强制保留 `Display 0` 防误删）、[8 路并发 scanout 压测](status/2026-12-02-m3-memory-and-scanout.md) 与宿主侧 `DISPLAY0_ALERT`/`PENDING`/`DISMISS` 兜底队列。2026-12-04 本地落代码：`--window-mode multi`、`launch --window`、客机 `WindowHost`/`WindowSession`/`InputInjector`、`WINDOW_*`/`EVENT_POLL`/`FRAME_POLL`、宿主 Win32 窗口与帧 blit、`ADD_TRUSTED_DISPLAY`/`INJECT_EVENTS` 白名单与 sepolicy；`cargo test`/`clippy` 与本地 APK 构建通过，待镜像构建与开机验收（[实现记录](status/2026-12-04-multi-window-minimal.md)）。
- [ ] 输入法、音频、网络与桌面通道：已完成 `0025` 宿主 `WM_IME_COMPOSITION`（`GCS_RESULTSTR`）/ `WM_IME_CHAR` 上屏提交桥、`0027` 宿主麦克风采集开关（`OPENWSA_MIC_CAPTURE=1`）、`openwsa ime` 指令投递（`ime_commit scanout=0 chars=11`）与宿主剪贴板/`PROXY_INFO` 控制服务；客机 `ImeService` 激活态已实测（`ime_ready=true`，宿主 `openwsa ime` 的文本进到客机聚焦输入框），网络实测可用（`eth0` 经 slirp 拿到 `10.0.2.4/24`、DNS 与默认路由正常，第四、五批日志），宿主代理默认不同步、由 `--host-proxy` 显式开启；音频声卡由 crosvm broker 默认创建，输出与录音尚无验收记录；未计费 Wi-Fi 上报已在 b12 用框架层能力配置实现（eth0 报 `TRANSPORT_WIFI` 且 `NOT_METERED`，见[镜像冻结 b12](status/2026-12-05-image-freeze-b12.md)），蓝牙功能第九批已达标、只余 GCE 的 `VIRTUAL_DEVICE_BOOT_FAILED` 一项不在本轮实现。见[第七批记录](status/2026-12-04-image-batch-7.md)。
- [x] 文件共享与动态内存：已完成 vsock 控制连接（`\\.\pipe\<guid>\vsock-5000`）与数据流连接（`vsock-5001`）Low-IL 沙箱 ACL 修复、`0029` 动态 RX 切片与 `--share` 越权路径拦截，并量化了 `0024`（`DiscardVirtualMemory` + `OfferVirtualMemory`）在 `1920 MiB` 气球下使主进程工作集从 `2508.8 MiB` 降至 `1717.6 MiB` 的实测效果（见 [内存与多窗口实测](status/2026-12-02-m3-memory-and-scanout.md)）；`OpenWsaDocuments` 与 `FILE_RECEIVE` 已随 `OpenWSAAgent` 编入镜像（见 [客机代理镜像记录](status/2026-12-03-m3-agent-cloud-image.md)），2026-12-03 带 `--share` 完成 SAF `DocumentsProvider` 读写复验（`SAF_READ_OK` / `SAF_WRITE_OK`，宿主共享文件被客机改写）。

## M4：桌面集成与首发收口

- [ ] 单窗口桌面集成与首发收口：已完成 `openwsa apps`（12 项应用）、`openwsa shortcuts`（写入 12 个 `.lnk` 与 `.ico` 图标并自动清理已卸载项）、`NotificationBridge` 首启自动授权与实时通知转发（`notification=true`，`notifications.log` 录得客机系统通知投递/撤回）、`0026` 窗口拖放与激活通知、`0028` Per-Monitor V2 DPI（`720×1600@320` 在 Intel Arc B390 零报错呈现）以及 `openwsa tray` / `openwsa settings`；窗口级拖放端到端已验收（普通文件与中文/空格文件名落 `Download`，APK 走 `APK_INSTALL`，见[拖放验收](status/2026-12-05-window-drag-and-drop.md)；验收用的 2D crosvm 已重建以包含 `0026`）。多窗口（宿主窗口加客机可信虚拟显示、帧回传）按 [ADR-0022](adr/0022-per-app-window-frame-transport.md) 排到首发后，`canHostTasks` 的多屏任务托管随之不再阻塞首发。
- [x] VMM 沙箱正式化（[ADR-0017](adr/0017-vmm-sandbox-performance.md)）：`0023-windows-pure-sandbox.patch` 已彻底移除对 Chromium 预编译 `libsandbox.lib` 与 `ucrtbased.dll` 的依赖，经 `dumpbin /dependents` 验证无调试运行时依赖；基于原生 `CreateRestrictedToken`、完整性降权与 Job Object 交付独立低完整性 GPU 进程，配合 `vsock-5000`/`vsock-5001` Low-IL 管道 ACL 修复，已在 `whp-final4` 上完成 `openwsa run --sandbox` 全链路（含 `OpenWSAAgent`、定位、摄像头与 APK 安装）端到端验收，见 [纯 Win32 沙箱记录](status/2026-12-02-pure-win32-sandbox.md)。
- [x] 安装器与空闲指标验收：已完成带 `openwsa doctor --strict` 环境预检、WHP 启用引导及开始菜单快捷方式注册的 `tools/installer/install-openwsa.ps1` / `uninstall-openwsa.ps1` 并通过 `-CheckOnly` 与暂存部署实测；无 sensors 空闲 30 秒采样整机 CPU **`0.748%`**（≤ 1%）且 `1920 MiB` 气球下主进程 WS **`1717.6 MiB`**（≤ 2 GB），见 [内存与多窗口实测](status/2026-12-02-m3-memory-and-scanout.md)。

## M5：深度虚拟化优化与快照

- [x] WHP 退出统计对照与参数优化（2026-12-03）：基于 `0021`（合成时钟）+ `0022`（Doorbell）+ `--trim-devices`（`--no-i8042`）+ `--fixed-memory`（`--no-balloon`），`tools/m5/bench-m5.ps1` 实测较 M0 基线：`Io` exit 从 `737,813` 降至 **`39,141` 次（降 94.7%）**、`Mmio` 从 `91,135` 降至 **`6,670` 次（降 92.7%）**、`Cpuid` 从 `1,531` 降至 **`702` 次（降 54.1%）**，冷启动 `22.29–25.25 s`（见 [M5 实测记录](status/m5-virtio-opt-and-snapshot.md)）。
- [x] 运行时快照保存与 <3 秒恢复验收（2026-12-03）：在 `.artifacts\whp-digitalis` 上实测 `openwsa snapshot take` 于 `5,382 ms` 完成 `3 GiB` 整机状态写盘；`openwsa run --restore` 内存恢复 `2,021 ms`、总恢复耗时 **`2,214 ms`（2.214 s < 3 s 目标）** 并经 `openwsa stop` 正常退出。
- [ ] M5 阶段重测 Geekbench 对原生 CPU 90% 目标（本轮未复跑 M5 对比基准，M0/M1 已有对照记录）。

## M6：摄像头、定位与视频解码

- [x] Windows Location API -> Guest `GPS_PROVIDER` 桥接（2026-12-03）：实现 `openwsa location [lat,lon|host|clear]` 与 `openwsa run --location`（[location.rs](../crates/launcher/src/vm/location.rs)），客机 `OpenWSAAgent` 自动授予 `android:mock_location` app-op 并实测注入 `31.230400, 121.473700`（`agent.log`：`location updated: 31.230400,121.473700 (acc=5.0m)`）。
- [x] Windows Media Foundation 摄像头枚举与帧桥接（2026-12-03）：实现 `openwsa camera list|push`（[camera.rs](../crates/launcher/src/vm/camera.rs)），本机枚举出 `Integrated Camera` 与 `一加 15 Xtopia (Windows 虚拟摄像头)` 2 路捕获设备，实机推送测试帧 `openwsa_camera_probe.bmp`（`1280×720`, `9,270 B`）经 vsock 5001 落地客机 `MediaStore`（`Pictures/OpenWSA`）。
- [x] 宿主侧摄像头连续帧 `CAMERA_PULL`（2026-12-06）：`openwsa camera stream|stop` 用 ffmpeg dshow 采集并缩放到客机 `v4l2` 尺寸，数据通道按 `seq` 交付最新帧；b13 上实测客机流稳定运行、宿主交付 1200+ 帧（`614400 B`＝640×480×2）。`--format mjpg` 追加 MJPEG（`ffmpeg -f mjpeg`，按 SOI/EOI 切帧）——镜像里的 V4L2 外接摄像头 HAL 只认 MJPEG，YUYV 会被整份过滤。翻掉 APEX 的 multi-install 选择属性后，b13 已能枚举 `device@1.1/external/110` 并由 `com.android.camera2` 打开（`CameraService::connect … camera ID 110`）；剩余阻塞在 `v4l2loopback` 的 `DQBUF` 要求 buffer 已 mmap（HAL 的首帧丢弃早于 mmap），见[provider 侧的两个硬条件](status/2026-12-06-camera-provider-mjpeg.md)。
- [x] `virtio-media` 与 6.12 内核硬解路径评估（2026-12-03）：核查 crosvm 上游 `media`/`video-decoder` 仅支持 `#[cfg(unix)]` (`v4l2r`/FFmpeg/VAAPI) 且 GKI 6.12 未内置 `CONFIG_VIRTIO_MEDIA`（已产出 `v4l2loopback.ko`/`vivid.ko`），确认未来应沿 Codec2 -> vsock/shmem -> Host MFT/D3D11VA 实现（见 [M6 评估与实现记录](status/m6-virtio-media-and-camera.md)）。
- [x] 宿主解码桥与协议（2026-12-04）：按 [ADR-0023](adr/0023-guest-codec2-vsock-host-decode.md) 实现 vsock 5002 通道、MFT 解码（硬件优先、退软件）、NV12 回传与 `openwsa video list/probe`；参考机实测 MFT 枚举只有软解、软解在 EOS 前不出帧，硬件解码需 QSV/D3D11VA 或补装 Intel media 组件（见 [宿主解码桥实测](status/2026-12-04-video-decode-host-bridge.md)）。
- [ ] 客机 Codec2 组件与镜像集成（b11 已进镜像，b12 带 `78b3bf2` 修复重验）：`c2.openwsa.avc.decoder`、media_codecs 声明、`media_swcodec` 的 vsock 权限与 seccomp、构建期断言；宿主后端已定为 ffmpeg（[ADR-0024](adr/0024-ffmpeg-video-backend.md)）。清单见 `.work/session-4.md`。**2026-12-06 进展**：四个编码（含 HEVC）已在 b13 冻结镜像 + 重打包 APEX 上端到端通过（30 帧、首帧 CRC 与软解一致、pts 单调），宿主侧输入非阻塞与显示序 pts 已修；镜像里的组件仍是旧版，下一轮镜像构建要把 `guest/codec2/` 当前源码（`input.delay=8` + 按 pts 匹配工作项）编进去（见 [HEVC 修复记录](status/2026-12-06-hevc-host-fixes.md)）。

## M7：游戏模式与输入映射

- [x] `--game-mode` 与高刷新率支持（2026-12-03）：启动器支持 `--game-mode`（`--no-balloon` 抑制页回收、`OPENWSA_GAME_MODE=1`、`HIGH_PRIORITY_CLASS` 进程优先级）与 `--fps 30..240`；`tools/m7/bench-gpu.ps1 -Fps 120 -KeymapPath tools\m7\presets\fps-default.toml` 实测 `22.238 s` 启动，下发 `refresh-rate=120`（见 [M7 评估与设计记录](status/m7-dxgi-dcomp-evaluation.md)）。
- [x] gameDroid TOML 键位映射与公平模式校验（2026-12-03）：实现 [keymap.rs](../crates/launcher/src/vm/keymap.rs) 解析 `[meta]`/`[[tap]]`/`[[dpad]]`/`[[aim]]`/`[[swipe]]` 并拦截一键多宏与 `<25 ms` 极短连点；`openwsa keymap validate tools/m7/presets/fps-default.toml --fair-mode` 校验通过（见单测）。
- [x] DXGI Flip Model + DirectComposition 零拷贝评估（2026-12-03）：完成与现行 `0028` 修复后 Vulkan WSI 路径架构对比与改造点评估（见 [M7 评估与设计记录](status/m7-dxgi-dcomp-evaluation.md)）；高帧游戏帧时延与 GPU 80% 实机对照待后续 3D 游戏负载验收。

## M8：兼容性平台

- [x] 自动化兼容性测试与结果页发布（2026-12-03）：交付 [tools/compat/run-compat.py](../tools/compat/run-compat.py) 及 [test_compat.py](../tools/compat/tests/test_compat.py)（4 项单测通过），在 `--sandbox` WHP 实例跑通 `e2eprobe.apk`（`pure-java`）与 `arm64probe.apk`（`arm64-v8a (Digitalis)`，**`182` 次 Berberis 命中**），通过率 **`100.0%` (2/2)** 并生成公开 [兼容性报告](compat/COMPATIBILITY.md) 与 `.artifacts/compat-report/index.html`；后续持续扩充常用商业应用样本矩阵。

## 发布范围

首发版本（M4）承诺：单窗口直上屏、宿主 Windows 输入法打字上屏（上屏提交桥加按键直通）、音频与麦克风、网络、剪贴板、vsock 文件共享、APK 安装、应用模式分层动态内存、安装器与去除了调试运行时依赖的 VMM 进程沙箱。首发只启用**单窗口**：多窗口（宿主窗口加客机可信虚拟显示、帧经 vsock 回传）按 [ADR-0022](adr/0022-per-app-window-frame-transport.md) 在首发后实现。深度虚拟化与快照（M5）、摄像头与硬件解码（M6）、游戏模式与 DXGI 翻转上屏及键位映射（M7）在首发之后。
