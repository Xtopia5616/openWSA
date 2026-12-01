# ADR-0020：WHP 合成时钟与通知端口前移至首发前落地

- 状态：已接受
- 日期：2026-12-01
- 来源：M0 VM exit 与网络实测；M2 自编内核启动日志；技术路线第 2.2 节与第 9 节

## 背景

原路线图将首发版本定在 M4（要求达成空闲宿主 CPU ≤ 1%），而将 WHP 的全部虚拟化低开销改造放在首发之后的 M5。M0 与 M2 的实测表明，把最基础的时钟与队列通知留在 M5 会直接拖累 M3、M4 的稳定性与首发指标：

1. **客机退回裸机时钟与中断路径**：自编 `openwsa` 内核已编入 `CONFIG_HYPERV=y`，但 crosvm 的 WHP 后端尚未向客机报告 `"Microsoft Hv"` CPUID 签名与合成特性位，客机启动日志仍显示 `Booting paravirtualized kernel on bare hardware`。
2. **中断检查崩溃与网络启动变慢**：在缺少 Hyper-V 合成定时器的情况下挂载 `virtio-net`，客机内核在启动 4 秒处触发 `IO-APIC + timer doesn't work!` panic，当前只能靠内核参数 `no_timer_check` 绕过，且带网卡冷启动耗时从 34–76 秒恶化到 53–96 秒。
3. **高频用户态退出抬高空闲功耗**：M0 在 141.6 秒窗口内测得 737,813 次 Io exit 与 91,135 次 Mmio exit，稳定空闲占用达单核 7.16%；不接入合成定时器与 WHP 通知端口（`WHvCreateNotificationPort` doorbell），很难在普通多核笔记本上稳定达到 M4 的空闲 CPU 目标。

## 决策

- 将以下两项核心 WHP 低开销能力从 M5 **前移至 M3/M4（首发前）** 在 crosvm WHP 后端实现并验收：
  1. 开启 WHP 分区的合成处理器特性，向客机注入 `"Microsoft Hv"` CPUID 签名与特性位，打通客机内核已有的 **Hyper-V 参考 TSC 页与合成定时器**，消除 `no_timer_check` 绕法；
  2. 将 `WhpxVm::register_ioevent` 对接 **`WHvCreateNotificationPort`（doorbell）**，让高频 virtio 队列通知在 Hypervisor 内直接触发宿主事件，避免每次通知产生同步用户态 VM exit。
- 每项改动保持独立提交，前后各跑一轮相同的启动耗时、空闲 CPU 与 `--exit-stats` 对比；无收益或引入回退的不合入。
- M5 保留并聚焦其余深度虚拟化优化：APIC 与空闲 HLT 路径细化、大页与全量预映射收益对照、CPU 90% 跑分目标收口，以及快照保存与 3 秒恢复评估。

## 后果

- M3 的网络、音频、vsock 与多窗口建立在正确的 Hyper-V 客机时钟与低开销 virtio 通知之上，不再依赖 `no_timer_check` 临时参数。
- M4 首发版本的空闲 CPU 目标具备技术前提，不必等 M5 返工底座。
- M3 期间需要并行投入少量 crosvm `hypervisor/src/whpx` 改动，但落点已在 M1 代码走查中确认清晰。
