# Windows 上高性能运行安卓：技术路线

2026-11-24 · 第三版 · 开源项目，不做商业产品

> 本文是项目的立项依据，正文取自第三版；实施进度见[路线图](../roadmap.md)。

## 0. 定位与已定决策

项目定位为开源的 WSA 继任者：让安卓应用（普通应用与游戏）在 Windows 上以接近原生的性能运行，并像普通 Windows 程序一样融入桌面。

| 事项 | 决定 |
|---|---|
| 宿主平台 | 只做 Windows 11 x86_64，不做 Linux、macOS，不做 ARM 电脑 |
| 应用范围 | 普通应用与游戏都支持；首个公开版本以普通应用为先 |
| 系统镜像 | 自建 AOSP 构建，参考 Cuttlefish 和 gameDroid，按性能需要深度定制 |
| 32 位应用 | 不支持，镜像只含 64 位（x86_64_only） |
| ARM 翻译 | 默认集成开源的 Digitalis（arm64 → x86_64）；libndk_translation 由用户自行提取，作为可选兼容包 |
| VMM 底座 | 已定案 crosvm；M0 用 gameDroid 的 VMM 作对照，M1 按四项标准定案（[ADR-0002](../adr/0002-vmm-base-selection.md)） |
| 内存 | 两种模式：应用模式动态归还内存，游戏模式固定内存并全量预映射 |
| Play Integrity | 不尝试通过，也不做绕过（理由见第 8 节） |
| 应用自带的模拟器检测 | 只提供机型外观配置，不隐藏虚拟机特征，不对抗检测（见 4.2 节） |
| 键位映射 | 直接借鉴 gameDroid 的设计与代码 |
| 许可证 | 分层：启动器与输入映射用 GPL-3.0-or-later；crosvm 分支保持 BSD-3-Clause；镜像补丁用 Apache-2.0（见 0.2 节） |

本文中“已验证”指有公开资料或代码可查；“待验证”指方向合理，但没有找到在本项目条件下跑通的公开证据，需要在里程碑中先做实验。

### 0.1 性能目标

下列数字是初稿，M0 拿到基线后校准。它们是 M5 判断各项优化是否保留的标准。

| 指标 | 目标 | 对照 |
|---|---|---|
| CPU 跑分（Geekbench 单核、多核） | 不低于 90% | 同一台机器的 Windows 原生成绩 |
| GPU 跑分（GFXBench 或 3DMark） | 不低于 80% | 同一台机器的 Windows 原生成绩 |
| 冷启动到应用可操作 | 15 秒以内 | — |
| 从快照或后台保活恢复 | 3 秒以内 | — |
| 空闲时宿主 CPU 占用 | 1% 以内 | 前台无动画、无后台任务 |
| 应用模式空闲内存占用 | 2 GB 以内 | 只开一个轻量应用 |

### 0.2 许可证分层

| 部分 | 许可证 | 原因 |
|---|---|---|
| 启动器、窗口、输入映射、安装器 | GPL-3.0-or-later | 复用 gameDroid 的代码 |
| crosvm 分支（独立仓库） | BSD-3-Clause | 与上游一致，改动才能回馈 |
| AOSP 设备树、框架补丁、桌面集成代理 | Apache-2.0 | 与 AOSP 一致 |
| 内核改动 | GPL-2.0 | 内核本身的要求 |

启动器以独立进程调用 VMM，两者不链接，许可证互不影响。如果 M1 后改用 gameDroid 的 VMM，VMM 部分随它的许可证。

## 1. 总体架构

