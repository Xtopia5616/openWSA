# vmm/

crosvm 分支以独立仓库维护，本目录只放集成说明与脚本，不放 crosvm 源码。

- 许可证：BSD-3-Clause，与上游一致，改动才能回馈。
- 后端：Windows Hypervisor Platform（WHP）。
- 目标：按技术路线第 2.2 节加入合成定时器与参考 TSC、WHP 内置 APIC、通知端口（doorbell）、HLT 处理等低开销优化，每项单独测量收益。
- 接口：启动器以独立进程调用 VMM，两者不链接；VMM 接口按可替换设计。

如果 M1 改用 gameDroid 的 VMM，VMM 部分的许可证随它的上游。

当前状态：M0 分支已建立，固定在上游提交 `573d0db0`，构建脚本与两个本地补丁在
[`crosvm/`](crosvm/README.md)。Windows 构建可用，U-Boot 启动路径未打通；直连
内核可到 system_server，缺 Cuttlefish 宿主 HAL 通道。细节与数据见
[`docs/status/2026-11-25-m0-baseline.md`](../docs/status/2026-11-25-m0-baseline.md)。
