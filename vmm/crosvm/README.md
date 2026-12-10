# vmm/crosvm/

OpenWSA 的 crosvm Windows 分支说明。源码在独立仓库，许可证 BSD-3-Clause；本目录
只放补丁与启动脚本，不放 crosvm 源码。

## 固定提交与构建

```powershell
..\..\tools\m0\build-crosvm.ps1
```

| 项目 | 值 |
|---|---|
| 上游 | https://chromium.googlesource.com/crosvm/crosvm |
| 提交 | `573d0db04bf77a7ed439d03b2c5619004bffd1c4` |
| 特性 | `all-msvc64,whpx,stats,composite-disk` |
| 工具链 | Rust 1.88（crosvm 自带 `rust-toolchain.toml`）、MSVC、protoc 21.12 |

`composite-disk` 不包含在 `all-msvc64` 里，但 Cuttlefish 的
`overlay.img` / `persistent_composite.img` 是 composite disk 描述符，必须显式
打开。

### 带 GPU 的构建（gfxstream）

窗口与 GPU 需要 gfxstream 后端，`build-crosvm.ps1` 只有在传入
`-GfxstreamLibDir` 时才打开 `gfxstream,gfxstream_display`。后端要从源码编一次：

```powershell
# 1) 取固定提交（b8537e6d4db20caaa581d769a8543bddb377a30b）
git clone https://github.com/google/gfxstream .m1/src/gfxstream
git -C .m1/src/gfxstream checkout --detach b8537e6d4db20caaa581d769a8543bddb377a30b

# 2) 打 Windows 补丁（tools/m1/gfxstream-win-string-log.patch），然后用
#    vcvars64 的 MSVC 环境 + clang-cl + ninja 编（Ninja 在 VS 的
#    Common7/IDE/CommonExtensions/Microsoft/CMake/Ninja 下）
cmake -S .m1/src/gfxstream -B .m1/gfxstream-clang21 -G Ninja `
  -DCMAKE_C_COMPILER=clang-cl -DCMAKE_CXX_COMPILER=clang-cl `
  -DCMAKE_BUILD_TYPE=Release -DCMAKE_C_FLAGS=-DWIN32_LEAN_AND_MEAN `
  -DCMAKE_CXX_FLAGS=-DWIN32_LEAN_AND_MEAN
cmake --build .m1/gfxstream-clang21

# 3) 用产出的导入库重编 crosvm；产物落在 .m1/crosvm
tools/m0/build-crosvm.ps1 -GfxstreamLibDir .m1/gfxstream-clang21/host

