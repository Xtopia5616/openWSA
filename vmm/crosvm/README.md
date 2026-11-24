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
| `0002-windows-net-off.patch` | Windows 的 slirp/vhost-user net 后端在客户机重新配置 virtio-net 队列时会让整个 VM 退出；M0 不需要网络，暂时关闭 |
| `0003-input-error-loop.patch` | virtio-input 的事件源在管道断开后一直可读、读取一直失败，worker 空转并把错误刷进日志（5 分钟 1.8 GB，吃掉一个核）；出错时把事件源从 wait context 移除 |

补丁只用于 M0 实验。两个问题都应作为独立修复回馈上游或替换成正式实现。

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
| `/dev/hvc0` | 内核控制台 + Android console shell | 命名管道 + [`tools/m0/console.py`](../../tools/m0/console.py) |
| `/dev/hvc1` | 串口控制台（Cuttlefish 的 console_forwarder） | sink |
| `/dev/hvc18` | sensors control | 命名管道 + [`tools/m0/sensors-host.py`](../../tools/m0/sensors-host.py) |
| `/dev/hvc19` | sensors data | 命名管道 + 同一个宿主进程 |
| 其余 | logcat、keymaster、NFC、MCU 等 | sink（保持编号不变） |
| ttyS0（8250，不是 hvc） | — | sink，见下 |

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

### 串口控制台

`ttyS0` 是 Android `console` shell 的默认设备，但 **crosvm 在 Windows 上的 8250 串口
只实现输出**：`devices/src/sys/windows/serial_device.rs` 的
`create_system_type_serial_device` 忽略 `input` 参数，`Serial::read` 也从不读
`system_params.in_stream`，宿主写进命名管道的字节到不了客机。所以
`--serial hardware=serial,num=1,type=namedpipe` 只能看输出，不能注入命令。

virtio-console 的实现（`devices/device_virtio_console/src/sys/windows.rs`）有完整的
输入线程，命名管道可读写。Android 的 console shell 绑在 bootconfig 的
`androidboot.console` 上，用 `tools/m0/initrd-bootconfig.py` 把它改成 `hvc0` 之后，
内核控制台确实切到了 hvc0（启动日志走这条命名管道），但 **init 的 console shell 没有
跟过去**：管道里只有内核日志，没有提示符，`tools/m0/console.py` 发的命令既没有回显
也没有执行。所以到 M0 这一版为止，crosvm 仍然没有可用的命令通道；下一步要查 init
为什么没把 shell 放到 hvc0（`/dev/console` 的实际指向、`androidboot.serialconsole`），
或者改用窗口输入注入。

注意命令行里的 `androidboot.console=hvc0` 不够：kernel 先应用 initrd 的 bootconfig，
同名参数以 bootconfig 为准（`Init cannot set 'ro.boot.console' ... already set`），
所以必须改 bootconfig 本身。bootconfig 里也不能少了
`androidboot.vendor.apex.com.google.emulated.camera.provider.hal`，否则
`apexd-bootstrap` 会因为同一个模块有两个 APEX 包而 SIGABRT，init 直接重启系统。

## 退出统计

`--exit-stats` 只在 crosvm 干净退出时打印 VM exit 统计。控制套接字在 Windows 上是
命名管道：`crosvm stop '\\.\pipe\cf-ctl'` 能连上并返回成功，但主进程不会在 60 s 内
退出，`main_stdout.log` 只写出 `Statistics Collected:` 一行就停住（统计打印看起来卡在
收尾路径上）；单进程 `crosvm run`（不带 `-mp`）启动即退出（0xC0000409）。M0 因此还
没有可用的 exit 次数；不能用 Windows Hyper-V 的 intercept counter 代替，两者统计
口径不同。