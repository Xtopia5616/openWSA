# ADR-0002：VMM 底座定为 crosvm

- 状态：已接受
- 日期：2026-11-24（M1 定案 2026-11-26）
- 来源：技术路线第三版第 2.2 节、第 2.3 节；[M1 VMM 评估](../status/2026-11-26-m1-vmm.md)

## 背景

crosvm 原生支持 Cuttlefish 与 gfxstream，用 Rust 编写。Google Play Games on PC 的开发版安装包内附带 `crosvm.exe`，说明该产品在 Windows 上使用 crosvm。但它在 Windows 上是否具备第 2.2 节的 WHP 低开销优化，以及 gfxstream 能否在 Windows 宿主上运行，立项时都没有公开证据。

gameDroid 的 VMM 已在 Windows 上跑通游戏，输入映射与它天然配套，但它为游戏与预编译镜像设计，能否承载自建镜像、多窗口与动态内存待评估。OpenVMM 的 WHP 集成最深，但没有 virtio-gpu；tinyvmm 适合当参考实现；AEMU 的 Windows + WHPX + gfxstream 链路成熟，但基于庞大的 QEMU 老分支，只认 goldfish 镜像。

M0 用 crosvm 与 gameDroid 的 VMM 各启动同一个 Cuttlefish 镜像，采集启动时间、Geekbench 5、VM exit 与空闲 CPU。M1 在同一台参考机上补齐 gfxstream、显示热插拔、气球、空闲页回报与 GPU 进程隔离实验。

## 决策

M1 结束时按四项标准定案：**crosvm 作为自建镜像的 VMM 底座**，gameDroid 的 bvmm 不再作为并列候选。

1. **图形兼容性。** 两个 VMM 在参考机 Intel Arc B390（`8086:b080`）上都通过 gfxstream 的 Vulkan 4 KiB 读回和 GLES 像素校验，客机报告同一 Intel 设备。crosvm 还实测通过第二个 scanout 的热插拔、独立 GPU 子进程，以及低完整性受限令牌下的 Vulkan 与 GLES；gameDroid 的 bvmm 固定一个 scanout。
2. **跑分。** M0 的 Geekbench 5 中位数基本持平：crosvm 单核 942 / 多核 1777，gameDroid 单核 893 / 多核 1844。GLES 离屏吞吐的两轮中位数，crosvm 为 514.35 / 636.45 帧/s，gameDroid 为 194.49 / 163.77 帧/s；AVD 为 465.16，原生 Windows 为 1652.74。样本范围宽、宿主负载有波动，这组数只作方向性对照，不作为帧率承诺。
3. **WHP 优化难度。** 第 2.2 节的落点在 crosvm 中都有明确位置：`hypervisor/src/whpx/vm.rs` 的分区配置、`src/sys/windows.rs` 的分离 APIC、`WhpxVm::register_ioevent` 的软件事件，以及已有的 balloon 与 GPA 映射。gameDroid 的 bvmm 已配置部分合成特性，但没有气球设备与通知端口，补齐工作量更大。crosvm 是 Rust 且与上游同构，改动可以回馈上游。
4. **设备支持。** crosvm 实测可动态增减 scanout（第二个窗口 640×480、160 dpi，SurfaceFlinger 同时列出两个 HWC display）、充放气球 256 MiB、在 WHP 空闲页回报后复用客机内存，并以低完整性受限令牌运行独立 GPU 进程。gameDroid 的 bvmm 只有一个固定 scanout，未发现气球实现。

两项附带决定：

- 每应用一个 scanout 与单 scanout 裁切两个候选都保留，到 M3 前用应用窗口原型决定；M1 不为此增加实现。
- “OpenVMM 加移植 gfxstream”与 AEMU 仍是后备，不因本次定案启动。

启动器继续以独立进程调用 VMM，两者不链接；VMM 接口按可替换设计。

## 后果

- VMM 是独立进程，必要时可以整体替换，不影响启动器与桌面集成。
- 第 2.2 节的优化逐项落地、逐项测量收益，没有收益的不保留；能回馈上游的改动回馈上游。
- crosvm 分支保持 BSD-3-Clause，与上游一致。
- 游戏模式的内存预映射、空闲页回报的上屏拷贝成本等，按 M5、M7 的计划继续测量。
- Google Play Games PC 的对照没有取得：参考机未安装开发版，安装需要管理员权限，首次运行需要 Google 账号登录，M1 期间没有可用的已登录实例。AVD 与原生 Windows 仍是外部对照。该项不改变上述四项标准的结论。2026-11-29 参考机上的该对照标记为无法启动：安装器等待的共享服务反复启动超时，开发版前端停在启动画面；不再尝试，也不计入 M1 的完成判定。
- 如果后续需要换用其他 VMM，新增 ADR 替代本条目，不直接改写这里的历史。

## 被否的备选

- **gameDroid 的 bvmm**：图形通路与跑分可用，但固定单 scanout、没有气球设备，补齐多窗口与动态内存的成本高于 crosvm。
- **OpenVMM 加移植 gfxstream**：WHP 集成最好，但没有 virtio-gpu，移植 gfxstream 的工作量与风险都大于采用现成的 crosvm。
- **AEMU**：链路成熟，但 QEMU 老分支庞大、只认 goldfish 镜像，难以承载自建镜像和后续的 WHP 优化。