# 4) 运行时必须让 gfxstream_backend.dll 在 PATH 里，否则 crosvm 起不来
$env:PATH = "$PWD\.m1\gfxstream-clang21;$env:PATH"
```

两个坑：

- cargo 的 build script 把临时目录建在 `$TMP` 下，仓外目录在受控环境里会报
  `os error 5 拒绝访问`，表现为 proto 阶段随机失败。`build-crosvm.ps1` 已把
  `TMP`/`TEMP` 指到仓内 `.m0/tmp`，脚本外部手工跑 cargo 时也要照做。
- 缺 `gfxstream_backend.dll` 时 crosvm 的退出码是 `0xC0000135`（找不到 DLL），
  与镜像无关；先查 PATH 再查镜像。

## 补丁

| 补丁 | 原因 |
|---|---|
| `0001-qcow-backing-format.patch` | Cuttlefish 的 qcow2 overlay 没有 backing format 扩展；缺省时自动探测 backing 类型，而不是拒绝镜像 |
| `0003-input-error-loop.patch` | Windows virtio-input 用通道的读就绪事件等待数据。暂时无数据时继续监听；读端关闭（`read` 返回 0）或读就绪后连续空读时移除事件源，避免空转与错误日志刷屏。 |
| `0005-windows-exit-stats-deadlock.patch` | `BusStatistics::merged` 在同一个结构体字面量里对同一个 mutex 加锁两次，`--exit-stats` 打印到 `Statistics Collected:` 就死锁，crosvm 退不出去；改成一次加锁取齐字段 |
| `0006-windows-net-queue-start.patch` | Windows 的 vhost-user net 后端把 `workers.get(idx).is_some()` 当成"已有队列处理者"来判断，而 `workers` 是定长数组、该表达式恒为真；于是每个队列第一次启动都会去停一个不存在的 worker，net 设备进程退出、broker 把整个 VM 带走。改成检查元素本身（Linux 实现本来就是这样） |
| `0007-windows-gpu-display-show-window.patch` | windowed 窗口以 `size2(1, 1)` 且不带 `WS_VISIBLE` 创建，负责调整尺寸与显示的 `WindowManager` 在开源树里是 `NoopWindowManager`（`show()` 没有调用者）。补丁在 WndProc 线程的 `Surface::new` 里按 `DisplayProperties` 算客户区，`get_adjusted_window_rect` 之后 `set_pos(..., SWP_NOACTIVATE \| SWP_NOZORDER \| SWP_SHOWWINDOW)`，scanout 0 的窗口因此可见 |
| `0008-windows-gpu-display-dib-present.patch` | 补齐 Windows 2D 的 `framebuffer()` 和 `flip()`。GPU worker 写后缓冲并交换完成的帧，窗口线程用 `WM_PAINT` / `StretchDIBits` 呈现，缩放和触控共用等比区域。0008 还把 0007 的 `show_window_for_display` 改成可缩放窗口并加 `SWP_FRAMECHANGED`，所以单独应用 0007 时窗口仍是固定尺寸 |
| `0009-windows-serial-input.patch` | Windows 的 8250 串口宿主到客机输入：`arch/src/serial/sys/windows.rs` 原来用一条 20 ms 轮询的同步 `ReadFile` 读重叠管道，实测整行会丢；它与设备侧的读者抢同一个管道实例，一行命令会被拆进两条队列。补丁删掉那条轮询读者，改由 `devices/src/serial/sys/windows.rs` 里的阻塞重叠读线程独占读取，循环外复用 `Event::new_auto_reset()`，以重叠 `ConnectNamedPipe` 等待连接并在断开时 `DisconnectNamedPipe` 支持客户端重连，按字节送进 UART。`--serial` 不再需要 `stdin=true`（该参数会关掉 `arch` 的读者，现在会关掉唯一读者） |
| `0010-windows-gpu-display-fit-workarea.patch` | 启动时按主显示器工作区等比缩放居中窗口（后续由 `0013`、`0015` 扩展到多显示器与动态工作区） |
| `0011-windows-firmware-block-devices.patch` | Windows vhost-user 块设备传递 `--block` 的 PCI 地址。BIOS 启动时，前端按块后端默认的 256 项声明队列容量，U-Boot 可探测三块磁盘 |
| `0012-windows-virtio-console-disconnect.patch` | logcat 等 virtio-console 的宿主命名管道客户端断开时，由输入线程结束读取并交还管道，避免 `BrokenPipe` 引发 panic 并拖延 VM 退出 |
| `0013-windows-gpu-display-per-monitor-dpi.patch` | 窗口线程使用 Per-Monitor V2 DPI 感知，按窗口所在显示器的 DPI 和工作区计算初始尺寸，处理 `WM_DPICHANGED` |
| `0014-windows-gpu-display-scanout-colors.patch` | 按客机资源的像素格式转换 2D 回退帧，修复 GDI 呈现时的红蓝通道互换。窗口画面缩放时使用 GDI `HALFTONE` 滤波 |
| `0015-windows-gpu-display-adaptive-workarea.patch` | 2D 窗口随跨屏 DPI、显示分辨率和工作区变化重新约束尺寸，画面与触控沿用同一等比区域 |
| `0016-windows-gpu-display-adaptive-colors.patch` | 按资源元数据识别八种常见 32 位 RGB 像素布局，原生布局直接上屏。1:1 和整数放大保留像素边缘，其余缩放使用 `HALFTONE` |
| `0017-windows-gpu-display-live-resize.patch` | 2D 客户区改变尺寸时立即重画。放大时保留像素边缘，缩小时继续使用 `HALFTONE` |
| `0018-whpx-balloon-page-reporting.patch` | 区分空闲页回报和气球充气。WHP 丢弃回报页的内容并保留 GPA 映射，客机收到完成通知后可以直接复用这些页 |
| `0019-windows-gpu-sandbox.patch` | 修复 Windows 沙箱构建，在独立 GPU worker 创建窗口线程前降低令牌 |
| `0020-windows-portrait-display-size.patch` | 窗口模式显式请求竖屏时，按竖屏方向应用客机分辨率上限 |
| `0021-whpx-synthetic-features.patch` | 在 `WHvSetupPartition` 前查询并启用 `WHV_PARTITION_PROPERTY_CODE_SYNTHETIC_PROCESSOR_FEATURES_BANKS`（`bank0=0x440fff`），向客机暴露原生 Hyper-V CPUID 叶（`"Microsoft Hv"`）、Hypercall MSR、Reference TSC 页、SynIC 与合成定时器；客机切换为 `hyperv_clocksource_tsc_page` 并消除 `no_timer_check` 绕法 |
| `0022-whpx-doorbell-notification-port.patch` | 在 `WhpxVm::register_ioevent` 上为 MMIO 地址动态加载 `WHvCreateNotificationPort` / `WHvDeleteNotificationPort` 创建 Doorbell 通知端口，由 WHP 在 Hypervisor 内直通触发宿主事件而不引发用户态 VM exit（保留 `handle_io_events` 回退路径） |
| `0023-windows-pure-sandbox.patch` | 用原生 Win32 受限令牌（`CreateRestrictedToken`）、强制完整性级别（`SetTokenInformation`）与作业对象（`CreateJobObjectW` + UI 限制）替换 `sandbox` crate 对 Chromium 预编译 `libsandbox.lib` 与 `ucrtd`（`ucrtbased.dll`）的依赖，`win_util` 令牌只读查询改用 `TOKEN_QUERY`，消除不可再分发的调试版运行时依赖（[ADR-0017](../../docs/adr/0017-vmm-sandbox-performance.md)） |
| `0024-whpx-balloon-discard-virtual-memory.patch` | 在 `WhpxVm::handle_inflate` 解映射并 `OfferVirtualMemory` 后追加 `DiscardVirtualMemory` 立即收缩工作集，并将 `handle_inflate` / `handle_deflate` 的逐页 `info!` 降级为 `debug!`（避免 1.5+ GiB 气球充气刷屏十万行日志） |
| `0025-windows-gpu-display-ime-bridge.patch` | 在 `gpu_display_win` 中接入 `WM_IME_COMPOSITION`（`GCS_RESULTSTR`）、`WM_IME_CHAR` 与 `WM_SETFOCUS` 上屏事件通道（`OPENWSA_IME_PIPE`），屏蔽输入法合成期的 `VK_PROCESSKEY` 按键泄露并支持 `OPENWSA_IME_DISABLE=1` 调用 `ImmAssociateContext` 切换客机输入法（[ADR-0014](../../docs/adr/0014-ime-guest-side.md)） |
| `0026-windows-gpu-display-drop-and-activate.patch` | 在 `gpu_display_win` 注册 `DragAcceptFiles` 并处理 `WM_DROPFILES`（`DragQueryFileW`/`DragFinish`）向 `OPENWSA_IME_PIPE` 发送 `file_drop` 事件，同时在 `WM_ACTIVATE` 上报 `window_activate` 以门控剪贴板同步 |
| `0027-windows-snd-capture.patch` | 在 `src/sys/windows/generic.rs` 与 `broker.rs` 按环境变量 `OPENWSA_MIC_CAPTURE=1` 为 Card 0 启用 `winaudio` 麦克风采集输入设备与流 |
| `0028-windows-process-dpi-awareness.patch` | 在 `NoopVirtualDisplayManager` 计算真实等比居中投影矩形，并在进程入口调用 `SetProcessDpiAwarenessContext(PER_MONITOR_AWARE_V2)` 消除高 DPI 下 gfxstream 交换链尺寸折半导致的黑屏与崩溃 |
| `0029-windows-vsock-rx-buf-size.patch` | 在 `device_virtio_vsock` Windows RX 分发路径按描述符 `available_bytes() - size_of::<virtio_vsock_hdr>()` 自动切片下发，适配 Linux 6.12 ≤ 4 KiB RX 描述符上限并消除 `WriteZero` 丢包 |
| `0030-windows-gpu-display-mouse-bridge.patch` | 在 `gpu_display_win` 的鼠标管理器里增加 `OPENWSA_MOUSE_PIPE`：单窗口触摸模式下把右键/中键按下与滚轮按客机像素坐标写成 JSON 行，交给启动器转给客机代理注入 `Display 0`；左键仍走 virtio 触摸，避免重复 |
| `0031-windows-gpu-display-projection-fix.patch` | 窗口比例：`virtual_display_manager` 的投影框把客机分辨率拿去“适配”窗口（放大或缩小整帧），并且 `gfxstream_backend_setup_window` 把投影框尺寸同时当成颜色缓冲区尺寸传进去，窗口一变交换链就跟着变，画面被拉长或压扁。补丁把颜色缓冲区尺寸固定为客机分辨率，投影框只做“装不下等比缩小、装得下 1:1 居中”，并给 0 或负数的客户区兜底 |
| `0032-windows-gpu-display-live-resize.patch` | 窗口缩放跟随：gfxstream 后端下 `WM_SIZE` 按 `HostDisplayWrapper::Cpu` 判成 DIB 路径，只重画不更新投影框，渲染子窗口停在启动尺寸（放大后周围留空、缩小后被裁掉）。补丁按“父窗口下有没有 gfxstream 的 `subWin`”区分运行时后端，gfxstream 时把新客户区交给投影更新（子窗口由 gfxstream 的 `setupSubWindow` 移动、重建交换链并重绘），投影框改为保持客机宽高比并铺满窗口（可放大），父窗口只把留白刷黑；投影框尺寸同时作为 `gfxstream_backend_setup_window` 的颜色缓冲区尺寸，避免整帧被裁 |

这些补丁用于 M0–M4 开发与验收，已全部由 CI 中的 `git apply --intent-to-add` 守护。

改动 `gpu_display_win` 的补丁（尤其 `0025` 输入法桥与 `0026` 窗口拖放）合入后**必须重新构建 crosvm**再验收。2026-12-05 的“拖放不工作”就是验收用的 2D crosvm 还停在 `0026` 之前的二进制：窗口没有调用 `DragAcceptFiles`，`WM_DROPFILES` 不会产生，启动器与客机侧再完整也没有入口。重建后用 `findstr /C:"DragAcceptFiles" crosvm.exe` 之类的办法确认二进制里带上了补丁；验收记录见[窗口拖放端到端验收](../../docs/status/2026-12-05-window-drag-and-drop.md)。

### 待收敛项与已知工程限制

1. **补丁集结构化收敛**：`0007`、`0008`、`0010`、`0013`–`0017`、`0020`、`0025` 共 10 个补丁叠加修改同一组 `gpu_display_win` 文件。后续可折叠为独立 fork 仓库上的主题提交栈，现已在 CI 中通过 `0001`–`0025` 的 `git apply --intent-to-add` 守护。
2. **`0018` + `0024` 的工作集与提交内存分工**：`DiscardVirtualMemory` 立即释放物理工作集（已实测 `1920 MiB` 气球下主进程 WS 从 `2508.8 MiB` 降至 `1717.6 MiB`），后台空闲保活期结合 `virtio-balloon` 与 `--balloon-page-reporting` 释放物理内存与提交占用。
3. **宿主编排收敛**：`0009`（串口重连与事件复用）、`0021`/`0022`（[ADR-0020](../../docs/adr/0020-whp-enlightenment-schedule.md) WHP 合成特性与 Doorbell，去掉 `no_timer_check`）、`0023`（[ADR-0017](../../docs/adr/0017-vmm-sandbox-performance.md) 纯 Win32 沙箱、零 `ucrtbased.dll`）、`0024`（工作集即时收缩）与 `0025`（IME 上屏提交桥）已全部落地；`openwsa run` / `stop` / `balloon` / `display` 已可在 `crates/launcher` 中原生运行并承载 vsock 双通道（控制 5000 / 数据 5001）宿主桥。

## 启动

### Cuttlefish 的 U-Boot 方式

`launch_cvd` 在 Windows 不可用，但 host 包里的 crosvm 参数可以复现。先用
`assemble_cvd` 在 Linux/WSL 中生成 `pflash.img`、`overlay.img`、
`persistent_composite.img`、`sdcard.img` 和 `bootloader.crosvm`，再用
`run-cuttlefish.ps1` 启动：

```powershell
.\run-cuttlefish.ps1 -Crosvm ..\..\.m0\src\crosvm\target\release\crosvm.exe `
    -InstanceDir D:\cf\cuttlefish\instances\cvd-1 -LogDir D:\cf\logs `
    -DisableSandbox -ReadOnlyDisks
