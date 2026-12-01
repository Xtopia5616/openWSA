# ADR-0011：客机不做调频，空闲只走 HLT

- 状态：已接受
- 日期：2026-12-01
- 来源：M2 内核配置；技术路线第 2.2 节的 WHP 开销模型

## 背景

客机的 CPU 频率是虚拟的，客机写 `IA32_PERF_CTL`、HWP 请求这类 MSR 改不了宿主频率，只会产生 WHP 退出。当前内核编入了 `CONFIG_X86_INTEL_PSTATE=y`（内置），它是客机里唯一可能真正写 MSR 的调频驱动；`CONFIG_X86_ACPI_CPUFREQ` 没有编，`CONFIG_INTEL_IDLE` 也没有编。

空闲侧的情况相反：`ACPI_PROCESSOR_IDLE`、`CPU_IDLE_GOV_MENU` 都在内核里，而 crosvm 在 x86 上可能直通宿主的 DSDT（`x86_64/src/acpi.rs` 的注释写明 vCPU 使用宿主 DSDT），客机里因此可能真有 `_CST`，menu governor 会挑深 C-state。进入深 C-state 走的是 I/O 端口或 MWAIT，在 WHP 上同样是一次退出。HLT 由 Hypervisor 内部处理，不回 VMM，是唯一值得保留的空闲路径。

`dummy-cpufreq` 是测试驱动，频率表只有 1 和 2，`module_init` 里直接注册。一旦它成为活动驱动，Android 会拿到一个假策略，按 1–2 计算出的 capacity 会失真，比完全没有策略更糟。

## 决策

- 内核命令行加三项：`intel_pstate=disable`、`cpuidle.off=1`、`cpufreq.default_governor=performance`。
- 不编 `acpi-cpufreq`，不加 `intel_idle`，不为调频或空闲新增任何模块。
- `dummy-cpufreq.ko` 不进入第一阶段装载列表。
- 不动 `HZ`（250）、`PREEMPT`（已是完全抢占）、`UCLAMP_TASK`、`SCHED_MC`、`SCHED_SMT`、`SCHED_MC_PRIO`、`THERMAL`、`SCHEDSTATS`、`SCHED_DEBUG`。
- 不使用 `sched_ext` 自定义调度器；客机调度不是瓶颈，等 M5 有数据再说。

## 后果

- 客机没有活动的 cpufreq 策略，`/proc/cpuinfo` 的频率显示不准；依赖 cpufreq sysfs 的 HAL 只能空转，不影响跑分与调度。
- 空闲时客机只执行 HLT，M5 的 HLT 处理与合成定时器在此基础上验证。
- 验收方法：开机后 `/sys/devices/system/cpu/cpufreq/` 为空、`cpuidle/current_driver` 无输出、`dmesg` 中 `intel_pstate` 显示已禁用且没有 cpufreq 驱动注册。
- 三项参数写在两处：直连启动的 `cmdline.txt`（由 `image/prepare-whp.py` 生成）与镜像的设备树命令行，两处必须一致。
