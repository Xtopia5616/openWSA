# vmm/

[ADR-0002](../docs/adr/0002-vmm-base-selection.md) 已选定 crosvm 为唯一 VMM 底座。crosvm 源码以独立仓库维护，本目录只放集成说明、补丁与启动脚本，不放 crosvm 源码。

- **许可证**：BSD-3-Clause，与上游一致，改动才能回馈（[ADR-0008](../docs/adr/0008-license-layering.md)）。
- **后端**：Windows Hypervisor Platform（WHP）。
- **优化排期**：按 [ADR-0020](../docs/adr/0020-whp-enlightenment-schedule.md)，将 Hyper-V CPUID 签名、参考 TSC 页、合成定时器与 `WHvCreateNotificationPort`（doorbell）前移至 M3/M4 首发前落地，消除客机网络的 `no_timer_check` 绕法；其余 APIC/HLT 细化、预映射与快照评估在 M5 推进，每项单独测量收益。
- **隔离边界**：启动器以独立进程编排 VMM，两者不链接；GPU 渲染器运行在低完整性受限令牌与作业对象的独立子进程中，M4 发版前移除实验期对调试版 UCRT（`ucrtbased.dll`）的依赖（[ADR-0017](../docs/adr/0017-vmm-sandbox-performance.md)）。

当前状态：固定在上游提交 `573d0db0`，构建与启动说明见 [`crosvm/README.md`](crosvm/README.md)。M0 与 M1 已在参考机（Intel Arc B390）上验证直连内核启动、slirp 网络、Vulkan 与 GLES 渲染、第二 scanout 热插拔、气球充放、空闲页回报复用以及低完整性独立 GPU 子进程；当前目录下的 18 个实验补丁与 PowerShell/Python 编排脚本将在 M3 分别收敛至独立仓库主题分支与 `openwsa` 原生启动器。实测数据见 [M0 基线记录](../docs/status/2026-11-25-m0-baseline.md) 与 [M1 VMM 评估](../docs/status/2026-11-26-m1-vmm.md)。