```

Linux 的 Cuttlefish 按 OS 盘、持久盘、SD 卡的顺序挂载。应用 `0011` 后，WHP 上的
U-Boot 也能枚举三块磁盘。分区诊断确认 `virtio 0` 有 `misc`、`virtio 1` 有
`uboot_env`、`virtio 2` 是 SD 卡。原版固件已进入 Android Verified Boot，
随后因当前启动器未接 Cuttlefish 的 OEM lock 控制台而重置。
`-ReadOnlyDisks` 用于复查该阶段，会只读挂载三个块设备并复制 pflash 到日志目录。

### 直连内核（M0 实际使用的启动方式）

Cuttlefish 的 U-Boot 在 WHP 上没打通，M0 改用同一份镜像的 `kernel`、`initrd.img`
和 composite disk 直连内核，由 [`run-direct.ps1`](run-direct.ps1) 启动。要在 Windows 上
完成启动，必须按 Cuttlefish 的布局补出 20 个 virtio-console 端口：

| 端口 | 用途 | 本仓库的做法 |
|---|---|---|
| `/dev/hvc0` | 内核控制台（console shell 走 ttyS0，见“串口控制台”） | sink |
| `/dev/hvc1` | 串口控制台（Cuttlefish 的 console_forwarder） | sink |
| `/dev/hvc2` | logcat（Cuttlefish 的 num=3） | 命名管道 + [`tools/m0/logcat-host.py`](../../tools/m0/logcat-host.py)，`run-direct.ps1 -LogcatPipe` 接上 |
| `/dev/hvc18` | sensors control | 命名管道 + [`tools/m0/sensors-host.py`](../../tools/m0/sensors-host.py) |
| `/dev/hvc19` | sensors data | 命名管道 + 同一个宿主进程 |
| 其余 | keymaster、NFC、MCU 等 | sink（保持编号不变） |
| ttyS0（8250，不是 hvc） | Android console shell（bootconfig 的 `androidboot.console=ttyS0`） | 命名管道 + [`tools/m0/console.py`](../../tools/m0/console.py)，输入由 `0009` 的阻塞读者提供，不需要 `stdin=true` |

`/dev/hvc18` 与 `/dev/hvc19` 是 sensors HAL 的 control 与 data 通道：客机在
control 上发 `list-sensors`，宿主回 sensors mask；data 上宿主每秒推送读数。
两条都是 8 字节头（`uint32 command:31 | is_response:1`、`uint32 payload_size`）
加 payload 的消息。缺这两条通道时 sensors HAL 打开 `/dev/hvc18` 失败并
SIGABRT，system_server 会一直重试 `android.hardware.sensors.ISensors/default`，
镜像停在 `sys.boot_completed=1` 之前。

另外需要 `--vsock cid=3 --host-guid <任意名字>`：客机的 tombstone 等通道会
向宿主发起 vsock 连接，没有 vsock 设备时这些 HAL 会报
`No such device`。crosvm 的 Windows vsock 只支持客机发起的连接，宿主发起的
连接仍是 `TODO`（`devices/device_virtio_vsock/src/sys/windows/vsock.rs`），
所以 adb 用不了。

```powershell
# console shell 换到 hvc0（改 initrd 尾部的 bootconfig 并重算校验和）
python ..\..\tools\m0\initrd-bootconfig.py --in ..\..\.m0\prepared\initrd.img `
    --out ..\..\.m0\prepared\initrd-hvc.img `
    --set androidboot.console=hvc0 --set androidboot.serialno=OPENWSA0001

