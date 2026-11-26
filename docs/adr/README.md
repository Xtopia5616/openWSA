# 架构决策记录

本目录记录已经定下的技术决策及其代价。决策改变时新增一条 ADR，替代旧的条目，不直接改写历史。

| 编号 | 决策 | 状态 |
|---|---|---|
| [ADR-0001](0001-windows-11-x86_64.md) | 宿主平台限定为 Windows 11 x86_64 | 已接受 |
| [ADR-0002](0002-vmm-base-selection.md) | VMM 底座 crosvm 首选，M0 对照，M1 定案 | 已接受，候选待 M1 定案 |
| [ADR-0003](0003-aosp-image-x86_64-only.md) | 自建 AOSP 17 镜像，x86_64_only | 已接受 |
| [ADR-0004](0004-arm-translation-digitalis.md) | ARM 翻译默认 Digitalis，libndk 由用户自备 | 已接受 |
| [ADR-0005](0005-memory-modes.md) | 应用模式动态归还，游戏模式固定配额 | 已接受，归还效果待验证 |
| [ADR-0006](0006-play-integrity.md) | 不实现 Play Integrity 通过或绕过 | 已接受 |
| [ADR-0007](0007-emulator-detection.md) | 只提供机型外观，不对抗模拟器检测 | 已接受 |
| [ADR-0008](0008-license-layering.md) | 许可证分层 | 已接受 |
| [ADR-0009](0009-gpu-coverage-baseline.md) | 显卡适配以参考机为基线，其他厂商由社区提交 | 已接受 |

## 写一条新 ADR

1. 复制现有条目的结构：标题、状态、日期、来源、背景、决策、后果（可选“被否的备选”）。
2. 文件命名为 `NNNN-短横线标题.md`，编号递增。
3. 在本表末尾追加一行，并把被替代条目的状态改为“已替代，见 ADR-NNNN”。
4. 决策涉及用户可见行为时，同步更新 `docs/roadmap.md` 或 `docs/design/` 中的相关说明。

## 状态取值

- 已接受：当前生效。
- 已接受，待验证：决策生效，某个前提需要在指定里程碑验证。
- 提议：尚未定案，等待数据或讨论。
- 已替代：被新 ADR 取代。
- 已拒绝：评估后不采用。
