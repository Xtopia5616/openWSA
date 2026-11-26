# ADR-0002：VMM 底座 crosvm 首选，M0 对照，M1 定案

- 状态：已接受（候选待 M1 定案）
- 日期：2026-11-24
- 来源：技术路线第三版第 2.2 节、第 2.3 节

## 背景

crosvm 原生支持 Cuttlefish 与 gfxstream，用 Rust 编写，Google 在 Windows 产品中使用。但它在 Windows 上是否具备第 2.2 节的 WHP 低开销优化，以及 gfxstream 能否在 Windows 宿主上运行，都没有公开证据。

gameDroid 的 VMM 已在 Windows 上跑通游戏，输入映射与它天然配套，但它为游戏与预编译镜像设计，能否承载自建镜像、多窗口与动态内存待评估。OpenVMM 的 WHP 集成最深，但没有 virtio-gpu；tinyvmm 适合当参考实现；AEMU 的 Windows + WHPX + gfxstream 链路成熟，但基于庞大的 QEMU 老分支，只认 goldfish 镜像。

## 决策

M0 用 crosvm 与 gameDroid 的 VMM 各启动同一个 Cuttlefish 镜像，记录同一组基线数据。M1 结束时按四项标准定案：

1. GPU 是否跑通；
2. CPU 与 GPU 跑分；
3. 代码是否便于加入第 2.2 节的优化；
4. 能否支持多 scanout 与 virtio-balloon。

两个候选的 gfxstream 都不可用时，转为评估“OpenVMM 加移植 gfxstream（rutabaga_gfx）”，最后的退路是 AEMU。

启动器以独立进程调用 VMM，两者不链接；VMM 接口按可替换设计。

2026-11-26 的 M1 实测支持保留 crosvm 为首选。两边都已在 Intel Arc B390 上通过 gfxstream，crosvm 还实测通过动态 scanout、WHP 空闲页回报后的客机内存复用，以及受限令牌下的独立 GPU 渲染。NVIDIA、AMD 的显卡结果改由社区矩阵跟踪（[ADR-0009](0009-gpu-coverage-baseline.md)），Google Play Games PC 对照仍待验证。见 [M1 VMM 评估](../status/2026-11-26-m1-vmm.md)。

## 后果

- VMM 是独立进程，必要时可以整体替换，不影响启动器与桌面集成。
- 第 2.2 节的优化逐项落地、逐项测量收益，没有收益的不保留。
- crosvm 的改动回馈上游，保持 BSD-3-Clause 与上游一致。
- 如果 M1 改用 gameDroid 的 VMM，VMM 部分的许可证随它的上游。