python ..\..\tools\m0\sensors-host.py \\.\pipe\cf-sensors-control \\.\pipe\cf-sensors-data
.\run-direct.ps1 -Kernel ..\..\.m0\prepared\kernel -Initrd ..\..\.m0\prepared\initrd-hvc.img `
    -CmdlineFile ..\..\.m0\prepared\cmdline.txt -Disk ..\..\.m0\gd.cdisk `
    -ConsoleScript ..\..\tools\m0\scripts\boot-check.cmd
```

实测（2 vCPU / 4 GiB）：数据分区整理过之后 `sys.boot_completed=1` 在进程启动后
27.3–30.4 s（多次运行），首次启动约 76 s。`sys.boot_completed=1` 之后 180 s 起的 60 s
窗口里，进程树空闲 CPU 为 7.16% 单核（0.45% 整机，16 逻辑核），峰值工作集 3,616 MiB；
这个数要带 `0003-input-error-loop.patch`，否则 virtio-input 的错误循环会把它抬到 100%
以上（5 分钟写 1.8 GB 日志）。

`run-direct.ps1` 的全部参数都在 comment-based help 里（`Get-Help .\run-direct.ps1 -Full`），
常用参数如下：

| 参数 | 作用 |
|---|---|
| `-Kernel`、`-Initrd`、`-CmdlineFile`、`-Disk` | 直连内核启动所需的四个输入 |
| `-Crosvm` | crosvm 可执行文件，默认 `./crosvm.exe` |
| `-LogDir` | 每轮日志目录的父目录，默认 `./crosvm-logs` |
| `-SensorsHost` | sensors 宿主脚本，默认 `tools/m0/sensors-host.py` |
| `-ExtraBlock` | 额外块设备，可重复 |
| `-Cpus`、`-MemoryMiB` | vCPU 数与内存，默认 2 / 4096 MiB |
| `-Seconds` | 等待 `sys.boot_completed=1` 的时限，0 跳过观察 |
| `-ConsolePort` | `ttyS0`（默认）或 `hvc0` |
| `-ConsoleScript`、`-ConsoleWatch` | 交给 `console.py` 的指令文件、跑完后继续收指令的文件 |
| `-StopAfterIdleSeconds` | 启动标记后再空闲多久自动 `crosvm stop` |
| `-SampleSeconds` | 启动标记后采样稳定空闲的秒数，采样轮不能带控制台脚本或交互 |
| `-ConsoleTimeoutSeconds`、`-StopTimeoutSeconds` | 控制台脚本、停止与退出的时限 |
| `-BootProbe` | 用 `console.py` 的 boot probe 直接匹配启动标记 |
| `-QuietSerial` | 精简 ttyS0 输出并隐含 `-BootProbe`，用于串口 A/B |
| `-StopAtBoot` | 看到启动标记即停，统计只覆盖启动阶段 |
| `-CalibratedTsc` | 通过 CPUID leaf 0x15 提供宿主校准的 TSC 频率 |
| `-ControlSocket` | 控制管道前缀，每轮加唯一后缀 |
| `-LogcatPipe` | logcat 管道前缀（hvc2 / num=3），给了就落盘 |
| `-ShellPipe` | 数据用 virtio-console 管道（num=6），配 `console.py` 的 `pipeshell` |
| `-InputDevice` | 额外的 `--input` 参数，可重复 |
| `-WindowTouch` | 加一条多点触控设备，使用客机显示的分辨率作为坐标范围 |
| `-DisplayPreset` | 选择 `Phone`（默认）、`Compact`、`HighRes` 或 `Legacy` |
| `-DisplayDpi` | 覆盖预设的 Android DPI，更新本轮 Cuttlefish initrd 副本中的 `androidboot.lcd_density` |
| `-LogLevel` | crosvm 日志级别，默认 `INFO` |
| `-KeepRunning` | 观察结束后保留 VM，不能与自动停止或采样同用 |
| `-ExitStats` | 传 `--exit-stats` 并在退出后解析 VM exit 表 |

### 显示预设

手机竖屏预设需要应用 `0020` 后重新构建的 crosvm。

| `-DisplayPreset` | 客机分辨率 | Android DPI | 用途 |
|---|---:|---:|---|
| `Phone` | 720×1600 | 320 | 默认手机竖屏，兼顾清晰度和渲染开销 |
| `Compact` | 432×960 | 192 | 工作区较小，窗口更容易按 1:1 显示 |
| `HighRes` | 864×1920 | 384 | 工作区足够大时增加渲染细节，每帧像素数为默认的 1.44 倍 |
| `Legacy` | 720×1080 | 沿用镜像（Cuttlefish 测试镜像为 280） | 旧布局、固定坐标的自动化和跑分对照 |

前三组都是 9:20，Android 布局均为 360×800 dp。分辨率决定每帧像素数，Android DPI 决定应用用多少像素绘制同样大小的界面。只提高 `-DisplayDpi` 会放大应用界面，客机仍输出原来的像素数。

Windows 缩放控制窗口边框、标题栏和窗口在屏幕上的逻辑尺寸。窗口启动时会按所在屏幕的工作区调整。对于 2D 呈现，显示区域与客机尺寸一致时逐像素显示，小于客机尺寸时缩小画面。触控范围使用客机分辨率。

### 客机网络

`0006` 之后，run-mp 的 broker 会拉起 slirp + vhost-user net 两个子进程，客机多出一张
virtio-net（`virtio9`）。两件要注意的事：

- 要加内核参数 `no_timer_check`：不带它时内核在 4 s 处报
  `IO-APIC + timer doesn't work!` 直接 panic（多一张 virtio-net 改变了中断分配）；
