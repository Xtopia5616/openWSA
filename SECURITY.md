# 安全模型与漏洞报告

## 信任模型

客户机运行来源不明的 APK，一律视为不可信。宿主要防的是恶意应用借虚拟设备访问 Windows 的文件、进程与网络。

## 设计约束

- VMM 与 gfxstream 宿主渲染器以低权限运行，用受限令牌与作业对象限制文件、注册表与进程创建。隔离按性能优先定义：进程级隔离加受限令牌，不追加 AppContainer 或逐帧 IPC 检查（[ADR-0017](docs/adr/0017-vmm-sandbox-performance.md)）。
- 宿主渲染器解析客户机发来的图形命令，是最大的攻击面；M1 已验证渲染器可以放进单独的进程，在低完整性受限令牌（RID `0x1000`）与作业对象下完成 Intel Vulkan 与 GLES 渲染。交付版本用纯 Win32 受限令牌与作业对象实现，不再依赖预编译 `libsandbox.lib` 与调试版运行时 `ucrtbased.dll`（[ADR-0017](docs/adr/0017-vmm-sandbox-performance.md)，实现记录见 [纯 Win32 沙箱](docs/status/2026-12-02-pure-win32-sandbox.md)）。
- 文件共享只开放用户指定的目录，默认不共享任何宿主路径；共享经 vsock 控制与数据双通道由客机服务访问，宿主代理对所有请求做规范化路径边界校验，不移植 virtio-fs（[ADR-0013](docs/adr/0013-file-sharing-vsock.md)）。
- adb 默认关闭；开启后只监听本机回环地址。
- 剪贴板同步可关闭，并且只在安卓应用窗口处于前台时把宿主剪贴板传入客户机。
- 签名伪造补丁只对 microG 的三个包名生效，且包必须是系统分区的特权应用、只有一个签名者并带有 microG 发布证书；相关权限 `FAKE_PACKAGE_SIGNATURE` 不可由用户授予，也不授给其他应用。`OPENWSA_MICROG=0` 的构建不含 microG 与该补丁（[ADR-0021](docs/adr/0021-microg-default-restricted-spoofing.md)）。
- libndk_translation 由用户提供，项目不分发，下载器只校验哈希。

当前仓库包含启动器（含沙箱编排）、crosvm 补丁集、客机代理与镜像流水线。镜像与代理沿用 AOSP 公开的 `test-keys` 签名（[ADR-0025](docs/adr/0025-image-freeze-scope.md)），这意味着镜像内的系统应用可以被任何持有同一组公开密钥的人替换；这与 Android 模拟器的惯例一致，前提是客机只运行在用户自己掌控的宿主上。若要在不受信任的宿主或需要开机验证的场景部署，应自行用私有密钥重建镜像。

## 报告漏洞

通过 GitHub Security Advisory 私下报告，不要在公开 issue 中披露细节。报告范围包括 VMM 补丁与编排、gfxstream 宿主渲染器集成、安装器、桌面集成代理与兼容包下载器。项目只有一名维护者，不承诺响应时限，但会尽快答复。

报告请附：受影响的组件与版本、复现步骤、影响范围（读取宿主文件、提权、拒绝服务等）、相关日志。可以公开的修复会走正常的 PR 流程。

## 范围之外

- Play Integrity 的判定结果，以及应用因模拟器检测而拒绝运行（见 [ADR-0006](docs/adr/0006-play-integrity.md)、[ADR-0007](docs/adr/0007-emulator-detection.md)）。
- 需要用户自行提供的闭源组件（libndk_translation）自身的漏洞。
- 宿主上已取得管理员权限的攻击者能够执行的操作。
