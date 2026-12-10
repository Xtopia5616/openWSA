# 架构决策记录

本目录记录已经定下的技术决策及其代价。决策改变时新增一条 ADR，替代旧的条目，不直接改写历史。

| 编号 | 决策 | 状态 |
|---|---|---|
| [ADR-0001](0001-windows-11-x86_64.md) | 宿主平台限定为 Windows 11 x86_64 | 已接受 |
| [ADR-0002](0002-vmm-base-selection.md) | VMM 底座定为 crosvm | 已接受 |
| [ADR-0003](0003-aosp-image-x86_64-only.md) | 自建 AOSP 17 镜像，x86_64_only | 已接受，由 ADR-0010、ADR-0011、ADR-0012、ADR-0018 修订 |
| [ADR-0004](0004-arm-translation-digitalis.md) | ARM 翻译默认 Digitalis，libndk 由用户自备 | 已接受 |
| [ADR-0005](0005-memory-modes.md) | 应用模式动态归还，游戏模式固定配额 | 已接受，归还效果（工作集与提交内存分层）在 M3 验证 |
| [ADR-0006](0006-play-integrity.md) | 不实现 Play Integrity 通过或绕过 | 已接受 |
| [ADR-0007](0007-emulator-detection.md) | 只提供机型外观，不对抗模拟器检测 | 已接受 |
| [ADR-0008](0008-license-layering.md) | 许可证分层 | 已接受 |
| [ADR-0009](0009-gpu-coverage-baseline.md) | 显卡适配以参考机为基线，其他厂商由社区提交 | 已接受，社区矩阵的 VMM 范围由 ADR-0019 修订 |
| [ADR-0010](0010-kernel-builtin-scope.md) | 内核只内置启动必需的 virtio 驱动，不裁剪内核子系统 | 已接受 |
| [ADR-0011](0011-guest-cpufreq-idle.md) | 客机不做调频，空闲只走 HLT | 已接受 |
| [ADR-0012](0012-kernel-pin-android16-6-12.md) | 内核源码固定 android16-6.12，不随里程碑升级 | 已接受 |
| [ADR-0013](0013-file-sharing-vsock.md) | 文件共享走 vsock 双通道与挂载桥，不移植 virtio-fs | 已接受 |
| [ADR-0014](0014-ime-guest-side.md) | 输入法采用宿主上屏提交桥加按键直通，不做完整 TSF 桥 | 已接受 |
| [ADR-0015](0015-multi-window-scanout.md) | 多窗口采用每窗口独立 scanout，画面不做编码回传 | 部分替代，见 ADR-0022（单窗口直上屏与弹窗兜底仍有效） |
| [ADR-0016](0016-microg-optional.md) | microG 不默认集成 | 已替代，见 ADR-0021 |
| [ADR-0017](0017-vmm-sandbox-performance.md) | VMM 沙箱以性能优先，移除调试运行时依赖 | 已接受 |
| [ADR-0018](0018-device-tree-desktop-and-hal.md) | 设备树采用桌面产品配置，剥离宿主侧模拟 HAL 与手机服务 | 已接受 |
| [ADR-0019](0019-gpu-matrix-crosvm-only.md) | 社区 GPU 兼容性矩阵只验收 crosvm | 已接受 |
| [ADR-0020](0020-whp-enlightenment-schedule.md) | WHP 合成时钟与通知端口前移至首发前落地 | 已接受 |
| [ADR-0021](0021-microg-default-restricted-spoofing.md) | microG 默认编入镜像，签名伪造限定在固定包名与证书 | 已接受（2026-12-04 修订：`signingInfo` 也伪造），待重建验证 |
| [ADR-0022](0022-per-app-window-frame-transport.md) | 保留单窗口直上屏，多窗口改用宿主侧窗口加客机虚拟显示回传，帧不做编解码 | 已接受（首发只启用单窗口） |
| [ADR-0023](0023-guest-codec2-vsock-host-decode.md) | 客机 Codec2 组件经 vsock 5002 把码流交给宿主解码，帧以 NV12 回传 | 已接受 |
| [ADR-0024](0024-ffmpeg-video-backend.md) | 视频解码增加可选的 ffmpeg 子进程后端（不链接 libav*，二进制不随仓库分发） | 已接受 |
| [ADR-0025](0025-image-freeze-scope.md) | 镜像冻结：沿用 test-keys、user 与 userdebug 双变体、四种解码组件、镜像版本属性、WebView 提供者与接口契约 | 已接受，两个变体均已构建并通过启动验收（[user](../status/2026-12-09-user-acceptance.md)、[userdebug](../status/2026-12-09-userdebug-acceptance.md)） |

## 相关文档

- 索引：[docs/README.md](../README.md)
- 当前进度：[status/2026-12-10-handoff.md](../status/2026-12-10-handoff.md)
- 决策涉及的用户可见行为：`docs/roadmap.md` 与 `docs/design/`

## 写一条新 ADR

1. 复制现有条目的结构：标题、状态、日期、来源、背景、决策、后果（可选“被否的备选”）。
2. 文件命名为 `NNNN-短横线标题.md`，编号递增。
3. 在本表末尾追加一行，并把被替代条目的状态改为“已替代，见 ADR-NNNN”（部分修订写明修订来源）。
4. 决策涉及用户可见行为时，同步更新 `docs/roadmap.md` 或 `docs/design/` 中的相关说明。

## 状态取值

- 已接受：当前生效。
- 已接受，待验证：决策生效，某个前提需要在指定里程碑验证。
- 提议：尚未定案，等待数据或讨论。
- 已替代：被新 ADR 取代。
- 已拒绝：评估后不采用。
