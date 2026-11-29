# 2026-11-26 M1 首轮 GPU 实验

M1 已开始。首轮在 Windows 的 Intel Arc B390 上用 Cuttlefish `16644040` 验证从客机到宿主 GPU 的通路。继续使用 M0 实测镜像，可以与已有的 CPU 基线对照。两边都用 2 vCPU、4096 MiB 和同一份 x86_64 探针。

后续实验覆盖独立构建、显示热插拔、受限 GPU 子进程、WHP 空闲页回报与 GLES 吞吐对照。当前结果见 [M1 VMM 评估](2026-11-26-m1-vmm.md)。

## 环境

| 项目 | 值 |
|---|---|
| 宿主 | Windows 11 Pro Insider Preview，Build 29708，Intel Core Ultra X7 358H |
| GPU | Intel Arc B390（`8086:b080`），Windows 驱动 `32.0.101.8860` |
| 客机 | `generic/aosp_cf_x86_64_only_phone/vsoc_x86_64_only:17/CP2A.260605.016/16644040:userdebug/test-keys` |
| 实验用渲染器 | Android Emulator SDK `36.6.11` 的 `libgfxstream_backend.dll`，SHA-256 `f9d174d54251b9fe155824a176bb3a851e92420551271d1014488c3799e50191` |
| gameDroid | M0 的 `gamedroid-run.exe`，源码基于 `5a4a087bf243251013426402eb385f5f8c0ae51b`，本轮直接传入 `16644040` 的 `prepared` 目录 |
| crosvm | `573d0db04bf77a7ed439d03b2c5619004bffd1c4` 与仓库中的 M0 补丁 |

## 首轮结果

| VMM | 客机 Vulkan | 客机 GLES | 显示 |
|---|---|---|---|
| gameDroid bvmm + gfxstream | 通过，Vulkan 1.4.313 枚举到 `Virtio-GPU GFXStream (Intel(R) Arc(TM) B390 GPU)`，提交填充命令后逐字校验 4 KiB 读回 | 通过，ANGLE GLES 3.2 在同一 Intel 设备上清屏并读回预期像素 | SurfaceFlinger 报告 Intel 渲染器，宿主得到 720×1280 的 PPM 帧 |
| crosvm + gfxstream | 通过，同一 Intel GPU 与 Vulkan 1.4.313，通过 4 KiB 读回 | 通过，同一 Intel GPU 与 ANGLE GLES 3.2，通过像素读回 | Windows scanout 0 窗口创建，gfxstream 建立 Vulkan swapchain，取回 720×1080 的客机截图 |
| crosvm 2D 对照 | 通过，SwiftShader Vulkan 1.3.0 | 通过，ANGLE GLES 3.1 使用 SwiftShader | 客机截图已保存，VMM 正常退出 |

gameDroid 的原始日志和宿主帧在 `.m1/gamedroid-intel-probe/`。crosvm 首次创建窗口表面时报 `Unhandled window surface creation`。加上 `vulkan=true,wsi=vulkan` 后，两项探针通过。挂接 logcat 管道的运行在停止阶段出现 `v_console_input` 的 `BrokenPipe`，随后 broker 等待主进程退出超时。去掉 `-LogcatPipe` 复测，两项探针再次通过，`crosvm stop` 和 VMM 的退出码均为 0。

| crosvm 运行 | 原始记录 |
|---|---|
| gfxstream，未挂接 logcat，启动标记 46.80 s | `.m1/crosvm-intel-gfxstream-no-logcat/20261126-154947-cfa9fe663ae044cea4ac94196b51cf35/` |
| gfxstream，挂接 logcat，停止阶段超时 | `.m1/crosvm-intel-gfxstream/20261126-154724-f46ca7dde71b4bcd9e68dd3679414b77/` |
| 2D 对照 | `.m1/crosvm-intel-2d/20261126-154610-a85642beedd64545833c062a844952f6/` |

独立构建 gfxstream `b8537e6d4db20caaa581d769a8543bddb377a30b` 时，NDK 的 Clang 19 与本机 MSVC 14.51 标准库不兼容，标准库要求 Clang 20 或更新版本。这一轮采用本机 Android Emulator SDK 的 DLL，后续仍需验证独立构建与运行。

crosvm 本轮在主进程内运行 vhost-user GPU worker。Windows broker 已有单独启动 GPU 后端的代码，对应 `ProcessType::Gpu`，会让后端导出 blob 交给 VMM 映射。该路径是否能在 WHP 上使用受限令牌完成渲染，需要单独验证。

## 首轮结束时的待办

- 参考机只有 Intel 核显，NVIDIA、AMD 的结果改由社区用同一探针提交，记入 [GPU 兼容性矩阵](../gpu-compatibility.md)；单独复查 logcat 管道的退出问题。
- 固定工作负载、分辨率和宿主负载记录方式，再做 VMM 与 AVD 的跑分对照。Google Play Games PC 对照在参考机上标记为无法启动，不计入 M1，见 [M1 VMM 评估](2026-11-26-m1-vmm.md#google-play-games-pc-对照)。M0 的 Geekbench 5 数据保留为 CPU 基线。
- 依据技术路线评估 WHP 优化落点、动态 scanout、气球设备和空闲页回报，再比较每窗口 scanout 与单 scanout 裁切方案。渲染器进程隔离需要单独验证受限令牌和实际渲染。

复现步骤见 [tools/m1](../../tools/m1/README.md)。
