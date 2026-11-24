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

Cuttlefish 的 U-Boot 在 WHP 上没打通，M0 改用同一份镜像的 `kernel`、
`initrd.img` 和 composite disk 直连内核，由
[`run-direct.ps1`](run-direct.ps1) 启动。要在 Windows 上完成启动，必须按
Cuttlefish 的布局补出 20 个 virtio-console 端口：

| 端口 | 用途 | 本仓库的做法 |
|---|---|---|
| `/dev/hvc0` | 内核控制台 | 文件 `hvc0.log` |
| `/dev/hvc2` | logcat | 文件 `logcat.log` |
| `/dev/hvc18` | sensors control | 命名管道 + [`tools/m0/sensors-host.py`](../../tools/m0/sensors-host.py) |
| `/dev/hvc19` | sensors data | 命名管道 + 同一个宿主进程 |
| 其余 | keymaster、NFC、MCU 等 | sink（保持编号不变） |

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
python ..\..\tools\m0\sensors-host.py \\.\pipe\cf-sensors-control \\.\pipe\cf-sensors-data
.\run-direct.ps1 -Kernel ..\..\.m0\prepared\kernel -Initrd ..\..\.m0\prepared\initrd.img `
    -CmdlineFile ..\..\.m0\prepared\cmdline.txt -Disk ..\..\.m0\gd.cdisk
```

实测（2 vCPU / 4 GiB）：首次启动约 76 s 到 `sys.boot_completed=1`，
数据分区整理过之后约 40 s；`sys.boot_completed=1` 之后 180 s 起的 60 s 窗口里，
进程树空闲 CPU 为 82.5% 单核（5.16% 整机，16 逻辑核）。

### 串口控制台

`ttyS0` 上是 Android 的 `console` shell，`run-direct.ps1` 把它接成命名管道。
实测只有第一条写入能可靠送达客机，之后的命令不回显也不执行；要脚本化驱动客机
（装 APK、触发跑分、正常关机）需要先修这条路径，或者补上 adb。

## 退出统计

`--exit-stats` 只在 crosvm 干净退出时打印 VM exit 统计。M0 还没有让客户机在
测量窗口后正常关机，所以没有拿到可用的 exit 次数；不能用 Windows Hyper-V 的
intercept counter 代替，两者统计口径不同。
