# 相机自动启动与鼠标桥：待办与证据（2026-12-09）

> 本文的落地与验证进度见 [2026-12-09-camera-auto-and-mouse-bridge-fix.md](2026-12-09-camera-auto-and-mouse-bridge-fix.md)：
> 相机自动开启已实现；鼠标桥的「mouse.log 是 0 字节」在现存那次运行上不成立（有 37 行 wheel、0 行
> button），已改为在 crosvm 侧加诊断日志后重编。

## 1. 相机按需启动（方案 A）——待实现

### 现状与原因

镜像里的外接摄像头走 `v4l2loopback`（`/dev/video10`，`exclusive_caps=1`），节点只有在
**有生产者打开**之后才呈现为采集设备。宿主侧采集由 `openwsa camera stream` 拉起
（ffmpeg dshow），首帧写完后代理置 `sys.openwsa.camera.stream=1`，`openwsa.rc` 再重启
`vendor.camera.provider-ext`，Camera2 才枚举到外接镜头。

所以直接开相机应用会看不到设备，可能崩溃——这是**按时序按需启动的设计**，不是漏初始化。

### 要做的改动

| 文件 | 改动 |
|---|---|
| `crates/launcher/src/vm/mod.rs` | `RunConfig` 加 `pub camera_auto: bool`（默认 false，与 `mic_capture` 并列，约 L111 / 默认值 L153） |
| `crates/launcher/src/cli.rs` | `run` 解析 `--camera-auto`（与 L133 `--no-mic` 同处） |
| `crates/launcher/src/vm/mod.rs` | `boot_probe` 成功后（约 L1051 之后、`query_status` 附近）若 `cfg.camera_auto`，用与 CLI 相同的方式向 `command_pipe` 写一条 `{"op":"CAMERA_STREAM_START","format":"mjpg","source":"host"}` |
| `crates/launcher/src/gui/pages.rs` | 运行/设置页加“启动后自动开启摄像头”开关，写入 settings |
| 文档 | `docs/status/2026-12-06-camera-provider-mjpeg.md` 补一段“自动开启”的说明与前提 |

### 注意

- 必须 `format=mjpg`：Camera2 只认 `V4L2_PIX_FMT_MJPEG`/Z16。
- 自动开启会让物理摄像头指示灯常亮，默认必须为 false。
- 相机应用打开前若 `sys.openwsa.camera.stream != 1`，应给出提示而不是崩溃（客机侧改动，后续）。

## 2. 鼠标桥（右键/滚轮）——待定位

### 证据

- 启动器侧齐全：`vm/mod.rs:930` 设置 `OPENWSA_MOUSE_PIPE`；`vm/bridge.rs:2138` 有
  `handle_mouse_bridge_line()`，`mouse_button` / `mouse_wheel` 两个分支都在。
- 客机侧齐全：`guest/agent/.../InputInjector.java` 实现指针、滚轮、按键注入
  （`InputManager.injectInputEvent` + `MotionEvent.setActionButton`）。
- `crosvm.exe` 里有 `OPENWSA_MOUSE_PIPE` 标记（`findstr` 命中），所以
  `crosvm_supports_mouse_bridge()` 应为 true。
- **运行目录里的 `mouse.log` 是 0 字节** → crosvm 从未往管道写过事件。

### 下一步

1. 在 `gpu_display_win` 的鼠标管理里加一条“管道连接成功/失败”日志（0030 补丁的落点），
   重编 crosvm（2 分钟），确认是连不上还是根本没触发。
2. 检查窗口事件：右键/滚轮是否被 crosvm 的 win 输入层吞掉（multi-touch 模式下左键走
   virtio-touch，右键本应走 0030 的路径）。
3. 若是 `WM_MOUSEWHEEL` 需要窗口有焦点才收到，确认点击后窗口是否持有焦点。

## 3. 本轮已完成的其它项

- `tools/m2/accept.ps1`：一条命令跑完 解包 → `assemble_cvd` → `prepare-whp` → 探针 →
  启动 → 解析（**未实跑验证**，需在非沙箱终端执行）。
- `tools/m0/build-crosvm.ps1`：`TMP`/`TEMP` 固定到仓内 `.m0/tmp`，否则 cargo build script
  被拒（`os error 5`）。
- `vmm/crosvm/README.md`：补 gfxstream 构建全流程 + `runtime/` 必须放齐 DLL
  （`libslirp-0.dll`、`r8Brain.dll`、`gfxstream_backend.dll`），缺任一 crosvm 静默退出。
- ccache：命中率 24.68%，上限提到 100 GB、开压缩、设 sloppiness。