```
┌──────────────────────────── Windows 宿主 ────────────────────────────┐
│  启动器 / 每应用窗口 / 输入法桥 / 输入映射 / 安装器 / 兼容包下载器       │
│  VMM：crosvm（WHP 后端），沙箱内运行，按第 2 节加入低开销优化            │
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

设计原则：客户机里只放半虚拟化设备，不模拟任何硬件；尽量让 VM exit 不发生，发生了也尽量在 Hypervisor 内部处理掉，不回到用户态的 VMM；与 Windows 打交道的工作都留在宿主进程里完成；客户机一律视为不可信。

## 2. 虚拟化：选一条损失最小的路

### 2.1 为什么只能走 WHP

Windows 11 默认开启 VBS 和内存完整性，WSL2 也依赖 Hyper-V。在这种情况下，任何第三方虚拟机都只能通过 Windows Hypervisor Platform（WHP）使用硬件虚拟化。

| 方案 | Hyper-V 开启时走的路径 |
|---|---|
| Google Play Games on PC | 要求开启 WHP |
| Android Studio 模拟器 | WHPX（AEHD 已弃用） |
| BlueStacks、MuMu、雷电等 | 自带驱动在 Hyper-V 开启时不能用，切到 WHP 兼容模式 |
| WSA（已停止） | 走 Host Compute Service，GPU 用 dxgkrnl 半虚拟化。安卓侧需要厂商为 bionic 编译的 D3D12 驱动，外部开发者拿不到，不可复制 |

结论：WHP 是唯一可行的底座。性能差距不取决于用哪个 Hypervisor，而取决于 VMM 在 WHP 上把 VM exit 压到多低。

启用 WHP 这项 Windows 功能需要管理员权限并重启一次，安装器要检测并引导完成这一步。

### 2.2 WHP 上的主要开销和对策

WHP 的特点是：VM exit 默认会从 Hypervisor 一路回到用户态的 VMM 进程，比 Linux 上 KVM 在内核里处理要贵得多。所以优化的核心就是减少这种往返。

| 开销来源 | 对策 | 依据 | 状态 |
|---|---|---|---|
| 时钟、定时器读写（最频繁） | 开启 WHP 的合成处理器特性，由 Hypervisor 直接提供 Hyper-V 的参考 TSC 页和合成定时器；客户机内核开启 Hyper-V 支持来使用它们 | tinyvmm 已这样做，OpenVMM 同理；QEMU 2026 年的 WHPX 补丁也在加入 | 方法已验证；在 crosvm 中待实现 |
| 中断控制器（APIC）访问 | 使用 WHP 内置的 APIC 模拟，而不是在 VMM 里模拟 | QEMU WHPX 的 kernel-irqchip 模式 | 方法已验证；crosvm 中待确认 |
| virtio 队列通知 | 用 WHP 通知端口（doorbell）：客户机写通知寄存器时直接触发 Windows 事件，不产生 VM exit | tinyvmm 的 virtio 实现已采用；微软文档推荐用 `WHvCreateNotificationPort` 替代已弃用的旧接口 | 方法已验证；crosvm 中待实现 |
| 空闲时的 HLT 与时钟滴答 | 客户机内核用无滴答模式；HLT 由 Hypervisor 处理，虚拟 CPU 空闲时不回到 VMM | Hyper-V 客户机的常规做法 | 待验证 |
| 内存缺页 | 游戏模式启动时预先建立全部内存映射，尽量用大页；应用模式见 2.4 节 | OpenVMM 的 WHP `prefetch` 选项 | 方法已验证 |
| 设备模拟 | 全部用 virtio，不用任何模拟硬件 | Cuttlefish 本身就是全 virtio | 已验证 |
| 图形数据拷贝 | gfxstream 的 blob 资源映射宿主可见内存；帧在 GPU 内存中直接交给宿主 swapchain | gfxstream、crosvm 的设计 | Windows 上待验证 |

已知限制：WHP 不提供“恒定 TSC”这一项 Hyper-V 特性，Linux 客户机会把 TSC 标为不稳定，改用参考 TSC 页计时（tinyvmm 的实测记录）。这不影响正确性，但 M5 要实测计时开销。

### 2.3 VMM 选型

| 候选 | 优点 | 不足 |
|---|---|---|
| **crosvm（已定案）** | 原生支持 Cuttlefish 和 gfxstream；Rust；Google Play Games on PC 的开发版也使用 crosvm | 第 2.2 节的 WHP 优化仍需逐项实现；gfxstream、多 scanout、气球和受限 GPU 进程已在参考机验证 |
| gameDroid 的 VMM（M0 对照） | 已在 Windows 上跑通游戏；输入映射与它天然配套 | 面向游戏和预编译镜像设计；固定单 scanout，未实现气球；维护节奏取决于上游 |
| OpenVMM（微软开源） | WHP 集成最深，Hyper-V 特性由 Hypervisor 直接处理；支持 virtio 和 VMBus | 没有 virtio-gpu，要自己移植 gfxstream（rutabaga_gfx）；有第三方报告其 vsock、virtio-net 与旧内核存在兼容问题 |
| tinyvmm | 小巧，WHP 低开销技巧齐全，适合当参考实现 | 个人项目，不适合当底座 |
| AEMU | Windows + WHPX + gfxstream 已成熟 | QEMU 老分支，庞大，只认 goldfish 镜像，难以优化 |

路线：M0 用 crosvm 和 gameDroid 的 VMM 各启动同一个镜像，记录同一组基线数据。M1 已按四项标准定案 crosvm：GPU 是否跑通、CPU 与 GPU 跑分、代码是否便于加入 2.2 节的优化、能否支持多 scanout 和气球设备，结果见 [ADR-0002](../adr/0002-vmm-base-selection.md)。之后把 2.2 节的优化逐项落地，每项单独测收益，能回馈上游的就回馈。“OpenVMM + 移植 gfxstream”与 AEMU 仍是后备，不因定案启动。

### 2.4 内存：两种模式

| | 应用模式（默认） | 游戏模式 |
|---|---|---|
| 内存映射 | 按需建立 | 启动时全量预映射，尽量用大页 |
| 归还宿主 | virtio-balloon 加空闲页回报，客户机空出的内存交还 Windows | 不归还 |
| 适用 | 常驻桌面的普通应用 | 对卡顿敏感的游戏 |
| 代价 | 少量缺页开销 | 运行期间一直占用全部配额 |

模式在启动实例时选定，运行中不切换。空闲页回报在 WHP 上能否真正把内存还给 Windows，属于待验证项，放在 M3。

### 2.5 启动与常驻

- 冷启动：系统只读分区、AOT 预编译和精简服务用来缩短开机时间。
- 快照恢复：评估 VMM 的快照功能在 Windows 后端是否可用。可用的话，首次开机后保存快照，之后从快照恢复。待验证。
- 后台保活：最后一个应用窗口关闭后，虚拟机保留一段时间（时长可设），期间靠应用模式的内存归还和无滴答内核把占用压到 0.1 节的空闲目标内。

## 3. 自建系统镜像

自建镜像是本项目相对 gameDroid（只能用预编译镜像）和 Google 方案（闭源）的根本优势。性能和兼容性方面的定制都依赖它。

**基线：** AOSP 17（与 Digitalis 的 android17 分支对齐），设备树派生自 Cuttlefish 的 `aosp_cf_x86_64_only_phone`。

**内核：**

- 开启 Hyper-V 客户机支持（参考 TSC 页、合成定时器等）。gameDroid 记录过：GKI 通用内核无法使用 Windows 的计时器优化路径，只能退回 TSC。自编内核可以直接解决这个问题。
- virtio 驱动全部内置，包括气球和空闲页回报。
- 无滴答模式，降低空闲开销。
- 关闭用不到的子系统。
- 针对桌面场景调整调度器和 CPU 调频策略（客户机内不需要省电）。

**系统层：**

- 只保留 64 位，没有 32 位 zygote，可以省下内存、缩短启动时间。
- 系统应用和常用框架提前做 AOT 编译。
- 删除电话、蓝牙等与桌面无关的 HAL 和服务。
- 开启安卓的桌面窗口模式，作为每应用窗口的基础（见 5.2 节）。
- zram 和低内存回收策略按宿主内存调整。
- 镜像中的系统分区只读，每个实例单独一层可写分区，便于重置和快照。

**兼容性组件：**

- Digitalis 作为默认的 NativeBridge。
- gfxstream 客户端驱动和 ANGLE。
- microG 所需的签名伪造补丁（框架层改动，只限 microG 使用）。
- 桌面集成代理（系统应用），负责前台应用、窗口、通知、剪贴板、分享、输入法等与宿主的通信。

**构建设施：** 一台 Linux 构建机（经验值 64 GB 内存、400 GB 以上磁盘）或自托管 CI。M0 和 M1 先用 Google 预编译的 Cuttlefish 镜像，不阻塞起步。

**参考：** Cuttlefish 设备树、gameDroid 的镜像准备脚本和设备经验、Digitalis 的 AOSP 集成指南。

## 4. ARM 翻译与应用兼容

### 4.1 运行方式

| 应用类型 | 运行方式 |
|---|---|
| 纯 Java/Kotlin，或带 x86_64 原生库 | 原生运行，无翻译开销 |
| 只有 arm64 原生库 | 默认走 Digitalis；兼容性不足时，用户可切换到自行提取的 libndk_translation |
| 只有 32 位原生库（armeabi-v7a、x86） | 不支持 |
| 依赖 Play Integrity 设备级结果 | 不支持，见第 8 节 |
| 带反作弊的竞技游戏 | 视游戏政策而定，不做规避 |

翻译层通过启动参数切换（Digitalis、libndk、关闭），这样同一镜像可以做兼容性和性能对比。

### 4.2 机型外观与模拟器检测

很多应用按机型决定界面布局、画质档位和功能开关，所以提供机型外观配置：用户可以选择一组常见机型的型号、品牌和屏幕参数。

边界如下：

- 只改用于界面适配的公开属性。
- 不隐藏虚拟机特征：virtio 设备、内核信息、翻译层的痕迹都保持原样。
- 不针对任何应用的检测手段做修补或对抗。
- 应用因检测到模拟器而拒绝运行的，在兼容性网页中如实标注为“应用拒绝在模拟器中运行”。

这与反作弊、Play Integrity 的处理是同一条原则：项目改善适配，不帮应用之外的人骗过应用。

### 4.3 兼容性测试

兼容性靠自动化测试保证，而不是靠人工记录：在 Windows 测试机上批量安装热门 APK，自动启动、截图、跑 monkey 随机操作，记录崩溃和翻译日志，结果公开成网页。发现的翻译问题优先回馈 Digitalis 上游。

## 5. 图形、显示、输入与外设

### 5.1 GPU

virtio-gpu 加 gfxstream。Vulkan 调用直接转发，GLES 由客户机内的 ANGLE 转成 Vulkan，宿主端交给厂商的 Windows Vulkan 驱动执行。

显卡支持在参考机（Intel 核显）上验证，作为回归基线；NVIDIA、AMD 独显与其他核显由社区用同一套探针提交，结果记入 [GPU 兼容性矩阵](../gpu-compatibility.md)，不作为里程碑门槛（[ADR-0009](../adr/0009-gpu-coverage-baseline.md)）。参考机核显的 Vulkan 驱动是已知的风险点，M1 就要覆盖。

### 5.2 显示与多窗口

每应用一个窗口决定了显示管线的形态，所以方案在 M1 结束前评估，M3 前定案，不留到桌面集成阶段。两个候选：

| 方案 | 做法 | 取舍 |
|---|---|---|
| 多 scanout | 每个应用窗口对应客户机的一个虚拟显示，各有一个 virtio-gpu scanout，宿主每窗口一个 swapchain | 窗口缩放最自然；依赖 VMM 支持动态增减 scanout |
| 单 scanout 加裁切 | 客户机用桌面窗口模式在一个大显示上排布，宿主按窗口区域裁切成多个 Windows 窗口 | VMM 改动小；窗口重叠和缩放处理复杂 |

上屏路径：帧在 GPU 内存中交给宿主窗口。Vulkan swapchain 直接上屏是基线做法；要用 DXGI 翻转模型和 DirectComposition，需要把 Vulkan 图像通过共享句柄交给 D3D，这一步属于待验证。高刷新率和可变刷新率跟随上屏路径，HDR 作为后续项目。

### 5.3 输入

**普通应用（首发）：** 鼠标直接点击，滚轮滚动，键盘走 virtio-input。

**输入法（首发）：** Windows 输入法的候选窗口和上屏文字要直接作用于安卓应用的输入框。做法是客户机内放一个专用输入法服务，把焦点和光标位置报给宿主；宿主窗口接入 Windows 的文本服务框架，把组合中的文字和最终文字传回客户机。这是中文用户的硬需求，WSA 做过同样的事。

**游戏键位映射（首发之后）：** 直接借鉴 gameDroid。映射全部在宿主侧完成，客户机只看到标准触摸屏、键盘和手柄，游戏配置保存为 TOML 文件，并有公平模式。

### 5.4 音频、网络与外设

| 设备 | 做法 | 阶段 |
|---|---|---|
| 音频输出与麦克风 | virtio-snd 接 Windows 音频接口 | 首发 |
| 网络 | 先用 slirp，不需要管理员权限 | 首发 |
| 文件共享 | 宿主指定目录映射进客户机的共享存储；VMM 在 Windows 上没有 virtio-fs 可用时，由桌面集成代理经 vsock 传输 | 首发 |
| 摄像头 | 宿主用 Media Foundation 采集，经 virtio 摄像头设备送入客户机 | 首发之后第一项 |
| 硬件视频解码 | 宿主用显卡解码，客户机通过编解码设备调用；没有它时短视频类应用靠软解 | 首发之后 |
| 定位与传感器 | 定位取 Windows 位置服务或手动设置；传感器提供静止状态的默认值 | 首发之后 |

## 6. Windows 桌面集成

这是与 Google 方案、gameDroid 拉开差距的主要方向，也是首发版本的重点，参考 WSA 的体验：

- 每个安卓应用一个独立的 Windows 窗口，可独立缩放、贴靠、最小化（方案见 5.2 节）。
- Windows 输入法直接可用（见 5.3 节）。
- 窗口缩放和显示器 DPI 变化时，客户机收到对应的尺寸与密度变更。
- 已安装的安卓应用出现在开始菜单，可以固定到任务栏。
- 安卓通知转为 Windows 通知。
- 双向剪贴板、文件拖放、Windows 共享与安卓分享互通。
- 双击 APK 直接安装。

## 7. 安全模型

客户机里运行的是来源不明的 APK，一律视为不可信。宿主要防的是恶意应用借虚拟设备打到 Windows。

- **VMM 进程沙箱：** VMM 和 gfxstream 宿主渲染器以低权限运行，用受限令牌和作业对象限制文件、注册表和进程创建。crosvm 在 Windows 上的沙箱支持程度待确认。
- **最大的攻击面是 gfxstream：** 宿主渲染器解析客户机发来的图形命令。渲染器能否放进单独的进程，在 M1 一并评估。
- **文件共享只开放用户指定的目录**，默认不共享任何宿主路径。
- **adb 默认关闭**，开启后只监听本机回环地址。
- **剪贴板同步可关闭**，并且只在安卓应用窗口处于前台时把宿主剪贴板传入客户机。
- **签名伪造补丁只对 microG 的包名和签名生效**，其他应用无法使用。
- **兼容包（libndk_translation）由用户自行提供**，项目不分发，下载器只校验哈希。

## 8. Play Integrity：为什么不做

截至 2026 年，Play Integrity 的判定规则如下：

- **设备完整性（MEETS_DEVICE_INTEGRITY）：** 在 Android 13 及以上，需要硬件级证明“引导加载程序已锁定、系统是经过认证的厂商镜像”。2025 年 5 月起，所有接入该接口的应用都自动使用这套新规则。
- **虚拟完整性（MEETS_VIRTUAL_INTEGRITY）：** 专为模拟器设计，但 Google 文档明确说目前仅限 Google Play Games on PC。BlueStacks、MuMu、雷电等商业模拟器同样拿不到任何判定结果。
- **没有 GMS 就没有这个接口：** 接口由 Google Play 服务提供，microG 官方明确表示通过 Play Integrity 不是它的目标。

能“通过”的办法只剩伪造硬件证明，例如使用泄露的设备密钥（keybox）冒充已认证的真机。本项目不做，原因有三：

1. 这是在绕过安全机制，违反 Google 和应用的服务条款。
2. 泄露的密钥会被 Google 吊销，用户账号可能因此被封。
3. 对开源项目来说，这会带来持续的法律风险和声誉风险。

实际影响比想象中小，但要分两类看：

- **国内应用：** 国内安卓生态大多不依赖 GMS，微信、支付宝、银行等应用用的是各自的风控和模拟器、root 检测，不走 Play Integrity。这部分按 4.2 节处理：如实暴露，被拒绝的如实标注。另一个实际问题是加固应用在翻译环境下崩溃，靠兼容性测试发现并回馈 Digitalis。
- **海外应用：** 需要设备级判定的海外银行、支付和部分游戏无法使用。兼容性网页中统一标注为“受 Play Integrity 限制”。

## 9. 里程碑

首个公开版本以普通应用为先，在 M4 完成时发布。虚拟化优化（M5）在 VMM 层进行，与 M3、M4 互不阻塞，有人力就并行。

| 编号 | 目标 | 完成标准 | 主要风险 |
|---|---|---|---|
| M0 | 启动基线与对照 | crosvm 和 gameDroid 的 VMM 各自在 WHP 上启动预编译的 Cuttlefish x86_64_only 镜像，多核时钟稳定；记录启动时间、Geekbench、VM exit 次数、空闲 CPU 占用 | crosvm Windows 构建；时钟 |
| M1 | 真实 GPU 与底座决策 | gfxstream 在参考机（Intel 核显）上跑通 Vulkan 和 GLES，其他显卡的社区结果记入 GPU 兼容性矩阵；与 AVD、Google Play Games PC 对比跑分；按 2.3 节的四项标准选定底座；评估多窗口方案和渲染器隔离 | 两个 VMM 的 gfxstream 都不可用时，转评估 OpenVMM 或 AEMU |
| M2 | 自建镜像流水线 | 自动构建 AOSP 17：自编内核（含 Hyper-V 支持、无滴答、气球）、Digitalis、microG 补丁、系统裁剪、桌面窗口模式 | 构建资源 |
| M3 | 应用日常可用 | 单窗口下：Windows 输入法、音频与麦克风、网络、剪贴板、文件共享、APK 安装、应用模式的动态内存；多窗口方案定案 | 输入法桥；空闲页回报在 WHP 上是否有效 |
| M4 | 桌面集成，首发 | 每应用窗口、开始菜单、通知、文件拖放、DPI 适配；VMM 沙箱；安装器（含启用 WHP 的引导）；达到 0.1 节的空闲 CPU 和内存目标 | 多窗口方案的实现量 |
| M5 | 虚拟化开销优化 | 依次落地合成定时器和参考 TSC、APIC 模拟、doorbell、HLT 处理，每项单独量化收益；达到 0.1 节的 CPU 目标；评估快照恢复 | 各项 WHP 特性在所选 VMM 中的移植难度 |
| M6 | 摄像头与视频解码 | 扫码、视频通话可用；短视频应用使用硬件解码；定位可用 | Windows 后端没有现成的摄像头和编解码设备 |
| M7 | 游戏 | 游戏模式（固定内存、预映射）；零拷贝上屏并实测帧时延；高刷新率；移植 gameDroid 的输入映射；达到 0.1 节的 GPU 目标 | 跨 API 共享 GPU 资源 |
| M8 | 兼容性平台 | 自动化兼容测试和公开结果页（从 M2 起可并行建设） | 测试机资源 |

M0 和 M1 决定整条路线能否成立，建议先只做这两项，同时并行准备 M2 的构建机。

## 10. 与现有方案的对比

| | Google Play Games PC | gameDroid | 本项目 |
|---|---|---|---|
| 范围 | 仅审核过的游戏 | 游戏 | 普通应用 + 游戏，应用先行 |
| 平台 | Windows | Linux + Windows | 只做 Windows，集成更深 |
| 镜像 | 闭源定制 | Google 预编译镜像 | 自建，深度定制内核和系统 |
| ARM 翻译 | 内置，闭源 | 仅用户自选的闭源库 | 默认开源 Digitalis，闭源库可选 |
| 虚拟化优化 | 未公开 | 自研 VMM | 已定案 crosvm，再做 WHP 低开销优化 |
| 内存 | 固定 | 固定 | 应用模式动态归还，游戏模式固定 |
| 桌面集成 | 无 | 无 | 每应用窗口、输入法、通知、剪贴板等 |
| Play Integrity | 有虚拟完整性 | 无 | 无 |

## 11. 主要风险

- **VMM 在 Windows 上的成熟度：** M0、M1 用两个候选对照验证；VMM 作为独立进程，必要时可整体替换。
- **WHP 优化的实际收益：** 每项优化都对照 0.1 节的目标单独测量，没有收益的不保留。
- **多窗口与输入法的实现量：** 这两项是首发的关键路径，方案在 M3 前定案，避免返工显示管线。
- **动态内存在 WHP 上是否有效：** M3 验证；无效时应用模式退回较小的固定内存配额。
- **显卡驱动差异：** 参考机只有 Intel 核显，NVIDIA、AMD 的驱动差异靠社区报告发现；判定口径不因厂商放宽，未验证的型号在兼容性声明里如实标注。
- **Digitalis 成熟度：** 提供 libndk 作为可选兜底，同时向上游贡献修复。
- **反作弊、加固与模拟器检测：** 如实标注，不做规避。
- **范围与人力：** 首发只承诺 M0 到 M4；M5 之后的顺序按贡献者的兴趣和反馈调整。
- **构建与测试资源：** 需要 Linux 构建机；Windows 测试以参考机为准，其他显卡的机器由社区提供，不作为排期前提。

## 参考资料

- [crosvm](https://github.com/google/crosvm)，[Windows 构建文档](https://crosvm.dev/book/building_crosvm/windows.html)，[crate 特性说明](https://crosvm.dev/doc/crosvm/)
- [OpenVMM 命令行参考](http://openvmm.dev/guide/reference/openvmm/management/cli.html)，[OpenVMM 项目介绍](https://techcommunity.microsoft.com/blog/windowsosplatform/the-openvmm-project/4547237)
- [tinyvmm](https://github.com/mjsabby/tinyvmm)，[其 PR #51：由 WHP 处理 Hyper-V 特性](https://github.com/mjsabby/tinyvmm/pull/51)
- [WHvCreateNotificationPort](https://learn.microsoft.com/en-us/virtualization/api/hypervisor-platform/funcs/whvcreatenotificationport)，[WHvRegisterPartitionDoorbellEvent（已弃用）](https://learn.microsoft.com/en-us/virtualization/api/hypervisor-platform/funcs/whvregisterpartitiondoorbellevent)
- [Hyper-V TLFS：计时器](https://learn.microsoft.com/en-us/virtualization/hyper-v-on-windows/tlfs/timers)
- [QEMU WHPX x86 更新补丁（2026）](https://ratatoskr.run/qemu-devel/2026/04/14441598/t)
- [gameDroid](https://github.com/inputloop/gameDroid)，[设计文档](https://github.com/inputloop/gameDroid/blob/claude/gifted-ramanujan-i2r9yh/docs/DESIGN.md)
- [Digitalis](https://digitalisx64.github.io/)，[基准结果](https://github.com/DigitalisX64/digitalis/blob/android17/docs/benchmark-results.md)，[AOSP 17 集成指南](https://github.com/DigitalisX64/digitalis/blob/android17/docs/integrating-digitalis.md)
- [Play Integrity 设置与判定说明](https://developer.android.com/google/play/integrity/setup)，[Google Play Games PC 的完整性保护](https://developer.android.com/games/playgames/integrity)，[microG #2967](https://github.com/microg/GmsCore/issues/2967)
