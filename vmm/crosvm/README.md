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

## 补丁

| 补丁 | 原因 |
|---|---|
| `0001-qcow-backing-format.patch` | Cuttlefish 的 qcow2 overlay 没有 backing format 扩展；缺省时自动探测 backing 类型，而不是拒绝镜像 |
| `0003-input-error-loop.patch` | virtio-input 的事件源在管道断开后一直可读、读取一直失败，worker 空转并把错误刷进日志（5 分钟 1.8 GB，吃掉一个核）；出错时把事件源从 wait context 移除 |
| `0004-windows-serial-input.patch` | Windows 的 8250 串口只实现了输出，宿主写进命名管道的字节到不了客机；补丁加读取线程，把字节送进客机 UART，ttyS0 上的 console shell 因此可以接收命令。补丁的读者与上游 `arch` 里那条轮询读者会抢同一个管道的字节，要用 `stdin=true` 关掉后者，见“串口控制台” |
| `0005-windows-exit-stats-deadlock.patch` | `BusStatistics::merged` 在同一个结构体字面量里对同一个 mutex 加锁两次，`--exit-stats` 打印到 `Statistics Collected:` 就死锁，crosvm 退不出去；改成一次加锁取齐字段 |
| `0006-windows-net-queue-start.patch` | Windows 的 vhost-user net 后端把 `workers.get(idx).is_some()` 当成"已有队列处理者"来判断，而 `workers` 是定长数组、该表达式恒为真；于是每个队列第一次启动都会去停一个不存在的 worker，net 设备进程退出、broker 把整个 VM 带走。改成检查元素本身（Linux 实现本来就是这样） |

| `0007-windows-gpu-display-show-window.patch` | windowed 窗口以 `size2(1, 1)` 且不带 `WS_VISIBLE` 创建，负责调整尺寸与显示的 `WindowManager` 在开源树里是 `NoopWindowManager`（`show()` 没有调用者）。补丁在 WndProc 线程的 `Surface::new` 里按 `DisplayProperties` 算客户区，`get_adjusted_window_rect` 之后 `set_pos(..., SWP_NOACTIVATE \| SWP_NOZORDER \| SWP_SHOWWINDOW)`，scanout 0 的窗口因此可见 |
| `0008-windows-gpu-display-dib-present.patch` | Windows 的 `SurfaceWin` 没有实现 `framebuffer()`，2D 帧缓冲到不了宿主窗口（每帧 `ResourceFlush: ErrUnspec`）。补丁在 WndProc 线程建 `CreateDIBSection`，`HostDisplayWrapper` 加 `Cpu` 变体，worker 侧 `framebuffer()` 直接返回 DIB 内存、`flip()` 投递消息由 WndProc 线程 `StretchDIBits` 呈现；`virtio_gpu.rs` 不改，2D copy 路径自动生效 |
这些补丁只用于 M0 实验，每个问题都应作为独立修复回馈上游或替换成正式实现。

## 启动

### Cuttlefish 的 U-Boot 方式

`launch_cvd` 在 Windows 不可用，但 host 包里的 crosvm 参数可以复现。先用
`assemble_cvd` 在 Linux/WSL 中生成 `pflash.img`、`overlay.img`、
`persistent_composite.img`、`sdcard.img` 和 `bootloader.crosvm`，再用
`run-cuttlefish.ps1` 启动：

```powershell
.\run-cuttlefish.ps1 -Crosvm ..\..\.m0\src\crosvm\target\release\crosvm.exe `
    -InstanceDir D:\cf\cuttlefish\instances\cvd-1 -LogDir D:\cf\logs
```

已知问题：U-Boot 启动时找不到 `virtio 1` 上的 `uboot_env` 分区，报
`No supplementary environment`，随后
`verified_boot_android virtio 0#misc` 报 `Failed to get blk device with dev_num: 1`。
Linux 上的 crosvm 没有这个问题，说明设备编号在 WHP 路径上与 Cuttlefish 的
启动脚本不一致。这条路径在 M0 中未打通。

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
| ttyS0（8250，不是 hvc） | Android console shell（bootconfig 的 `androidboot.console=ttyS0`） | 命名管道 + [`tools/m0/console.py`](../../tools/m0/console.py)，需要 `0004` 与 `stdin=true` |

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
shell 跑在 ttyS0 上。crosvm 在 Windows 上的 8250 串口原本**只实现输出**
（`create_system_type_serial_device` 忽略 input，`Serial::read` 从不读
`in_stream`），所以 `--serial hardware=serial,num=1,type=namedpipe` 以前只能看，
不能打字。

`0004-windows-serial-input.patch` 补上了读取线程：命名管道里来自宿主的字节被送进
客机 UART，`tools/m0/console.py` 连上同一个管道就能发命令。

