# ADR-0022：保留单窗口直上屏，多窗口模式改用宿主侧窗口加客机虚拟显示回传

- 状态：已接受（2026-12-04）。首发（M4）只启用单窗口；多窗口模式按本文实现，排在首发之后
- 日期：2026-12-04
- 来源：[第五批验收第 6 项](../status/2026-12-03-image-batch-5-acceptance.md)、[全黑窗口定位](../status/2026-12-03-gfxstream-runtime-display-black.md)；部分替代 [ADR-0015](0015-multi-window-scanout.md)

## 背景

ADR-0015 定的多窗口路线是"每个应用窗口对应客机一个虚拟显示、宿主一个窗口与交换链，帧经 virtio-gpu 与 gfxstream 直接上屏，不做编码回传"。它成立的前提是**宿主能在运行期为一个新 scanout 建出可用的交换链**。

第五批镜像的验收把这个前提打掉了：`openwsa display add` 之后客机侧一切正常（desktop-first、`Settings` 已 `Displayed`、不再被 `canHostTasks=false` 拒绝），宿主窗口也建出来了，但整幅全黑，两次截图一致；同一时刻 display 0 的窗口里出现两条状态栏。

代码侧对得上：crosvm 的 Windows 后端在 `SET_SCANOUT` 时才懒建 surface（`devices/src/virtio/gpu/virtio_gpu.rs:892` → `create_surface`），而 `gpu_display/src/gpu_display_win/mod.rs:297` 的上游注释说 gfxstream 只能"沿初始化"挂一次窗口（b/179319775）。运行期新增的窗口拿不到呈现目标，客机的合成输出继续进第一个窗口——这正是"黑窗 + 两条状态栏"的组合。

在这条路径上继续修，等于要求 GPU 后端支持它自己声明不支持的用法。而启动期预声明 N 块屏（方案 A）也未必成立：若"一次"指每进程一次，第 2..N 块窗口同样会是黑的。无论 A 是否可行，窗口数量都会绑死在 GPU 后端的窗口能力上。

## 决策

保留两种模式，启动时选择，默认单窗口：

| 模式 | 宿主 | 客机 | 帧路径 |
|---|---|---|---|
| **单窗口**（默认） | 一个 Win32 窗口 | 一块 scanout（`Display 0`） | gfxstream 直上屏，不经回传 |
| **多窗口** | 主窗口 + 每个应用窗口一个 Win32 窗口 | 主屏一块 scanout；每个应用窗口一个**可信虚拟显示** | 主窗口照旧直上屏；应用窗口的帧经 vsock 数据通道回传，宿主呈现 |

- **单窗口模式一行不动**：它是游戏、视频与空闲功耗的基线，也是"只要一块屏"的绝大多数用法。`--window-mode single` 是默认值。首发只承诺这一种模式：客机的窗口会话（`WindowHost`）、`WINDOW_*`/`EVENT_POLL`/`FRAME_POLL` 与宿主侧的 `--window-mode` 都排在首发之后，避免把未实现的协议写进发布范围。
- **多窗口模式只给额外窗口换路径**：`openwsa run --window-mode multi` 后，`openwsa launch <包名> --window` 创建宿主窗口，客机侧用 `VirtualDisplayConfig`（`VIRTUAL_DISPLAY_FLAG_TRUSTED`，凭 `ADD_TRUSTED_DISPLAY`，不弹 MediaProjection 授权）建虚拟显示，应用用 `ActivityOptions.setLaunchDisplayId` 起在上面；输入经 `INJECT_EVENTS` 带 `display_id` 注入，DPI 与分辨率随窗口变化走 `VirtualDisplay.resize`。
- **帧不做编解码。** 沿用[客机代理协议](../design/guest-agent.md)的"NDJSON 头 + 二进制载荷"约定新增窗口会话与帧流操作；首版传原始 RGBA 且只发损坏区域（空载没有帧），阶段二把传输与呈现换成共享缓冲（客机 GPU 写入的 buffer 经 virtio-gpu 导出、宿主以 D3D11/Vulkan 共享纹理呈现），与 M7 的 `VK_KHR_external_memory_win32` + DXGI 评估合流。MediaCodec 编解码流继续不做，只作对照参考。
- **不再用运行期新增 scanout 做应用窗口**：`openwsa display add` 的多屏语义退为兼容入口，不再是应用窗口机制；多窗口模式下也不要求 gfxstream 支持多窗口。
- **回退路径不变**：多窗口模式下建不出可信虚拟显示或帧流超时，应用退回 `Display 0` 的宿主窗口；`Display 0` 系统弹窗兜底照旧。

## 后果

- 两种模式的验收指标分开算：单窗口沿用 GPU 80%、空闲 CPU ≤1% 与帧时延目标；多窗口单列端到端时延、客机 CPU 与 vsock 带宽。游戏与视频明确建议单窗口，CLI 与文档要写清这一点。
- 并发窗口数上限由宿主窗口与客机虚拟显示的成本决定，与 `virtio-gpu` 的 16 路 scanout 上限、gfxstream 的窗口能力都无关。
- 空闲成本接近零：虚拟显示只在合成结果变化时产帧，第 17 项的空闲指标不受常驻帧流影响；持续播放视频这类场景才会打满传输。
- 多窗口模式首版多一次客机侧读回与宿主侧拷贝，帧时延不如直上屏；阶段二换共享缓冲后追平。GPU 80% 目标的评估要看阶段二的数字。
- 客机侧新增 `ADD_TRUSTED_DISPLAY` 与 `INJECT_EVENTS` 两项权限，只授予平台签名的代理，白名单按既有做法逐条列出。

## 被否的备选

- **修通运行期 scanout（让新窗口在 crosvm/gfxstream 里拿到呈现目标）**：要改的正是上游声明"只能一次"的地方，改动面与风险都比换路径大；即使修通，窗口数仍绑在 GPU 后端上。
- **启动期预声明 N 块屏（方案 A）**：只作为判别实验做一次，不进入实现——窗口数固定，且可行性取决于"一次"是每窗口还是每进程。
- **只保留多窗口、去掉单窗口**：单窗口是 GPU 与功耗基线，也是大多数用法；去掉它等于用回传路径承担游戏与视频，不划算。
- **MediaCodec 编码流回传（scrcpy 式）**：ADR-0015 反对的那条，继续不采用。
- **单显示 + 客机桌面窗口模式**：窗口由 Android 自己管，宿主拿不到独立 Win32 窗口，无法贴靠到宿主任务栏与多显示器，不做。

## 影响面

- [ADR-0015](0015-multi-window-scanout.md) 改为**部分替代**：多窗口部分由本文取代；单窗口直上屏、`Display 0` 弹窗兜底、每显示 DPI 与任务栈管理仍然有效。
- [客机代理协议](../design/guest-agent.md)需要新增窗口会话与帧流操作（控制通道 `WINDOW_CREATE` / `WINDOW_RESIZE` / `WINDOW_CLOSE` / `WINDOW_INPUT`；数据通道帧头 + 载荷与背压应答），实现时在那一篇展开。
- `openwsa run` 新增 `--window-mode single|multi`（默认 single），`openwsa launch` 的 `--window` 只在多窗口模式下生效。
- `docs/roadmap.md` 的 M3 与 M4 相关表述随之调整。