- Cuttlefish 镜像会把它改名成 `buried_eth0`，Android 的 EthernetTracker 只接管
  `eth\d`。在客机里改回来并拉起：

  ```text
  su 0 sh -c 'ip link set buried_eth0 name eth0; ip link set eth0 up'
  ```

之后 slirp 的 DHCP 给出 `10.0.2.4/24`（网关 `10.0.2.2`），`IpClient/eth0` 正常上报
LinkProperties。带 net 的启动比不带慢（实测 53–96 s 对 34–76 s），做启动时间基线时
要说明用的是哪一种配置。

### 串口控制台

`androidboot.console=ttyS0`、`androidboot.serialconsole=1` 时 Android 的 console
shell 跑在 ttyS0 上。Windows 的 8250 宿主到客机输入由设备侧的一条读者线程提供
（`0009-windows-serial-input.patch`）：它用带事件的重叠 `ReadFile` 阻塞读命名管道，
把字节排进队列，通用串口输入线程再逐字节送进 UART。`tools/m0/console.py` 连上同一个
管道就能发命令，`--serial` 不需要 `stdin=true`。

早期版本（`0004`）也加了读者，但 `arch/src/serial/sys/windows.rs` 里还有一条 20 ms
轮询的同步 `ReadFile` 读者，两条读者抢同一个管道实例：Windows 把到达的字节交给任一
挂起的读，一行命令会被拆进两条下游队列；`stdin=true` 只是把 `arch` 那条关掉，属于
绕法。`0009` 删掉 `arch` 的轮询读者，只留设备侧的阻塞读者，并把 `SerialInput::read`
改成阻塞、只在管道关闭时返回 `Ok(0)`（通用输入线程把 `Ok(0)` 当流结束，且不会重启）。
实测（`.m0/logs/ser4`，不带 `stdin=true`）：开机后按 1 s 间隔连发 6 行命令全部执行，
随后两条带标记的 `run` 都返回 `ok`。

