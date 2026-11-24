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

### 直连内核（诊断用）

为了判断 crosvm 的 WHP 能力，用同一镜像的 `kernel`、`initrd.img` 和 composite
磁盘直连内核，跳过 U-Boot。参数见
[`docs/status/2026-11-25-m0-baseline.md`](../../docs/status/2026-11-25-m0-baseline.md)；
结果是内核、`/system`、`init`、zygote、surfaceflinger 和 system_server 都能
起来，但 system_server 等 Cuttlefish 的 sensors HAL，未到
`sys.boot_completed=1`。这不是 M0 想要的标准启动方式，只用于分离“VMM 能否
运行”和“Cuttlefish 宿主服务是否齐备”两个问题。

## 退出统计

`--exit-stats` 只在 crosvm 干净退出时打印 VM exit 统计。M0 还没有让客户机在
测量窗口后正常关机，所以没有拿到可用的 exit 次数；不能用 Windows Hyper-V 的
intercept counter 代替，两者统计口径不同。
