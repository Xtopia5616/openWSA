# ADR-0017：VMM 沙箱以性能优先，移除调试运行时依赖

- 状态：已接受
- 日期：2026-12-01
- 来源：技术路线第 7 节；M1 渲染器隔离实验

## 背景

技术路线要求 VMM 与 gfxstream 宿主渲染器以低权限运行，用受限令牌与作业对象限制文件、注册表与进程创建。M1 已实测渲染器可以放进独立进程，在低完整性受限令牌（RID `0x1000`）和作业对象中完成 Intel Vulkan 与 GLES 渲染。

更重的隔离有明确代价：AppContainer 或逐请求权限校验会在图形路径上增加 IPC 与检查，和 M4 的内存、CPU 与帧时延目标冲突。同时，M1 验证使用的 crosvm `sandbox` 特性链接了 Chromium 预编译静态库 `libsandbox.lib`，该库在 Release 构建下仍引用调试版 UCRT（`ucrtbased.dll`）；普通 Windows 11 机器不含该调试 DLL，且微软许可条款禁止随应用分发。

## 决策

- 保留进程级隔离：GPU 渲染器独立进程、受限令牌、低完整性、作业对象；VMM 主进程不做重沙箱。
- 不追加每帧 IPC、AppContainer 或逐请求权限校验。
- M4 交付前必须消除对调试版 UCRT（`ucrtd` / `ucrtbased.dll`）的依赖：优先在启动器或 broker 中直接调用文档化的 Win32 API（`CreateRestrictedToken`、`SetTokenInformation` 设低完整性级别、`CreateJobObjectW` / `AssignProcessToJobObject`）实现同等隔离策略，或以正式版 UCRT 从源码重编沙箱库。
- 其余边界不放宽：默认不共享宿主路径、adb 默认关闭、剪贴板同步可关闭、兼容包只校验哈希。

## 后果

- 客户机逃逸的风险主要由虚拟设备边界、进程权限与作业对象承担，不靠强沙箱兜底。
- 正式发行二进制只依赖 Windows 11 系统自带的正式版 UCRT，可在无开发工具链的普通用户机器上直接运行。
- 图形路径保持零拷贝与低延迟，符合性能目标。
- 若将来引入强隔离，需要单独评估帧时延与内存开销，按 ADR 流程决策。