`0009` 的读者每次读新建一个 auto-reset 事件、短读按实际字节数处理；
`GetOverlappedResult` 用 `bWait=TRUE`（事件由读者自己等待，不存在被 `WaitContext`
先消费的问题）；`ERROR_PIPE_LISTENING` 等 20 ms 重试，客机断开时置 `closed` 并退出。

命名管道 `nMaxInstances=1`，crosvm 不调用 `DisconnectNamedPipe`/`ConnectNamedPipe`：
第一个客户端退出后重连拿到 `ERROR_PIPE_BUSY`，读线程也随之失效。宿主工具要一次连接、
活到 VM 结束，不要用"连上试一下"的脚本碰它。

长命令与二进制走 TCP 反连 shell，不走 8250：`tools/m0/console.py` 的 `netshell` 在
ttyS0 上只发一行，客机用 FIFO 回环（`cat $f | sh 2>&1 | nc HOST PORT > $f`）连回宿主，
之后的命令与 `screencap -p | base64` 都走 TCP，见 [tools/m0/README.md](../../tools/m0/README.md)。

virtio-console（`/dev/hvcN`）的输入线程是完整的，但把 console shell 换到 hvc0 会
失败：`init` 的 console 服务要以 `shell` 用户打开 `/dev/hvc0`，客机的 SELinux/DAC
不给权限（`Couldn't open console '/dev/hvc0': Permission denied`），改权限要动镜像。

