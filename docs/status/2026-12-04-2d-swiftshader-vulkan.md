# 2D 呈现起不来：根因与修复

[第五批验收](2026-12-03-image-batch-5-acceptance.md)第 5 条记录：同一份镜像用 `--gpu 2d` 启动时，`surfaceflinger` 反复 `SIGABRT`，`init` 在 118 秒处报 `process with updatable components 'surfaceflinger' exited 4 times before boot completed`。当时留下的猜测是 desktop 产品配置或 AIDL composer。本文给出实际根因、修复与验证。

## 根因

不是 desktop 配置，也不是 AIDL composer，而是**客机的 Vulkan 实现被 bootconfig 固定成了 gfxstream**。

1. 媒体的持久化 bootconfig 由 `assemble_cvd --gpu_mode=gfxstream_guest_angle` 生成，里面有
   `androidboot.hardware.vulkan = ranchu`（gfxstream 的 Vulkan ICD），
   `init_graphics.vendor.rc` 再把它写成 `ro.hardware.vulkan=ranchu`。
2. crosvm 的 `--gpu backend=2d` 走 `Rutabaga2D`。`VirtioGpu::features()` 对 2D 组件不再暴露
   `VIRTIO_GPU_F_VIRGL` / `RESOURCE_UUID` / `CONTEXT_INIT`，客机没有 gfxstream 上下文。
3. SurfaceFlinger 的 RenderEngine 固定用 SkiaGL，EGL 走 ANGLE；ANGLE 的 Vulkan 后端加载
   `vulkan.ranchu.so` 后初始化失败：

   ```text
   D SurfaceFlinger: Threaded RenderEngine with SkiaGL Backend (Ganesh)
   E libEGL  : ANGLE Error:Display.cpp:1097 (initialize): ANGLE Display::initialize error 0:
               Internal Vulkan error (-3): Initialization of an object could not be completed
   W SurfaceFlinger: no suitable EGLConfig found, trying a simpler query
   F SurfaceFlinger: no suitable EGLConfig found, giving up (format: 1, ...)
   F libc    : Fatal signal 6 (SIGABRT), code -1 (SI_QUEUE) in tid ... (surfaceflinger)
   ```

   没有 EGLConfig，`SkiaGLRenderEngine::create` 直接 `LOG_ALWAYS_FATAL`，于是 SF 每轮重启、永远到不了 `sys.boot_completed`。

镜像并不缺软件实现：`com.google.cf.vulkan` APEX 里同时带着 gfxstream 的 `vulkan.ranchu.so` 和
SwiftShader 的 `vulkan.pastel.so`（29 MB，含 LLVM JIT 符号）。缺的只是**把客机 Vulkan 指到
SwiftShader** 的那一行属性。

## 修复

在启动器里做，不改镜像、不需要重新构建：

- 新增 `crates/launcher/src/vm/bootconfig.rs`：解析 initrd 末尾的 bootconfig
  （`<body><len u32><sum u32>#BOOTCONFIG\n`），把 `androidboot.hardware.vulkan` 改成 `pastel`。
- `crates/launcher/src/vm/mod.rs`：`--gpu 2d` 时把改好的 initrd 写到本次 run 目录并在 crosvm 参数里使用它；
  gfxstream 路径完全不变。`egl=angle`、`hwcomposer=ranchu`、`gralloc=minigbm` 都保持原值。

同一个媒体目录因此可以同时用于 `--gpu gfxstream-guest-angle` 与 `--gpu 2d`，不再需要为 2D 重新导出。

## 验证

用第五批镜像原有的媒体 `.artifacts/whp-batch5`（未改 bootconfig）直接启动：

```powershell
.\target\release\openwsa.exe run --media .artifacts\whp-batch5 --gpu 2d --display compact `
    --no-boot-probe --quiet-serial --logcat --keep-running --log-dir .artifacts\diag-2d-verify
```

`logcat` 里：

```text
ANGLE   : Renderer (Vulkan 1.3.0 (SwiftShader Device (LLVM 16.0.0) (0x0000C0DE)))
SurfaceFlinger: renderer  : ANGLE (Google, Vulkan 1.3.0 (SwiftShader Device (LLVM 16.0.0)
                             (0x0000C0DE)), SwiftShader driver-5.0.0)
SurfaceFlinger: version   : OpenGL ES 3.1 (ANGLE 2.1 ...)
UserController: Finished processing BOOT_COMPLETED for u0        (t≈20.6 s)
```

没有 `no suitable EGLConfig`，没有 `surfaceflinger` 的 `SIGABRT`。窗口由 2D DIB 路径呈现。

单元测试覆盖 bootconfig 的改写、缺键补写、幂等与非法输入：

```powershell
cargo test --manifest-path crates/launcher/Cargo.toml bootconfig
```

## 需要知道的边界

- 2D 下 Vulkan 是 **SwiftShader 软件实现**，应用侧 Vulkan/GLES 性能按 CPU 渲染预期，不能用它做 GPU 性能对照。
- `openwsa status` 在同时跑多个实例时可能一直显示 `boot_completed=false`：宿主与客机代理的
  vsock 端口（`\\.\pipe\openwsa\vsock-5000`）不含 run id，第二个实例抢不到管道。这属于宿主桥接的
  并发限制，与 2D 无关；单实例启动时状态正常。
- 之前第五批验收里"desktop 配置或 AIDL composer"的猜测可以排除。
