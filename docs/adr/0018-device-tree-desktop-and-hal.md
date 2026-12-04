# ADR-0018：设备树采用桌面产品配置，剥离宿主侧模拟 HAL 与手机服务

- 状态：已接受（修订 ADR-0003 的设备树派生基底）
- 日期：2026-12-01
- 来源：M0 启动编排复盘；M2 自由窗口探针与镜像构建

## 背景

M2 首版 `openwsa_x86_64` 设备树直接继承了 Cuttlefish 的手机产品 `vsoc_x86_64_only/phone/aosp_cf.mk`。实验暴露了三项耦合代价：

1. **宿主侧通道强耦合**：Cuttlefish 手机配置假定宿主运行 `run_cvd`，要求按固定编号挂齐 20 个 `virtio-console` 端口，并由外部 Python 脚本 `sensors-host.py` 持续向 `/dev/hvc18`、`/dev/hvc19` 推送传感器帧；缺少该脚本时 `sensors HAL` 直接 `SIGABRT`，系统卡在 `sys.boot_completed=1` 之前。
2. **手机形态残留与无用服务**：`phone` 形态保留手机状态栏、锁屏与导航逻辑，缺少 `PRODUCT_CHARACTERISTICS := desktop` 桌面特性；同时电话（RIL/Telephony）、基带与 NFC 等无用用户态服务的初始化与重试拉长了冷启动时间（实测 40–66 秒，距离 15 秒目标差距明显）。
3. **网络接口隐藏与计费类型误判**：Cuttlefish 为模拟蜂窝网络将默认网卡改名为 `buried_eth0`，需要客机命令手工改回 `eth0`；且 `EthernetTracker` 上报的 `TRANSPORT_ETHERNET` 会被不少安卓应用当成“非 Wi-Fi 环境”，从而关闭自动更新、高清画质或局域网发现。

ADR-0010 决定不裁剪**内核模块**，但用户态的产品形态、VINTF 清单与系统服务仍应按桌面虚拟机的实际形态收敛。

## 决策

- `openwsa_x86_64` 设备树从手机形态切向桌面产品配置（启用 `PRODUCT_CHARACTERISTICS := desktop`、自由窗口 `android.software.freeform_window_management` 与桌面显示管理特性），与 ADR-0015 的多窗口方案对齐。
- 将传感器等非核心硬件抽象替换为**客机内自包含的静态默认 HAL**（报告静止默认值），解除对 20 路 `virtio-console` 编号布局与宿主侧 `sensors-host.py` 守护进程的启动依赖；M6 需要真实定位或外设时再通过专用宿主通道接入。
- 在用户态产品包与 VINTF 清单中移除电话、蜂窝基带、短信、智能卡等桌面无关的 HAL 与系统应用，缩短开机时间并降低常驻内存。2026-12-04 补充：蓝牙应用（`com.android.bluetooth`）一并移除——宿主没有 HCI 传输，蓝牙栈每次开机都会在 20 秒后以 `hci_hal_impl_android.cc: Can't start HAL` 中止并每 25 秒重试；`com.android.bt` APEX 保留，因为 `framework-bluetooth.jar` 在 `BOOTCLASSPATH` 上。
- 去掉 Cuttlefish 将网卡改名为 `buried_eth0` 的初始化步骤，开机即原生启用网络；并通过虚拟 Wi-Fi 通路或框架层网络能力配置向应用报告未计费的 `TRANSPORT_WIFI`，同步支持接收宿主下发的 HTTP 代理与 DNS 配置。2026-12-04 修订：未计费 Wi-Fi 上报推迟到首发后（客机现在按 `ETHERNET&NOT_METERED` 上报）；宿主代理改为 `--host-proxy` 显式开启，默认不同步——客机只能经 slirp 的 `10.0.2.2` 到达宿主，代理不可达时全局 `http_proxy` 会让联机探测全部失败。2026-12-05 修订：未计费 Wi-Fi 上报改回本轮范围（见[剩余构建排期](../status/2026-12-04-remaining-build-plan.md)）；蓝牙功能第九批已达标，只余 GCE 的 `VIRTUAL_DEVICE_BOOT_FAILED`，接受现状、不在本轮实现。2026-12-05 实现（b12）：走**框架层网络能力配置**而不是虚拟 Wi-Fi——客机没有 `cfg80211`/`mac80211_hwsim`，虚拟 Wi-Fi 要连带重建内核。两处 `config_ethernet_interfaces` 补上 `eth0;*;;1`：`"*"` 让 eth0 取默认能力集（含 `NOT_METERED`），`1` 把 transport 覆盖成 `TRANSPORT_WIFI`。Cuttlefish 的 `cuttlefish_overlay_connectivity` 静态 RRO 会在运行时整组替换该数组，所以 RRO 与 `ServiceConnectivityResources` 基础资源都打了补丁（`image/patches/device/google/cuttlefish/0003-*`、`image/patches/packages/modules/Connectivity/0001-*`），预检检查两处都存在。代价是主动放弃了 eth0 的 `TRANSPORT_ETHERNET` 位，`WifiManager` 仍报告 Wi-Fi 关闭（只有网络能力上报，不是 Wi-Fi 栈）；首次开机验收按 `dumpsys connectivity` 的 transport 与 `NOT_METERED` 判定。

## 后果

- 宿主启动器不再需要拼装 20 个占位 `virtio-console` 端口，也不再依赖外部 Python 运行时即可独立拉起镜像。
- 冷启动耗时与空闲内存随无用 HAL 的移除直接下降，数据在 M2/M3 复测记录。
- 依赖蜂窝电话接口的应用不可用（符合桌面子系统定位）；普通应用在网络类型检查中看到常规 Wi-Fi 环境。
- ADR-0003 中“派生自 `aosp_cf_x86_64_only_phone`”修订为切换至桌面产品配置并裁剪用户态手机组件；内核侧仍按 ADR-0010 保持完整模块集合。