注意命令行里的 `androidboot.console=hvc0` 不够：kernel 先应用 initrd 的 bootconfig，
同名参数以 bootconfig 为准（`Init cannot set 'ro.boot.console' ... already set`），
要改只能改 bootconfig 本身（`tools/m0/initrd-bootconfig.py`）。bootconfig 里也不能少了
`androidboot.vendor.apex.com.google.emulated.camera.provider.hal`，否则
`apexd-bootstrap` 会因为同一个模块有两个 APEX 包而 SIGABRT，init 直接重启系统。

### 窗口显示与 2D 呈现

`--gpu backend=2d,displays=[[mode=windowed[...]]]` 起出来的窗口原本是隐藏的 1×1：
`window_procedure_thread.rs` 以 `WS_POPUP | WS_CLIPCHILDREN` 建窗、注释写着尺寸与样式
稍后调整，而负责调整的 `WindowManager` 是 `NoopWindowManager`，`GuiWindow::show()` 全仓
没有调用者。窗口显示之后画面仍然是黑的：`SurfaceWin` 没有实现 `framebuffer()`
（`gpu_display_win/mod.rs` 的 `GpuDisplaySurface` 实现只覆盖 close_requested /
set_mouse_mode / flip_to），`VirtioGpuScanout::flush` 每帧在 `virtio_gpu.rs:435-437`
拿不到帧缓冲，日志持续 `ResourceFlush: ErrUnspec`。

两个补丁分别补上这两段：

