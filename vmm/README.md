# vmm/

crosvm 分支以独立仓库维护，本目录只放集成说明与脚本，不放 crosvm 源码。

- 许可证：BSD-3-Clause，与上游一致，改动才能回馈。
- 后端：Windows Hypervisor Platform（WHP）。
- 目标：按技术路线第 2.2 节加入合成定时器与参考 TSC、WHP 内置 APIC、通知端口（doorbell）、HLT 处理等低开销优化，每项单独测量收益。
- 接口：启动器以独立进程调用 VMM，两者不链接；VMM 接口按可替换设计。

如果 M1 改用 gameDroid 的 VMM，VMM 部分的许可证随它的上游。

当前状态：分支尚未建立，属于 M0 任务。