实测"第一行能进、之后整行丢"的根因是**同一个命名管道上挂了两个读者**：上游
`arch/src/serial/sys/windows.rs` 在 `!serial_params.stdin` 时会再起一条线程，每 20 ms
轮询同一个 `in_stream` 并 `queue_input_bytes`；`0004` 的读者用重叠读拿同一个克隆句柄。
Windows 把到达的字节交给任一挂起的读，一行命令会被拆进两条下游队列，补丁那条还要经过
`VecDeque → Event → mpsc`，只在 VCPU 读寄存器时才落地。给 ttyS0 的 `--serial` 加
`stdin=true` 可以关掉上游那条读者，此时连发多行都能执行（`run-direct.ps1` 已经这么做）。

根修二选一：撤掉 `0004`、只留上游读者（字节直接进 UART `in_buffer`，语义最简单）；或者
把补丁的 `read` 改成阻塞、只在 `closed` 时返回 `Ok(0)`（通用输入线程把 `Ok(0)` 当流结束
直接退出，退出后不会再启动），并给断连加重听与日志。补丁的读者还要注意
`GetOverlappedResult` 用 `bWait=FALSE`：事件已经被 `WaitContext` 消费，再等一次可能挂住。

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
| `0008-windows-gpu-display-dib-present.patch` | WndProc 线程 `CreateDIBSection`（32bpp、top-down、stride=4w），`HostDisplayWrapper` 加 `Cpu` 变体；worker 侧 `framebuffer()` 直接返回 DIB 内存，`flip()` 用原子标志合并后投递消息，WndProc 线程 `StretchDIBits` 到窗口 DC；`WM_PAINT` 从 DIB 重绘，`WM_ERASEBKGND` 返回 1 防闪 |

实测（同一镜像、同一启动命令，`.m0/logs/vis1*` 与 `.m0/logs/dib2`；截图
[2026-11-25-window-crosvm-lockscreen.png](../../docs/status/2026-11-25-window-crosvm-lockscreen.png)）：

| 指标 | 基线 | 打上 `0007` | `0007` + `0008` |
|---|---|---|---|
| `CROSVM_1` 窗口 | 16 个（另 1 个 `IME` 窗口），全部不可见、1×1 | scanout 0 可见、720×1080 @ (0,0) | 同左 |
| `ResourceFlush: ErrUnspec` | 持续 | 持续 | **0 次** |
| `PrintWindow` | 没有可打印窗口 | 720×1080，全黑 | 720×1080，亮度 57.7、202 色，内容是 Android 锁屏（时间、电量、壁纸，画面随时间刷新） |

代价与限制：每帧 720×1080×4 ≈ 2.97 MiB，60 Hz 约 186 MB/s，路径是 `rutabaga` 的
`transfer_read`（guest 内存 → DIB）加 GDI `StretchDIBits`（DIB → 窗口 DC），没有 Rust 侧
中间缓冲；带窗口的显示进程在 2 vCPU 上采样到约 60% 单核（含 `backend=2d` 的软件路径）。
GDI/USER 句柄在 60 s 采样里没有增长。单 DIB、无 vsync，快速动画可能撕裂；窗口按客机
720×1080 建，宿主屏 960 高时底部 120 px 在屏外，还没做缩放/居中；分辨率热切换与长稳
测试没有做。

输入：窗口的键鼠消息在 `MouseMode::Touchscreen` 下会被 `mouse_input_manager` 翻成
multi-touch 事件（`EventDeviceKind::Touchscreen`），前提是客机侧有 `--input multi-touch`
建出的触摸设备——日志里能看到 `Importing Event device (Touchscreen)`。这一轮用
PostMessage 向窗口投递 WM_LBUTTONDOWN/WM_MOUSEMOVE/WM_LBUTTONUP 上滑手势，本机是非
交互桌面会话（桌面级抓屏全黑、SetForegroundWindow 不生效），客机侧没有反应，所以
"宿主窗口输入进 guest"仍算未验证；自动化目前走客机内的 `input tap` / `input swipe`
（TCP shell）。

### 退出统计

`--exit-stats` 在 crosvm 干净退出时把统计打印到主进程 stdout（run-mp 模式下是日志
目录的 `main_stdout.log`）。控制套接字在 Windows 上是命名管道：

```powershell
.\run-direct.ps1 ... -ControlSocket '\\.\pipe\cf-ctl' -ExitStats `
    -ConsoleScript ..\..\.m0\console-hold.script -StopAfterIdleSeconds 60 -KeepRunning
# 或者启动后手工停：
crosvm.exe stop '\\.\pipe\cf-ctl'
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