| 补丁 | 内容 |
|---|---|
| `0007-windows-gpu-display-show-window.patch` | WndProc 线程的 `Surface::new` 里按 `DisplayProperties` 算客户区，`get_adjusted_window_rect` 之后 `set_pos(..., SWP_NOACTIVATE \| SWP_NOZORDER \| SWP_SHOWWINDOW)` |
| `0008-windows-gpu-display-dib-present.patch` | 两个 32bpp top-down 缓冲分别由 GPU worker 和窗口线程使用。交换后合并重绘通知，投递失败会复位标志。等比缩放后，鼠标通过相同区域映射到客机坐标。0007 的窗口在这一步改为可缩放（`WS_OVERLAPPEDWINDOW`、`SWP_FRAMECHANGED`）。 |

实测（同一镜像、同一启动命令，`.m0/logs/vis1*` 与 `.m0/logs/dib2`；截图
[2026-11-25-window-crosvm-lockscreen.png](../../docs/status/2026-11-25-window-crosvm-lockscreen.png)）：

| 指标 | 基线 | 打上 `0007` | `0007` + `0008` |
|---|---|---|---|
| `CROSVM_1` 窗口 | 16 个（另 1 个 `IME` 窗口），全部不可见、1×1 | scanout 0 可见、720×1080 @ (0,0) | 同左 |
| `ResourceFlush: ErrUnspec` | 持续 | 持续 | **0 次** |
| `PrintWindow` | 没有可打印窗口 | 720×1080，全黑 | 720×1080，亮度 57.7、202 色，内容是 Android 锁屏（时间、电量、壁纸，画面随时间刷新） |

2D 呈现使用两个独立的像素缓冲。GPU worker 写完一帧后在互斥锁下交换前后缓冲，
窗口线程在 `WM_PAINT` 中用 `StretchDIBits` 读取已提交的帧。调整窗口时会计算
等比居中的显示区域并立即重画，鼠标触控使用同一区域。黑边点击不开始触控，拖动到边界后仍能结束手势。
窗口缩放使用客机当前分辨率的帧，显示区域与客机分辨率一致时可以逐像素呈现。
启动时加 `-WindowTouch` 以在本轮启用多点触控设备。

代价与限制：上表与本段的数字来自单 DIB 的 0008 版本（`.m0/logs/dib2`，60 s 采样）：
每帧 720×1080×4 ≈ 2.97 MiB，60 Hz 约 186 MB/s；路径是 `rutabaga` 的 `transfer_read`
（客机内存 → DIB）加 GDI `StretchDIBits`（DIB → 窗口 DC），没有 Rust 侧中间缓冲；
带窗口的显示进程在 2 vCPU 上约 60% 单核（含 `backend=2d` 的软件路径），GDI/USER 句柄
在 60 s 里没有增长。0008 改成双缓冲后 `flip()` 多一次整帧 `Vec` 交换（O(1)，不是拷贝），
窗口线程仍用 `StretchDIBits` 呈现，但上面三项还没有在双缓冲版本上复测，只能当量级参考。
两个版本都没有 vsync，快速动画可能撕裂；分辨率热切换与长稳测试没有做。

### 退出统计

`--exit-stats` 在 crosvm 干净退出时把统计打印到主进程 stdout（run-mp 模式下是日志
目录的 `main_stdout.log`）。控制套接字在 Windows 上是命名管道：

```powershell
.\run-direct.ps1 ... -ExitStats -StopAfterIdleSeconds 120 -SampleSeconds 60
# 交互保留 VM 时，使用 run.json 中给出的本轮 control_pipe
crosvm.exe stop '<control_pipe>'
```

`0005-windows-exit-stats-deadlock.patch` 之前，打印会在 `Statistics Collected:` 之后
死锁，进程永远不退；修掉之后 `crosvm stop` 能让主进程干净退出并打印完整的 Port IO、
MMIO 与 Vm Exits 表。单进程 `crosvm run`（不带 `-mp`）仍然启动即退出（0xC0000409），
样例只走 run-mp。

统计示例（2 vCPU / 4 GiB，启动 + 60 s 空闲，141.6 s 窗口）：

```text
Vm Exits:
Exit Type       Count           Duration
Io              737813          8.7443982s
Mmio            91135           2.6485764s
Cpuid           1531            4.6186ms
Canceled        1               900ns
Unknown         5               2.3µs
```

不要用 Windows Hyper-V 的 intercept counter 代替：两者统计口径不同。
