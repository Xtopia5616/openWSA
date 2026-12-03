# M7 评估与设计记录：DXGI Flip Model + DirectComposition 与游戏模式

## 1. 游戏模式与键位映射落地

- **启动器游戏模式（`openwsa run --game-mode`）**：在 [vm/mod.rs](../../crates/launcher/src/vm/mod.rs) 中自动组合：
  - 向 `crosvm` 传递 `--no-balloon` 并抑制 `--balloon-page-reporting`，锁定固定内存配额、禁用气球与后台空闲页回收；
  - 注入环境变量 `OPENWSA_GAME_MODE=1`；
  - 调用 Win32 `SetPriorityClass(..., HIGH_PRIORITY_CLASS)` 提升 VMM 进程调度优先级；
  - 支持 `--fps <30..240>` 配置 `virtio-gpu` 刷新率上限。
- **gameDroid 键位映射与公平模式**（[keymap.rs](../../crates/launcher/src/vm/keymap.rs)）：支持解析兼容 TOML 配置（`[meta]`、`[[tap]]`、`[[dpad]]`、`[[aim]]`、`[[swipe]]`），并提供 `openwsa keymap validate <file> --fair-mode` 严格拦截一键多宏重复映射与低于 25 ms 的极短连点脚本。

## 2. DXGI Flip Model + DirectComposition 零拷贝评估

对比当前 `gfxstream` Vulkan WSI 上屏路径与 DXGI Flip Model + DirectComposition 方案：

| 维度 | 当前路径（`display_vk.cpp` + `swap_chain_state_vk.cpp`） | 目标零拷贝路径（DXGI Flip Model + DirectComposition） |
|---|---|---|
| 合成与呈现 API | `VK_KHR_win32_surface` + `VK_PRESENT_MODE_FIFO_KHR` | `VK_KHR_external_memory_win32` 导出 NT handle -> `ID3D11Device::OpenSharedResource1` -> `IDXGISwapChain1` (`DXGI_SWAP_EFFECT_FLIP_DISCARD`) + `IDCompositionVisual` |
| 拷贝与缩放路径 | Vulkan Blit 到交换链后交由 WSI 呈现，高分屏需依赖进程级 Per-Monitor V2 DPI 感知对齐像素（见 `0028`） | `SwapChainPanel`/DirectComposition 合成器硬件直出，独立高刷与独立缩放变换，减少一次 Blit 带宽 |
| 多窗口兼容性 | 已有 `gpu_display_win` 按 scanout 建子窗口，实测 Intel Arc B390 可稳定创建 720×1600 交换链并点亮桌面 | 需为每个 scanout 维护 D3D11 设备/共享 fence（`IDXGIKeyedMutex` 或 `ID3D11Fence`）并与 gfxstream Vulkan 队列同步 |
| 实现复杂度与风险 | 低，已通过 `0028` 解决高 DPI 下 `360x540` 交换链崩溃 | 中高，需改造 `gfxstream/host/vulkan/display_vk.cpp` 及 CMake 链接 `d3d11.lib; dxgi.lib; dcomp.lib` |

**评估结论**：现阶段 `0028` 修复后 Vulkan WSI 路径在 Intel Arc B390 上工作稳定，已满足 M1–M7 功能与 `--fps 120` 调度需求；DXGI Flip Model + DirectComposition 更适合作为下一阶段降低高刷全屏帧延迟（1 帧队列 `DXGI_SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT`）与减少全屏 Blit 的专项渲染重构实施。
